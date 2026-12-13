//! Durable background jobs (`androidforge job ...`) and `session status
//! --watch` supervision (Milestones 1-2).
//!
//! `job start` persists a [`JobRecord`], then spawns this same binary
//! detached as the hidden `job __run` worker with the real argv. The worker
//! runs the argv through `androidforge-process`, writes redacted
//! stdout/stderr logs, heartbeats the record, and records the terminal
//! outcome. Persisted records therefore never need to carry unredacted argv.
//!
//! Build jobs resolve their argv through the existing build engine
//! (`commands::build::resolve_options`) without editing it; test/recording/
//! logcat/command jobs capture the caller argv verbatim. Device-mutating
//! kinds (test, recording) aimed at a resolved physical device go through
//! the same scoped `Risk::Data` gate as the foreground commands, and fail
//! closed when the target device cannot be inspected.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use androidforge_core::error::{ErrorCode, ForgeError, Result};
use androidforge_core::jobs::{
    JobKind, JobRecord, JobSpec, JobStatus, create_job, job_dir, list_jobs, load_job,
    reconcile_stale_jobs, request_cancel, update_job,
};
use androidforge_core::output::CommandSuccess;
use androidforge_core::session::{
    RecoveryPolicy, Session, SessionState, SupervisionObservation, check_serial_ownership,
    evaluate_watch_tick,
};
use androidforge_core::util::{parse_duration, tail_lines, write_atomic};
use androidforge_process::{CommandSpec, DetachedSpec, Runner, spawn_detached};
use serde_json::{Value, json};

use crate::cli::{
    Cli, JobCommand, JobListArgs, JobLogsArgs, JobStartArgs, JobWaitArgs, SessionStatusArgs,
};
use crate::commands::build::{self, BuildRequest};
use crate::commands::common::{default_owner, success};
use crate::context::{CliContext, Risk};

const WORKER_TIMEOUT_CAP_SECS: u64 = 24 * 60 * 60;
const MAX_LOG_TAIL_CHARS: usize = 30_000;

pub async fn job(ctx: &CliContext, command: &JobCommand) -> Result<CommandSuccess> {
    match command {
        JobCommand::Start(args) => start(ctx, args).await,
        JobCommand::List(args) => list(ctx, args),
        JobCommand::Status { job_id } => status(ctx, job_id),
        JobCommand::Cancel { job_id } => cancel(ctx, job_id),
        JobCommand::Logs(args) => logs(ctx, args),
        JobCommand::Wait(args) => wait(ctx, args).await,
        JobCommand::RunWorker { job_id, argv } => run_worker(ctx, job_id, argv).await,
    }
}

fn reconcile_quietly(ctx: &CliContext) {
    // Reconciliation is best-effort on read paths: a lock timeout here must
    // not hide the job list, and the next read retries.
    let _ = reconcile_stale_jobs(&ctx.paths);
}

fn load_reconciled(ctx: &CliContext, job_id: &str) -> Result<JobRecord> {
    reconcile_quietly(ctx);
    load_job(&ctx.paths, job_id)
}

fn job_human(job: &JobRecord) -> String {
    format!(
        "{} {} {} \"{}\" created={} pid={} exit={}\n",
        job.id,
        job.kind.as_str(),
        job.status.as_str(),
        job.label,
        job.created_at,
        job.pid
            .map(|pid| pid.to_string())
            .unwrap_or_else(|| "-".to_string()),
        job.exit_code
            .map(|code| code.to_string())
            .unwrap_or_else(|| "-".to_string()),
    )
}

