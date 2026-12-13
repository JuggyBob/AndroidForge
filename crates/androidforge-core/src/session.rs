use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::path::PathBuf;
use std::time::Duration;

use chrono::{DateTime, Utc};
use fs2::FileExt;
use serde::{Deserialize, Serialize};

use crate::model::BuildIdentity;

use crate::error::{ErrorCode, ForgeError, Result};
use crate::paths::ForgePaths;
use crate::util::{
    ensure_dir, now_rfc3339, read_json, sanitize_serial, short_id, write_atomic, write_json_atomic,
};

pub const SESSION_SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_STALE_AFTER_SECS: i64 = 2 * 60 * 60;
pub const DEAD_OPERATION_GRACE_SECS: i64 = 10 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    Emulator,
    Attached,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Starting,
    Ready,
    Stopping,
    Released,
    Failed,
    Abandoned,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OperationLock {
    pub pid: u32,
    pub operation: String,
    pub started_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotRecord {
    pub action: String,
    pub name: String,
    pub at: String,
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub schema_version: u32,
    pub id: String,
    pub owner: String,
    pub kind: SessionKind,
    pub state: SessionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default)]
    pub headless: bool,
    /// Whether the emulator was launched with manual snapshot support.
    #[serde(default)]
    pub snapshot_save: bool,
    /// Whether this session explicitly prepared device settings (--prepare).
    /// A wake-only attach/start without --prepare leaves this false.
    #[serde(default)]
    pub prepared: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emulator_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub emulator_args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emulator_log_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emulator_stderr_log_path: Option<String>,
    pub created_at: String,
    pub heartbeat_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<OperationLock>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub device_settings: BTreeMap<String, Option<String>>,
    /// Last build identity observed in this session. Installs update it; runs
    /// use it so a report always names the build under test.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<BuildIdentity>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snapshots: Vec<SnapshotRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// Project root recorded when the session is acquired by `session ensure`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_root: Option<String>,
    /// Advisory lease expiry. An expired lease marks the session as requiring
    /// reconciliation; it never stops the emulator or interrupts work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_ttl_seconds: Option<u64>,
    /// Number of recorded supervision restarts (see `record_restart`).
    /// Bounded recovery decisions compare this against the policy budget.
    #[serde(default)]
    pub restart_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_restart_at: Option<String>,
}

impl Session {
    pub fn new(
        owner: impl Into<String>,
        kind: SessionKind,
        serial: Option<String>,
        avd: Option<String>,
        port: Option<u16>,
        headless: bool,
    ) -> Self {
        let now = now_rfc3339();
        Self {
            schema_version: SESSION_SCHEMA_VERSION,
            id: format!("ses-{}", short_id()),
            owner: owner.into(),
            kind,
            state: SessionState::Starting,
            serial,
            avd,
            port,
            headless,
            snapshot_save: false,
            prepared: false,
            profile: None,
            emulator_pid: None,
            emulator_args: Vec::new(),
            emulator_log_path: None,
            emulator_stderr_log_path: None,
            created_at: now.clone(),
            heartbeat_at: now.clone(),
            updated_at: now,
            created_by_pid: Some(std::process::id()),
            operation: None,
            device_settings: BTreeMap::new(),
            build: None,
            snapshots: Vec::new(),
            notes: Vec::new(),
            last_error: None,
            project_root: None,
            lease_expires_at: None,
            lease_ttl_seconds: None,
            restart_count: 0,
            last_restart_at: None,
        }
    }

    pub fn create(&self, paths: &ForgePaths) -> Result<()> {
        let dir = session_dir(paths, &self.id)?;
        ensure_dir(&dir)?;
        self.save(paths)
    }

    pub fn save(&self, paths: &ForgePaths) -> Result<()> {
        let dir = session_dir(paths, &self.id)?;
        ensure_dir(&dir)?;
        write_json_atomic(&dir.join("session.json"), self)
    }

    pub fn load(paths: &ForgePaths, id: &str) -> Result<Self> {
        let dir = session_dir(paths, id)?;
        let path = dir.join("session.json");
        if !path.is_file() {
            return Err(ForgeError::new(
                ErrorCode::SessionNotFound,
                format!("session '{id}' was not found"),
            )
            .with_suggestion("Run `androidforge session list` to see available sessions.")
            .with_suggestion("Start one with `androidforge session start --avd <AVD>`."));
        }
        let session: Session = read_json(&path).map_err(|error| {
            ForgeError::new(
                ErrorCode::SessionExpired,
                format!("session '{id}' metadata could not be read: {error}"),
            )
        })?;
        let mut session = session;
        if session.emulator_pid.is_none() {
            session.emulator_pid = emulator_pid_from_pidfile(paths, &session.id);
        }
        if session.schema_version != SESSION_SCHEMA_VERSION {
            return Err(ForgeError::new(
                ErrorCode::SessionExpired,
                format!(
                    "session '{id}' uses schema {}; this build supports {}",
                    session.schema_version, SESSION_SCHEMA_VERSION
                ),
            )
            .with_suggestion("Release the old session and create a new one."));
        }
        Ok(session)
    }

    pub fn touch(&mut self, paths: &ForgePaths) -> Result<()> {
        let now = now_rfc3339();
        self.heartbeat_at = now.clone();
        self.updated_at = now;
        self.save(paths)
    }

    pub fn serial(&self) -> Result<&str> {
        self.serial.as_deref().ok_or_else(|| {
            ForgeError::new(
                ErrorCode::SessionExpired,
                format!("session {} has no device serial yet", self.id),
            )
            .with_suggestion("The session may still be starting; retry after it is ready.")
        })
    }

    pub fn mark_ready(&mut self, paths: &ForgePaths) -> Result<()> {
        let id = self.id.clone();
        with_global_lock(paths, || {
            let mut disk = Session::load(paths, &id)?;
            if matches!(
                disk.state,
                SessionState::Released | SessionState::Failed | SessionState::Abandoned
            ) {
                return Err(ForgeError::new(
                    ErrorCode::SessionExpired,
                    format!(
                        "session {} is {:?} and cannot be marked ready",
                        disk.id, disk.state
                    ),
                )
                .session(disk.id.clone()));
            }
            // Preserve emulator launch facts assigned in memory by the caller
            // (start/restart/watch) before mark_ready reloads from disk;
            // otherwise the pid/args/log paths would be silently dropped.
            if self.emulator_pid.is_some() {
                disk.emulator_pid = self.emulator_pid;
            }
            if !self.emulator_args.is_empty() {
                disk.emulator_args = self.emulator_args.clone();
            }
            if self.emulator_log_path.is_some() {
                disk.emulator_log_path = self.emulator_log_path.clone();
            }
            if self.emulator_stderr_log_path.is_some() {
                disk.emulator_stderr_log_path = self.emulator_stderr_log_path.clone();
            }
            if disk.serial.is_none() && self.serial.is_some() {
                disk.serial = self.serial.clone();
            }
            if disk.avd.is_none() && self.avd.is_some() {
                disk.avd = self.avd.clone();
            }
            disk.snapshot_save = disk.snapshot_save || self.snapshot_save;
            disk.state = SessionState::Ready;
            disk.last_error = None;
            disk.touch(paths)?;
            *self = disk;
            Ok(())
        })
    }

    pub fn mark_failed(&mut self, paths: &ForgePaths, error: impl Into<String>) -> Result<()> {
        let id = self.id.clone();
        let error = error.into();
        let serial = self.serial.clone();
        with_global_lock(paths, || {
            let mut disk = Session::load(paths, &id)?;
            if matches!(disk.state, SessionState::Released | SessionState::Abandoned) {
                *self = disk;
                return Ok(());
            }
            disk.state = SessionState::Failed;
            disk.last_error = Some(error.clone());
            disk.operation = None;
            disk.touch(paths)?;
            *self = disk;
            Ok(())
        })?;
        release_device_lock(paths, &id, serial.as_deref())
    }

    pub fn mark_stopping(&mut self, paths: &ForgePaths) -> Result<()> {
        let id = self.id.clone();
        with_global_lock(paths, || {
            let mut disk = Session::load(paths, &id)?;
            if matches!(
                disk.state,
                SessionState::Released | SessionState::Failed | SessionState::Abandoned
            ) {
                return Err(ForgeError::new(
                    ErrorCode::SessionExpired,
                    format!(
                        "session {} is {:?} and cannot be marked stopping",
                        disk.id, disk.state
                    ),
                )
                .session(disk.id.clone()));
            }
            disk.state = SessionState::Stopping;
            disk.touch(paths)?;
            *self = disk;
            Ok(())
        })
    }

    pub fn begin_operation(&mut self, paths: &ForgePaths, operation: &str) -> Result<()> {
        let operation = operation.to_string();
        let id = self.id.clone();
        with_global_lock(paths, || {
            let mut disk = Session::load(paths, &id)?;
            if let Some(existing) = &disk.operation {
                let age = age_secs(&existing.started_at);
                let alive = androidforge_process::process_exists(existing.pid);
                if alive && age < 60 * 60 {
                    return Err(ForgeError::new(
                        ErrorCode::DeviceBusy,
                        format!(
                            "session {} is already running '{}' (pid {}, started {})",
                            disk.id, existing.operation, existing.pid, existing.started_at
                        ),
                    )
                    .with_suggestion(
                        "Wait for the other operation to complete, or run `androidforge session gc --reclaim` if that process is gone.",
                    )
                    .session(disk.id.clone()));
                }
            }
            disk.operation = Some(OperationLock {
                pid: std::process::id(),
                operation,
                started_at: now_rfc3339(),
            });
            disk.touch(paths)?;
            *self = disk;
            Ok(())
        })
    }

