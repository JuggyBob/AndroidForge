//! Durable background jobs (Milestone 1).
//!
//! A job is a persisted record plus log files under
//! `<state_dir>/jobs/<job-id>/` (`job.json`, `stdout.log`, `stderr.log`),
//! following the same JSON + atomic-write pattern as `session.rs`. The
//! record intentionally stores only a *redacted* argv: the detached worker
//! receives the real argv on its own command line (see the CLI `job __run`
//! worker), so persisted state never has to carry secrets to be executable.
//!
//! Lifecycle: `queued -> running -> succeeded|failed|cancelled|timed_out`,
//! with `interrupted` reserved for reconciliation when a worker pid is gone
//! or its heartbeat expires before it could record an outcome. Cancellation
//! is two-phase: [`request_cancel`] marks the record (queued jobs finish
//! immediately; running jobs are expected to be killed by the caller, which
//! owns the pid), and reconciliation turns a cancel-requested job with a
//! dead pid into `cancelled` instead of `interrupted`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::{ErrorCode, ForgeError, Result};
use crate::paths::ForgePaths;
use crate::redact::Redactor;
use crate::session::StateLock;
use crate::util::{ensure_dir, now_rfc3339, read_json, short_id, write_json_atomic};

pub const JOB_SCHEMA_VERSION: u32 = 1;
/// A running job whose heartbeat is older than this is treated as stale by
/// reconciliation, even when its pid still exists (the worker may be wedged
/// while an unrelated process reuses the pid, or the worker thread died).
pub const DEFAULT_JOB_HEARTBEAT_TIMEOUT_SECS: u64 = 300;
/// Extra grace after a job's own timeout before reconciliation itself marks
/// it `timed_out` (the worker normally records that outcome first).
pub const DEFAULT_JOB_TIMEOUT_GRACE_SECS: u64 = 60;
pub const DEFAULT_JOB_PRUNE_KEEP_LAST: usize = 20;
pub const DEFAULT_JOB_PRUNE_OLDER_THAN_SECS: u64 = 30 * 24 * 60 * 60;
const MAX_PROGRESS_NOTES: usize = 50;
const MAX_NOTE_CHARS: usize = 500;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    Build,
    Test,
    Recording,
    Logcat,
    #[default]
    Command,
}

impl JobKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Build => "build",
            Self::Test => "test",
            Self::Recording => "recording",
            Self::Logcat => "logcat",
            Self::Command => "command",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "build" => Some(Self::Build),
            "test" => Some(Self::Test),
            "recording" => Some(Self::Recording),
            "logcat" => Some(Self::Logcat),
            "command" => Some(Self::Command),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
    Interrupted,
}

impl JobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
            Self::Interrupted => "interrupted",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "queued" => Some(Self::Queued),
            "running" => Some(Self::Running),
            "succeeded" => Some(Self::Succeeded),
            "failed" => Some(Self::Failed),
            "cancelled" => Some(Self::Cancelled),
            "timed_out" | "timeout" => Some(Self::TimedOut),
            "interrupted" => Some(Self::Interrupted),
            _ => None,
        }
    }

    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Queued | Self::Running)
    }

    pub fn is_success(self) -> bool {
        matches!(self, Self::Succeeded)
    }
}

/// Caller-supplied intent for a new job. `argv[0]` is the program; the rest
/// are its arguments. The argv is redacted before it is persisted.
#[derive(Debug, Clone, Default)]
pub struct JobSpec {
    pub kind: JobKind,
    pub label: Option<String>,
    pub argv: Vec<String>,
    pub cwd: Option<String>,
    pub timeout_seconds: Option<u64>,
    pub session_id: Option<String>,
    pub run_id: Option<String>,
    pub package: Option<String>,
    pub device_serial: Option<String>,
    pub owner: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobRecord {
    pub schema_version: u32,
    pub id: String,
    pub kind: JobKind,
    pub label: String,
    pub status: JobStatus,
    /// Redacted argv (`argv[0]` is the program). Never executed from disk;
    /// the worker receives the real argv out of band.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub argv: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    pub updated_at: String,
    /// Last worker heartbeat; also the staleness signal for reconciliation.
    pub heartbeat_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_serial: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdout_log_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stderr_log_path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<ErrorCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(default)]
    pub cancel_requested: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub progress_notes: Vec<String>,
}