async fn start(ctx: &CliContext, args: &JobStartArgs) -> Result<CommandSuccess> {
    let kind = args.kind.as_core_kind();
    let mut argv = args.argv.clone();
    let mut cwd = args.cwd.clone();
    let mut timeout_seconds: Option<u64> = None;
    if let Some(timeout) = &args.timeout {
        let parsed = parse_duration(timeout).map_err(ForgeError::invalid_argument)?;
        if parsed.is_zero() || parsed.as_secs() == 0 {
            return Err(ForgeError::invalid_argument(
                "--timeout must be at least 1s (sub-second timeouts truncate to no timeout)",
            ));
        }
        timeout_seconds = Some(parsed.as_secs());
    }

    // Build jobs delegate argv resolution to the existing build engine.
    if kind == JobKind::Build && argv.is_empty() {
        let request = BuildRequest {
            variant: args.variant.clone(),
            module: None,
            timeout: timeout_seconds.map(Duration::from_secs),
            dry_run: false,
            expected_package: None,
        };
        let options = build::resolve_options(ctx, &request)?;
        argv = options.argv.clone();
        cwd = Some(options.cwd.clone());
        if timeout_seconds.is_none() {
            timeout_seconds = Some(options.timeout.as_secs());
        }
    }
    if argv.is_empty() {
        return Err(ForgeError::invalid_argument(format!(
            "job start --kind {} requires a command after `--`",
            kind.as_str()
        ))
        .with_suggestion("Example: androidforge job start --kind command -- echo hello")
        .with_suggestion(
            "For --kind build, omit the argv to resolve [build.commands.<variant>] from config.",
        ));
    }
    if kind != JobKind::Build && args.variant.is_some() {
        return Err(ForgeError::invalid_argument(
            "--variant is only valid with --kind build",
        ));
    }

    let session_id = ctx.session_id().ok().flatten();
    let serial = resolve_job_serial(ctx, session_id.as_deref()).await?;
    ensure_job_device_gate(ctx, kind, session_id.as_deref(), serial.as_deref()).await?;

    let redactor = ctx.redactor();
    let planned_argv: Vec<String> = argv.iter().map(|value| redactor.redact(value)).collect();
    if ctx.dry_run {
        return Ok(success(
            "job.start",
            json!({
                "dry_run": true,
                "kind": kind.as_str(),
                "argv": planned_argv,
                "cwd": cwd.as_ref().map(|p| p.to_string_lossy().into_owned()),
                "timeout_seconds": timeout_seconds,
                "session_id": session_id,
                "package": args.package,
            }),
            format!(
                "Dry run: would start {} job detached: {}\n",
                kind.as_str(),
                planned_argv.join(" ")
            ),
        ));
    }

    let mut job = JobRecord::new(
        &ctx.paths,
        JobSpec {
            kind,
            label: args.label.clone(),
            argv: argv.clone(),
            cwd: cwd
                .clone()
                .map(|path| path.to_string_lossy().into_owned())
                .or_else(|| Some(ctx.paths.project_root.to_string_lossy().into_owned())),
            timeout_seconds,
            session_id: session_id.clone(),
            run_id: ctx.run_arg.clone(),
            package: args.package.clone(),
            device_serial: serial.clone(),
            owner: Some(default_owner()),
        },
    );
    create_job(&ctx.paths, &job)?;

    // Spawn this binary as the detached worker. The real argv rides on the
    // worker command line; only the redacted copy is persisted in job.json.
    let exe = std::env::current_exe().map_err(|error| {
        ForgeError::new(
            ErrorCode::Internal,
            format!("could not locate the androidforge executable for the job worker: {error}"),
        )
    })?;
    let dir = job_dir(&ctx.paths, &job.id)?;
    let mut worker_args: Vec<String> = vec![
        "--project".to_string(),
        ctx.paths.project_root.to_string_lossy().into_owned(),
    ];
    if ctx.trace {
        worker_args.push("--trace".to_string());
    }
    if ctx.yes {
        worker_args.push("--yes".to_string());
    }
    if ctx.allow_physical_mutation {
        worker_args.push("--allow-physical-mutation".to_string());
    }
    if ctx.scoped_physical.app_control {
        worker_args.push("--allow-physical-app-control".to_string());
    }
    if ctx.scoped_physical.data {
        worker_args.push("--allow-physical-data".to_string());
    }
    if ctx.scoped_physical.network {
        worker_args.push("--allow-physical-network".to_string());
    }
    if ctx.scoped_physical.install {
        worker_args.push("--allow-physical-install".to_string());
    }
    if ctx.scoped_physical.input {
        worker_args.push("--allow-physical-input".to_string());
    }
    if let Some(session_id) = &ctx.session_arg {
        worker_args.push("--session".to_string());
        worker_args.push(session_id.clone());
    }
    if let Some(serial_arg) = &ctx.serial_arg {
        worker_args.push("--serial".to_string());
        worker_args.push(serial_arg.clone());
    }
    if let Some(run_arg) = &ctx.run_arg {
        worker_args.push("--run".to_string());
        worker_args.push(run_arg.clone());
    }
    if let Ok(Some(server)) = ctx.toolchain.remote_adb_server() {
        worker_args.push("--adb-host".to_string());
        worker_args.push(server.host().to_string());
        worker_args.push("--adb-port".to_string());
        worker_args.push(server.port().to_string());
    }
    if ctx.no_failure_capture {
        worker_args.push("--no-failure-capture".to_string());
    }
    if let Some(profile) = &ctx.failure_profile {
        worker_args.push("--failure-profile".to_string());
        worker_args.push(profile.clone());
    }
    worker_args.push("job".to_string());
    worker_args.push("__run".to_string());
    worker_args.push(job.id.clone());
    worker_args.push("--".to_string());
    worker_args.extend(argv.iter().cloned());
    let spec = DetachedSpec::new(exe.to_string_lossy().into_owned())
        .args(worker_args)
        .stdout_path(dir.join("worker.stdout.log"))
        .stderr_path(dir.join("worker.stderr.log"))
        .env("ANDROIDFORGE_JOB_ID", job.id.clone())
        .hide_window(true)
        .trace(ctx.trace);
    let child = match spawn_detached(&spec) {
        Ok(child) => child,
        Err(error) => {
            let message = error.to_string();
            let _ = job.finish(
                &ctx.paths,
                JobStatus::Failed,
                None,
                Some((ErrorCode::CommandFailed, message)),
            );
            return Err(ForgeError::from(error));
        }
    };
    job = update_job(&ctx.paths, &job.id, |disk| {
        disk.status = JobStatus::Running;
        disk.pid = Some(child.pid);
        if disk.started_at.is_none() {
            disk.started_at = Some(androidforge_core::util::now_rfc3339());
        }
        disk.touch();
        Ok(())
    })?;
    Ok(success(
        "job.start",
        json!({ "job": &job, "detached": true, "worker_pid": child.pid }),
        job_human(&job),
    )
    .with_optional_session(job.session_id.clone()))
}