    pub fn finish_operation(&mut self, paths: &ForgePaths) -> Result<()> {
        let id = self.id.clone();
        with_global_lock(paths, || {
            let mut disk = Session::load(paths, &id)?;
            if disk
                .operation
                .as_ref()
                .map(|operation| operation.pid == std::process::id())
                .unwrap_or(true)
            {
                disk.operation = None;
            }
            disk.touch(paths)?;
            *self = disk;
            Ok(())
        })
    }

    pub fn record_device_setting(
        &mut self,
        paths: &ForgePaths,
        key: impl Into<String>,
        previous: Option<String>,
    ) -> Result<()> {
        let id = self.id.clone();
        let key = key.into();
        with_global_lock(paths, || {
            let mut disk = Session::load(paths, &id)?;
            if matches!(
                disk.state,
                SessionState::Released | SessionState::Failed | SessionState::Abandoned
            ) {
                return Err(ForgeError::new(
                    ErrorCode::SessionExpired,
                    format!(
                        "session {} is {:?} and cannot record device settings",
                        disk.id, disk.state
                    ),
                )
                .session(disk.id.clone()));
            }
            disk.device_settings.entry(key).or_insert(previous);
            disk.touch(paths)?;
            *self = disk;
            Ok(())
        })
    }

    pub fn record_snapshot(
        &mut self,
        paths: &ForgePaths,
        action: &str,
        name: &str,
        success: bool,
        message: Option<String>,
    ) -> Result<()> {
        let id = self.id.clone();
        with_global_lock(paths, || {
            let mut disk = Session::load(paths, &id)?;
            if matches!(
                disk.state,
                SessionState::Released | SessionState::Failed | SessionState::Abandoned
            ) {
                return Err(ForgeError::new(
                    ErrorCode::SessionExpired,
                    format!(
                        "session {} is {:?} and cannot record snapshots",
                        disk.id, disk.state
                    ),
                )
                .session(disk.id.clone()));
            }
            disk.snapshots.push(SnapshotRecord {
                action: action.to_string(),
                name: name.to_string(),
                at: now_rfc3339(),
                success,
                message,
            });
            disk.touch(paths)?;
            *self = disk;
            Ok(())
        })
    }

    pub fn add_note(&mut self, paths: &ForgePaths, note: impl Into<String>) -> Result<()> {
        let note = note.into();
        let id = self.id.clone();
        with_global_lock(paths, || {
            let mut disk = Session::load(paths, &id)?;
            if matches!(
                disk.state,
                SessionState::Released | SessionState::Failed | SessionState::Abandoned
            ) {
                return Err(ForgeError::new(
                    ErrorCode::SessionExpired,
                    format!(
                        "session {} is {:?} and cannot record notes",
                        disk.id, disk.state
                    ),
                )
                .session(disk.id.clone()));
            }
            if !disk.notes.contains(&note) {
                disk.notes.push(note.clone());
            }
            disk.touch(paths)?;
            *self = disk;
            Ok(())
        })
    }

    pub fn release(&mut self, paths: &ForgePaths) -> Result<()> {
        let id = self.id.clone();
        let serial = self.serial.clone();
        with_global_lock(paths, || {
            release_device_lock_unlocked(paths, &id, serial.as_deref())?;
            let mut disk = Session::load(paths, &id)?;
            disk.state = SessionState::Released;
            disk.operation = None;
            disk.touch(paths)?;
            *self = disk;
            Ok(())
        })
    }

    /// Non-destructively forget a terminal session tombstone (`Released`,
    /// `Failed` or `Abandoned`).
    ///
    /// Unlike `prune_sessions`, the session directory and all recorded history
    /// (build identity, snapshots, notes, settings, last error) are preserved.
    /// Only a device lock that still belongs to this session is released, and
    /// the session is marked `Released`.
    ///
    /// - `caller_owner` must match the recorded owner, unless `force` is set.
    /// - Live sessions (`Starting`, `Ready`, `Stopping`) are refused.
    /// - A device lock belonging to a different session is never removed; the
    ///   call is refused even with `force` so a live lock can never be stolen.
    /// - Unreadable locks fail closed, matching `owner_of_serial`.
    pub fn release_terminal(
        &mut self,
        paths: &ForgePaths,
        caller_owner: Option<&str>,
        force: bool,
    ) -> Result<()> {
        let id = self.id.clone();
        with_global_lock(paths, || {
            let mut disk = Session::load(paths, &id)?;
            if !force && caller_owner != Some(disk.owner.as_str()) {
                return Err(ForgeError::new(
                    ErrorCode::SessionOwnershipMismatch,
                    format!(
                        "session {} is owned by '{}', not '{}'",
                        disk.id,
                        disk.owner,
                        caller_owner.unwrap_or("<none>")
                    ),
                )
                .with_context_string("session_owner", disk.owner.clone())
                .with_context_string(
                    "caller_owner",
                    caller_owner.unwrap_or_default().to_string(),
                )
                .with_suggestion(
                    "Pass the recorded owner, or use --force to release a session owned by someone else.",
                )
                .session(disk.id.clone()));
            }
            if !matches!(
                disk.state,
                SessionState::Released | SessionState::Failed | SessionState::Abandoned
            ) {
                return Err(ForgeError::new(
                    ErrorCode::InvalidArgument,
                    format!(
                        "session {} is {:?}, not a terminal session",
                        disk.id, disk.state
                    ),
                )
                .with_suggestion("Only Released, Failed or Abandoned sessions can be forgotten.")
                .with_suggestion("Run `androidforge session release` for a live session.")
                .session(disk.id.clone()));
            }

            if let Some(serial) = disk.serial.as_deref()
                && let Some(foreign_id) = foreign_lock_owner(paths, &disk.id, serial)?
            {
                return Err(ForgeError::new(
                    ErrorCode::DeviceBusy,
                    format!(
                        "device {serial} is owned by session {foreign_id}; refusing to release tombstone {}",
                        disk.id
                    ),
                )
                .with_suggestion("Release or stop the owning session first.")
                .device(serial.to_string())
                .session(foreign_id));
            }

            // `release_device_lock_unlocked` removes only locks whose session
            // id and serial both match this session, so no foreign lock is
            // touched. It also covers legacy `_` filenames for the same serial.
            release_device_lock_unlocked(paths, &disk.id, disk.serial.as_deref())?;
            disk.state = SessionState::Released;
            disk.operation = None;
            disk.touch(paths)?;
            *self = disk;
            Ok(())
        })
    }

    pub fn acquire_device(&mut self, paths: &ForgePaths, serial: &str) -> Result<()> {
        let id = self.id.clone();
        let serial = serial.to_string();
        let owner = self.owner.clone();
        with_global_lock(paths, || {
            let lock_paths = device_lock_paths(paths, &serial)?;
            let primary = &lock_paths[0];
            for lock_path in &lock_paths {
                if !lock_path.is_file() {
                    continue;
                }
                let existing = read_json::<DeviceLock>(lock_path).map_err(|error| {
                    // Never delete an unreadable lock. A primary filename made
                    // of safe characters can collide with a legacy `_` name for
                    // a different serial, so removal could destroy another
                    // device's lock. Fail closed and let an operator decide.
                    ForgeError::new(
                        ErrorCode::DeviceBusy,
                        format!(
                            "device lock {} for {serial} is unreadable: {error}",
                            lock_path.display()
                        ),
                    )
                    .with_cause(error)
                    .with_suggestion(format!(
                        "Inspect {} and remove it manually only if no session owns the device.",
                        lock_path.display()
                    ))
                    .with_suggestion("Run `androidforge session list` to inspect ownership.")
                    .device(serial.clone())
                })?;
                if existing.serial != serial {
                    // Never delete or overwrite a colliding lock that belongs
                    // to a different serial.
                    if lock_path == primary {
                        return Err(ForgeError::new(
                            ErrorCode::DeviceBusy,
                            format!(
                                "device lock for {serial} collides with a lock for {}",
                                existing.serial
                            ),
                        )
                        .device(serial.clone()));
                    }
                    continue;
                }
                if existing.session_id == id {
                    // Our own obsolete legacy lock can be dropped safely.
                    if lock_path != primary {
                        let _ = fs::remove_file(lock_path);
                    }
                    continue;
                }
                let existing_session = Session::load(paths, &existing.session_id).ok();
                if let Some(existing_session) = &existing_session {
                    let stale_operation = existing_session
                        .operation
                        .as_ref()
                        .map(|operation| {
                            !androidforge_process::process_exists(operation.pid)
                                && age_secs(&operation.started_at) > DEAD_OPERATION_GRACE_SECS
                        })
                        .unwrap_or(false);
                    let unusable = matches!(
                        existing_session.state,
                        SessionState::Released | SessionState::Failed | SessionState::Abandoned
                    ) || (matches!(
                        existing_session.state,
                        SessionState::Starting | SessionState::Stopping
                    ) && stale_operation);
                    if unusable {
                        let _ = fs::remove_file(lock_path);
                    } else {
                        return Err(ForgeError::new(
                            ErrorCode::DeviceBusy,
                            format!(
                                "device {serial} is owned by session {} ({}, state {:?})",
                                existing_session.id, existing_session.owner, existing_session.state
                            ),
                        )
                        .with_suggestion(format!(
                            "Use `--session {}` only with its owning project; a session bound to another project will reject this one.",
                            existing_session.id
                        ))
                        .with_suggestion(format!(
                            "Take over for this project with `androidforge session claim --serial {serial}` (explicitly releases the existing session), or release it first with `androidforge session release --session {}`.",
                            existing_session.id
                        ))
                        .with_suggestion("Run `androidforge session list` to inspect ownership.")
                        .with_suggestion(
                            "If that session is abandoned, run `androidforge session gc --reclaim`.",
                        )
                        .device(serial.clone())
                        .session(existing_session.id.clone()));
                    }
                } else {
                    let _ = fs::remove_file(lock_path);
                }
            }

            let lock = DeviceLock {
                schema_version: 1,
                session_id: id.clone(),
                serial: serial.clone(),
                owner,
                acquired_at: now_rfc3339(),
            };
            write_json_atomic(primary, &lock)?;
            let mut disk = Session::load(paths, &id)?;
            disk.serial = Some(serial);
            disk.heartbeat_at = now_rfc3339();
            disk.updated_at = now_rfc3339();
            disk.save(paths)?;
            *self = disk;
            Ok(())
        })
    }