impl JobRecord {
    pub fn new(paths: &ForgePaths, spec: JobSpec) -> Self {
        let now = now_rfc3339();
        let id = format!("job-{}", short_id());
        let dir = paths.state_dir.join("jobs").join(&id);
        let redactor = Redactor::default();
        let program = spec
            .argv
            .first()
            .map(|value| {
                Path::new(value)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| value.clone())
            })
            .unwrap_or_else(|| "command".to_string());
        let label = spec
            .label
            .filter(|value| !value.trim().is_empty())
            .map(|value| redact_text(&redactor, &value))
            .unwrap_or_else(|| format!("{} {}", spec.kind.as_str(), program));
        Self {
            schema_version: JOB_SCHEMA_VERSION,
            id,
            kind: spec.kind,
            label,
            status: JobStatus::Queued,
            argv: spec
                .argv
                .iter()
                .map(|value| redact_text(&redactor, value))
                .collect(),
            cwd: spec
                .cwd
                .filter(|value| !value.trim().is_empty())
                .map(|value| redact_text(&redactor, &value)),
            created_at: now.clone(),
            started_at: None,
            updated_at: now.clone(),
            heartbeat_at: now,
            finished_at: None,
            pid: None,
            timeout_seconds: spec.timeout_seconds.filter(|value| *value > 0),
            exit_code: None,
            session_id: spec.session_id.filter(|value| !value.trim().is_empty()),
            run_id: spec.run_id.filter(|value| !value.trim().is_empty()),
            package: spec.package.filter(|value| !value.trim().is_empty()),
            device_serial: spec.device_serial.filter(|value| !value.trim().is_empty()),
            owner: spec.owner.filter(|value| !value.trim().is_empty()),
            stdout_log_path: Some(dir.join("stdout.log").to_string_lossy().into_owned()),
            stderr_log_path: Some(dir.join("stderr.log").to_string_lossy().into_owned()),
            artifact_paths: Vec::new(),
            error_code: None,
            error_message: None,
            cancel_requested: false,
            progress_notes: Vec::new(),
        }
    }

    pub fn create(&self, paths: &ForgePaths) -> Result<()> {
        let dir = job_dir(paths, &self.id)?;
        ensure_dir(&dir)?;
        self.save(paths)
    }

    pub fn save(&self, paths: &ForgePaths) -> Result<()> {
        let dir = job_dir(paths, &self.id)?;
        ensure_dir(&dir)?;
        write_json_atomic(&dir.join("job.json"), self)
    }

    pub fn load(paths: &ForgePaths, id: &str) -> Result<Self> {
        let dir = job_dir(paths, id)?;
        let path = dir.join("job.json");
        if !path.is_file() {
            return Err(ForgeError::new(
                ErrorCode::FileNotFound,
                format!("job '{id}' was not found"),
            )
            .with_suggestion("Run `androidforge job list` to see available jobs."));
        }
        let job: JobRecord = read_json(&path).map_err(|error| {
            ForgeError::new(
                ErrorCode::ConfigInvalid,
                format!("job '{id}' metadata could not be read: {error}"),
            )
        })?;
        if job.schema_version != JOB_SCHEMA_VERSION {
            return Err(ForgeError::new(
                ErrorCode::ConfigInvalid,
                format!(
                    "job '{id}' uses schema {}; this build supports {}",
                    job.schema_version, JOB_SCHEMA_VERSION
                ),
            )
            .with_suggestion("Prune the old job record and create a new job."));
        }
        Ok(job)
    }

    pub fn is_terminal(&self) -> bool {
        self.status.is_terminal()
    }

    pub fn pid_alive(&self) -> Option<bool> {
        self.pid.map(androidforge_process::process_exists)
    }

    /// Refresh heartbeat/updated timestamps in memory (no save).
    pub fn touch(&mut self) {
        let now = now_rfc3339();
        self.heartbeat_at = now.clone();
        self.updated_at = now;
    }

    pub fn mark_running(&mut self, paths: &ForgePaths, pid: Option<u32>) -> Result<()> {
        let id = self.id.clone();
        let updated = update_job(paths, &id, |disk| {
            if disk.is_terminal() {
                return Err(ForgeError::invalid_argument(format!(
                    "job '{id}' is already {} and cannot be run again",
                    disk.status.as_str()
                )));
            }
            if disk.status == JobStatus::Running
                && let (Some(existing), Some(new_pid)) = (disk.pid, pid)
                && existing != new_pid
            {
                return Err(ForgeError::new(
                    ErrorCode::DeviceBusy,
                    format!("job '{id}' is already running with pid {existing}"),
                ));
            }
            if disk.status == JobStatus::Queued {
                disk.status = JobStatus::Running;
                if disk.started_at.is_none() {
                    disk.started_at = Some(now_rfc3339());
                }
            }
            if pid.is_some() {
                disk.pid = pid;
            }
            Ok(())
        })?;
        *self = updated;
        Ok(())
    }

    /// Record a terminal outcome. Non-terminal statuses are rejected so a
    /// worker cannot accidentally resurrect a finished job.
    pub fn finish(
        &mut self,
        paths: &ForgePaths,
        status: JobStatus,
        exit_code: Option<i32>,
        error: Option<(ErrorCode, String)>,
    ) -> Result<()> {
        if !status.is_terminal() {
            return Err(ForgeError::invalid_argument(format!(
                "job status '{}' is not terminal",
                status.as_str()
            )));
        }
        // Transactional finish: reload under lock; a terminal record is never overwritten/resurrected.
        let id = self.id.clone();
        let target_status = status;
        let target_exit = exit_code;
        let target_error = error;
        let updated = update_job(paths, &id, |disk| {
            if disk.is_terminal() {
                return Ok(());
            }
            disk.status = target_status;
            disk.exit_code = target_exit;
            match &target_error {
                Some((code, message)) => {
                    disk.error_code = Some(*code);
                    disk.error_message = Some(redact_text(&Redactor::default(), message));
                }
                None => {
                    disk.error_code = None;
                    disk.error_message = None;
                }
            }
            disk.finished_at = Some(now_rfc3339());
            Ok(())
        })?;
        *self = updated;
        Ok(())
    }

    pub fn add_progress_note(&mut self, paths: &ForgePaths, note: impl Into<String>) -> Result<()> {
        let note = truncate_chars(
            &redact_text(&Redactor::default(), &note.into()),
            MAX_NOTE_CHARS,
        );
        let id = self.id.clone();
        let updated = update_job(paths, &id, |disk| {
            if disk.is_terminal() {
                return Err(ForgeError::invalid_argument(format!(
                    "job '{id}' is already {} and cannot accept progress notes",
                    disk.status.as_str()
                )));
            }
            if !note.is_empty() && !disk.progress_notes.contains(&note) {
                disk.progress_notes.push(note.clone());
                if disk.progress_notes.len() > MAX_PROGRESS_NOTES {
                    let excess = disk.progress_notes.len() - MAX_PROGRESS_NOTES;
                    disk.progress_notes.drain(0..excess);
                }
            }
            Ok(())
        })?;
        *self = updated;
        Ok(())
    }
}