async fn resolve_job_serial(ctx: &CliContext, session_id: Option<&str>) -> Result<Option<String>> {
    // Mirror foreground resolution: the session serial wins and a
    // conflicting --serial is an error, never a silent substitution.
    if let Some(session_id) = session_id
        && let Ok(session) = Session::load(&ctx.paths, session_id)
        && let Some(serial) = session.serial.clone()
    {
        if let Some(wanted) = &ctx.serial_arg
            && wanted != &serial
        {
            return Err(ForgeError::new(
                ErrorCode::InvalidArgument,
                format!("--serial {wanted} does not match session {session_id} device {serial}"),
            )
            .session(session_id.to_string()));
        }
        return Ok(Some(serial));
    }
    Ok(ctx.serial_arg.clone())
}

/// Physical-device gate for device-mutating job kinds. Host-side kinds
/// (build, command, logcat) and emulator targets are not gated here; a
/// resolved physical target that cannot be inspected fails closed.
async fn ensure_job_device_gate(
    ctx: &CliContext,
    kind: JobKind,
    session_id: Option<&str>,
    serial: Option<&str>,
) -> Result<()> {
    let Some(serial) = serial else {
        return Ok(());
    };
    check_serial_ownership(&ctx.paths, serial, session_id)?;
    if !matches!(kind, JobKind::Test | JobKind::Recording) {
        return Ok(());
    }
    if serial.starts_with("emulator-") {
        return Ok(());
    }
    let adb = ctx.adb()?;
    let device = adb.inspect(serial).await.map_err(|error| {
        ForgeError::new(
            ErrorCode::DeviceNotFound,
            format!(
                "cannot inspect target device {serial} for a {} job; refusing to start",
                kind.as_str()
            ),
        )
        .with_cause(error)
        .with_suggestion("Pass an emulator session, or fix the device connection and retry.")
        .device(serial.to_string())
    })?;
    let operation = match kind {
        JobKind::Test => "running a test job on a physical device",
        JobKind::Recording => "recording on a physical device",
        _ => unreachable!("gated kinds checked above"),
    };
    ctx.ensure_risk_allowed(&device, Risk::Data, operation)
}

fn list(ctx: &CliContext, args: &JobListArgs) -> Result<CommandSuccess> {
    reconcile_quietly(ctx);
    let status_filter = match &args.status {
        Some(raw) => Some(JobStatus::from_name(raw).ok_or_else(|| {
            ForgeError::invalid_argument(format!("unknown job status '{raw}'")).with_suggestion(
                "Use queued, running, succeeded, failed, cancelled, timed_out or interrupted.",
            )
        })?),
        None => None,
    };
    let limit = args.limit.unwrap_or(100);
    let kind_filter = args.kind.map(|kind| kind.as_core_kind());
    let mut jobs = list_jobs(&ctx.paths)?
        .into_iter()
        .filter(|job| {
            args.session_id
                .as_ref()
                .is_none_or(|s| job.session_id.as_deref() == Some(s.as_str()))
                && kind_filter.is_none_or(|kind| job.kind == kind)
                && status_filter.is_none_or(|status| job.status == status)
        })
        .collect::<Vec<_>>();
    jobs.truncate(limit);
    let human = if jobs.is_empty() {
        "No jobs found.\n".to_string()
    } else {
        jobs.iter().map(job_human).collect::<String>()
    };
    Ok(success(
        "job.list",
        json!({ "jobs": jobs, "count": jobs.len() }),
        human,
    ))
}

fn status(ctx: &CliContext, job_id: &str) -> Result<CommandSuccess> {
    let job = load_reconciled(ctx, job_id)?;
    Ok(
        success("job.status", json!({ "job": &job }), job_human(&job))
            .with_optional_session(job.session_id.clone()),
    )
}