    pub fn age_seconds(&self) -> i64 {
        age_secs(&self.heartbeat_at)
    }

    pub fn is_stale(&self) -> bool {
        self.age_seconds() > DEFAULT_STALE_AFTER_SECS
    }

    /// An expired lease is advisory: it marks the session as needing
    /// reconciliation. It never stops the emulator or interrupts a run.
    pub fn lease_expired(&self) -> bool {
        self.lease_expired_at(Utc::now())
    }

    pub fn lease_expired_at(&self, now: DateTime<Utc>) -> bool {
        self.lease_expires_at
            .as_deref()
            .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
            .map(|expiry| now >= expiry.with_timezone(&Utc))
            .unwrap_or(false)
    }

    pub fn lease_remaining_seconds(&self) -> Option<i64> {
        self.lease_expires_at
            .as_deref()
            .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
            .map(|expiry| {
                expiry
                    .with_timezone(&Utc)
                    .signed_duration_since(Utc::now())
                    .num_seconds()
                    .max(0)
            })
    }

    /// Record an advisory lease and persist it. `None` clears the lease.
    pub fn set_lease(&mut self, paths: &ForgePaths, ttl: Option<Duration>) -> Result<()> {
        match ttl {
            Some(ttl) => {
                if ttl.is_zero() {
                    return Err(ForgeError::invalid_argument(
                        "lease duration must be greater than zero",
                    ));
                }
                let seconds = i64::try_from(ttl.as_secs()).unwrap_or(i64::MAX);
                let expiry = Utc::now()
                    .checked_add_signed(chrono::Duration::seconds(seconds))
                    .ok_or_else(|| ForgeError::invalid_argument("lease duration is too large"))?;
                self.lease_ttl_seconds = Some(ttl.as_secs());
                self.lease_expires_at =
                    Some(expiry.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
            }
            None => {
                self.lease_ttl_seconds = None;
                self.lease_expires_at = None;
            }
        }
        self.touch(paths)
    }

    pub fn bind_project(&mut self, paths: &ForgePaths, project_root: &str) -> Result<()> {
        self.project_root = Some(project_root.to_string());
        self.touch(paths)
    }

    pub fn operation_active(&self) -> bool {
        self.operation
            .as_ref()
            .map(|operation| androidforge_process::process_exists(operation.pid))
            .unwrap_or(false)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceLock {
    pub schema_version: u32,
    pub session_id: String,
    pub serial: String,
    pub owner: String,
    pub acquired_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionListEntry {
    pub id: String,
    pub owner: String,
    pub kind: SessionKind,
    pub state: SessionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    pub headless: bool,
    pub created_at: String,
    pub heartbeat_at: String,
    pub age_seconds: i64,
    pub stale: bool,
    pub operation_active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emulator_pid: Option<u32>,
    pub emulator_process_alive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_ttl_seconds: Option<u64>,
    pub lease_expired: bool,
}

impl From<&Session> for SessionListEntry {
    fn from(session: &Session) -> Self {
        Self {
            id: session.id.clone(),
            owner: session.owner.clone(),
            kind: session.kind,
            state: session.state,
            serial: session.serial.clone(),
            avd: session.avd.clone(),
            port: session.port,
            headless: session.headless,
            created_at: session.created_at.clone(),
            heartbeat_at: session.heartbeat_at.clone(),
            age_seconds: session.age_seconds(),
            stale: session.is_stale(),
            operation_active: session.operation_active(),
            operation: session
                .operation
                .as_ref()
                .map(|operation| operation.operation.clone()),
            emulator_pid: session.emulator_pid,
            emulator_process_alive: session
                .emulator_pid
                .map(androidforge_process::process_exists)
                .unwrap_or(false),
            last_error: session.last_error.clone(),
            project_root: session.project_root.clone(),
            lease_expires_at: session.lease_expires_at.clone(),
            lease_ttl_seconds: session.lease_ttl_seconds,
            lease_expired: session.lease_expired(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionGcReport {
    pub sessions_scanned: usize,
    pub stale_sessions: Vec<String>,
    pub reclaimed_sessions: Vec<String>,
    pub cleared_operations: Vec<String>,
    pub dry_run: bool,
}

/// Emulator PID recorded by the emulator manager at spawn time, before the
/// session record could be updated. Lets gc/doctor reclaim an emulator left
/// behind by an interrupted session_start (#28).
pub fn emulator_pid_from_pidfile(paths: &ForgePaths, session_id: &str) -> Option<u32> {
    let pid_path = paths
        .sessions_dir()
        .join(session_id)
        .join("logs")
        .join("emulator.pid");
    std::fs::read_to_string(pid_path)
        .ok()?
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|pid| *pid != 0)
}

pub fn list_sessions(paths: &ForgePaths) -> Result<Vec<SessionListEntry>> {
    let dir = paths.sessions_dir();
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut sessions = Vec::new();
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
        let session_path = entry.path().join("session.json");
        if !session_path.is_file() {
            continue;
        }
        if let Ok(session) = read_json::<Session>(&session_path) {
            let mut entry = SessionListEntry::from(&session);
            if entry.emulator_pid.is_none() {
                entry.emulator_pid = emulator_pid_from_pidfile(paths, &session.id);
            }
            sessions.push(entry);
        }
    }
    sessions.sort_by(|left, right| right.created_at.cmp(&left.created_at));
    Ok(sessions)
}

/// Persist the build observed by an install so later runs in this session carry
/// the same identity without re-pulling and rehashing the APK.
pub fn record_build(paths: &ForgePaths, id: &str, build: BuildIdentity) -> Result<()> {
    with_global_lock(paths, || {
        let mut session = Session::load(paths, id)?;
        session.build = Some(build);
        session.touch(paths)
    })
}

/// Clear the cached build when its package is uninstalled.
pub fn clear_build(paths: &ForgePaths, id: &str, package: &str) -> Result<()> {
    with_global_lock(paths, || {
        let mut session = Session::load(paths, id)?;
        let matches = session
            .build
            .as_ref()
            .and_then(|build| build.package.as_deref())
            == Some(package);
        if matches {
            session.build = None;
            session.touch(paths)?;
        }
        Ok(())
    })
}

pub fn gc_sessions(
    paths: &ForgePaths,
    reclaim: bool,
    stop_live_emulators: bool,
    dry_run: bool,
) -> Result<SessionGcReport> {
    with_global_lock(paths, || {
        let sessions = list_sessions(paths)?;
        let mut report = SessionGcReport {
            sessions_scanned: sessions.len(),
            stale_sessions: Vec::new(),
            reclaimed_sessions: Vec::new(),
            cleared_operations: Vec::new(),
            dry_run,
        };

        for entry in sessions {
            let mut session = match Session::load(paths, &entry.id) {
                Ok(session) => session,
                Err(_) => continue,
            };
            let mut changed = false;

            if let Some(operation) = session.operation.clone()
                && !androidforge_process::process_exists(operation.pid)
                && age_secs(&operation.started_at) > DEAD_OPERATION_GRACE_SECS
            {
                report
                    .cleared_operations
                    .push(format!("{}:{}", session.id, operation.operation));
                if !dry_run {
                    session.operation = None;
                    changed = true;
                }
            }

            if session.is_stale()
                && !matches!(
                    session.state,
                    SessionState::Released | SessionState::Abandoned
                )
            {
                report.stale_sessions.push(session.id.clone());
                if reclaim {
                    // A live process operation or emulator must not lose its device
                    // lock merely because the heartbeat is old. `--stop` explicitly
                    // authorizes reclaiming an emulator-backed session.
                    let operation_alive = session.operation.as_ref().is_some_and(|operation| {
                        androidforge_process::process_exists(operation.pid)
                    });
                    let emulator_alive = session
                        .emulator_pid
                        .or_else(|| emulator_pid_from_pidfile(paths, &session.id))
                        .is_some_and(androidforge_process::process_exists);
                    if operation_alive || (emulator_alive && !stop_live_emulators) {
                        continue;
                    }
                    report.reclaimed_sessions.push(session.id.clone());
                    if !dry_run {
                        if let Some(serial) = &session.serial {
                            release_device_lock_unlocked(paths, &session.id, Some(serial))?;
                        }
                        session.state = SessionState::Abandoned;
                        session.operation = None;
                        changed = true;
                    }
                }
            }

            if changed {
                session.touch(paths)?;
            }
        }
        Ok(report)
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionPruneEntry {
    pub id: String,
    pub state: SessionState,
    pub serial: Option<String>,
    pub created_at: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionPruneReport {
    pub sessions_scanned: usize,
    pub terminal_sessions: usize,
    pub pruned: Vec<SessionPruneEntry>,
    pub kept: usize,
    pub dry_run: bool,
}

/// Remove old terminal session tombstones. Active sessions, sessions with a
/// live operation or emulator, and the newest `keep_last` tombstones are kept.
/// The device lock is released only when it still belongs to the pruned session.
pub fn prune_sessions(
    paths: &ForgePaths,
    older_than: std::time::Duration,
    keep_last: usize,
    dry_run: bool,
) -> Result<SessionPruneReport> {
    with_global_lock(paths, || {
        let sessions = list_sessions(paths)?;
        let mut terminal: Vec<SessionListEntry> = sessions
            .iter()
            .filter(|entry| {
                matches!(
                    entry.state,
                    SessionState::Released | SessionState::Failed | SessionState::Abandoned
                )
            })
            .cloned()
            .collect();
        terminal.sort_by(|left, right| right.created_at.cmp(&left.created_at));
        let terminal_sessions = terminal.len();
        let mut report = SessionPruneReport {
            sessions_scanned: sessions.len(),
            terminal_sessions,
            pruned: Vec::new(),
            kept: sessions.len(),
            dry_run,
        };
        for (index, entry) in terminal.iter().enumerate() {
            if index < keep_last {
                continue;
            }
            if entry.operation_active || entry.emulator_process_alive {
                continue;
            }
            let age = age_secs(&entry.created_at);
            if age < older_than.as_secs() as i64 {
                continue;
            }
            let reason = format!("terminal session older than {}s", older_than.as_secs());
            report.pruned.push(SessionPruneEntry {
                id: entry.id.clone(),
                state: entry.state,
                serial: entry.serial.clone(),
                created_at: entry.created_at.clone(),
                reason,
            });
            if !dry_run {
                release_device_lock_unlocked(paths, &entry.id, entry.serial.as_deref())?;
                let dir = paths.sessions_dir().join(&entry.id);
                if dir.is_dir() {
                    fs::remove_dir_all(&dir).map_err(|error| {
                        ForgeError::new(
                            ErrorCode::Internal,
                            format!("could not remove session {}: {error}", dir.display()),
                        )
                    })?;
                }
            }
        }
        report.kept = sessions.len().saturating_sub(report.pruned.len());
        Ok(report)
    })
}

pub fn resolve_session_id(
    paths: &ForgePaths,
    cli_value: Option<&str>,
    env_value: Option<&str>,
) -> Result<Option<String>> {
    if let Some(value) = cli_value {
        let value = value.trim();
        if value.is_empty() {
            return Err(ForgeError::invalid_argument("--session cannot be empty"));
        }
        return Ok(Some(value.to_string()));
    }
    if let Some(value) = env_value {
        let value = value.trim();
        if !value.is_empty() {
            return Ok(Some(value.to_string()));
        }
    }
    let pointer = paths.session_pointer_path();
    if pointer.is_file() {
        let text = fs::read_to_string(&pointer).map_err(|error| {
            ForgeError::new(
                ErrorCode::SessionExpired,
                format!("could not read {}: {error}", pointer.display()),
            )
        })?;
        let value = text.trim();
        if !value.is_empty() {
            return Ok(Some(value.to_string()));
        }
    }
    Ok(None)
}

pub fn set_current_session(paths: &ForgePaths, session_id: &str) -> Result<()> {
    let path = paths.session_pointer_path();
    ensure_dir(path.parent().unwrap_or(&paths.project_root))?;
    let mut bytes = session_id.trim().as_bytes().to_vec();
    bytes.push(b'\n');
    write_atomic(&path, &bytes)
}

pub fn current_session(paths: &ForgePaths) -> Result<Option<String>> {
    let pointer = paths.session_pointer_path();
    if !pointer.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&pointer).map_err(|error| {
        ForgeError::new(
            ErrorCode::SessionExpired,
            format!("could not read {}: {error}", pointer.display()),
        )
    })?;
    let value = text.trim().to_string();
    Ok(if value.is_empty() { None } else { Some(value) })
}

pub fn owner_of_serial(paths: &ForgePaths, serial: &str) -> Result<Option<Session>> {
    let lock_paths = match device_lock_paths(paths, serial) {
        Ok(paths) => paths,
        Err(_) => return Ok(None),
    };
    for lock_path in &lock_paths {
        if !lock_path.is_file() {
            continue;
        }
        let lock: DeviceLock = read_json(lock_path).map_err(|error| {
            // A safe-character primary name can collide with a legacy `_` name
            // for another serial. Never delete an unreadable lock; fail closed
            // so an operator can confirm ownership before removing it.
            ForgeError::new(
                ErrorCode::DeviceBusy,
                format!(
                    "device lock {} for {serial} is unreadable: {error}",
                    lock_path.display()
                ),
            )
            .with_cause(error)
            .with_suggestion(format!(
                "Inspect {} and remove it manually only if no session owns the device.",
                lock_path.display()
            ))
            .with_suggestion("Run `androidforge session list` to inspect ownership.")
            .device(serial.to_string())
        })?;
        if lock.serial != serial {
            continue;
        }
        match Session::load(paths, &lock.session_id) {
            Ok(session) => return Ok(Some(session)),
            Err(_) => {
                let _ = fs::remove_file(lock_path);
            }
        }
    }
    Ok(None)
}

pub fn check_serial_ownership(
    paths: &ForgePaths,
    serial: &str,
    session_id: Option<&str>,
) -> Result<()> {
    if let Some(owner) = owner_of_serial(paths, serial)? {
        if matches!(
            owner.state,
            SessionState::Released | SessionState::Failed | SessionState::Abandoned
        ) {
            return Ok(());
        }
        if Some(owner.id.as_str()) != session_id {
            return Err(ForgeError::new(
                ErrorCode::DeviceBusy,
                format!(
                    "device {serial} is owned by session {} ({})",
                    owner.id, owner.owner
                ),
            )
            .with_suggestion(format!(
                "Use `--session {}` if you are the owner.",
                owner.id
            ))
            .with_suggestion("Run `androidforge session list` to inspect ownership.")
            .device(serial.to_string())
            .session(owner.id));
        }
    }
    Ok(())
}

pub fn release_device_lock(
    paths: &ForgePaths,
    session_id: &str,
    serial: Option<&str>,
) -> Result<()> {
    with_global_lock(paths, || {
        release_device_lock_unlocked(paths, session_id, serial)
    })
}

fn release_device_lock_unlocked(
    paths: &ForgePaths,
    session_id: &str,
    serial: Option<&str>,
) -> Result<()> {
    let Some(serial) = serial else {
        return Ok(());
    };
    for lock_path in device_lock_paths(paths, serial)? {
        if !lock_path.is_file() {
            continue;
        }
        if let Ok(lock) = read_json::<DeviceLock>(&lock_path)
            && lock.session_id == session_id
            && lock.serial == serial
        {
            fs::remove_file(&lock_path).map_err(|error| {
                ForgeError::new(
                    ErrorCode::DeviceBusy,
                    format!(
                        "could not release device lock {}: {error}",
                        lock_path.display()
                    ),
                )
            })?;
        }
    }
    Ok(())
}

/// Return the id of a session other than `session_id` that currently holds a
/// readable lock for `serial`, if any. Unreadable locks fail closed so cleanup
/// never destroys an unknown owner's lock. A colliding legacy filename whose
/// `serial` field names a different device is ignored, matching
/// `release_device_lock_unlocked` and `owner_of_serial`.
fn foreign_lock_owner(
    paths: &ForgePaths,
    session_id: &str,
    serial: &str,
) -> Result<Option<String>> {
    for lock_path in device_lock_paths(paths, serial)? {
        if !lock_path.is_file() {
            continue;
        }
        let lock = read_json::<DeviceLock>(&lock_path).map_err(|error| {
            ForgeError::new(
                ErrorCode::DeviceBusy,
                format!(
                    "device lock {} for {serial} is unreadable: {error}",
                    lock_path.display()
                ),
            )
            .with_cause(error)
            .with_suggestion(format!(
                "Inspect {} and remove it manually only if no session owns the device.",
                lock_path.display()
            ))
            .with_suggestion("Run `androidforge session list` to inspect ownership.")
            .device(serial.to_string())
        })?;
        if lock.serial != serial {
            continue;
        }
        if lock.session_id != session_id {
            return Ok(Some(lock.session_id));
        }
    }
    Ok(None)
}

fn session_dir(paths: &ForgePaths, session_id: &str) -> Result<PathBuf> {
    if session_id.is_empty()
        || !session_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
    {
        return Err(ForgeError::invalid_argument(format!(
            "invalid session id '{session_id}'"
        )));
    }
    Ok(paths.sessions_dir().join(session_id))
}

fn device_lock_path(paths: &ForgePaths, serial: &str) -> Result<PathBuf> {
    validate_lock_serial(serial)?;
    Ok(paths
        .locks_dir()
        .join("devices")
        .join(format!("{}.json", sanitize_serial(serial))))
}

fn validate_lock_serial(serial: &str) -> Result<()> {
    if serial.trim().is_empty() {
        return Err(ForgeError::invalid_argument(
            "device serial cannot be empty",
        ));
    }
    Ok(())
}

/// Every filename that may hold a lock for `serial`, current encoding first.
///
/// Releases through 0.13 replaced unsafe serial characters with `_`; newer
/// releases use `%XX` encoding. A live lock written by the old code must stay
/// visible after an upgrade, otherwise a second session could steal the
/// device. Both names are checked, and the lock's `serial` field is verified so
/// colliding legacy names are never mistaken for another device.
fn device_lock_paths(paths: &ForgePaths, serial: &str) -> Result<Vec<PathBuf>> {
    validate_lock_serial(serial)?;
    let primary = device_lock_path(paths, serial)?;
    let mut legacy_name = String::with_capacity(serial.len());
    for character in serial.chars() {
        if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.') {
            legacy_name.push(character);
        } else {
            legacy_name.push('_');
        }
    }
    let legacy = paths
        .locks_dir()
        .join("devices")
        .join(format!("{legacy_name}.json"));
    if legacy == primary {
        Ok(vec![primary])
    } else {
        Ok(vec![primary, legacy])
    }
}

/// Process-wide state lock. It serializes session metadata, observation-store
/// writes and other multi-file state transitions across independent CLI
/// processes. The lock is released when this guard is dropped.
#[derive(Debug)]
pub struct StateLock {
    file: std::fs::File,
}

impl StateLock {
    pub fn acquire(paths: &ForgePaths) -> Result<Self> {
        Self::acquire_with_timeout(paths, Duration::from_secs(10))
    }

    pub fn acquire_with_timeout(paths: &ForgePaths, timeout: Duration) -> Result<Self> {
        let locks = paths.locks_dir();
        ensure_dir(&locks)?;
        let path = locks.join(".global.lock");
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|error| {
                ForgeError::new(
                    ErrorCode::Internal,
                    format!("could not open lock {}: {error}", path.display()),
                )
            })?;
        let started = std::time::Instant::now();
        loop {
            match file.try_lock_exclusive() {
                Ok(()) => break,
                Err(_) if started.elapsed() < timeout => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(error) => {
                    return Err(ForgeError::new(
                        ErrorCode::DeviceBusy,
                        format!("could not acquire AndroidForge state lock: {error}"),
                    )
                    .with_suggestion("Retry after other AndroidForge commands finish."));
                }
            }
        }
        Ok(Self { file })
    }
}

impl Drop for StateLock {
    fn drop(&mut self) {
        let _ = fs2::FileExt::unlock(&self.file);
    }
}

fn with_global_lock<T>(paths: &ForgePaths, action: impl FnOnce() -> Result<T>) -> Result<T> {
    let _lock = StateLock::acquire(paths)?;
    action()
}

// ---------------------------------------------------------------------------
// Session supervision (Milestone 2)
//
// `session status --watch` support: a pure evaluation layer over a `Session`
// plus caller-supplied observations (the core crate has no ADB dependency, so
// device reachability and log tails arrive via `SupervisionObservation`).
// Recovery decisions are bounded by a restart budget and always refuse to
// act on a session owned by someone else: supervision observes, it never
// steals.
// ---------------------------------------------------------------------------

pub const DEFAULT_MAX_RESTARTS: u32 = 3;

/// What one watch tick observed about the outside world. `None` means "not
/// observed this tick", which is never treated as proof of death.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupervisionObservation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_reachable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emulator_process_alive: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emulator_log_tail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emulator_stderr_tail: Option<String>,
}

/// Structured snapshot produced by one supervision tick.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupervisionSnapshot {
    pub session_id: String,
    pub owner: String,
    pub kind: SessionKind,
    pub state: SessionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    pub alive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_reachable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emulator_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emulator_process_alive: Option<bool>,
    pub heartbeat_age_seconds: i64,
    pub stale: bool,
    pub lease_expired: bool,
    pub operation_active: bool,
    pub restart_count: u32,
    /// Log tails are included only when the session is not alive, so a
    /// healthy tick never drags emulator logs into the stream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emulator_log_tail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emulator_stderr_tail: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    pub checked_at: String,
}

impl Session {
    /// Evaluate one watch tick. Emulator pid liveness falls back to a local
    /// process check when the observation does not carry it.
    pub fn supervision_snapshot(
        &self,
        observation: &SupervisionObservation,
    ) -> SupervisionSnapshot {
        let emulator_process_alive = observation
            .emulator_process_alive
            .or_else(|| self.emulator_pid.map(androidforge_process::process_exists));
        let terminal = matches!(
            self.state,
            SessionState::Released | SessionState::Failed | SessionState::Abandoned
        );
        let alive = if terminal {
            false
        } else {
            match self.kind {
                SessionKind::Emulator => {
                    if self.emulator_pid.is_some() {
                        emulator_process_alive.unwrap_or(false)
                    } else {
                        observation.device_reachable.unwrap_or(false)
                    }
                }
                SessionKind::Attached => observation.device_reachable != Some(false),
            }
        };
        let mut notes = Vec::new();
        if terminal {
            notes.push(format!("session is in terminal state {:?}", self.state));
        }
        if self.kind == SessionKind::Emulator && emulator_process_alive == Some(false) {
            notes.push("emulator process is not running".to_string());
        }
        if observation.device_reachable == Some(false) {
            notes.push("device is not reachable over ADB".to_string());
        }
        if self.is_stale() {
            notes.push("session heartbeat is stale".to_string());
        }
        if self.lease_expired() {
            notes.push("session lease expired (advisory only)".to_string());
        }
        SupervisionSnapshot {
            session_id: self.id.clone(),
            owner: self.owner.clone(),
            kind: self.kind,
            state: self.state,
            serial: self.serial.clone(),
            alive,
            device_reachable: observation.device_reachable,
            emulator_pid: self.emulator_pid,
            emulator_process_alive,
            heartbeat_age_seconds: self.age_seconds(),
            stale: self.is_stale(),
            lease_expired: self.lease_expired(),
            operation_active: self.operation_active(),
            restart_count: self.restart_count,
            emulator_log_tail: if alive {
                None
            } else {
                observation.emulator_log_tail.clone()
            },
            emulator_stderr_tail: if alive {
                None
            } else {
                observation.emulator_stderr_tail.clone()
            },
            notes,
            checked_at: now_rfc3339(),
        }
    }

    /// Record one supervision restart attempt. Ownership is enforced exactly
    /// like session release: a mismatched caller needs `force`, and a live
    /// device lock belonging to another session is never touched here.
    pub fn record_restart(
        &mut self,
        paths: &ForgePaths,
        caller_owner: Option<&str>,
        force: bool,
    ) -> Result<u32> {
        let id = self.id.clone();
        with_global_lock(paths, || {
            let mut disk = Session::load(paths, &id)?;
            if !force && caller_owner != Some(disk.owner.as_str()) {
                return Err(ForgeError::new(
                    ErrorCode::SessionOwnershipMismatch,
                    format!(
                        "session {} is owned by '{}', not '{}'",
                        disk.id,
                        disk.owner,
                        caller_owner.unwrap_or("<none>")
                    ),
                )
                .with_suggestion("Supervision never steals another owner's session.")
                .session(disk.id.clone()));
            }
            if matches!(
                disk.state,
                SessionState::Released | SessionState::Failed | SessionState::Abandoned
            ) {
                return Err(ForgeError::new(
                    ErrorCode::SessionExpired,
                    format!(
                        "session {} is {:?} and cannot be restarted",
                        disk.id, disk.state
                    ),
                )
                .session(disk.id.clone()));
            }
            disk.restart_count = disk.restart_count.saturating_add(1);
            disk.last_restart_at = Some(now_rfc3339());
            let count = disk.restart_count;
            disk.touch(paths)?;
            *self = disk;
            Ok(count)
        })
    }

    /// Undo a restart charge when the supervised restart attempt failed before
    /// producing a running emulator, so failed attempts do not burn budget.
    pub fn refund_restart(&mut self, paths: &ForgePaths) -> Result<()> {
        let id = self.id.clone();
        let expected = self.restart_count;
        with_global_lock(paths, || {
            let mut disk = Session::load(paths, &id)?;
            // Only refund the exact charge this attempt recorded; a count
            // changed by a concurrent watcher must never be undercharged.
            if disk.restart_count != expected {
                *self = disk;
                return Ok(());
            }
            disk.restart_count = disk.restart_count.saturating_sub(1);
            disk.touch(paths)?;
            *self = disk;
            Ok(())
        })
    }
}

/// Bounded recovery policy for `session status --watch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryPolicy {
    pub auto_restart: bool,
    pub max_restarts: u32,
}

impl RecoveryPolicy {
    /// Policy that restarts a dead emulator session at most `max_restarts`
    /// times (counted persistently on the session record).
    pub fn restart_if_dead(max_restarts: u32) -> Self {
        Self {
            auto_restart: true,
            max_restarts,
        }
    }
}

impl Default for RecoveryPolicy {
    fn default() -> Self {
        Self {
            auto_restart: false,
            max_restarts: DEFAULT_MAX_RESTARTS,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryAction {
    None,
    Restart,
    Refuse,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryDecision {
    pub action: RecoveryAction,
    pub reason: String,
    pub restart_count: u32,
    pub max_restarts: u32,
}

/// Decide what (if anything) supervision should do about a snapshot.
/// Refusals are explicit so a watcher can stop instead of looping forever.
pub fn decide_recovery(
    snapshot: &SupervisionSnapshot,
    policy: &RecoveryPolicy,
    caller_owner: Option<&str>,
    force: bool,
) -> RecoveryDecision {
    let decision = |action: RecoveryAction, reason: String| RecoveryDecision {
        action,
        reason,
        restart_count: snapshot.restart_count,
        max_restarts: policy.max_restarts,
    };
    if snapshot.alive {
        return decision(RecoveryAction::None, "session is alive".to_string());
    }
    if matches!(
        snapshot.state,
        SessionState::Released | SessionState::Failed | SessionState::Abandoned
    ) {
        return decision(
            RecoveryAction::Refuse,
            format!("session is in terminal state {:?}", snapshot.state),
        );
    }
    if snapshot.kind != SessionKind::Emulator {
        return decision(
            RecoveryAction::Refuse,
            "only AndroidForge-launched emulator sessions can be restarted; \
             an attached device is owned by its external launcher"
                .to_string(),
        );
    }
    if !force && caller_owner.is_some_and(|caller| caller != snapshot.owner) {
        return decision(
            RecoveryAction::Refuse,
            format!(
                "session is owned by '{}'; supervision never steals another owner's session",
                snapshot.owner
            ),
        );
    }
    if !policy.auto_restart {
        return decision(
            RecoveryAction::None,
            "session is dead and auto-restart is disabled; restart manually with \
             `androidforge session restart`"
                .to_string(),
        );
    }
    if snapshot.restart_count >= policy.max_restarts {
        return decision(
            RecoveryAction::Refuse,
            format!(
                "restart budget exhausted ({}/{})",
                snapshot.restart_count, policy.max_restarts
            ),
        );
    }
    decision(
        RecoveryAction::Restart,
        "emulator session is dead and restarts remain within the policy budget".to_string(),
    )
}

/// One full watch tick: snapshot + bounded recovery decision.
pub fn evaluate_watch_tick(
    session: &Session,
    observation: &SupervisionObservation,
    policy: &RecoveryPolicy,
    caller_owner: Option<&str>,
    force: bool,
) -> (SupervisionSnapshot, RecoveryDecision) {
    let snapshot = session.supervision_snapshot(observation);
    let decision = decide_recovery(&snapshot, policy, caller_owner, force);
    (snapshot, decision)
}

fn age_secs(timestamp: &str) -> i64 {
    let Ok(parsed) = DateTime::parse_from_rfc3339(timestamp) else {
        return i64::MAX;
    };
    Utc::now()
        .signed_duration_since(parsed.with_timezone(&Utc))
        .num_seconds()
        .max(0)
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

    /// Simulate a device lock written by 0.13, which encoded `:` as `_`.
    fn write_legacy_lock(paths: &ForgePaths, session: &Session, serial: &str) -> PathBuf {
        let path = paths
            .locks_dir()
            .join("devices")
            .join(format!("{}.json", serial.replace(':', "_")));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        write_json_atomic(
            &path,
            &DeviceLock {
                schema_version: 1,
                session_id: session.id.clone(),
                serial: serial.to_string(),
                owner: session.owner.clone(),
                acquired_at: now_rfc3339(),
            },
        )
        .unwrap();
        path
    }

    /// Write a device lock whose contents cannot be parsed as a `DeviceLock`.
    fn write_unreadable_lock(paths: &ForgePaths, filename: &str) -> PathBuf {
        let path = paths.locks_dir().join("devices").join(filename);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"{ not valid json").unwrap();
        path
    }

    #[test]
    fn state_lock_excludes_a_second_holder_and_ignores_stale_contents() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        std::fs::create_dir_all(paths.locks_dir()).unwrap();
        std::fs::write(paths.locks_dir().join(".global.lock"), b"stale contents").unwrap();

        let lock = StateLock::acquire(&paths).unwrap();
        let contender = paths.clone();
        let handle = std::thread::spawn(move || {
            StateLock::acquire_with_timeout(&contender, Duration::from_millis(200))
        });
        let error = handle.join().unwrap().unwrap_err();
        assert_eq!(error.code(), ErrorCode::DeviceBusy);
        drop(lock);

        let _reacquired = StateLock::acquire_with_timeout(&paths, Duration::from_secs(1)).unwrap();
    }

    #[test]
    fn session_lifecycle_and_device_lock() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let mut session = Session::new(
            "TestAgent",
            SessionKind::Attached,
            Some("emulator-5554".to_string()),
            None,
            None,
            true,
        );
        session.create(&paths).unwrap();
        session.acquire_device(&paths, "emulator-5554").unwrap();
        session.mark_ready(&paths).unwrap();
        assert_eq!(
            owner_of_serial(&paths, "emulator-5554")
                .unwrap()
                .unwrap()
                .id,
            session.id
        );
        assert!(check_serial_ownership(&paths, "emulator-5554", Some("ses-other")).is_err());
        session.release(&paths).unwrap();
        assert!(owner_of_serial(&paths, "emulator-5554").unwrap().is_none());
    }

    #[test]
    fn different_session_cannot_steal_device() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let mut first = Session::new(
            "First",
            SessionKind::Attached,
            Some("emulator-5554".to_string()),
            None,
            None,
            true,
        );
        first.create(&paths).unwrap();
        first.acquire_device(&paths, "emulator-5554").unwrap();
        first.mark_ready(&paths).unwrap();

        let mut second = Session::new(
            "Second",
            SessionKind::Attached,
            Some("emulator-5554".to_string()),
            None,
            None,
            true,
        );
        second.create(&paths).unwrap();
        let error = second.acquire_device(&paths, "emulator-5554").unwrap_err();
        assert_eq!(error.code(), ErrorCode::DeviceBusy);
        assert!(
            error
                .body()
                .suggestions
                .iter()
                .any(|s| s.contains(&first.id))
        );
    }

    #[test]
    fn legacy_lock_is_owned_and_blocks_a_second_session() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let serial = "192.168.1.2:5555";
        let mut first = Session::new(
            "LegacyOwner",
            SessionKind::Attached,
            Some(serial.to_string()),
            None,
            None,
            true,
        );
        first.create(&paths).unwrap();
        first.mark_ready(&paths).unwrap();
        let legacy = write_legacy_lock(&paths, &first, serial);
        assert!(legacy.is_file());

        assert_eq!(
            owner_of_serial(&paths, serial).unwrap().unwrap().id,
            first.id
        );
        assert!(check_serial_ownership(&paths, serial, Some("ses-other")).is_err());
        assert!(check_serial_ownership(&paths, serial, Some(&first.id)).is_ok());

        let mut second = Session::new(
            "Upgraded",
            SessionKind::Attached,
            Some(serial.to_string()),
            None,
            None,
            true,
        );
        second.create(&paths).unwrap();
        let error = second.acquire_device(&paths, serial).unwrap_err();
        assert_eq!(error.code(), ErrorCode::DeviceBusy);
        assert!(legacy.is_file(), "a live legacy lock must not be stolen");
        assert!(
            !paths
                .locks_dir()
                .join("devices")
                .join("192.168.1.2%3A5555.json")
                .is_file(),
            "a failed acquire must not write a new-style lock"
        );
    }

    #[test]
    fn owner_of_serial_fails_closed_on_unreadable_primary_lock() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let serial = "192.168.1.2:5555";
        let lock = write_unreadable_lock(&paths, "192.168.1.2%3A5555.json");

        let error = owner_of_serial(&paths, serial).unwrap_err();
        assert_eq!(error.code(), ErrorCode::DeviceBusy);
        assert_eq!(error.body().device_serial.as_deref(), Some(serial));
        assert!(error.message().contains("192.168.1.2%3A5555.json"));
        assert!(
            error
                .body()
                .suggestions
                .iter()
                .any(|suggestion| suggestion.contains("remove it manually only if no session"))
        );
        assert!(lock.is_file(), "unreadable lock must never be deleted");
    }

    #[test]
    fn acquire_device_fails_closed_on_unreadable_primary_lock() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let serial = "192.168.1.2:5555";
        let lock = write_unreadable_lock(&paths, "192.168.1.2%3A5555.json");

        let mut session = Session::new(
            "Agent",
            SessionKind::Attached,
            Some(serial.to_string()),
            None,
            None,
            true,
        );
        session.create(&paths).unwrap();
        let error = session.acquire_device(&paths, serial).unwrap_err();
        assert_eq!(error.code(), ErrorCode::DeviceBusy);
        assert_eq!(ErrorCode::DeviceBusy.as_str(), "E_DEVICE_BUSY");
        assert_eq!(error.exit_code(), 4);
        assert_eq!(error.body().device_serial.as_deref(), Some(serial));
        assert!(error.message().contains("192.168.1.2%3A5555.json"));
        assert!(
            error
                .body()
                .suggestions
                .iter()
                .any(|suggestion| suggestion.contains("remove it manually only if no session"))
        );
        assert!(lock.is_file(), "unreadable lock must never be deleted");
    }

    #[test]
    fn acquire_device_fails_closed_on_unreadable_legacy_lock() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let serial = "192.168.1.2:5555";
        // Only the legacy `_` name exists; there is no primary file beside it.
        let legacy = write_unreadable_lock(&paths, "192.168.1.2_5555.json");

        let mut session = Session::new(
            "Agent",
            SessionKind::Attached,
            Some(serial.to_string()),
            None,
            None,
            true,
        );
        session.create(&paths).unwrap();
        let error = session.acquire_device(&paths, serial).unwrap_err();
        assert_eq!(error.code(), ErrorCode::DeviceBusy);
        assert!(error.message().contains("192.168.1.2_5555.json"));
        assert!(
            legacy.is_file(),
            "an unreadable legacy lock must never be deleted"
        );
        assert!(
            !paths
                .locks_dir()
                .join("devices")
                .join("192.168.1.2%3A5555.json")
                .is_file(),
            "a failed acquire must not write a primary lock"
        );
    }