fn redact_text(redactor: &Redactor, text: &str) -> String {
    redactor.redact(text)
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        text.chars().take(max).collect()
    }
}

/// Directory holding every job record: `<state_dir>/jobs`.
pub fn jobs_dir(paths: &ForgePaths) -> PathBuf {
    paths.state_dir.join("jobs")
}

pub fn job_dir(paths: &ForgePaths, job_id: &str) -> Result<PathBuf> {
    if job_id.is_empty()
        || !job_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
    {
        return Err(ForgeError::invalid_argument(format!(
            "invalid job id '{job_id}'"
        )));
    }
    Ok(jobs_dir(paths).join(job_id))
}

/// Persist a new job under the process-wide state lock.
pub fn create_job(paths: &ForgePaths, job: &JobRecord) -> Result<()> {
    let _lock = StateLock::acquire(paths)?;
    job.create(paths)
}

pub fn load_job(paths: &ForgePaths, id: &str) -> Result<JobRecord> {
    JobRecord::load(paths, id)
}

/// All readable job records, newest first. Unreadable records are skipped,
/// matching `session::list_sessions`.
pub fn list_jobs(paths: &ForgePaths) -> Result<Vec<JobRecord>> {
    let dir = jobs_dir(paths);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut jobs = Vec::new();
    for entry in fs::read_dir(&dir).map_err(|error| {
        ForgeError::new(
            ErrorCode::Internal,
            format!("could not read {}: {error}", dir.display()),
        )
    })? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        if !entry.path().is_dir() {
            continue;
        }
        let job_path = entry.path().join("job.json");
        if !job_path.is_file() {
            continue;
        }
        if let Ok(job) = read_json::<JobRecord>(&job_path)
            && job.schema_version == JOB_SCHEMA_VERSION
        {
            jobs.push(job);
        }
    }
    jobs.sort_by(|left, right| {
        right
            .created_at
            .cmp(&left.created_at)
            .then_with(|| right.id.cmp(&left.id))
    });
    Ok(jobs)
}