fn cancel(ctx: &CliContext, job_id: &str) -> Result<CommandSuccess> {
    let mut job = request_cancel(&ctx.paths, job_id)?;
    let mut killed = false;
    if job.status == JobStatus::Running
        && let Some(pid) = job.pid
        && androidforge_process::process_exists(pid)
    {
        killed = androidforge_process::kill_tree_verified(pid, &["androidforge"]);
    }
    // Re-read so the envelope reflects a worker that recorded `cancelled`.
    job = load_job(&ctx.paths, job_id).unwrap_or(job);
    let mut human = job_human(&job);
    human.push_str(&format!("cancel_requested=true killed={killed}\n"));
    Ok(success(
        "job.cancel",
        json!({ "job": &job, "cancel_requested": true, "killed": killed }),
        human,
    )
    .with_optional_session(job.session_id.clone()))
}

fn read_tail(
    path: Option<&String>,
    lines: usize,
    redactor: &androidforge_core::redact::Redactor,
) -> String {
    let Some(path) = path else {
        return String::new();
    };
    let lines = lines.clamp(1, 10_000);
    // Bounded read: seek from the end instead of loading a whole planted
    // file into memory regardless of the requested tail size.
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    use std::io::{Read as _, Seek as _, SeekFrom};
    let Ok(len) = file.metadata().map(|metadata| metadata.len()) else {
        return String::new();
    };
    let window = (MAX_LOG_TAIL_CHARS as u64).saturating_mul(4).max(64 * 1024);
    let start = len.saturating_sub(window);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut bytes = Vec::new();
    if file.take(window).read_to_end(&mut bytes).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let tail = tail_lines(&text, lines);
    let tail = redactor.redact(&tail);
    tail.chars().take(MAX_LOG_TAIL_CHARS).collect()
}

fn logs(ctx: &CliContext, args: &JobLogsArgs) -> Result<CommandSuccess> {
    let job = load_reconciled(ctx, &args.job_id)?;
    let redactor = ctx.redactor();
    // Derive log paths from the job dir; never follow record-controlled
    // paths to arbitrary host files.
    let derived_stdout = job_dir(&ctx.paths, &job.id)
        .ok()
        .map(|dir| dir.join("stdout.log").to_string_lossy().into_owned());
    let derived_stderr = job_dir(&ctx.paths, &job.id)
        .ok()
        .map(|dir| dir.join("stderr.log").to_string_lossy().into_owned());
    let stdout_tail = if args.source == "stderr" {
        String::new()
    } else {
        read_tail(derived_stdout.as_ref(), args.tail, &redactor)
    };
    let stderr_tail = if args.source == "stdout" {
        String::new()
    } else {
        read_tail(derived_stderr.as_ref(), args.tail, &redactor)
    };
    let mut human = String::new();
    if args.source != "stderr" {
        human.push_str("--- stdout ---\n");
        human.push_str(&stdout_tail);
        if !stdout_tail.ends_with('\n') {
            human.push('\n');
        }
    }
    if args.source != "stdout" {
        human.push_str("--- stderr ---\n");
        human.push_str(&stderr_tail);
        if !stderr_tail.ends_with('\n') {
            human.push('\n');
        }
    }
    Ok(success(
        "job.logs",
        json!({
            "job_id": job.id,
            "status": job.status,
            "stdout_log_path": derived_stdout,
            "stderr_log_path": derived_stderr,
            "stdout_tail": stdout_tail,
            "stderr_tail": stderr_tail,
        }),
        human,
    )
    .with_optional_session(job.session_id.clone()))
}

async fn wait(ctx: &CliContext, args: &JobWaitArgs) -> Result<CommandSuccess> {
    let timeout = parse_duration(args.timeout.as_deref().unwrap_or("300s"))
        .map_err(ForgeError::invalid_argument)?;
    let interval = parse_duration(args.interval.as_deref().unwrap_or("500ms"))
        .map_err(ForgeError::invalid_argument)?;
    if interval < Duration::from_millis(100) {
        return Err(ForgeError::invalid_argument(
            "--interval must be at least 100ms",
        ));
    }
    // Fail fast on a typo'd id instead of polling until the deadline.
    let _ = load_job(&ctx.paths, &args.job_id)?;
    let deadline = Instant::now() + timeout;
    loop {
        let job = load_reconciled(ctx, &args.job_id)?;
        if job.is_terminal() {
            let exit_code = match job.status {
                JobStatus::Succeeded => 0,
                JobStatus::Failed => 6,
                JobStatus::TimedOut => 5,
                JobStatus::Cancelled | JobStatus::Interrupted => 130,
                _ => 0,
            };
            let mut out = success("job.wait", json!({ "job": &job }), job_human(&job));
            out.exit_code = exit_code;
            return Ok(out.with_optional_session(job.session_id.clone()));
        }
        if Instant::now() >= deadline {
            return Err(ForgeError::new(
                ErrorCode::CommandTimeout,
                format!(
                    "job {} is still {} after {}s of waiting",
                    args.job_id,
                    job.status.as_str(),
                    timeout.as_secs()
                ),
            )
            .with_context_string("job_id", job.id.clone())
            .with_context_string("status", job.status.as_str())
            .with_suggestion(
                "The job is still running; rerun `job wait` or inspect it with `job status`.",
            ));
        }
        tokio::time::sleep(interval).await;
    }
}