    #[test]
    fn readable_live_legacy_lock_blocks_colliding_serial_without_deletion() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let legacy_serial = "a:b";
        let colliding_serial = "a_b";

        let mut owner = Session::new(
            "LegacyOwner",
            SessionKind::Attached,
            Some(legacy_serial.to_string()),
            None,
            None,
            true,
        );
        owner.create(&paths).unwrap();
        owner.mark_ready(&paths).unwrap();
        let legacy = write_legacy_lock(&paths, &owner, legacy_serial);
        assert_eq!(legacy.file_name().unwrap(), "a_b.json");

        // The colliding serial's primary path is the legacy lock's filename.
        // A readable lock for another serial is ignored, never removed.
        assert!(owner_of_serial(&paths, colliding_serial).unwrap().is_none());
        assert_eq!(
            owner_of_serial(&paths, legacy_serial).unwrap().unwrap().id,
            owner.id
        );

        let mut contender = Session::new(
            "Colliding",
            SessionKind::Attached,
            Some(colliding_serial.to_string()),
            None,
            None,
            true,
        );
        contender.create(&paths).unwrap();
        let error = contender
            .acquire_device(&paths, colliding_serial)
            .unwrap_err();
        assert_eq!(error.code(), ErrorCode::DeviceBusy);
        assert!(legacy.is_file(), "a readable live legacy lock must survive");
        assert_eq!(
            owner_of_serial(&paths, legacy_serial).unwrap().unwrap().id,
            owner.id,
            "the real owner must remain discoverable after the failed acquire"
        );
    }

    #[test]
    fn new_serial_encoding_lock_is_detected_and_released() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let serial = "192.168.1.2:5555";
        let mut session = Session::new(
            "EncodedOwner",
            SessionKind::Attached,
            Some(serial.to_string()),
            None,
            None,
            true,
        );
        session.create(&paths).unwrap();
        session.acquire_device(&paths, serial).unwrap();
        session.mark_ready(&paths).unwrap();
        let current = paths
            .locks_dir()
            .join("devices")
            .join("192.168.1.2%3A5555.json");
        assert!(current.is_file());
        assert_eq!(
            owner_of_serial(&paths, serial).unwrap().unwrap().id,
            session.id
        );
        assert!(check_serial_ownership(&paths, serial, Some("ses-other")).is_err());

        session.release(&paths).unwrap();
        assert!(!current.is_file());
        assert!(owner_of_serial(&paths, serial).unwrap().is_none());
    }

    #[test]
    fn release_and_gc_remove_legacy_locks() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let serial = "192.168.1.2:5555";

        let mut released = Session::new(
            "ReleaseLegacy",
            SessionKind::Attached,
            Some(serial.to_string()),
            None,
            None,
            true,
        );
        released.create(&paths).unwrap();
        released.mark_ready(&paths).unwrap();
        let legacy = write_legacy_lock(&paths, &released, serial);
        released.release(&paths).unwrap();
        assert!(!legacy.is_file());

        let mut stale = Session::new(
            "GcLegacy",
            SessionKind::Attached,
            Some(serial.to_string()),
            None,
            None,
            true,
        );
        stale.create(&paths).unwrap();
        stale.mark_ready(&paths).unwrap();
        let legacy = write_legacy_lock(&paths, &stale, serial);
        let mut disk = Session::load(&paths, &stale.id).unwrap();
        disk.heartbeat_at = (Utc::now() - chrono::Duration::hours(4)).to_rfc3339();
        disk.save(&paths).unwrap();

        let report = gc_sessions(&paths, true, false, false).unwrap();
        assert!(report.reclaimed_sessions.contains(&stale.id));
        assert!(!legacy.is_file(), "GC must release the legacy lock too");
    }

    #[test]
    fn dead_operation_is_recovered() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let mut session = Session::new(
            "TestAgent",
            SessionKind::Attached,
            Some("emulator-5554".to_string()),
            None,
            None,
            true,
        );
        session.create(&paths).unwrap();
        session.mark_ready(&paths).unwrap();
        let mut disk = Session::load(&paths, &session.id).unwrap();
        disk.operation = Some(OperationLock {
            pid: 999_999,
            operation: "app.install".to_string(),
            started_at: now_rfc3339(),
        });
        disk.save(&paths).unwrap();
        session.begin_operation(&paths, "ui.tap").unwrap();
        assert_eq!(
            Session::load(&paths, &session.id)
                .unwrap()
                .operation
                .unwrap()
                .operation,
            "ui.tap"
        );
    }

    #[test]
    fn ownership_check_handles_released_sessions() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let mut session = Session::new(
            "TestAgent",
            SessionKind::Attached,
            Some("serial".to_string()),
            None,
            None,
            true,
        );
        session.create(&paths).unwrap();
        session.acquire_device(&paths, "serial").unwrap();
        session.release(&paths).unwrap();
        assert!(check_serial_ownership(&paths, "serial", None).is_ok());
    }

    #[test]
    fn lease_is_advisory_and_persisted() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let mut session = Session::new(
            "TestAgent",
            SessionKind::Emulator,
            Some("emulator-5556".to_string()),
            Some("test_avd".to_string()),
            Some(5556),
            true,
        );
        session.create(&paths).unwrap();
        session.mark_ready(&paths).unwrap();
        session
            .set_lease(&paths, Some(Duration::from_secs(60)))
            .unwrap();
        assert!(!session.lease_expired());
        assert!(session.lease_remaining_seconds().unwrap() > 0);
        let loaded = Session::load(&paths, &session.id).unwrap();
        assert_eq!(loaded.lease_ttl_seconds, Some(60));
        assert!(loaded.lease_expires_at.is_some());

        let mut expired = loaded;
        expired.lease_expires_at = Some(
            (Utc::now() - chrono::Duration::seconds(5))
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        );
        assert!(expired.lease_expired());
        expired
            .set_lease(&paths, Some(Duration::from_secs(30)))
            .unwrap();
        assert!(!expired.lease_expired());
        expired.set_lease(&paths, None).unwrap();
        assert!(expired.lease_expires_at.is_none());
        assert!(!expired.lease_expired());
        // Expiry is metadata only: the emulator PID is never touched by lease logic.
        assert_eq!(expired.state, SessionState::Ready);
    }

    #[test]
    fn project_binding_persists_without_changing_owner() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let mut session = Session::new("AgentA", SessionKind::Attached, None, None, None, true);
        session.create(&paths).unwrap();
        session.bind_project(&paths, "C:\\work\\app").unwrap();
        let loaded = Session::load(&paths, &session.id).unwrap();
        assert_eq!(loaded.project_root.as_deref(), Some("C:\\work\\app"));
        assert_eq!(loaded.owner, "AgentA");
    }

    #[test]
    fn release_terminal_removes_owned_lock_and_tombstones_failed_session() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let serial = "emulator-5554";
        let mut session = Session::new(
            "FailedOwner",
            SessionKind::Attached,
            Some(serial.to_string()),
            None,
            None,
            true,
        );
        session.create(&paths).unwrap();
        session.acquire_device(&paths, serial).unwrap();
        session.mark_ready(&paths).unwrap();
        session.add_note(&paths, "observed failure").unwrap();
        let lock = paths
            .locks_dir()
            .join("devices")
            .join(format!("{serial}.json"));
        assert!(lock.is_file());

        // Simulate a process that failed but died before lock cleanup.
        let mut disk = Session::load(&paths, &session.id).unwrap();
        disk.state = SessionState::Failed;
        disk.last_error = Some("boom".to_string());
        disk.operation = Some(OperationLock {
            pid: 999_999,
            operation: "app.install".to_string(),
            started_at: now_rfc3339(),
        });
        disk.save(&paths).unwrap();

        session
            .release_terminal(&paths, Some("FailedOwner"), false)
            .unwrap();

        assert!(!lock.is_file(), "the session's own lock must be removed");
        assert!(owner_of_serial(&paths, serial).unwrap().is_none());
        let disk = Session::load(&paths, &session.id).unwrap();
        assert_eq!(disk.state, SessionState::Released);
        assert_eq!(disk.owner, "FailedOwner");
        assert_eq!(disk.last_error.as_deref(), Some("boom"));
        assert!(disk.notes.iter().any(|note| note == "observed failure"));
        assert!(disk.operation.is_none());
        assert!(
            session_dir(&paths, &session.id)
                .unwrap()
                .join("session.json")
                .is_file(),
            "cleanup must not delete session history"
        );
    }

    #[test]
    fn release_terminal_refuses_another_sessions_live_lock() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let serial = "emulator-5554";

        let mut failed = Session::new(
            "Doomed",
            SessionKind::Attached,
            Some(serial.to_string()),
            None,
            None,
            true,
        );
        failed.create(&paths).unwrap();
        failed.acquire_device(&paths, serial).unwrap();
        failed.mark_ready(&paths).unwrap();
        let mut disk = Session::load(&paths, &failed.id).unwrap();
        disk.state = SessionState::Failed;
        disk.save(&paths).unwrap();
        failed = disk;

        // A live session legitimately takes over the failed session's device.
        let mut live = Session::new(
            "LiveOwner",
            SessionKind::Attached,
            Some(serial.to_string()),
            None,
            None,
            true,
        );
        live.create(&paths).unwrap();
        live.acquire_device(&paths, serial).unwrap();
        live.mark_ready(&paths).unwrap();
        let lock = paths
            .locks_dir()
            .join("devices")
            .join(format!("{serial}.json"));
        assert!(lock.is_file());
        assert_eq!(
            owner_of_serial(&paths, serial).unwrap().unwrap().id,
            live.id
        );

        let error = failed
            .release_terminal(&paths, Some("Doomed"), false)
            .unwrap_err();
        assert_eq!(error.code(), ErrorCode::DeviceBusy);
        // Force must never steal a live lock owned by another session.
        let error = failed
            .release_terminal(&paths, Some("Doomed"), true)
            .unwrap_err();
        assert_eq!(error.code(), ErrorCode::DeviceBusy);

        assert!(lock.is_file(), "the other session's live lock must survive");
        assert_eq!(
            Session::load(&paths, &failed.id).unwrap().state,
            SessionState::Failed,
            "a refused cleanup must not tombstone the session"
        );
        assert_eq!(
            owner_of_serial(&paths, serial).unwrap().unwrap().id,
            live.id
        );
    }

    #[test]
    fn release_terminal_is_idempotent_and_clears_stale_legacy_lock() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let serial = "192.168.1.2:5555";
        let mut session = Session::new(
            "ReleasedOwner",
            SessionKind::Attached,
            Some(serial.to_string()),
            None,
            None,
            true,
        );
        session.create(&paths).unwrap();
        session.acquire_device(&paths, serial).unwrap();
        session.mark_ready(&paths).unwrap();
        session.release(&paths).unwrap();
        assert_eq!(session.state, SessionState::Released);

        // A partial cleanup can leave a legacy `_` lock behind; it is ours.
        let legacy = write_legacy_lock(&paths, &session, serial);
        assert!(legacy.is_file());

        session
            .release_terminal(&paths, Some("ReleasedOwner"), false)
            .unwrap();
        assert!(!legacy.is_file(), "a stale legacy lock must be removed");
        assert_eq!(
            Session::load(&paths, &session.id).unwrap().state,
            SessionState::Released
        );

        session
            .release_terminal(&paths, Some("ReleasedOwner"), false)
            .unwrap();
        assert_eq!(
            Session::load(&paths, &session.id).unwrap().state,
            SessionState::Released
        );
        assert!(owner_of_serial(&paths, serial).unwrap().is_none());
        assert!(
            !paths
                .locks_dir()
                .join("devices")
                .join("192.168.1.2%3A5555.json")
                .is_file(),
            "idempotent cleanup must not write a new lock"
        );
    }

    #[test]
    fn release_terminal_refuses_live_session_without_changes() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let serial = "emulator-5554";
        let mut session = Session::new(
            "LiveOwner",
            SessionKind::Attached,
            Some(serial.to_string()),
            None,
            None,
            true,
        );
        session.create(&paths).unwrap();
        session.acquire_device(&paths, serial).unwrap();
        session.mark_ready(&paths).unwrap();
        let lock = paths
            .locks_dir()
            .join("devices")
            .join(format!("{serial}.json"));

        let error = session
            .release_terminal(&paths, Some("LiveOwner"), false)
            .unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
        assert!(lock.is_file(), "a live session's lock must not be removed");
        assert_eq!(
            Session::load(&paths, &session.id).unwrap().state,
            SessionState::Ready
        );
        assert_eq!(
            owner_of_serial(&paths, serial).unwrap().unwrap().id,
            session.id
        );
    }

    #[test]
    fn release_terminal_verifies_owner_and_honors_force() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let serial = "emulator-5554";
        let mut session = Session::new(
            "RealOwner",
            SessionKind::Attached,
            Some(serial.to_string()),
            None,
            None,
            true,
        );
        session.create(&paths).unwrap();
        session.acquire_device(&paths, serial).unwrap();
        let lock = paths
            .locks_dir()
            .join("devices")
            .join(format!("{serial}.json"));
        let mut disk = Session::load(&paths, &session.id).unwrap();
        disk.state = SessionState::Failed;
        disk.save(&paths).unwrap();

        let error = session
            .release_terminal(&paths, Some("Impostor"), false)
            .unwrap_err();
        assert_eq!(error.code(), ErrorCode::SessionOwnershipMismatch);
        assert!(lock.is_file());
        assert_eq!(
            Session::load(&paths, &session.id).unwrap().state,
            SessionState::Failed
        );

        // The explicit recorded owner path succeeds.
        session
            .release_terminal(&paths, Some("RealOwner"), false)
            .unwrap();
        assert_eq!(
            Session::load(&paths, &session.id).unwrap().state,
            SessionState::Released
        );

        // --force bypasses the owner check for a different failed session's
        // own lock, but never another session's lock (covered above).
        let mut forced = Session::new(
            "ForcedOwner",
            SessionKind::Attached,
            Some(serial.to_string()),
            None,
            None,
            true,
        );
        forced.create(&paths).unwrap();
        forced.acquire_device(&paths, serial).unwrap();
        let mut disk = Session::load(&paths, &forced.id).unwrap();
        disk.state = SessionState::Abandoned;
        disk.save(&paths).unwrap();
        forced
            .release_terminal(&paths, Some("Impostor"), true)
            .unwrap();
        assert!(!lock.is_file());
        assert_eq!(
            Session::load(&paths, &forced.id).unwrap().state,
            SessionState::Released
        );
    }

    #[test]
    fn release_terminal_fails_closed_on_unreadable_lock() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let serial = "192.168.1.2:5555";
        let mut session = Session::new(
            "Owner",
            SessionKind::Attached,
            Some(serial.to_string()),
            None,
            None,
            true,
        );
        session.create(&paths).unwrap();
        let mut disk = Session::load(&paths, &session.id).unwrap();
        disk.state = SessionState::Failed;
        disk.serial = Some(serial.to_string());
        disk.save(&paths).unwrap();

        let unreadable = write_unreadable_lock(&paths, "192.168.1.2%3A5555.json");
        let error = session
            .release_terminal(&paths, Some("Owner"), false)
            .unwrap_err();
        assert_eq!(error.code(), ErrorCode::DeviceBusy);
        assert!(
            unreadable.is_file(),
            "unreadable lock must never be deleted"
        );
        assert_eq!(
            Session::load(&paths, &session.id).unwrap().state,
            SessionState::Failed
        );
    }

    fn supervision_session(kind: SessionKind) -> Session {
        let mut session = Session::new(
            "Watcher",
            kind,
            Some("emulator-5554".to_string()),
            Some("test_avd".to_string()),
            Some(5554),
            true,
        );
        session.state = SessionState::Ready;
        session.emulator_pid = Some(std::process::id());
        session
    }

    #[test]
    fn supervision_alive_emulator_drops_log_tails() {
        let session = supervision_session(SessionKind::Emulator);
        let observation = SupervisionObservation {
            device_reachable: Some(true),
            emulator_process_alive: Some(true),
            emulator_log_tail: Some("noise".to_string()),
            emulator_stderr_tail: Some("noise".to_string()),
        };
        let snapshot = session.supervision_snapshot(&observation);
        assert!(snapshot.alive);
        assert_eq!(snapshot.emulator_log_tail, None);
        let decision = decide_recovery(
            &snapshot,
            &RecoveryPolicy::restart_if_dead(3),
            Some("Watcher"),
            false,
        );
        assert_eq!(decision.action, RecoveryAction::None);
    }

    #[test]
    fn supervision_dead_emulator_keeps_tails_and_decides_restart() {
        let session = supervision_session(SessionKind::Emulator);
        let observation = SupervisionObservation {
            device_reachable: Some(false),
            emulator_process_alive: Some(false),
            emulator_log_tail: Some("qemu crashed".to_string()),
            emulator_stderr_tail: Some("access violation".to_string()),
        };
        let (snapshot, decision) = evaluate_watch_tick(
            &session,
            &observation,
            &RecoveryPolicy::restart_if_dead(3),
            Some("Watcher"),
            false,
        );
        assert!(!snapshot.alive);
        assert_eq!(snapshot.emulator_log_tail.as_deref(), Some("qemu crashed"));
        assert_eq!(decision.action, RecoveryAction::Restart);
    }

    #[test]
    fn supervision_refuses_foreign_owner_attached_and_exhausted_budget() {
        let emulator = supervision_session(SessionKind::Emulator);
        let dead = SupervisionObservation {
            device_reachable: Some(false),
            emulator_process_alive: Some(false),
            ..SupervisionObservation::default()
        };
        let snapshot = emulator.supervision_snapshot(&dead);
        let foreign = decide_recovery(
            &snapshot,
            &RecoveryPolicy::restart_if_dead(3),
            Some("Other"),
            false,
        );
        assert_eq!(foreign.action, RecoveryAction::Refuse);
        assert!(foreign.reason.contains("never steals"));
        // Force is the deliberate takeover path used by session restart.
        let forced = decide_recovery(
            &snapshot,
            &RecoveryPolicy::restart_if_dead(3),
            Some("Other"),
            true,
        );
        assert_eq!(forced.action, RecoveryAction::Restart);

        let mut exhausted = emulator.clone();
        exhausted.restart_count = 3;
        let snapshot = exhausted.supervision_snapshot(&dead);
        let decision = decide_recovery(
            &snapshot,
            &RecoveryPolicy::restart_if_dead(3),
            Some("Watcher"),
            false,
        );
        assert_eq!(decision.action, RecoveryAction::Refuse);
        assert!(decision.reason.contains("budget exhausted"));

        let attached = supervision_session(SessionKind::Attached);
        let snapshot = attached.supervision_snapshot(&SupervisionObservation {
            device_reachable: Some(false),
            ..SupervisionObservation::default()
        });
        assert!(!snapshot.alive);
        let decision = decide_recovery(
            &snapshot,
            &RecoveryPolicy::restart_if_dead(3),
            Some("Watcher"),
            false,
        );
        assert_eq!(decision.action, RecoveryAction::Refuse);
    }

    #[test]
    fn record_restart_counts_and_enforces_ownership() {
        let temp = tempfile::tempdir().unwrap();
        let paths = test_paths(&temp);
        let mut session = supervision_session(SessionKind::Emulator);
        session.create(&paths).unwrap();
        let error = session
            .record_restart(&paths, Some("Other"), false)
            .unwrap_err();
        assert_eq!(error.code(), ErrorCode::SessionOwnershipMismatch);
        assert_eq!(
            session
                .record_restart(&paths, Some("Watcher"), false)
                .unwrap(),
            1
        );
        assert_eq!(
            session
                .record_restart(&paths, Some("Watcher"), false)
                .unwrap(),
            2
        );
        let loaded = Session::load(&paths, &session.id).unwrap();
        assert_eq!(loaded.restart_count, 2);
        assert!(loaded.last_restart_at.is_some());
    }
}