pub fn list_jobs_by_session(paths: &ForgePaths, session_id: &str) -> Result<Vec<JobRecord>> {
    Ok(list_jobs(paths)?
        .into_iter()
        .filter(|job| job.session_id.as_deref() == Some(session_id))
        .collect())
}

/// Load-modify-save under the state lock; returns the persisted record.
pub fn update_job<F>(paths: &ForgePaths, id: &str, update: F) -> Result<JobRecord>
where
    F: FnOnce(&mut JobRecord) -> Result<()>,
{
    let _lock = StateLock::acquire(paths)?;
    let mut job = JobRecord::load(paths, id)?;
    update(&mut job)?;
    job.touch();
    job.save(paths)?;
    Ok(job)
}

/// Request cancellation. Queued jobs finish immediately as `cancelled`;
/// running jobs only get the flag — the caller kills the pid and the worker
/// (or reconciliation, if the worker died first) records the outcome.
pub fn request_cancel(paths: &ForgePaths, id: &str) -> Result<JobRecord> {
    let _lock = StateLock::acquire(paths)?;
    let mut job = JobRecord::load(paths, id)?;
    if job.is_terminal() {
        return Err(ForgeError::invalid_argument(format!(
            "job '{id}' is already {}",
            job.status.as_str()
        ))
        .with_suggestion("Run `androidforge job status <id>` to inspect it."));
    }
    job.cancel_requested = true;
    if job.status == JobStatus::Queued {
        job.status = JobStatus::Cancelled;
        job.finished_at = Some(now_rfc3339());
        job.error_code = Some(ErrorCode::Interrupted);
        job.error_message = Some("cancelled before it started".to_string());
    }
    job.touch();
    job.save(paths)?;
    Ok(job)
}

/// Pure stale decision for one record. `pid_alive` is `None` when no pid was
/// recorded (queued / not yet spawned).
pub fn stale_outcome(
    job: &JobRecord,
    pid_alive: Option<bool>,
    now: DateTime<Utc>,
    heartbeat_timeout: Duration,
    timeout_grace: Duration,
) -> Option<JobStatus> {
    if job.is_terminal() {
        return None;
    }
    if job.cancel_requested && pid_alive == Some(false) {
        return Some(JobStatus::Cancelled);
    }
    if let (Some(started_at), Some(timeout_seconds)) = (&job.started_at, job.timeout_seconds)
        && let Ok(started) = DateTime::parse_from_rfc3339(started_at)
    {
        let deadline = started.with_timezone(&Utc)
            + chrono::Duration::seconds(timeout_seconds as i64)
            + chrono::Duration::from_std(timeout_grace).unwrap_or_default();
        if now >= deadline {
            return Some(JobStatus::TimedOut);
        }
    }
    if pid_alive == Some(false) {
        return Some(JobStatus::Interrupted);
    }
    let heartbeat_age = parse_age_secs(&job.heartbeat_at, now);
    if heartbeat_age > heartbeat_timeout.as_secs() as i64 {
        return Some(JobStatus::Interrupted);
    }
    None
}