/// Detached worker: runs the argv, heartbeats, writes redacted logs, and
/// records the terminal outcome. Its own stdout/stderr go to the worker log
/// files configured at spawn time.
async fn run_worker(
    ctx: &CliContext,
    job_id: &str,
    argv_override: &[String],
) -> Result<CommandSuccess> {
    // Only the spawned worker may execute a job: the gate at start time is
    // not a substitute for authenticating this invocation.
    match std::env::var("ANDROIDFORGE_JOB_ID") {
        Ok(owner) if owner == job_id => {}
        _ => {
            return Err(ForgeError::new(
                ErrorCode::InvalidArgument,
                format!("job worker for {job_id} requires ANDROIDFORGE_JOB_ID matching the job id"),
            ));
        }
    }
    let mut job = load_job(&ctx.paths, job_id)?;
    if job.is_terminal() {
        return Err(ForgeError::invalid_argument(format!(
            "job '{job_id}' is already {} and cannot be run again",
            job.status.as_str()
        )));
    }
    let argv: Vec<String> = if argv_override.is_empty() {
        // Never execute the persisted (redacted) argv from disk.
        job.finish(
            &ctx.paths,
            JobStatus::Failed,
            None,
            Some((
                ErrorCode::InvalidArgument,
                "job worker requires the gated argv after --".to_string(),
            )),
        )?;
        return Err(ForgeError::invalid_argument(
            "job worker requires the gated argv after --",
        ));
    } else {
        argv_override.to_vec()
    };
    if argv.is_empty() {
        job.finish(
            &ctx.paths,
            JobStatus::Failed,
            None,
            Some((
                ErrorCode::InvalidArgument,
                "job has no argv to run".to_string(),
            )),
        )?;
        return Err(ForgeError::invalid_argument("job has no argv to run"));
    }
    if job.cancel_requested {
        job.finish(
            &ctx.paths,
            JobStatus::Cancelled,
            None,
            Some((
                ErrorCode::Interrupted,
                "cancelled before it started".to_string(),
            )),
        )?;
        return Ok(success("job.__run", json!({ "job": &job }), String::new()));
    }
    job.mark_running(&ctx.paths, Some(std::process::id()))?;

    // Re-gate against the recorded session/serial at execution time: the
    // start-time gate does not bind whatever argv resolves later.
    if let Some(serial) = job.device_serial.clone() {
        check_serial_ownership(&ctx.paths, &serial, job.session_id.as_deref())?;
        if matches!(job.kind, JobKind::Test | JobKind::Recording)
            && !serial.starts_with("emulator-")
        {
            let adb = ctx.adb()?;
            let device = adb.inspect(&serial).await.map_err(|error| {
                ForgeError::new(
                    ErrorCode::DeviceNotFound,
                    format!("cannot inspect recorded target device {serial} at job execution; refusing to run"),
                )
                .with_cause(error)
                .device(serial.clone())
            })?;
            let operation = match job.kind {
                JobKind::Test => "running a test job on a physical device",
                _ => "recording on a physical device",
            };
            ctx.ensure_risk_allowed(&device, Risk::Data, operation)?;
        }
    }

    // Heartbeat thread: reload-save under the state lock so it never clobbers
    // a concurrent cancel request with a stale in-memory copy.
    let stop = Arc::new(AtomicBool::new(false));
    let heartbeat = {
        let stop = Arc::clone(&stop);
        let paths = ctx.paths.clone();
        let id = job.id.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_secs(5));
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let _ = update_job(&paths, &id, |disk| {
                    disk.touch();
                    Ok(())
                });
            }
        })
    };

    let timeout = Duration::from_secs(
        job.timeout_seconds
            .unwrap_or(WORKER_TIMEOUT_CAP_SECS)
            .min(WORKER_TIMEOUT_CAP_SECS),
    );
    let mut spec = CommandSpec::new(argv[0].clone()).args(argv[1..].iter().cloned());
    spec = spec.timeout(timeout);
    if let Some(session_id) = &job.session_id {
        spec = spec.env("ANDROIDFORGE_SESSION", session_id.clone());
    }
    if let Some(serial) = &job.device_serial {
        spec = spec.env("ANDROIDFORGE_SERIAL", serial.clone());
    }
    if let Some(cwd) = &job.cwd {
        spec = spec.cwd(PathBuf::from(cwd));
    }
    let outcome = Runner::new(ctx.trace).run(spec).await;
    stop.store(true, Ordering::Relaxed);
    let _ = heartbeat.join();

    let (stdout, stderr, timed_out, exit_code, spawn_error) = match &outcome {
        Ok(out) => (
            out.stdout_text(),
            out.stderr_text(),
            out.timed_out,
            out.exit_code,
            None,
        ),
        Err(error) => (
            error.stdout_text(),
            error.stderr_text(),
            error.is_timeout(),
            error.exit_code(),
            Some(error.to_string()),
        ),
    };
    let redactor = ctx.redactor();
    if let Ok(dir) = job_dir(&ctx.paths, &job.id) {
        let _ = write_atomic(
            dir.join("stdout.log").as_path(),
            redactor.redact(&stdout).as_bytes(),
        );
    }
    let stderr_text = match &spawn_error {
        Some(message) if stderr.is_empty() => message.clone(),
        _ => stderr,
    };
    if let Ok(dir) = job_dir(&ctx.paths, &job.id) {
        let _ = write_atomic(
            dir.join("stderr.log").as_path(),
            redactor.redact(&stderr_text).as_bytes(),
        );
    }

    // Final cancel check wins over a just-finished outcome when the cancel
    // landed while the command was running.
    let mut job = load_job(&ctx.paths, job_id).unwrap_or(job);
    if job.cancel_requested {
        job.finish(
            &ctx.paths,
            JobStatus::Cancelled,
            exit_code,
            Some((ErrorCode::Interrupted, "cancelled".to_string())),
        )?;
    } else if timed_out {
        let code = if job.kind == JobKind::Build {
            ErrorCode::BuildTimeout
        } else {
            ErrorCode::CommandTimeout
        };
        job.finish(
            &ctx.paths,
            JobStatus::TimedOut,
            exit_code,
            Some((code, format!("{} timed out", argv[0]))),
        )?;
    } else if let Some(message) = spawn_error {
        job.finish(
            &ctx.paths,
            JobStatus::Failed,
            exit_code,
            Some((ErrorCode::CommandFailed, message)),
        )?;
    } else {
        match exit_code {
            Some(0) => job.finish(&ctx.paths, JobStatus::Succeeded, Some(0), None)?,
            other => {
                let code = if job.kind == JobKind::Build {
                    ErrorCode::BuildFailed
                } else {
                    ErrorCode::CommandFailed
                };
                job.finish(
                    &ctx.paths,
                    JobStatus::Failed,
                    other,
                    Some((
                        code,
                        format!(
                            "{} exited with code {}",
                            argv[0],
                            other
                                .map(|c| c.to_string())
                                .unwrap_or_else(|| "unknown".to_string())
                        ),
                    )),
                )?;
            }
        }
    }
    Ok(success("job.__run", json!({ "job": &job }), String::new()))
}

/// `session status --watch`: tick supervision snapshots streaming NDJSON-ish
/// lines (the `--jsonl` stream on the returned success, stderr progress in
/// human mode) until a terminal/refused state or the watch timeout.
pub async fn session_watch(
    cli: &Cli,
    ctx: &CliContext,
    args: &SessionStatusArgs,
) -> Result<CommandSuccess> {
    if std::env::var_os("ANDROIDFORGE_MCP_TOOL_CALL").is_some() {
        return Err(ForgeError::invalid_argument("session status --watch is not available through MCP tool calls (it blocks and can auto-restart emulators); take one status snapshot instead, or run watch from a terminal/job")
            .with_suggestion("Use a terminal watch or `androidforge job start` for supervision."));
    }
    let session = ctx.require_session()?;
    let session_id = session.id.clone();
    let interval = parse_duration(args.interval.as_deref().unwrap_or("5s"))
        .map_err(ForgeError::invalid_argument)?;
    if interval < Duration::from_millis(500) {
        return Err(ForgeError::invalid_argument(
            "--interval must be at least 500ms",
        ));
    }
    let timeout = parse_duration(args.timeout.as_deref().unwrap_or("120s"))
        .map_err(ForgeError::invalid_argument)?;
    if timeout.is_zero() {
        return Err(ForgeError::invalid_argument(
            "--timeout must be greater than 0s",
        ));
    }
    let policy = if args.auto_restart {
        RecoveryPolicy::restart_if_dead(args.max_restarts.unwrap_or(3))
    } else {
        RecoveryPolicy {
            auto_restart: false,
            max_restarts: args.max_restarts.unwrap_or(0),
        }
    };
    let caller_owner = default_owner();
    let watch_started = Instant::now();
    let deadline = watch_started + timeout;

    let mut ticks: Vec<Value> = Vec::new();
    let mut stream: Vec<Value> = Vec::new();
    let mut human = String::new();
    // Assigned on the first watch tick before any break path can exit the
    // loop, so delayed initialization is definite here.
    let mut last_snapshot: Option<Value>;
    let mut last_decision: Option<Value>;
    let mut restart_notes: Vec<String> = Vec::new();

    loop {
        let current = Session::load(&ctx.paths, &session_id)?;
        let observation = watch_observation(ctx, &current).await;
        let (mut snapshot, decision) = evaluate_watch_tick(
            &current,
            &observation,
            &policy,
            Some(&caller_owner),
            args.force,
        );
        // Streamed/stored ticks must carry redacted tails, matching human output.
        if let Some(tail) = &snapshot.emulator_log_tail {
            let redacted = ctx.redactor().redact(tail);
            snapshot.emulator_log_tail = Some(redacted);
        }
        if let Some(tail) = &snapshot.emulator_stderr_tail {
            let redacted = ctx.redactor().redact(tail);
            snapshot.emulator_stderr_tail = Some(redacted);
        }
        let snapshot_value = serde_json::to_value(&snapshot)?;
        let decision_value = serde_json::to_value(&decision)?;
        let tick_line = format!(
            "{} session={} alive={} state={:?} reachable={} emulator_alive={} restarts={} action={} reason={}",
            snapshot.checked_at,
            snapshot.session_id,
            snapshot.alive,
            snapshot.state,
            snapshot
                .device_reachable
                .map(|v| v.to_string())
                .unwrap_or_else(|| "unknown".to_string()),
            snapshot
                .emulator_process_alive
                .map(|v| v.to_string())
                .unwrap_or_else(|| "unknown".to_string()),
            snapshot.restart_count,
            decision.action_text(),
            decision.reason.clone(),
        );
        if cli.jsonl {
            eprintln!(
                "{}",
                serde_json::json!({"event": "session_watch_tick", "result": snapshot_value.clone(), "decision": decision_value.clone()})
            );
            stream.push(json!({
                "event": "session_watch_tick",
                "result": snapshot_value.clone(),
                "decision": decision_value.clone(),
            }));
        } else if !ctx.json && !ctx.quiet {
            eprintln!("{tick_line}");
        }
        human.push_str(&tick_line);
        human.push('\n');
        if !snapshot.alive
            && let Some(tail) = &snapshot.emulator_log_tail
        {
            human.push_str("emulator log tail:\n");
            human.push_str(&ctx.redactor().redact(tail));
            human.push('\n');
        }
        if !snapshot.alive
            && let Some(tail) = &snapshot.emulator_stderr_tail
        {
            human.push_str("emulator stderr tail:\n");
            human.push_str(&ctx.redactor().redact(tail));
            human.push('\n');
        }
        ticks.push(snapshot_value.clone());
        last_snapshot = Some(snapshot_value);
        last_decision = Some(decision_value);

        let terminal = matches!(
            snapshot.state,
            SessionState::Released | SessionState::Failed | SessionState::Abandoned
        );
        if terminal {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        if !snapshot.alive && decision.action == androidforge_core::session::RecoveryAction::Restart
        {
            if ctx.dry_run {
                restart_notes.push(format!("dry run: would restart session {session_id}"));
            } else {
                match restart_dead_session(ctx, &current, &caller_owner, args.force).await {
                    Ok(note) => restart_notes.push(note),
                    Err(error) => {
                        restart_notes.push(format!("restart failed: {}", error.message()));
                        break;
                    }
                }
            }
            if ctx.dry_run {
                break;
            }
        } else if !snapshot.alive
            && snapshot.kind == androidforge_core::session::SessionKind::Emulator
        {
            // Dead emulator with auto-restart off or recovery refused: the
            // watcher has reported everything it can; stop instead of
            // streaming identical dead ticks until the timeout.
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        tokio::time::sleep(interval.min(remaining)).await;
        if Instant::now() >= deadline {
            break;
        }
    }

    let restart_count = Session::load(&ctx.paths, &session_id)
        .map(|session| session.restart_count)
        .unwrap_or_else(|_| {
            ticks
                .last()
                .and_then(|tick| tick.get("restart_count"))
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0) as u32
        });
    let result = json!({
        "session_id": session_id,
        "watch": true,
        "interval_seconds": interval.as_secs(),
        "interval_ms": interval.as_millis(),
        "timeout_seconds": timeout.as_secs(),
        "timeout_ms": timeout.as_millis(),
        "elapsed_ms": watch_started.elapsed().as_millis(),
        "auto_restart": args.auto_restart,
        "max_restarts": policy.max_restarts,
        "restart_count": restart_count,
        "restart_notes": restart_notes,
        "ticks": ticks,
        "tick_count": ticks.len(),
        "final_snapshot": last_snapshot,
        "last_decision": last_decision,
    });
    human.push_str(&format!(
        "watch finished for session {session_id} after {}s with restart_count={restart_count}\n",
        watch_started.elapsed().as_secs()
    ));
    Ok(success("session.status.watch", result, human)
        .with_stream(stream)
        .with_session(session_id))
}

trait RecoveryActionText {
    fn action_text(&self) -> &'static str;
}

impl RecoveryActionText for androidforge_core::session::RecoveryDecision {
    fn action_text(&self) -> &'static str {
        match self.action {
            androidforge_core::session::RecoveryAction::None => "none",
            androidforge_core::session::RecoveryAction::Restart => "restart",
            androidforge_core::session::RecoveryAction::Refuse => "refuse",
        }
    }
}