fn parse_age_secs(timestamp: &str, now: DateTime<Utc>) -> i64 {
    DateTime::parse_from_rfc3339(timestamp)
        .map(|parsed| {
            now.signed_duration_since(parsed.with_timezone(&Utc))
                .num_seconds()
                .max(0)
        })
        .unwrap_or(i64::MAX)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct JobReconcileReport {
    pub jobs_scanned: usize,
    pub interrupted: Vec<String>,
    pub timed_out: Vec<String>,
    pub cancelled: Vec<String>,
}

/// Reconcile every non-terminal job against pid liveness, heartbeat age and
/// its own timeout. Terminal transitions are persisted under the state lock.
pub fn reconcile_stale_jobs(paths: &ForgePaths) -> Result<JobReconcileReport> {
    reconcile_jobs(
        paths,
        Duration::from_secs(DEFAULT_JOB_HEARTBEAT_TIMEOUT_SECS),
        Duration::from_secs(DEFAULT_JOB_TIMEOUT_GRACE_SECS),
    )
}

pub fn reconcile_jobs(
    paths: &ForgePaths,
    heartbeat_timeout: Duration,
    timeout_grace: Duration,
) -> Result<JobReconcileReport> {
    let jobs = list_jobs(paths)?;
    let mut report = JobReconcileReport {
        jobs_scanned: jobs.len(),
        ..JobReconcileReport::default()
    };
    let now = Utc::now();
    for job in &jobs {
        if job.is_terminal() {
            continue;
        }
        let Some(_outcome) =
            stale_outcome(job, job.pid_alive(), now, heartbeat_timeout, timeout_grace)
        else {
            continue;
        };
        let id = job.id.clone();
        let updated = update_job(paths, &id, |disk| {
            // Recompute under the lock so a worker outcome recorded in the
            // meantime is never overwritten.
            if let Some(outcome) = stale_outcome(
                disk,
                disk.pid_alive(),
                Utc::now(),
                heartbeat_timeout,
                timeout_grace,
            ) {
                let (code, message) = terminal_error(outcome, disk);
                disk.status = outcome;
                disk.finished_at = Some(now_rfc3339());
                disk.error_code = Some(code);
                disk.error_message = Some(message);
                disk.touch();
            }
            Ok(())
        })?;
        if !updated.is_terminal() {
            continue;
        }
        match updated.status {
            JobStatus::Interrupted => report.interrupted.push(id),
            JobStatus::TimedOut => report.timed_out.push(id),
            JobStatus::Cancelled => report.cancelled.push(id),
            _ => {}
        }
    }
    Ok(report)
}

fn terminal_error(status: JobStatus, job: &JobRecord) -> (ErrorCode, String) {
    match status {
        JobStatus::Cancelled => (ErrorCode::Interrupted, "job was cancelled".to_string()),
        JobStatus::TimedOut => (
            if job.kind == JobKind::Build {
                ErrorCode::BuildTimeout
            } else {
                ErrorCode::CommandTimeout
            },
            format!(
                "job exceeded its {}s timeout",
                job.timeout_seconds.unwrap_or_default()
            ),
        ),
        _ => (
            ErrorCode::Interrupted,
            "job worker is no longer running and never recorded an outcome".to_string(),
        ),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobPruneEntry {
    pub id: String,
    pub kind: JobKind,
    pub status: JobStatus,
    pub created_at: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobPruneReport {
    pub jobs_scanned: usize,
    pub terminal_jobs: usize,
    pub pruned: Vec<JobPruneEntry>,
    pub kept: usize,
    pub dry_run: bool,
}

/// Remove old terminal job records, mirroring `session::prune_sessions`:
/// the newest `keep_last` terminal jobs are always kept, non-terminal jobs
/// are never removed.
pub fn prune_jobs(
    paths: &ForgePaths,
    older_than: Duration,
    keep_last: usize,
    dry_run: bool,
) -> Result<JobPruneReport> {
    let _lock = StateLock::acquire(paths)?;
    let jobs = list_jobs(paths)?;
    let mut terminal: Vec<JobRecord> = jobs
        .iter()
        .filter(|job| job.is_terminal())
        .cloned()
        .collect();
    terminal.sort_by(|left, right| right.created_at.cmp(&left.created_at));
    let terminal_jobs = terminal.len();
    let mut report = JobPruneReport {
        jobs_scanned: jobs.len(),
        terminal_jobs,
        pruned: Vec::new(),
        kept: jobs.len(),
        dry_run,
    };
    let now = Utc::now();
    for (index, job) in terminal.iter().enumerate() {
        if index < keep_last {
            continue;
        }
        if parse_age_secs(&job.created_at, now) < older_than.as_secs() as i64 {
            continue;
        }
        let reason = format!("terminal job older than {}s", older_than.as_secs());
        report.pruned.push(JobPruneEntry {
            id: job.id.clone(),
            kind: job.kind,
            status: job.status,
            created_at: job.created_at.clone(),
            reason,
        });
        if !dry_run {
            let dir = job_dir(paths, &job.id)?;
            if dir.is_dir() {
                fs::remove_dir_all(&dir).map_err(|error| {
                    ForgeError::new(
                        ErrorCode::Internal,
                        format!("could not remove job {}: {error}", dir.display()),
                    )
                })?;
            }
        }
    }
    report.kept = jobs.len().saturating_sub(report.pruned.len());
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_paths(temp: &tempfile::TempDir) -> ForgePaths {
        let mut paths = ForgePaths::discover(
            Some(temp.path().to_path_buf()),
            Some(temp.path().to_path_buf()),
        )
        .unwrap();
        paths.state_dir = temp.path().join("state");
        paths
    }

    fn spec(argv: &[&str]) -> JobSpec {
        JobSpec {
            kind: JobKind::Command,
            label: Some("echo".to_string()),
            argv: argv.iter().map(|value| value.to_string()).collect(),
            cwd: None,
            timeout_seconds: Some(60),
            session_id: Some("ses-1".to_string()),
            run_id: None,
            package: Some("com.example.app".to_string()),
            device_serial: None,
            owner: Some("tester".to_string()),
        }
    }

    #[test]
    fn lifecycle_create_run_finish_and_list_by_session() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let mut job = JobRecord::new(&paths, spec(&["echo", "hello"]));
        assert_eq!(job.status, JobStatus::Queued);
        create_job(&paths, &job).unwrap();
        job.mark_running(&paths, Some(std::process::id())).unwrap();
        job.finish(&paths, JobStatus::Succeeded, Some(0), None)
            .unwrap();

        let loaded = load_job(&paths, &job.id).unwrap();
        assert_eq!(loaded.status, JobStatus::Succeeded);
        assert_eq!(loaded.exit_code, Some(0));
        assert!(loaded.finished_at.is_some());
        assert_eq!(loaded.session_id.as_deref(), Some("ses-1"));
        assert_eq!(list_jobs_by_session(&paths, "ses-1").unwrap().len(), 1);
        assert!(
            list_jobs_by_session(&paths, "ses-other")
                .unwrap()
                .is_empty()
        );
        assert!(job_dir(&paths, "../escape").is_err());
    }

    #[test]
    fn persisted_argv_and_notes_are_redacted() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let mut job = JobRecord::new(&paths, spec(&["tool", "--password=hunter2secret", "plain"]));
        create_job(&paths, &job).unwrap();
        job.add_progress_note(&paths, "token=supersecretvalue")
            .unwrap();
        let raw = fs::read_to_string(job_dir(&paths, &job.id).unwrap().join("job.json")).unwrap();
        assert!(
            !raw.contains("hunter2secret"),
            "argv secret must not persist"
        );
        assert!(
            !raw.contains("supersecretvalue"),
            "note secret must not persist"
        );
        assert!(raw.contains("plain"));
    }

    #[test]
    fn cancel_queued_finishes_immediately_and_terminal_cancel_fails() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let job = JobRecord::new(&paths, spec(&["echo", "hi"]));
        create_job(&paths, &job).unwrap();
        let cancelled = request_cancel(&paths, &job.id).unwrap();
        assert_eq!(cancelled.status, JobStatus::Cancelled);
        assert!(cancelled.cancel_requested);
        let error = request_cancel(&paths, &job.id).unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
    }

    #[test]
    fn stale_outcome_classifies_pid_heartbeat_timeout_and_cancel() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let now = Utc::now();
        let mut job = JobRecord::new(&paths, spec(&["sleep", "30"]));
        job.started_at = Some((now - chrono::Duration::seconds(10)).to_rfc3339());
        job.heartbeat_at = now.to_rfc3339();
        let heartbeat = Duration::from_secs(300);
        let grace = Duration::from_secs(60);

        // Alive pid + fresh heartbeat: nothing to do.
        assert_eq!(stale_outcome(&job, Some(true), now, heartbeat, grace), None);
        // Dead pid: interrupted (worker vanished without an outcome).
        assert_eq!(
            stale_outcome(&job, Some(false), now, heartbeat, grace),
            Some(JobStatus::Interrupted)
        );
        // Dead pid + cancel requested: cancelled wins over interrupted.
        job.cancel_requested = true;
        assert_eq!(
            stale_outcome(&job, Some(false), now, heartbeat, grace),
            Some(JobStatus::Cancelled)
        );
        // Cancel requested but worker still alive: leave it to the worker.
        assert_eq!(stale_outcome(&job, Some(true), now, heartbeat, grace), None);
        job.cancel_requested = false;
        // Expired heartbeat with a live pid: interrupted.
        job.heartbeat_at = (now - chrono::Duration::seconds(3600)).to_rfc3339();
        assert_eq!(
            stale_outcome(&job, Some(true), now, heartbeat, grace),
            Some(JobStatus::Interrupted)
        );
        // Past its own timeout plus grace: timed_out.
        job.heartbeat_at = now.to_rfc3339();
        job.started_at = Some((now - chrono::Duration::seconds(3600)).to_rfc3339());
        assert_eq!(
            stale_outcome(&job, Some(true), now, heartbeat, grace),
            Some(JobStatus::TimedOut)
        );
    }

    #[test]
    fn reconcile_marks_dead_worker_interrupted_and_cancelled() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let mut dead = JobRecord::new(&paths, spec(&["sleep", "30"]));
        create_job(&paths, &dead).unwrap();
        dead.mark_running(&paths, Some(999_999)).unwrap();

        let mut cancelling = JobRecord::new(&paths, spec(&["sleep", "30"]));
        cancelling.label = "cancelling".to_string();
        create_job(&paths, &cancelling).unwrap();
        cancelling.mark_running(&paths, Some(999_999)).unwrap();
        request_cancel(&paths, &cancelling.id).unwrap();

        let report = reconcile_stale_jobs(&paths).unwrap();
        assert_eq!(report.interrupted, vec![dead.id.clone()]);
        assert_eq!(report.cancelled, vec![cancelling.id.clone()]);
        assert_eq!(
            load_job(&paths, &dead.id).unwrap().status,
            JobStatus::Interrupted
        );
        assert_eq!(
            load_job(&paths, &cancelling.id).unwrap().status,
            JobStatus::Cancelled
        );
    }

    #[test]
    fn prune_keeps_newest_terminal_and_never_prunes_running() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let mut ids = Vec::new();
        for _ in 0..3 {
            let mut job = JobRecord::new(&paths, spec(&["echo", "x"]));
            job.created_at = (Utc::now() - chrono::Duration::days(40)).to_rfc3339();
            create_job(&paths, &job).unwrap();
            job.finish(&paths, JobStatus::Failed, Some(1), None)
                .unwrap();
            ids.push(job.id.clone());
        }
        let running = JobRecord::new(&paths, spec(&["sleep", "30"]));
        create_job(&paths, &running).unwrap();

        let report = prune_jobs(&paths, Duration::from_secs(86400), 1, false).unwrap();
        assert_eq!(report.pruned.len(), 2);
        assert!(report.pruned.iter().all(|entry| ids.contains(&entry.id)));
        assert!(
            load_job(&paths, &running.id).is_ok(),
            "running jobs are never pruned"
        );
        assert_eq!(list_jobs(&paths).unwrap().len(), 2);
    }
}