async fn watch_observation(ctx: &CliContext, session: &Session) -> SupervisionObservation {
    let mut observation = SupervisionObservation::default();
    let Some(serial) = session.serial.clone() else {
        return observation;
    };
    let Ok(manager) = ctx.emulator_manager() else {
        return observation;
    };
    let log_dir = ctx.paths.sessions_dir().join(&session.id).join("logs");
    let context = androidforge_emulator::StatusContext {
        owner: Some(&session.owner),
        session_id: Some(&session.id),
        log_dir: Some(&log_dir),
        avd_ram_mb: None,
        capacity: None,
    };
    match manager
        .status_with_context(&serial, session.emulator_pid, context)
        .await
    {
        Ok(status) => {
            observation.device_reachable =
                status.adb_state.as_deref().map(|state| state == "device");
            observation.emulator_process_alive = Some(status.process_alive);
            observation.emulator_log_tail = status.emulator_log_tail;
            observation.emulator_stderr_tail = status.emulator_stderr_tail;
        }
        Err(_) => {
            // Unreachable right now; pid liveness still comes from the
            // snapshot fallback, so a transient ADB failure is not proof
            // of death on its own.
            if session
                .emulator_pid
                .is_some_and(|pid| !androidforge_process::process_exists(pid))
            {
                observation.device_reachable = Some(false);
            }
        }
    }
    observation
}

/// Restart one dead emulator session, mirroring `session restart` without
/// its device-preparation step. The restart is counted persistently before
/// the attempt so the policy budget stays bounded even if starting fails.
async fn restart_dead_session(
    ctx: &CliContext,
    session: &Session,
    caller_owner: &str,
    force: bool,
) -> Result<String> {
    if session.kind != androidforge_core::session::SessionKind::Emulator {
        return Err(ForgeError::unsupported(
            "watch auto-restart only supports AndroidForge-launched emulator sessions",
        ));
    }
    let session_owned = androidforge_core::session::Session::load(&ctx.paths, &session.id)?;
    if matches!(
        session_owned.state,
        androidforge_core::session::SessionState::Released
            | androidforge_core::session::SessionState::Failed
            | androidforge_core::session::SessionState::Abandoned
    ) {
        return Err(ForgeError::new(
            ErrorCode::SessionExpired,
            format!(
                "session {} is {:?} and cannot be auto-restarted",
                session_owned.id, session_owned.state
            ),
        )
        .session(session_owned.id.clone()));
    }
    if session_owned
        .emulator_pid
        .is_some_and(androidforge_process::process_exists)
    {
        return Err(ForgeError::new(
            ErrorCode::DeviceBusy,
            format!(
                "emulator process for session {} is alive; refusing to restart a live emulator",
                session_owned.id
            ),
        )
        .session(session_owned.id.clone()));
    }
    let session = &session_owned;
    let avd = session.avd.clone().ok_or_else(|| {
        ForgeError::new(ErrorCode::SessionExpired, "session has no AVD name")
            .session(session.id.clone())
    })?;
    let serial = session.serial()?.to_string();
    let mut counted = session.clone();
    let count = counted.record_restart(&ctx.paths, Some(caller_owner), force)?;
    let manager = ctx.emulator_manager()?;
    match manager.stop(&serial, session.emulator_pid).await {
        Ok(_) => {}
        Err(error) => {
            if session
                .emulator_pid
                .is_some_and(androidforge_process::process_exists)
            {
                let _ = counted.refund_restart(&ctx.paths);
                return Err(error);
            }
            // Process is already gone; a failed stop of a dead emulator is
            // not a reason to skip the restart.
            let _ = error;
        }
    }
    let log_dir = ctx.paths.sessions_dir().join(&session.id).join("logs");
    // No refund on start failure: the persistent charge is what bounds a
    // crash-looping AVD across watch invocations.
    let started = manager
        .start(
            &avd,
            session.port,
            session.headless,
            None,
            None,
            false,
            session.snapshot_save,
            &[],
            &log_dir,
        )
        .await?;
    counted.emulator_pid = Some(started.pid);
    counted.emulator_args = started.args.clone();
    counted.emulator_log_path = Some(started.log_path.clone());
    counted.emulator_stderr_log_path = Some(started.stderr_log_path.clone());
    if let Err(error) = counted.mark_ready(&ctx.paths) {
        let _ = manager.stop(&started.serial, Some(started.pid)).await;
        return Err(error);
    }
    Ok(format!(
        "restarted session {} (attempt {}, new pid {}, serial {})",
        session.id, count, started.pid, started.serial
    ))
}
