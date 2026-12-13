use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use androidforge_core::analysis::{
    PerformanceBudget, analyze_flaky, compare_reports, compare_with_budget,
};
use androidforge_core::diagnosis::{DiagnosticExplanation, explain_report};
use androidforge_core::error::{ErrorCode, ForgeError, Result};
use androidforge_core::model::BuildIdentity;
use androidforge_core::output::CommandSuccess;
use androidforge_core::recurrence::{
    RecurrenceFilter, RecurrenceStatus, build_history, filter_history, find_fingerprint_in_project,
};
use androidforge_core::redact::{
    ExportSanitizeStats, HostPathRoot, Redactor, SECRET_SCAN_MAX_BYTES, SECRET_SCAN_MAX_FINDINGS,
    export_residue_findings, sanitize_export_text, sanitize_export_value,
};
use androidforge_core::run::{
    RunContext, RunOptions, RunReport, RunStatus, clear_active_run, get_active_run, list_runs,
    resolve_run_dir, set_active_run,
};
use androidforge_core::util::{
    ensure_dir, now_rfc3339, parse_duration, read_json, sha256_hex, short_id, write_atomic,
};
use serde::Serialize;

use crate::cli::{
    ReportBundleArgs, ReportCommand, ReportCompareArgs, ReportExplainArgs, ReportExportArgs,
    ReportFlakyArgs, ReportHistoryArgs, ReportReconcileArgs, ReportRecurrencesArgs,
    ReportReproArgs, RunCheckpointArgs, RunCommand, RunEndArgs, RunEventsArgs, RunExecArgs,
    RunResumeArgs, RunStartArgs,
};
use crate::commands::bundle;
use crate::commands::common::success;
use crate::context::CliContext;
use crate::junit::import_junit;
use crate::run_scope::tool_versions;

pub async fn run_command(ctx: &CliContext, command: &RunCommand) -> Result<CommandSuccess> {
    match command {
        RunCommand::Start(args) => run_start(ctx, args).await,
        RunCommand::End(args) => run_end(ctx, args).await,
        RunCommand::Status => run_status_command(ctx).await,
        RunCommand::Exec(args) => run_exec(ctx, args).await,
        RunCommand::Checkpoint(args) => run_checkpoint(ctx, args).await,
        RunCommand::Resume(args) => run_resume(ctx, args).await,
        RunCommand::Events(_) => Err(ForgeError::new(
            ErrorCode::UnsupportedOperation,
            "run events is an NDJSON stream and is handled directly by the CLI entry point",
        )),
    }
}

async fn run_checkpoint(ctx: &CliContext, args: &RunCheckpointArgs) -> Result<CommandSuccess> {
    let (run_id, session_id, _) = resolve_active_run(ctx)?;
    let mut run = RunContext::open(&ctx.paths.artifacts_dir, &run_id, ctx.redactor())?;
    let checkpoint = run.checkpoint(&args.name, args.note.as_deref())?;
    let value = serde_json::json!({
        "run_id": run_id,
        "checkpoint": checkpoint,
        "events_path": run.events_path(),
    });
    Ok(success(
        "run.checkpoint",
        value,
        format!(
            "Recorded checkpoint '{}' at step {}.\n",
            args.name,
            run.report
                .checkpoints
                .last()
                .map(|checkpoint| checkpoint.step_index)
                .unwrap_or(0)
        ),
    )
    .with_optional_session(session_id)
    .with_run(run_id))
}

async fn run_resume(ctx: &CliContext, args: &RunResumeArgs) -> Result<CommandSuccess> {
    let run_id = target_run_id(ctx, args.run.as_deref())?;
    let mut run = RunContext::open(&ctx.paths.artifacts_dir, &run_id, ctx.redactor())?;
    let checkpoint = run.resume(args.from_checkpoint.as_deref())?;
    let value = serde_json::json!({
        "run_id": run_id,
        "resumed": true,
        "from_checkpoint": checkpoint,
        "resume_count": run.report.resume_count,
        "session_id": run.report.session_id,
        "events_path": run.events_path(),
    });
    Ok(success(
        "run.resume",
        value,
        format!(
            "Resumed run {run_id} from checkpoint '{}'. Continue with --run {run_id}.\n",
            checkpoint.name
        ),
    )
    .with_optional_session(run.report.session_id.clone())
    .with_run(run_id))
}

pub async fn stream_events(cli: &crate::cli::Cli, args: &RunEventsArgs) -> Result<()> {
    use std::io::Write;
    let ctx = CliContext::new(cli)?;
    let run_id = target_run_id(&ctx, args.run.as_deref())?;
    let dir = androidforge_core::run::resolve_run_dir(&ctx.paths.artifacts_dir, &run_id)?;
    let events_path = dir.join("events.ndjson");
    let timeout = ctx.parse_timeout(Some(&args.timeout), 300)?;
    let started = std::time::Instant::now();
    let mut printed = 0usize;
    loop {
        if let Ok(text) = std::fs::read_to_string(&events_path) {
            for line in text.lines().skip(printed) {
                println!("{line}");
            }
            printed = text.lines().count();
            let _ = std::io::stdout().flush();
        }
        if !args.follow {
            break;
        }
        let terminal = std::fs::read(dir.join("report.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<RunReport>(&bytes).ok())
            .is_some_and(|report| report.status != RunStatus::Running);
        if terminal && printed > 0 {
            break;
        }
        if started.elapsed() >= timeout {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Ok(())
}

async fn report_repro(ctx: &CliContext, args: &ReportReproArgs) -> Result<CommandSuccess> {
    let dir = androidforge_core::run::resolve_run_dir(&ctx.paths.artifacts_dir, &args.run)?;
    let report: RunReport = read_json(&dir.join("report.json"))?;
    let mut script = String::new();
    script.push_str("# AndroidForge reproduction script\n");
    script.push_str(&format!("# run: {}\n", report.run_id));
    script.push_str(&format!("# command: {}\n", report.command));
    script.push_str(&format!("# project: {}\n", report.project_root));
    script.push_str(&format!("# status: {:?}\n\n", report.status));
    if let Some(invocation) = &report.invocation {
        script.push_str(&format!(
            "Set-Location -LiteralPath '{}'\n",
            quote_powershell(&invocation.cwd)
        ));
        script.push_str("& ");
        for (index, arg) in invocation.argv.iter().enumerate() {
            if index > 0 {
                script.push(' ');
            }
            script.push('\'');
            script.push_str(&quote_powershell(arg));
            script.push('\'');
        }
        script.push('\n');
    } else {
        script.push_str("# Legacy run: no exact argv was recorded.\n");
        for step in &report.steps {
            script.push_str(&format!(
                "# step {} [{}]: {}\n",
                step.id,
                format!("{:?}", step.status).to_ascii_lowercase(),
                step.command
            ));
        }
        script.push_str(&format!(
            "# Re-run the failing commands with --run {}\n",
            report.run_id
        ));
    }
    let output = args.output.as_ref().map(|path| {
        if path.is_absolute() {
            path.clone()
        } else {
            ctx.paths.cwd.join(path)
        }
    });
    if let Some(path) = &output {
        androidforge_core::util::write_atomic(path, script.as_bytes())?;
    }
    Ok(success(
        "report.repro",
        serde_json::json!({
            "run_id": report.run_id,
            "output": output,
            "script": script,
            "exact_argv": report.invocation.is_some(),
        }),
        if let Some(path) = output {
            format!("Reproduction script written to {}\n", path.display())
        } else {
            script.clone()
        },
    )
    .with_run(report.run_id))
}

// ---------------------------------------------------------------------------
// Privacy-safe evidence export (`report export`, also reachable as
// `report bundle --sanitize`).
//
// The export copies selected run artifacts into a staging directory or ZIP,
// sanitising every text payload through the secret redactor plus host-path
// and device-serial rewriting. Secret redaction is forced for exports even
// when the configured redaction switches are off; the manifest records the
// configured state and where forcing happened. Serial/path sanitisation is
// always applied (serials only when --keep-serials is absent). The manifest
// carries only category counts and per-file hashes of the exported bytes,
// never matched secret, serial or source-path values.
// ---------------------------------------------------------------------------

const EXPORT_SCHEMA_VERSION: u32 = 1;
const EXPORT_MANIFEST_NAME: &str = "export-manifest.json";
const EXPORT_TEXT_LIMIT: u64 = 16 * 1024 * 1024;
const EXPORT_SCREENSHOT_LIMIT: u64 = 32 * 1024 * 1024;
const EXPORT_TOTAL_LIMIT: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
struct ExportManifest {
    schema_version: u32,
    tool_version: String,
    created_at: String,
    preview: bool,
    dry_run: bool,
    output_format: String,
    output_name: String,
    run: ExportRunInfo,
    source: ExportSourceInfo,
    redaction: ExportRedactionInfo,
    files: Vec<ExportFileEntry>,
    excluded: Vec<ExportExcludedEntry>,
    totals: ExportTotals,
}

#[derive(Debug, Clone, Serialize)]
struct ExportRunInfo {
    run_id: String,
    /// Sanitised original command (serials/paths replaced, never raw).
    command: String,
    project: String,
    status: String,
    started_at: String,
    ended_at: Option<String>,
    exit_code: i32,
    duration_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
struct ExportSourceInfo {
    /// Host paths after placeholder rewriting, e.g. `<PROJECT>`.
    project_root: String,
    run_dir: String,
}

#[derive(Debug, Clone, Serialize)]
struct ExportRedactionInfo {
    configured_enabled: bool,
    secret_redaction: String,
    keep_serials: bool,
    counts: BTreeMap<String, usize>,
    notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct ExportFileEntry {
    path: String,
    source: String,
    category: String,
    size_bytes: u64,
    sha256: String,
    sanitized: bool,
    redactions: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize)]
struct ExportExcludedEntry {
    source: String,
    category: String,
    reason: String,
}

#[derive(Debug, Clone, Serialize)]
struct ExportTotals {
    files_included: usize,
    files_excluded: usize,
    bytes_included: u64,
    redactions_total: usize,
    scan_truncated: bool,
}

#[derive(Debug, Clone)]
struct ExportPayload {
    path: String,
    source: String,
    category: String,
    bytes: Vec<u8>,
    sanitized: bool,
    redactions: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Default)]
struct ExportRequest {
    run: String,
    output: Option<PathBuf>,
    include_screenshots: bool,
    include_logs: bool,
    include_hierarchy: bool,
    keep_serials: bool,
    preview: bool,
    force: bool,
    force_zip: bool,
    tags: Vec<String>,
    since: Option<String>,
}

struct ExportPlanMeta {
    configured_enabled: bool,
    output_name: String,
    output_format: String,
    preview: bool,
    dry_run: bool,
}

struct ExportPlan {
    manifest: ExportManifest,
    payloads: Vec<ExportPayload>,
}

async fn export_command(ctx: &CliContext, args: &ReportExportArgs) -> Result<CommandSuccess> {
    execute_export(
        ctx,
        &ExportRequest {
            run: args.run.clone(),
            output: args.output.clone(),
            include_screenshots: args.include_screenshots,
            include_logs: args.include_logs,
            include_hierarchy: args.include_hierarchy,
            keep_serials: args.keep_serials,
            preview: args.preview,
            force: args.force,
            force_zip: false,
            tags: args.tags.clone(),
            since: args.since.clone(),
        },
    )
}

/// Route `bundle --sanitize` (and its `--export-sanitized` alias) to the
/// privacy-safe export implementation; plain `bundle` keeps its historic
/// behaviour untouched. Export-only bundle flags without `--sanitize` are
/// refused here because `bundle.rs` itself is outside this change.
async fn bundle_or_export(ctx: &CliContext, args: &ReportBundleArgs) -> Result<CommandSuccess> {
    let export_only = args.preview
        || args.force
        || args.include_logs
        || args.include_hierarchy
        || args.keep_serials;
    if !args.sanitize {
        if export_only {
            return Err(ForgeError::invalid_argument(
                "--preview, --force, --include-logs, --include-hierarchy and --keep-serials on `report bundle` require --sanitize",
            )
            .with_suggestion("Use the canonical `report export <run> --output <dir-or-zip>` surface, or pass `report bundle --sanitize`."));
        }
        return bundle::bundle_command(ctx, args).await;
    }
    if args.markdown {
        return Err(ForgeError::invalid_argument(
            "choose --sanitize (privacy-safe export) or --markdown, not both",
        )
        .with_suggestion("Use `report bundle --markdown` for a Markdown summary or `report export` for sanitised evidence."));
    }
    if args.metadata_only {
        return Err(ForgeError::invalid_argument(
            "--sanitize exports evidence artifacts; it cannot combine with --metadata-only",
        )
        .with_suggestion("Use plain `report bundle --metadata-only` for a metadata bundle."));
    }
    let force_zip = match args
        .format
        .as_deref()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        None => false,
        Some("zip") => true,
        Some(other) => {
            return Err(ForgeError::invalid_argument(format!(
                "--sanitize does not support --format {other}; omit --format for a directory or a .zip --output, or use --format zip"
            )));
        }
    };
    execute_export(
        ctx,
        &ExportRequest {
            run: args.run.clone(),
            output: args.output.clone(),
            include_screenshots: args.include_screenshots,
            include_logs: args.include_logs || args.include_full_logs,
            include_hierarchy: args.include_hierarchy,
            keep_serials: args.keep_serials,
            preview: args.preview,
            force: args.force,
            force_zip,
            tags: args.tags.clone(),
            since: args.since.clone(),
        },
    )
}

fn execute_export(ctx: &CliContext, req: &ExportRequest) -> Result<CommandSuccess> {
    let scope = resolve_report_scope(ctx, Some(&req.tags), req.since.as_deref())?;
    let dir = match req.run.as_str() {
        "latest" => resolve_latest_run_dir(ctx, false, &scope)?,
        "latest-failure" => resolve_latest_run_dir(ctx, true, &scope)?,
        _ => resolve_report_dir(ctx, &req.run)?,
    };
    let report: RunReport = read_json(&dir.join("report.json"))?;
    let run_id = report.run_id.clone();
    let preview_effective = req.preview || ctx.dry_run;

    let has_zip_suffix = req.output.as_ref().is_some_and(|path| {
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    });
    let output_format = if req.force_zip || has_zip_suffix {
        "zip"
    } else {
        "directory"
    };
    let safe_run_id: String = run_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let output = match &req.output {
        Some(path) if path.is_absolute() => path.clone(),
        Some(path) => ctx.paths.cwd.join(path),
        None => ctx
            .paths
            .artifacts_dir
            .join("exports")
            .join(if output_format == "zip" {
                format!("{safe_run_id}-export.zip")
            } else {
                format!("{safe_run_id}-export")
            }),
    };

    if path_within(&output, &dir) || (output_format == "directory" && path_within(&dir, &output)) {
        return Err(ForgeError::new(
            ErrorCode::InvalidArgument,
            format!(
                "export output {} overlaps the source run directory {}",
                output.display(),
                dir.display()
            ),
        )
        .with_context_string("run_id", &run_id)
        .with_suggestion("Choose an --output outside the run directory so the source evidence is never modified."));
    }
    if output_format == "zip" && output.is_dir() {
        return Err(ForgeError::invalid_argument(format!(
            "export output {} is an existing directory; choose a .zip file path for a ZIP export",
            output.display()
        ))
        .with_context_string("run_id", &run_id));
    }
    // Existing-output refusal applies to writes; previews/dry-runs only plan.
    if !preview_effective && output.exists() && !(req.force || ctx.yes) {
        return Err(ForgeError::new(
            ErrorCode::InvalidArgument,
            format!(
                "export output {} already exists; refusing to overwrite it",
                output.display()
            ),
        )
        .with_context_string("output", output.to_string_lossy())
        .with_context_string("run_id", &run_id)
        .with_suggestion(
            "Pass --force (or --yes) to replace it, or choose a different --output.",
        ));
    }

    let configured_enabled = ctx.redactor().is_enabled();
    // Privacy-safe export always secret-redacts; when the configured
    // switches are off this deliberately forces the built-in + configured
    // patterns and records that fact in the manifest.
    let redactor = Redactor::new(true, &[], &ctx.config.file.redaction.patterns);
    let roots = export_path_roots(ctx, &report);
    let known_serials = known_device_serials(&report);
    let output_name = output
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| {
            if output_format == "zip" {
                "export.zip".to_string()
            } else {
                "export".to_string()
            }
        });
    let plan = build_export_plan(
        &dir,
        &report,
        req,
        &redactor,
        &roots,
        &known_serials,
        ExportPlanMeta {
            configured_enabled,
            output_name,
            output_format: output_format.to_string(),
            preview: req.preview,
            dry_run: ctx.dry_run,
        },
    )?;

    if preview_effective {
        let manifest = serde_json::to_value(&plan.manifest)?;
        let mut human = format!(
            "Export preview for {}: {} file(s), {} bytes, {} excluded, {} redaction(s). No files were written.\nOutput would be: {}\n{}",
            run_id,
            plan.manifest.totals.files_included,
            plan.manifest.totals.bytes_included,
            plan.manifest.totals.files_excluded,
            plan.manifest.totals.redactions_total,
            output.display(),
            plan.manifest
                .files
                .iter()
                .map(|file| format!(
                    "  {} ({}, {} bytes, sha256:{})\n",
                    file.path, file.category, file.size_bytes, file.sha256
                ))
                .collect::<String>()
        );
        human.push_str(&serde_json::to_string_pretty(&plan.manifest)?);
        human.push('\n');
        return Ok(success(
            "report.export",
            serde_json::json!({
                "preview": req.preview,
                "dry_run": ctx.dry_run,
                "run_id": run_id,
                "output": output,
                "format": output_format,
                "manifest": manifest,
            }),
            human,
        )
        .with_run(run_id));
    }

    let manifest_bytes = {
        let mut bytes = serde_json::to_vec_pretty(&plan.manifest)?;
        bytes.push(b'\n');
        bytes
    };
    let verified = if output_format == "zip" {
        let bytes = build_export_zip(&plan.payloads, &manifest_bytes)?;
        if !verify_export_zip(&bytes, &plan.manifest)? {
            return Err(ForgeError::new(
                ErrorCode::ArtifactWriteFailed,
                "the generated export ZIP failed checksum verification and was not written",
            )
            .with_suggestion(
                "The source run was not modified; retry once, then inspect the run artifacts.",
            ));
        }
        ensure_dir(output.parent().unwrap_or(Path::new(".")))?;
        write_atomic(&output, &bytes)?;
        let written = std::fs::read(&output).map_err(|error| {
            ForgeError::new(
                ErrorCode::ArtifactWriteFailed,
                format!("could not reopen {}: {error}", output.display()),
            )
        })?;
        if !verify_export_zip(&written, &plan.manifest)? {
            return Err(ForgeError::new(
                ErrorCode::ArtifactWriteFailed,
                "the written export ZIP did not pass checksum verification",
            ));
        }
        true
    } else {
        write_export_directory(&output, &plan.payloads, &manifest_bytes)?;
        true
    };

    Ok(success(
        "report.export",
        serde_json::json!({
            "preview": false,
            "dry_run": false,
            "run_id": run_id,
            "output": output,
            "format": output_format,
            "verified": verified,
            "manifest": serde_json::to_value(&plan.manifest)?,
        }),
        format!(
            "Exported privacy-safe evidence for {} to {}\n{} file(s), {} bytes, {} redaction(s), {} excluded.\n",
            run_id,
            output.display(),
            plan.manifest.totals.files_included,
            plan.manifest.totals.bytes_included,
            plan.manifest.totals.redactions_total,
            plan.manifest.totals.files_excluded
        ),
    )
    .with_run(run_id))
}

fn path_within(path: &Path, parent: &Path) -> bool {
    path == parent || path.starts_with(parent)
}

fn export_path_roots(ctx: &CliContext, report: &RunReport) -> Vec<HostPathRoot> {
    let mut roots: Vec<HostPathRoot> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut push = |category: &'static str, placeholder: &'static str, path: &Path| {
        let text = path.to_string_lossy().into_owned();
        let key = format!("{category}:{}", text.to_ascii_lowercase());
        if seen.insert(key) {
            roots.push(HostPathRoot::new(category, placeholder, text));
        }
    };
    push("project", "<PROJECT>", Path::new(&report.project_root));
    push("project", "<PROJECT>", &ctx.paths.project_root);
    push("project", "<PROJECT>", &ctx.paths.cwd);
    push("temp", "<TEMP>", &std::env::temp_dir());
    for var in ["HOME", "USERPROFILE"] {
        if let Ok(value) = std::env::var(var)
            && !value.trim().is_empty()
        {
            push("home", "<HOME>", Path::new(&value));
        }
    }
    roots
}

fn known_device_serials(report: &RunReport) -> Vec<String> {
    let mut serials = Vec::new();
    if let Some(serial) = &report.device_serial
        && !serial.trim().is_empty()
    {
        serials.push(serial.clone());
    }
    if let Some(device) = &report.device
        && !device.serial.trim().is_empty()
        && !serials.contains(&device.serial)
    {
        serials.push(device.serial.clone());
    }
    serials
}

fn classify_export_file(rel: &str, kind: Option<&str>) -> &'static str {
    let lower = rel.to_ascii_lowercase();
    let kind = kind.unwrap_or("").to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or("");
    if !lower.contains('/')
        && matches!(
            name,
            "report.json" | "manifest.json" | "metadata.json" | "events.ndjson"
        )
    {
        return "core";
    }
    let ext = if name.contains('.') {
        name.rsplit('.').next().unwrap_or("")
    } else {
        ""
    };
    if kind.contains("screenshot") || matches!(ext, "png" | "jpg" | "jpeg" | "webp" | "gif") {
        return "screenshot";
    }
    if kind.contains("record") || matches!(ext, "mp4" | "webm" | "mov") {
        return "recording";
    }
    if kind.contains("hierarchy")
        || (ext == "xml" && (name.contains("hierarchy") || lower.contains("hierarchy")))
    {
        return "hierarchy";
    }
    if kind == "log"
        || kind.contains("logcat")
        || kind.contains("crash")
        || ext == "log"
        || name.contains("logcat")
        || name.contains("crash_buffer")
    {
        return "log";
    }
    if matches!(
        ext,
        "txt"
            | "json"
            | "ndjson"
            | "xml"
            | "md"
            | "csv"
            | "yaml"
            | "yml"
            | "toml"
            | "html"
            | "htm"
            | "properties"
    ) || matches!(kind.as_str(), "text" | "stdout" | "stderr" | "output")
    {
        return "text";
    }
    "binary"
}

fn normalize_run_rel(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    normalized.trim_start_matches("./").to_string()
}

fn reference_escapes(normalized: &str) -> bool {
    normalized.starts_with('/')
        || normalized.split('/').any(|part| part == "..")
        || normalized.as_bytes().get(1) == Some(&b':')
}

fn collect_run_files(
    root: &Path,
    dir: &Path,
    depth: usize,
    out: &mut Vec<(String, PathBuf)>,
    excluded: &mut Vec<ExportExcludedEntry>,
) -> Result<()> {
    if depth > 8 {
        return Ok(());
    }
    let entries = std::fs::read_dir(dir).map_err(|error| {
        ForgeError::new(
            ErrorCode::ArtifactWriteFailed,
            format!("could not read run directory {}: {error}", dir.display()),
        )
    })?;
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        let Ok(rel_path) = path.strip_prefix(root) else {
            continue;
        };
        let rel = normalize_run_rel(&rel_path.to_string_lossy());
        if file_type.is_symlink() {
            excluded.push(ExportExcludedEntry {
                source: rel,
                category: "binary".to_string(),
                reason: "symlinks are not followed in exports".to_string(),
            });
        } else if file_type.is_dir() {
            collect_run_files(root, &path, depth + 1, out, excluded)?;
        } else if file_type.is_file() {
            out.push((rel, path));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_export_plan(
    run_dir: &Path,
    report: &RunReport,
    req: &ExportRequest,
    redactor: &Redactor,
    roots: &[HostPathRoot],
    known_serials: &[String],
    meta: ExportPlanMeta,
) -> Result<ExportPlan> {
    // Kind hints from recorded references (top-level and per-step artifacts).
    let mut refs: BTreeMap<String, String> = BTreeMap::new();
    for artifact in report
        .artifacts
        .iter()
        .chain(report.steps.iter().flat_map(|step| step.artifacts.iter()))
    {
        refs.entry(normalize_run_rel(&artifact.path))
            .or_insert_with(|| artifact.kind.clone());
    }

    let mut excluded: Vec<ExportExcludedEntry> = Vec::new();
    let mut escaped: BTreeSet<String> = BTreeSet::new();
    for (rel, kind) in &refs {
        if reference_escapes(rel) {
            escaped.insert(rel.clone());
            excluded.push(ExportExcludedEntry {
                source: rel.clone(),
                category: classify_export_file(rel, Some(kind)).to_string(),
                reason: "artifact path escapes the run directory".to_string(),
            });
        }
    }

    let mut walked: Vec<(String, PathBuf)> = Vec::new();
    collect_run_files(run_dir, run_dir, 0, &mut walked, &mut excluded)?;
    walked.retain(|(rel, _)| !escaped.contains(rel));
    walked.sort_by(|left, right| left.0.cmp(&right.0));

    let mut payloads: Vec<ExportPayload> = Vec::new();
    let mut total_stats = ExportSanitizeStats::default();
    let mut scan_truncated = false;
    let mut residue_kinds: BTreeMap<String, usize> = BTreeMap::new();
    let mut residue_files: BTreeSet<String> = BTreeSet::new();
    let mut running_bytes: u64 = 0;
    let mut seen_payload_paths: BTreeSet<String> = BTreeSet::new();

    for (rel, source_path) in &walked {
        let kind_hint = refs.get(rel).cloned();
        let mut category = classify_export_file(rel, kind_hint.as_deref());
        // Magic-byte promotion is restricted to screenshot-plausible
        // extensions/kinds and requires a full PNG signature for PNGs: a
        // random binary/text payload starting with image magic must never
        // be reclassified into the verbatim-copy path.
        let ext_plausible = rel.rsplit('.').next().is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp"
            )
        });
        let kind_plausible = kind_hint
            .as_deref()
            .is_some_and(|kind| kind.to_ascii_lowercase().contains("screenshot"));
        if matches!(category, "text" | "core" | "binary")
            && (ext_plausible || kind_plausible)
            && let Ok(mut header_file) = std::fs::File::open(source_path)
        {
            use std::io::Read as _;
            let mut head = [0u8; 12];
            if let Ok(read) = header_file.read(&mut head) {
                let _ = read;
                let is_png = head.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
                let is_jpeg = head.starts_with(&[0xFF, 0xD8, 0xFF]);
                let is_gif = head.starts_with(b"GIF8");
                let is_webp = head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP";
                if is_png || is_jpeg || is_gif || is_webp {
                    category = "screenshot";
                }
            }
        }
        let size_bytes = std::fs::metadata(source_path).map(|m| m.len()).unwrap_or(0);

        let excluded_reason: Option<String> = match category {
            "screenshot" if !req.include_screenshots => {
                Some("screenshots are opt-in; pass --include-screenshots".to_string())
            }
            "recording" => {
                Some("screen recordings are not included in privacy-safe exports".to_string())
            }
            "log" if !req.include_logs => Some("logs are opt-in; pass --include-logs".to_string()),
            "hierarchy" if !req.include_hierarchy => {
                Some("UI hierarchy is opt-in; pass --include-hierarchy".to_string())
            }
            "binary" => Some("binary artifacts are not included in this text export".to_string()),
            _ => None,
        };
        if let Some(reason) = excluded_reason {
            excluded.push(ExportExcludedEntry {
                source: rel.clone(),
                category: category.to_string(),
                reason,
            });
            continue;
        }

        let limit = if category == "screenshot" {
            EXPORT_SCREENSHOT_LIMIT
        } else {
            EXPORT_TEXT_LIMIT
        };
        if size_bytes > limit {
            excluded.push(ExportExcludedEntry {
                source: rel.clone(),
                category: category.to_string(),
                reason: format!("artifact exceeds the {limit} byte export limit"),
            });
            continue;
        }

        let Ok(bytes) = std::fs::read(source_path) else {
            excluded.push(ExportExcludedEntry {
                source: rel.clone(),
                category: category.to_string(),
                reason: "artifact could not be read".to_string(),
            });
            continue;
        };

        let (out_bytes, sanitized, stats) = if category == "screenshot" {
            // Media bytes are still copied verbatim, but the payload is
            // residue-scanned first: bytes appended after a PNG IEND (or a
            // text secret in a .png-named file) must refuse the export
            // instead of bypassing the scan via the screenshot label.
            let lossy = String::from_utf8_lossy(&bytes);
            let findings = export_residue_findings(&lossy, redactor);
            if findings.len() >= SECRET_SCAN_MAX_FINDINGS {
                scan_truncated = true;
            }
            for finding in &findings {
                *residue_kinds
                    .entry(finding.label().to_string())
                    .or_insert(0) += 1;
                residue_files.insert(rel.clone());
            }
            (bytes, false, ExportSanitizeStats::default())
        } else {
            let Ok(text) = String::from_utf8(bytes) else {
                excluded.push(ExportExcludedEntry {
                    source: rel.clone(),
                    category: category.to_string(),
                    reason: "text artifact is not valid UTF-8 and was not included".to_string(),
                });
                continue;
            };
            let is_json = rel
                .rsplit('.')
                .next()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
            let (out_text, stats) = if is_json {
                match serde_json::from_str::<serde_json::Value>(&text) {
                    Ok(mut value) => {
                        let stats = sanitize_export_value(
                            &mut value,
                            redactor,
                            roots,
                            known_serials,
                            req.keep_serials,
                        );
                        let mut rendered =
                            serde_json::to_string_pretty(&value).map_err(ForgeError::from)?;
                        rendered.push('\n');
                        (rendered, stats)
                    }
                    Err(_) => {
                        let sanitized = sanitize_export_text(
                            &text,
                            redactor,
                            roots,
                            known_serials,
                            req.keep_serials,
                        );
                        (sanitized.text, sanitized.stats)
                    }
                }
            } else {
                let sanitized =
                    sanitize_export_text(&text, redactor, roots, known_serials, req.keep_serials);
                (sanitized.text, sanitized.stats)
            };
            if out_text.len() > SECRET_SCAN_MAX_BYTES {
                scan_truncated = true;
            }
            let findings = export_residue_findings(&out_text, redactor);
            if findings.len() >= SECRET_SCAN_MAX_FINDINGS {
                scan_truncated = true;
            }
            for finding in &findings {
                *residue_kinds
                    .entry(finding.label().to_string())
                    .or_insert(0) += 1;
                residue_files.insert(rel.clone());
            }
            (out_text.into_bytes(), true, stats)
        };

        if running_bytes + out_bytes.len() as u64 > EXPORT_TOTAL_LIMIT {
            excluded.push(ExportExcludedEntry {
                source: rel.clone(),
                category: category.to_string(),
                reason: format!(
                    "export total size limit of {EXPORT_TOTAL_LIMIT} bytes would be exceeded"
                ),
            });
            continue;
        }
        running_bytes += out_bytes.len() as u64;
        total_stats.merge(stats.clone());

        // The run's own files cannot collide with the manifest at the
        // export root except for a file literally named export-manifest.json.
        let payload_path = if rel == EXPORT_MANIFEST_NAME {
            format!("run/{rel}")
        } else {
            rel.clone()
        };
        if !seen_payload_paths.insert(payload_path.clone()) {
            excluded.push(ExportExcludedEntry {
                source: rel.clone(),
                category: category.to_string(),
                reason: format!(
                    "payload path {payload_path} collides with an earlier file; duplicate excluded"
                ),
            });
            continue;
        }
        payloads.push(ExportPayload {
            path: payload_path,
            source: rel.clone(),
            category: category.to_string(),
            bytes: out_bytes,
            sanitized,
            redactions: stats.counts.clone(),
        });
    }

    if !residue_kinds.is_empty() {
        let findings_total: usize = residue_kinds.values().sum();
        return Err(ForgeError::new(
            ErrorCode::UnsupportedOperation,
            format!(
                "refusing to write export: {findings_total} suspected secret(s) remain after sanitisation"
            ),
        )
        .with_context("findings_total", serde_json::json!(findings_total))
        .with_context("kinds", serde_json::to_value(&residue_kinds)?)
        .with_context(
            "files_affected",
            serde_json::to_value(residue_files.iter().collect::<Vec<_>>())?,
        )
        .with_context_string("run_id", report.run_id.clone())
        .with_suggestion(
            "Redact the source artifacts or add a [redaction].patterns entry, then rebuild the export.",
        ));
    }

    if scan_truncated {
        return Err(ForgeError::new(ErrorCode::UnsupportedOperation, "refusing to write export: secret residue scan was truncated for at least one artifact")
            .with_context_string("run_id", report.run_id.clone())
            .with_suggestion("Split large logs or reduce include-logs scope, then rebuild. A truncated scan must not pass as clean."));
    }

    // Sanitise the manifest's own run/source strings and count those
    // rewrites (serials/paths in the recorded command) in the totals.
    let mut field_stats = ExportSanitizeStats::default();
    let mut sanitized_field = |value: &str| {
        let out = sanitize_export_text(value, redactor, roots, known_serials, req.keep_serials);
        field_stats.merge(out.stats);
        out.text
    };
    let run_command = sanitized_field(&report.command);
    let project_name = sanitized_field(&report.project);
    let source_project_root = sanitized_field(&report.project_root);
    let source_run_dir = sanitized_field(&run_dir.to_string_lossy());
    let sanitized_run_id = sanitized_field(&report.run_id);
    total_stats.merge(field_stats);

    let mut notes: Vec<String> = Vec::new();
    if !meta.configured_enabled {
        notes.push(
            "Configured redaction was disabled; export forced secret redaction and always applies host-path rewriting (and device-serial redaction unless --keep-serials)."
                .to_string(),
        );
    }
    if req.keep_serials {
        notes.push("Device serials were kept (--keep-serials).".to_string());
    }
    if payloads
        .iter()
        .any(|payload| payload.category == "screenshot")
    {
        notes.push(
            "Screenshot artifacts are binary and are copied verbatim; pixel content is not text-sanitised."
                .to_string(),
        );
    }
    if scan_truncated {
        notes.push(
            "Secret residue scan was truncated for at least one oversized text artifact."
                .to_string(),
        );
    }

    let files: Vec<ExportFileEntry> = payloads
        .iter()
        .map(|payload| ExportFileEntry {
            path: payload.path.clone(),
            source: payload.source.clone(),
            category: payload.category.clone(),
            size_bytes: payload.bytes.len() as u64,
            sha256: sha256_hex(&payload.bytes),
            sanitized: payload.sanitized,
            redactions: payload.redactions.clone(),
        })
        .collect();
    let bytes_included: u64 = files.iter().map(|file| file.size_bytes).sum();
    excluded.sort_by(|left, right| left.source.cmp(&right.source));

    let manifest = ExportManifest {
        schema_version: EXPORT_SCHEMA_VERSION,
        tool_version: env!("CARGO_PKG_VERSION").to_string(),
        created_at: now_rfc3339(),
        preview: meta.preview,
        dry_run: meta.dry_run,
        output_format: meta.output_format,
        output_name: meta.output_name,
        run: ExportRunInfo {
            run_id: sanitized_run_id,
            command: run_command,
            project: project_name,
            status: report.status.as_str().to_string(),
            started_at: report.started_at.clone(),
            ended_at: report.ended_at.clone(),
            exit_code: report.exit_code,
            duration_ms: report.duration_ms,
        },
        source: ExportSourceInfo {
            project_root: source_project_root,
            run_dir: source_run_dir,
        },
        redaction: ExportRedactionInfo {
            configured_enabled: meta.configured_enabled,
            secret_redaction: if meta.configured_enabled {
                "configured".to_string()
            } else {
                "forced_for_export".to_string()
            },
            keep_serials: req.keep_serials,
            counts: total_stats.counts.clone(),
            notes,
        },
        files,
        excluded: excluded.clone(),
        totals: ExportTotals {
            files_included: payloads.len(),
            files_excluded: excluded.len(),
            bytes_included,
            redactions_total: total_stats.total(),
            scan_truncated,
        },
    };

    Ok(ExportPlan { manifest, payloads })
}

fn write_export_directory(
    output: &Path,
    payloads: &[ExportPayload],
    manifest_bytes: &[u8],
) -> Result<()> {
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    ensure_dir(parent)?;
    let name = output
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "export".to_string());
    let staging = parent.join(format!(".{name}.export-tmp-{}", short_id()));
    ensure_dir(&staging)?;

    let staged = || -> Result<()> {
        for payload in payloads {
            let dest = staging.join(&payload.path);
            if let Some(dest_parent) = dest.parent() {
                ensure_dir(dest_parent)?;
            }
            write_atomic(&dest, &payload.bytes)?;
        }
        write_atomic(&staging.join(EXPORT_MANIFEST_NAME), manifest_bytes)?;
        Ok(())
    };
    if let Err(error) = staged() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error);
    }

    if !output.exists() {
        std::fs::rename(&staging, output).map_err(|error| {
            let _ = std::fs::remove_dir_all(&staging);
            ForgeError::new(
                ErrorCode::ArtifactWriteFailed,
                format!(
                    "could not move staged export into place at {}: {error}",
                    output.display()
                ),
            )
        })?;
        return Ok(());
    }

    // Replace: park the old output, move the staged tree in, then drop the
    // old tree. Any failure before the swap leaves the old output intact.
    let backup = parent.join(format!(".{name}.export-old-{}", short_id()));
    if let Err(error) = std::fs::rename(output, &backup) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(ForgeError::new(
            ErrorCode::ArtifactWriteFailed,
            format!(
                "could not set aside existing export {}: {error}",
                output.display()
            ),
        ));
    }
    if let Err(error) = std::fs::rename(&staging, output) {
        let _ = std::fs::rename(&backup, output);
        let _ = std::fs::remove_dir_all(&staging);
        return Err(ForgeError::new(
            ErrorCode::ArtifactWriteFailed,
            format!(
                "could not move staged export into place at {}: {error}",
                output.display()
            ),
        ));
    }
    if backup.is_dir() {
        let _ = std::fs::remove_dir_all(&backup);
    } else {
        let _ = std::fs::remove_file(&backup);
    }
    Ok(())
}

fn build_export_zip(payloads: &[ExportPayload], manifest_bytes: &[u8]) -> Result<Vec<u8>> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for payload in payloads {
        writer
            .start_file(&payload.path, options)
            .map_err(zip_export_error)?;
        writer.write_all(&payload.bytes).map_err(|error| {
            ForgeError::new(
                ErrorCode::ArtifactWriteFailed,
                format!(
                    "could not write {} into the export ZIP: {error}",
                    payload.path
                ),
            )
        })?;
    }
    writer
        .start_file(EXPORT_MANIFEST_NAME, options)
        .map_err(zip_export_error)?;
    writer.write_all(manifest_bytes).map_err(|error| {
        ForgeError::new(
            ErrorCode::ArtifactWriteFailed,
            format!("could not write the export manifest into the ZIP: {error}"),
        )
    })?;
    Ok(writer.finish().map_err(zip_export_error)?.into_inner())
}

fn zip_export_error(error: zip::result::ZipError) -> ForgeError {
    ForgeError::new(
        ErrorCode::ArtifactWriteFailed,
        format!("could not build the export ZIP: {error}"),
    )
}

fn verify_export_zip(bytes: &[u8], manifest: &ExportManifest) -> Result<bool> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(zip_export_error)?;
    let mut found: BTreeMap<String, String> = BTreeMap::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(zip_export_error)?;
        let name = entry.name().map_err(zip_export_error)?.into_owned();
        let mut data = Vec::new();
        entry.read_to_end(&mut data).map_err(|error| {
            ForgeError::new(
                ErrorCode::ArtifactWriteFailed,
                format!("could not read ZIP entry {name}: {error}"),
            )
        })?;
        if found.insert(name.clone(), sha256_hex(&data)).is_some() {
            return Ok(false);
        }
    }
    if archive.len() != manifest.files.len() + 1 {
        return Ok(false);
    }
    if !found.contains_key(EXPORT_MANIFEST_NAME) {
        return Ok(false);
    }
    Ok(manifest
        .files
        .iter()
        .all(|file| found.get(&file.path) == Some(&file.sha256)))
}

fn quote_powershell(value: &str) -> String {
    value.replace('\'', "''")
}

/// Normalise and bound free-form report labels. Empty, oversized and control
/// character tags are rejected so stored evidence cannot be corrupted by
/// terminal control sequences.
pub(crate) fn validate_report_tags(tags: &[String]) -> Result<Vec<String>> {
    tags.iter()
        .map(|tag| {
            let tag = tag.trim();
            if tag.is_empty() {
                return Err(ForgeError::invalid_argument("--tag must not be empty"));
            }
            if tag.chars().count() > 64 {
                return Err(ForgeError::invalid_argument(
                    "--tag must be at most 64 characters",
                ));
            }
            if tag.chars().any(char::is_control) {
                return Err(ForgeError::invalid_argument(
                    "--tag must not contain control characters",
                ));
            }
            Ok(tag.to_string())
        })
        .collect()
}

/// `--since` accepts an absolute RFC3339 instant or a relative duration such
/// as `30d`, `2h` or `500ms`. Relative values are resolved once, at parse time.
pub(crate) fn parse_since_filter(value: Option<&str>) -> Result<Option<String>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let value = value.trim();
    if value.is_empty() {
        return Err(ForgeError::invalid_argument("--since must not be empty"));
    }
    if let Ok(instant) = chrono::DateTime::parse_from_rfc3339(value) {
        return Ok(Some(instant.with_timezone(&chrono::Utc).to_rfc3339()));
    }
    let duration = parse_duration(value).map_err(ForgeError::invalid_argument)?;
    let since = chrono::Utc::now()
        - chrono::Duration::from_std(duration)
            .map_err(|_| ForgeError::invalid_argument("--since is outside the supported range"))?;
    Ok(Some(since.to_rfc3339()))
}

const MAX_META_KEY_LEN: usize = 64;
const MAX_META_VALUE_LEN: usize = 1024;
const SECRET_KEY_MARKERS: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "api-key",
    "credential",
    "private_key",
    "private-key",
    "access_key",
    "access-key",
    "authorization",
];

/// Parse repeatable `--meta KEY=VALUE` pairs. Keys are restricted to a small
/// identifier alphabet and checked against secret-looking names so metadata
/// never becomes an invitation to record credentials in reports.
pub(crate) fn parse_run_meta(pairs: &[String]) -> Result<BTreeMap<String, String>> {
    let mut meta = BTreeMap::new();
    for pair in pairs {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(ForgeError::invalid_argument(format!(
                "--meta '{pair}' must use KEY=VALUE form"
            ))
            .with_suggestion("Example: --meta build=1.2.3 --meta branch=main"));
        };
        let key = key.trim();
        if key.is_empty() || key.chars().count() > MAX_META_KEY_LEN {
            return Err(ForgeError::invalid_argument(format!(
                "--meta key must be between 1 and {MAX_META_KEY_LEN} characters"
            )));
        }
        if !key
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
        {
            return Err(ForgeError::invalid_argument(format!(
                "--meta key '{key}' may contain only letters, digits, '_', '-' and '.'"
            )));
        }
        let lowered = key.to_ascii_lowercase();
        if SECRET_KEY_MARKERS
            .iter()
            .any(|marker| lowered.contains(marker))
        {
            return Err(ForgeError::invalid_argument(format!(
                "--meta key '{key}' looks like a secret and is not allowed"
            ))
            .with_suggestion("Metadata is stored in reports; keep credentials out of it."));
        }
        let value = value.trim();
        if value.is_empty() || value.chars().count() > MAX_META_VALUE_LEN {
            return Err(ForgeError::invalid_argument(format!(
                "--meta value for '{key}' must be between 1 and {MAX_META_VALUE_LEN} characters"
            )));
        }
        if value.chars().any(char::is_control) {
            return Err(ForgeError::invalid_argument(format!(
                "--meta value for '{key}' must not contain control characters"
            )));
        }
        meta.insert(key.to_string(), value.to_string());
    }
    Ok(meta)
}

fn budget_number(value: f64, label: &str, allow_negative: bool) -> Result<f64> {
    if !value.is_finite() || (!allow_negative && value < 0.0) {
        return Err(ForgeError::invalid_argument(format!(
            "{label} must be a finite {}number",
            if allow_negative { "" } else { "non-negative " }
        )));
    }
    Ok(value)
}

fn validate_budget(budget: &PerformanceBudget) -> Result<()> {
    for (name, value) in [
        ("startup_ms", budget.startup_ms),
        ("jank_percent", budget.jank_percent),
        ("janky_frames", budget.janky_frames),
        ("max_frame_ms", budget.max_frame_ms),
        ("apk_size_bytes", budget.apk_size_bytes),
        ("failed_tests", budget.failed_tests),
    ] {
        if let Some(value) = value {
            budget_number(value, &format!("budget field '{name}'"), false)?;
        }
    }
    for (name, value) in [
        ("startup_delta_ms", budget.startup_delta_ms),
        ("jank_percent_delta", budget.jank_percent_delta),
        ("max_frame_delta_ms", budget.max_frame_delta_ms),
        ("apk_size_delta_bytes", budget.apk_size_delta_bytes),
        ("failed_tests_delta", budget.failed_tests_delta),
    ] {
        if let Some(value) = value {
            budget_number(value, &format!("budget field '{name}'"), true)?;
        }
    }
    for (name, value) in &budget.metrics {
        budget_number(*value, &format!("budget metric '{name}'"), false)?;
    }
    for (name, value) in &budget.metric_deltas {
        budget_number(*value, &format!("budget metric delta '{name}'"), true)?;
    }
    Ok(())
}

/// Build the optional budget from `--budget` JSON plus convenience thresholds.
/// Convenience flags override the corresponding JSON fields; no flags means
/// the caller keeps the original no-budget comparison behavior.
fn build_compare_budget(args: &ReportCompareArgs) -> Result<Option<PerformanceBudget>> {
    let mut budget = match &args.budget {
        Some(text) => serde_json::from_str::<PerformanceBudget>(text).map_err(|error| {
            ForgeError::invalid_argument(format!("invalid --budget JSON: {error}"))
        })?,
        None => PerformanceBudget::default(),
    };
    if args.max_p99_ms.is_some() && args.max_frame_ms.is_some() {
        return Err(ForgeError::invalid_argument(
            "pass either --max-p99-ms or --max-frame-ms; use --budget for separate frame thresholds",
        ));
    }
    if let Some(value) = args.max_startup_ms {
        budget.startup_ms = Some(budget_number(value, "--max-startup-ms", false)?);
    }
    if let Some(value) = args.max_jank_percent {
        budget.jank_percent = Some(budget_number(value, "--max-jank-percent", false)?);
    }
    if let Some(value) = args.max_p99_ms.or(args.max_frame_ms) {
        let label = if args.max_p99_ms.is_some() {
            "--max-p99-ms"
        } else {
            "--max-frame-ms"
        };
        budget.max_frame_ms = Some(budget_number(value, label, false)?);
    }
    if let Some(value) = args.max_apk_size_bytes {
        budget.apk_size_bytes = Some(budget_number(value, "--max-apk-size-bytes", false)?);
    }
    if let Some(value) = args.max_failed_tests {
        budget.failed_tests = Some(budget_number(value, "--max-failed-tests", false)?);
    }
    if budget.is_empty() {
        return Ok(None);
    }
    validate_budget(&budget)?;
    Ok(Some(budget))
}

fn target_run_id(ctx: &CliContext, explicit: Option<&str>) -> Result<String> {
    if let Some(run) = explicit.filter(|run| !run.trim().is_empty()) {
        return Ok(run.to_string());
    }
    if let Some(run) = ctx.run_arg.as_deref().filter(|run| !run.trim().is_empty()) {
        return Ok(run.to_string());
    }
    if let Ok(run) = std::env::var("ANDROIDFORGE_RUN_ID")
        && !run.trim().is_empty()
    {
        return Ok(run);
    }
    let session_id = ctx.session_id()?;
    get_active_run(&ctx.paths, session_id.as_deref())?
        .map(|run| run.run_id)
        .ok_or_else(|| {
            ForgeError::new(ErrorCode::InvalidArgument, "no run was specified or active")
                .with_suggestion("Pass a run id or start one with `androidforge run start`.")
        })
}

async fn run_start(ctx: &CliContext, args: &RunStartArgs) -> Result<CommandSuccess> {
    let tags = validate_report_tags(&args.tags)?;
    let meta = parse_run_meta(&args.meta)?;
    if ctx.dry_run {
        return Ok(success(
            "run.start",
            serde_json::json!({
                "dry_run": true,
                "name": args.name,
                "tags": tags,
                "meta": meta,
            }),
            format!("Would start run '{}'.\n", args.name),
        ));
    }
    let session = ctx.load_session(false)?;
    let mut options = RunOptions::new(
        ctx.paths.artifacts_dir.clone(),
        ctx.paths.project_root.clone(),
        ctx.config.project_name(),
        "run.start",
    );
    options.name = Some(args.name.clone());
    options.tags = tags.clone();
    options.meta = meta.clone();
    options.project_config = ctx.paths.project_config_path.clone();
    options.session_id = session.as_ref().map(|session| session.id.clone());
    options.build = crate::run_scope::build_identity_for_run(ctx, session.as_ref()).await;
    options.tool_versions = tool_versions(ctx);
    let run = RunContext::create(options, ctx.redactor())?;
    set_active_run(
        &ctx.paths,
        session.as_ref().map(|session| session.id.as_str()),
        &run.run_id,
        &ctx.paths.project_root,
    )?;
    let human = format!(
        "Run {}\nreport: {}\n\nUse --run {} on subsequent commands, or export:\n  ANDROIDFORGE_RUN_ID={}\n",
        run.run_id,
        run.report_path().display(),
        run.run_id,
        run.run_id
    );
    Ok(success(
        "run.start",
        serde_json::json!({
            "run_id": run.run_id,
            "report_path": run.report_path(),
            "artifact_directory": run.dir,
            "tags": tags,
            "meta": meta,
            "env": {"ANDROIDFORGE_RUN_ID": run.run_id},
        }),
        human,
    )
    .with_optional_session(session.map(|session| session.id))
    .with_run(run.run_id))
}

async fn run_end(ctx: &CliContext, args: &RunEndArgs) -> Result<CommandSuccess> {
    let (run_id, session_id, _) = resolve_active_run(ctx)?;
    let mut run = RunContext::open(&ctx.paths.artifacts_dir, &run_id, ctx.redactor())?;
    if run.report.status != RunStatus::Running {
        return Err(ForgeError::new(
            ErrorCode::InvalidArgument,
            format!("run {run_id} is already {:?}", run.report.status),
        )
        .with_suggestion("Start a new run with `androidforge run start --name <name>`.")
        .with_context_string("run_id", run_id));
    }
    let failed_steps = run.report.failed_steps();
    let requested = args.status.as_deref();
    let status = match requested {
        None if failed_steps > 0 => RunStatus::Failed,
        None => RunStatus::Passed,
        Some("passed" | "pass" | "success") if failed_steps > 0 && !args.allow_failures => {
            return Err(ForgeError::invalid_argument(format!(
                "run {run_id} has {failed_steps} failed step(s); refusing to finalize it as passed"
            ))
            .with_context_string("run_id", &run_id)
            .with_context("failed_steps", serde_json::json!(failed_steps))
            .with_suggestion("Inspect the failed steps with `androidforge report show <run>`.")
            .with_suggestion("Use `--status failed` to record the failure.")
            .with_suggestion(
                "Use `--allow-failures` only when deliberately keeping a failed run marked passed.",
            ));
        }
        Some("passed" | "pass" | "success") => RunStatus::Passed,
        Some("failed" | "fail" | "failure") => RunStatus::Failed,
        Some("partial") => RunStatus::Partial,
        Some("cancelled" | "canceled") => RunStatus::Cancelled,
        Some("interrupted") => RunStatus::Interrupted,
        Some("timed-out" | "timed_out" | "timeout") => RunStatus::TimedOut,
        Some("abandoned") => RunStatus::Abandoned,
        Some(other) => {
            return Err(ForgeError::invalid_argument(format!(
                "unknown run status '{other}'; use passed, failed, partial, cancelled, interrupted, timed-out or abandoned"
            )));
        }
    };
    let default_exit = match status {
        RunStatus::Passed => 0,
        RunStatus::Failed => 6,
        RunStatus::Partial => 10,
        RunStatus::Cancelled => 130,
        RunStatus::Interrupted | RunStatus::Abandoned => 11,
        RunStatus::TimedOut => 124,
        RunStatus::Running => 0,
    };
    let exit_code = args
        .exit_code
        .filter(|code| *code != 0 || status == RunStatus::Passed)
        .unwrap_or(default_exit);
    run.finalize(status, exit_code)?;
    // `--run` may name the session's active run. Clear the pointer only when
    // it still points at the run we just finalized; ending one run must not
    // forget a different active run in the same session.
    if get_active_run(&ctx.paths, session_id.as_deref())?
        .is_some_and(|active| active.run_id == run_id)
    {
        clear_active_run(&ctx.paths, session_id.as_deref())?;
    }
    let report = serde_json::to_value(&run.report)?;
    if status != RunStatus::Passed {
        let code = if status == RunStatus::Partial {
            ErrorCode::PartialFailure
        } else {
            ErrorCode::CommandFailed
        };
        return Err(ForgeError::new(
            code,
            format!(
                "run {run_id} finalized as {:?} with {} failed step(s)",
                status, failed_steps
            ),
        )
        .with_context("report", report)
        .with_context_string("report_path", run.report_path().to_string_lossy())
        .with_context_string("run_id", &run_id)
        .with_suggestion("Inspect `report.json` and the failure artifacts before retrying.")
        .with_exit_code(exit_code));
    }
    Ok(success(
        "run.end",
        report,
        format!(
            "Run {run_id} finalized as {:?} (exit {}).\nReport: {}\n",
            status,
            exit_code,
            run.report_path().display()
        ),
    )
    .with_optional_session(session_id)
    .with_run(run_id))
}

async fn run_status_command(ctx: &CliContext) -> Result<CommandSuccess> {
    let (run_id, session_id, _) = resolve_active_run(ctx)?;
    let run = RunContext::open(&ctx.paths.artifacts_dir, &run_id, ctx.redactor())?;
    let summary = summary_json(&run.report, &run.dir);
    Ok(
        success("run.status", summary, report_human(&run.report, &run.dir))
            .with_optional_session(session_id)
            .with_run(run_id),
    )
}

async fn run_exec(ctx: &CliContext, args: &RunExecArgs) -> Result<CommandSuccess> {
    let session = ctx.require_session()?;
    let device = ctx.resolve_device(Some(&session)).await?;
    let mut options =
        androidforge_automation::ExternalRunOptions::new(args.program.clone(), args.name.clone());
    options.timeout = ctx.parse_timeout(
        args.timeout.as_deref(),
        ctx.config.file.timeouts.command_secs,
    )?;
    options.capture_logcat = args.capture_logcat;
    options.capture_screen = args.capture_screen;
    options.trace = ctx.trace;
    options.package = ctx.config.package().map(str::to_string);
    execute_in_run!(
        ctx,
        "run.exec",
        Some("run exec"),
        Some(&session),
        Some(&device),
        false,
        |run| async {
            let app = ctx.app_manager()?;
            let ui = ctx.ui_manager()?;
            let result = androidforge_automation::run_external(
                &app.adb,
                &app,
                &ui,
                &session,
                run,
                &ctx.paths.project_root,
                &options,
            )
            .await?;
            if !result.success {
                return Err(ForgeError::new(
                    if result.timed_out {
                        ErrorCode::CommandTimeout
                    } else {
                        ErrorCode::CommandFailed
                    },
                    format!(
                        "external command '{}' {}",
                        result.command,
                        if result.timed_out {
                            "timed out"
                        } else {
                            "failed"
                        }
                    ),
                )
                .with_context(
                    "external_result",
                    serde_json::to_value(&result).unwrap_or(serde_json::Value::Null),
                )
                .with_artifacts(result.artifacts.clone())
                .with_suggestion("Inspect stdout/stderr artifacts and the run report.")
                .session(session.id.clone())
                .device(device.serial.clone()));
            }
            Ok(success(
                "run.exec",
                serde_json::to_value(&result)?,
                format!(
                    "External command completed in {}ms (exit {}).\n",
                    result.duration_ms,
                    result
                        .exit_code
                        .map(|code| code.to_string())
                        .unwrap_or_else(|| "unknown".to_string())
                ),
            )
            .with_artifacts(result.artifacts)
            .with_session(session.id.clone())
            .with_device(device.serial.clone()))
        },
    )
    .await
}

pub async fn report(ctx: &CliContext, command: &ReportCommand) -> Result<CommandSuccess> {
    match command {
        ReportCommand::List {
            limit,
            all,
            tags,
            since,
        } => {
            let scope = resolve_report_scope(ctx, Some(tags), since.as_deref())?;
            let mut runs: Vec<(androidforge_core::run::RunSummary, PathBuf)> = if *all {
                let mut merged: BTreeMap<String, (androidforge_core::run::RunSummary, PathBuf)> =
                    BTreeMap::new();
                for root in candidate_artifact_roots(ctx) {
                    for run in list_runs(&root).unwrap_or_default() {
                        let path = root.join(&run.path);
                        merged.entry(run.run_id.clone()).or_insert((run, path));
                    }
                }
                merged.into_values().collect()
            } else {
                let root = &ctx.paths.artifacts_dir;
                list_runs(root)?
                    .into_iter()
                    .map(|run| {
                        let path = root.join(&run.path);
                        (run, path)
                    })
                    .collect()
            };
            // RunSummary does not carry scope fields, so apply the same filter
            // the latest-run resolver uses to the stored report itself.
            runs.retain(|(_, path)| {
                read_json::<RunReport>(&path.join("report.json"))
                    .is_ok_and(|report| scope.matches(&report))
            });
            runs.sort_by(|(left, _), (right, _)| {
                right
                    .started_at
                    .cmp(&left.started_at)
                    .then_with(|| right.run_id.cmp(&left.run_id))
            });
            let total = runs.len();
            let mut human = String::new();
            if total == 0 {
                human.push_str("No runs found.\n");
            } else {
                human.push_str(&format!(
                    "{} run(s) in {}{}\n",
                    total,
                    if *all {
                        "all discovered artifact stores".to_string()
                    } else {
                        ctx.paths.artifacts_dir.join("runs").display().to_string()
                    },
                    scope.describe()
                ));
                for (run, _) in runs.iter().take(*limit) {
                    human.push_str(&format!(
                        "  {}  {:?}  failed={}  {}\n",
                        run.run_id, run.status, run.failed_steps, run.command
                    ));
                }
            }
            let runs = runs
                .into_iter()
                .take(*limit)
                .map(|(run, _)| run)
                .collect::<Vec<_>>();
            Ok(success(
                "report.list",
                serde_json::json!({
                    "count": total,
                    "limit": limit,
                    "all": all,
                    "tags": scope.tags,
                    "since": scope.since_rfc3339,
                    "runs": runs,
                }),
                human,
            ))
        }
        ReportCommand::Show { run } => {
            let dir = resolve_report_dir(ctx, run)?;
            let report: RunReport = androidforge_core::util::read_json(&dir.join("report.json"))?;
            Ok(success(
                "report.show",
                serde_json::to_value(&report)?,
                report_human(&report, &dir),
            ))
        }
        ReportCommand::Path { run } => {
            let dir = resolve_report_dir(ctx, run)?;
            Ok(success(
                "report.path",
                serde_json::json!({
                    "run_id": dir.file_name().map(|name| name.to_string_lossy().into_owned()),
                    "path": dir,
                    "report": dir.join("report.json"),
                    "manifest": dir.join("manifest.json"),
                    "metadata": dir.join("metadata.json"),
                }),
                format!("{}\n", dir.display()),
            ))
        }
        ReportCommand::Prune(args) => prune(ctx, args).await,
        ReportCommand::Reconcile(args) => reconcile(ctx, args).await,
        ReportCommand::Compare(args) => compare(ctx, args).await,
        ReportCommand::Flaky(args) => flaky(ctx, args).await,
        ReportCommand::Explain(args) => explain(ctx, args).await,
        ReportCommand::History(args) => report_history(ctx, args).await,
        ReportCommand::Recurrences(args) => report_recurrences(ctx, args).await,
        ReportCommand::Bundle(args) => bundle_or_export(ctx, args).await,
        ReportCommand::Export(args) => export_command(ctx, args).await,
        ReportCommand::Repro(args) => report_repro(ctx, args).await,
        ReportCommand::Import { command } => match command {
            crate::cli::ReportImportCommand::Junit { paths } => {
                import_junit_report(ctx, paths).await
            }
        },
    }
}

async fn import_junit_report(
    ctx: &CliContext,
    inputs: &[std::path::PathBuf],
) -> Result<CommandSuccess> {
    let files = collect_junit_files(ctx, inputs)?;
    let active = resolve_optional_run(ctx)?;
    if ctx.dry_run {
        return Ok(success(
            "report.import.junit",
            serde_json::json!({"dry_run": true, "files": files}),
            format!("Would import {} JUnit XML file(s).\n", files.len()),
        ));
    }
    let mut implicit = false;
    let mut run = if let Some(run_id) = &active {
        RunContext::open(&ctx.paths.artifacts_dir, run_id, ctx.redactor())?
    } else {
        let mut options = RunOptions::new(
            ctx.paths.artifacts_dir.clone(),
            ctx.paths.project_root.clone(),
            ctx.config.project_name(),
            "report.import.junit",
        );
        options.name = Some("junit-import".to_string());
        options.project_config = ctx.paths.project_config_path.clone();
        options.build = BuildIdentity {
            package: ctx.config.debug_package().map(str::to_string),
            ..BuildIdentity::default()
        };
        options.tool_versions = tool_versions(ctx);
        implicit = true;
        RunContext::create(options, ctx.redactor())?
    };
    let mut passed = true;
    let mut suites = 0usize;
    let mut tests = 0usize;
    let mut failures = 0usize;
    let mut errors = 0usize;
    let mut skipped = 0usize;
    let mut cases = Vec::new();
    let mut artifacts = Vec::new();
    for file in &files {
        let summary = import_junit(&mut run, file)?;
        passed &= summary.passed;
        suites += summary.suites;
        tests += summary.tests;
        failures += summary.failures;
        errors += summary.errors;
        skipped += summary.skipped;
        cases.extend(summary.cases);
        artifacts.push(summary.artifact);
    }
    let result = serde_json::json!({
        "passed": passed,
        "files": artifacts,
        "suites": suites,
        "tests": tests,
        "failures": failures,
        "errors": errors,
        "skipped": skipped,
        "cases": cases,
    });
    if !passed {
        let error = ForgeError::new(
            ErrorCode::UiAssertionFailed,
            format!("JUnit import reports {failures} failure(s) and {errors} error(s)"),
        )
        .with_context("junit", result.clone())
        .with_artifacts(artifacts.clone())
        .with_suggestion("Inspect the merged run report and the original JUnit XML.")
        .with_context_string("run_id", run.run_id.clone());
        if implicit {
            run.finalize_failure(&error)?;
        }
        return Err(error);
    }
    if implicit {
        run.finalize_pass()?;
    }
    Ok(success(
        "report.import.junit",
        result,
        format!(
            "Imported {tests} JUnit test(s) from {} file(s): {failures} failure(s), {errors} error(s), {skipped} skipped.\n",
            files.len()
        ),
    )
    .with_artifacts(artifacts)
    .with_run(run.run_id))
}

fn collect_junit_files(
    ctx: &CliContext,
    inputs: &[std::path::PathBuf],
) -> Result<Vec<std::path::PathBuf>> {
    let mut files = Vec::new();
    for input in inputs {
        let path = if input.is_absolute() {
            input.clone()
        } else {
            ctx.paths.cwd.join(input)
        };
        if path.is_dir() {
            collect_xml_files(&path, &mut files)?;
        } else if path.is_file() {
            files.push(path);
        } else {
            return Err(ForgeError::new(
                ErrorCode::JunitInvalid,
                format!(
                    "JUnit input {} was not found; pass an XML file or a directory",
                    path.display()
                ),
            )
            .with_suggestion(
                "Gradle writes reports under app/build/test-results/<variant>/ as a directory of XML files.",
            ));
        }
    }
    files.sort();
    files.dedup();
    if files.is_empty() {
        return Err(ForgeError::new(
            ErrorCode::JunitInvalid,
            "no JUnit XML files were found",
        ));
    }
    Ok(files)
}

fn collect_xml_files(
    directory: &std::path::Path,
    files: &mut Vec<std::path::PathBuf>,
) -> Result<()> {
    let entries = std::fs::read_dir(directory).map_err(|error| {
        ForgeError::new(
            ErrorCode::JunitInvalid,
            format!(
                "could not read JUnit directory {}: {error}",
                directory.display()
            ),
        )
    })?;
    for entry in entries {
        let entry = entry.map_err(|error| {
            ForgeError::new(
                ErrorCode::JunitInvalid,
                format!("could not read a JUnit directory entry: {error}"),
            )
        })?;
        let path = entry.path();
        if path.is_dir() {
            collect_xml_files(&path, files)?;
        } else if path.extension().and_then(|value| value.to_str()) == Some("xml") {
            files.push(path);
        }
    }
    Ok(())
}

fn report_age_seconds(started_at: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(started_at)
        .map(|started| {
            chrono::Utc::now()
                .signed_duration_since(started.with_timezone(&chrono::Utc))
                .num_seconds()
        })
        .unwrap_or_default()
}

fn parse_reconcile_outcome(value: Option<&str>) -> Result<(RunStatus, i32, String)> {
    match value.unwrap_or("interrupted") {
        "interrupted" => Ok((
            RunStatus::Interrupted,
            11,
            "run was interrupted before it finalized".to_string(),
        )),
        "cancelled" | "canceled" => Ok((
            RunStatus::Cancelled,
            130,
            "operation was cancelled before the run finalized".to_string(),
        )),
        "timed-out" | "timed_out" | "timeout" => Ok((
            RunStatus::TimedOut,
            124,
            "operation timed out before the run finalized".to_string(),
        )),
        "abandoned" => Ok((
            RunStatus::Abandoned,
            11,
            "run was abandoned without a live owner".to_string(),
        )),
        other => Err(ForgeError::invalid_argument(format!(
            "unknown reconcile outcome '{other}'; use interrupted, cancelled, timed-out or abandoned"
        ))),
    }
}

fn should_auto_reconcile(run: &RunContext) -> Result<Option<String>> {
    let age = report_age_seconds(&run.report.started_at);
    if let Some(pid) = run.metadata.creator_pid {
        if androidforge_process::process_exists(pid) {
            return Ok(None);
        }
        return Ok(Some(format!(
            "creator pid {pid} is no longer running (run age {age}s)"
        )));
    }
    if age > 2 * 60 * 60 {
        return Ok(Some(format!(
            "legacy running report is {age}s old and has no creator pid"
        )));
    }
    Ok(None)
}

async fn reconcile(ctx: &CliContext, args: &ReportReconcileArgs) -> Result<CommandSuccess> {
    if args.run.is_some() && args.latest_running {
        return Err(ForgeError::invalid_argument(
            "choose --run or --latest-running, not both",
        ));
    }
    let explicit = args.run.is_some() || args.latest_running;
    if args.outcome.is_some() && !explicit {
        return Err(
            ForgeError::invalid_argument("--outcome requires --run or --latest-running")
                .with_suggestion(
                    "Run without --outcome to reconcile only runs whose creator process is gone.",
                ),
        );
    }
    let (target_status, exit_code, default_reason) =
        parse_reconcile_outcome(args.outcome.as_deref())?;
    let summaries = list_runs(&ctx.paths.artifacts_dir)?;
    let targets: Vec<(String, Option<String>)> = if let Some(spec) = &args.run {
        vec![(spec.clone(), None)]
    } else if args.latest_running {
        summaries
            .iter()
            .filter(|run| run.status == RunStatus::Running)
            .max_by(|left, right| left.started_at.cmp(&right.started_at))
            .map(|run| vec![(run.run_id.clone(), None)])
            .unwrap_or_default()
    } else {
        summaries
            .iter()
            .filter(|run| run.status == RunStatus::Running)
            .map(|run| (run.run_id.clone(), None))
            .collect()
    };

    let mut changed = Vec::new();
    let mut skipped = Vec::new();
    for (spec, _) in targets {
        let dir = match resolve_report_dir(ctx, &spec) {
            Ok(dir) => dir,
            Err(error) if args.run.is_some() => return Err(error),
            Err(error) => {
                skipped.push(serde_json::json!({
                    "target": spec,
                    "reason": error.message().to_string(),
                }));
                continue;
            }
        };
        let mut run = match RunContext::open_dir(dir, ctx.redactor()) {
            Ok(run) => run,
            Err(error) => {
                skipped.push(serde_json::json!({
                    "target": spec,
                    "reason": error.message().to_string(),
                }));
                continue;
            }
        };
        if run.report.status != RunStatus::Running {
            skipped.push(serde_json::json!({
                "target": run.run_id,
                "reason": format!("run is already {:?}", run.report.status),
            }));
            continue;
        }
        let reason = if explicit {
            default_reason.clone()
        } else {
            match should_auto_reconcile(&run)? {
                Some(reason) => reason,
                None => {
                    skipped.push(serde_json::json!({
                        "target": run.run_id,
                        "reason": "creator process is still alive; not reconciling automatically",
                    }));
                    continue;
                }
            }
        };
        let previous = run.report.status;
        if !ctx.dry_run {
            run.add_note(format!(
                "reconciled as {}: {reason}",
                format!("{target_status:?}").to_lowercase()
            ));
            run.finalize_with_reason(target_status, exit_code, &reason)?;
        }
        changed.push(serde_json::json!({
            "run_id": run.run_id,
            "previous_status": previous,
            "status": target_status,
            "reason": reason,
            "dry_run": ctx.dry_run,
        }));
    }
    let result = serde_json::json!({
        "dry_run": ctx.dry_run,
        "reconciled": changed,
        "skipped": skipped,
        "scanned": summaries.len(),
    });
    let human = format!(
        "{} {} running run(s); {} skipped; {} scanned.\n",
        if ctx.dry_run {
            "Would reconcile"
        } else {
            "Reconciled"
        },
        changed.len(),
        skipped.len(),
        summaries.len()
    );
    Ok(success("report.reconcile", result, human))
}

async fn compare(ctx: &CliContext, args: &ReportCompareArgs) -> Result<CommandSuccess> {
    let budget = build_compare_budget(args)?;
    if args.fail_on_regression && budget.is_none() {
        return Err(ForgeError::invalid_argument(
            "--fail-on-regression requires a budget threshold; pass --budget or a --max-* flag",
        ));
    }
    let scope = resolve_report_scope(ctx, Some(&args.tags), args.since.as_deref())?;
    let current_dir = resolve_report_dir(ctx, &args.run)?;
    let current = RunContext::open_dir(current_dir, ctx.redactor())?;
    let baseline_id = if let Some(baseline) = &args.baseline {
        baseline.clone()
    } else {
        let root = &ctx.paths.artifacts_dir;
        let mut candidates = Vec::new();
        for summary in list_runs(root)? {
            if summary.run_id == current.run_id
                || summary.status == RunStatus::Running
                || summary.project != current.report.project
                || summary.command != current.report.command
            {
                continue;
            }
            let path = root.join(&summary.path);
            let Ok(report) = read_json::<RunReport>(&path.join("report.json")) else {
                continue;
            };
            if scope.matches(&report) {
                candidates.push(summary);
            }
        }
        candidates
            .iter()
            .find(|run| run.status == RunStatus::Passed)
            .or_else(|| candidates.first())
            .map(|run| run.run_id.clone())
            .ok_or_else(|| {
                ForgeError::new(
                    ErrorCode::InvalidArgument,
                    format!(
                        "no compatible baseline run found for {} ({}){}",
                        current.report.project,
                        current.report.command,
                        scope.describe()
                    ),
                )
                .with_suggestion(
                    "Pass --baseline <run>, relax the filters, or run the same scenario again.",
                )
            })?
    };
    let baseline_dir = resolve_report_dir(ctx, &baseline_id)?;
    let baseline = RunContext::open_dir(baseline_dir, ctx.redactor())?;
    let comparison = match &budget {
        Some(budget) => compare_with_budget(&current.report, &baseline.report, budget),
        None => compare_reports(&current.report, &baseline.report),
    };
    let mut human = format!(
        "Compared {} with baseline {}\nstatus: {} -> {}\nduration: {}ms -> {}ms ({:+}ms)\nnew failures: {}\nresolved failures: {}\n",
        comparison.current_run_id,
        comparison.baseline_run_id,
        format!("{:?}", comparison.baseline_status).to_lowercase(),
        format!("{:?}", comparison.current_status).to_lowercase(),
        comparison.baseline_duration_ms,
        comparison.current_duration_ms,
        comparison.duration_delta_ms,
        if comparison.new_failures.is_empty() {
            "none".to_string()
        } else {
            comparison.new_failures.join(", ")
        },
        if comparison.resolved_failures.is_empty() {
            "none".to_string()
        } else {
            comparison.resolved_failures.join(", ")
        }
    );
    if comparison.budget.is_some() {
        human.push_str(&format!(
            "budget: {} of {} check(s) passed\n",
            comparison
                .budget_checks
                .iter()
                .filter(|check| check.passed)
                .count(),
            comparison.budget_checks.len()
        ));
        for violation in &comparison.budget_violations {
            human.push_str(&format!(
                "  VIOLATION {}: {}\n",
                violation.metric, violation.reason
            ));
        }
    }
    if args.fail_on_regression && !comparison.budget_violations.is_empty() {
        return Err(ForgeError::new(
            ErrorCode::PerformanceRegression,
            format!(
                "{} performance budget violation(s) comparing {} with {}",
                comparison.budget_violations.len(),
                comparison.current_run_id,
                comparison.baseline_run_id
            ),
        )
        .with_context("comparison", serde_json::to_value(&comparison)?)
        .with_context(
            "budget_violations",
            serde_json::to_value(&comparison.budget_violations)?,
        )
        .with_context_string("run_id", &comparison.current_run_id)
        .with_context_string("baseline_run_id", &comparison.baseline_run_id)
        .with_suggestion(
            "Inspect error.context.budget_checks and the stored performance evidence.",
        ));
    }
    Ok(success(
        "report.compare",
        serde_json::to_value(&comparison)?,
        human,
    ))
}

async fn flaky(ctx: &CliContext, args: &ReportFlakyArgs) -> Result<CommandSuccess> {
    let summaries = list_runs(&ctx.paths.artifacts_dir)?;
    let mut reports = Vec::new();
    for summary in summaries.into_iter().take(args.limit.max(1)) {
        if let Ok(run) = RunContext::open(&ctx.paths.artifacts_dir, &summary.run_id, ctx.redactor())
        {
            reports.push(run.report);
        }
    }
    let report = analyze_flaky(&reports, args.min_runs);
    let human = format!(
        "Analyzed {} run(s); {} flaky step(s).\n{}",
        report.runs_analyzed,
        report
            .steps
            .iter()
            .filter(|step| step.classification == "flaky")
            .count(),
        report
            .steps
            .iter()
            .filter(|step| step.classification == "flaky")
            .map(|step| format!(
                "  {}: {} ({}/{} failed, {} executions)\n",
                step.step_name, step.command, step.failures, step.executions, step.executions
            ))
            .collect::<String>()
    );
    Ok(success(
        "report.flaky",
        serde_json::to_value(&report)?,
        human,
    ))
}

fn load_reports_for_memory(ctx: &CliContext, include_all: bool) -> (Vec<RunReport>, usize) {
    let mut reports: BTreeMap<String, RunReport> = BTreeMap::new();
    let mut unreadable = 0usize;
    let roots = if include_all {
        candidate_artifact_roots(ctx)
    } else {
        vec![ctx.paths.artifacts_dir.clone()]
    };
    for root in roots {
        let runs_dir = root.join("runs");
        let Ok(entries) = std::fs::read_dir(&runs_dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path().join("report.json");
            if !path.is_file() {
                continue;
            }
            match androidforge_core::util::read_json::<RunReport>(&path) {
                Ok(report) => {
                    reports.entry(report.run_id.clone()).or_insert(report);
                }
                Err(_) => unreadable += 1,
            }
        }
    }
    (reports.into_values().collect(), unreadable)
}

fn parse_recurrence_status(value: Option<&str>) -> Result<Option<RecurrenceStatus>> {
    match value {
        None => Ok(None),
        Some("new") => Ok(Some(RecurrenceStatus::New)),
        Some("recurring") => Ok(Some(RecurrenceStatus::Recurring)),
        Some("regressed") => Ok(Some(RecurrenceStatus::Regressed)),
        Some("unknown") => Ok(Some(RecurrenceStatus::Unknown)),
        Some(other) => Err(ForgeError::invalid_argument(format!(
            "unknown recurrence status '{other}'; use new, recurring, regressed or unknown"
        ))),
    }
}

async fn report_history(ctx: &CliContext, args: &ReportHistoryArgs) -> Result<CommandSuccess> {
    if !args.fingerprint.starts_with("sha256:") {
        return Err(ForgeError::invalid_argument(
            "fingerprints use the form sha256:<hex>; run `report explain` to obtain one",
        ));
    }
    let (reports, unreadable) = load_reports_for_memory(ctx, false);
    let history = build_history(&reports, unreadable);
    let Some(entry) = find_fingerprint_in_project(
        &history,
        &args.fingerprint,
        &ctx.paths.project_root.to_string_lossy(),
    ) else {
        let candidates = history
            .fingerprints
            .iter()
            .take(5)
            .map(|entry| entry.fingerprint.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(ForgeError::new(
            ErrorCode::InvalidArgument,
            format!(
                "fingerprint {} was not found in {} scanned local run(s)",
                args.fingerprint, history.scanned_runs
            ),
        )
        .with_context("available_fingerprints", serde_json::json!(candidates))
        .with_suggestion(
            "Run `androidforge report explain <run> --json` to read the stored fingerprint.",
        )
        .with_suggestion("Run `androidforge report recurrences --json` to list known failures."));
    };
    let mut entry = entry.clone();
    entry.occurrences.reverse();
    entry.occurrences.truncate(args.limit.max(1));
    let human = format!(
        "Fingerprint {}\nstatus: {}\ncategory: {}\noccurrences: {}\nfirst seen: {}\nlast seen: {}\ncurrently resolved: {}\n\n{}",
        entry.fingerprint,
        entry.status.as_str(),
        entry.category,
        entry.occurrence_count,
        entry.first_seen,
        entry.last_seen,
        entry.currently_resolved,
        entry
            .occurrences
            .iter()
            .map(|occurrence| format!(
                "  {}  {:?}  {}  {}\n",
                occurrence.started_at,
                occurrence.run_status,
                occurrence.run_id,
                occurrence.failed_step.as_deref().unwrap_or("-")
            ))
            .collect::<String>()
    );
    Ok(success(
        "report.history",
        serde_json::json!({
            "scanned_runs": history.scanned_runs,
            "unreadable_runs": history.unreadable_runs,
            "fingerprint": entry,
        }),
        human,
    ))
}

async fn report_recurrences(
    ctx: &CliContext,
    args: &ReportRecurrencesArgs,
) -> Result<CommandSuccess> {
    let status = parse_recurrence_status(args.status.as_deref())?;
    let since_rfc3339 = match &args.since {
        Some(value) => {
            let duration = parse_duration(value).map_err(ForgeError::invalid_argument)?;
            let since = chrono::Utc::now()
                - chrono::Duration::from_std(duration).map_err(|_| {
                    ForgeError::invalid_argument("--since is outside the supported range")
                })?;
            Some(since.to_rfc3339())
        }
        None => None,
    };
    let (reports, unreadable) = load_reports_for_memory(ctx, args.all_projects);
    let history = build_history(&reports, unreadable);
    let filtered = filter_history(
        &history,
        &RecurrenceFilter {
            project_root: if args.all_projects {
                args.project_root.clone()
            } else {
                Some(
                    args.project_root
                        .clone()
                        .unwrap_or_else(|| ctx.paths.project_root.to_string_lossy().into_owned()),
                )
            },
            package: args.package.clone(),
            fingerprint: None,
            device: args.device.clone(),
            app_version: args.app_version.clone(),
            since_rfc3339,
            status,
        },
    );
    let total = filtered.fingerprints.len();
    let counts =
        filtered
            .fingerprints
            .iter()
            .fold(BTreeMap::<&str, usize>::new(), |mut counts, entry| {
                *counts.entry(entry.status.as_str()).or_default() += 1;
                counts
            });
    let unresolved = filtered
        .fingerprints
        .iter()
        .filter(|entry| !entry.currently_resolved)
        .count();
    let mut entries = filtered.fingerprints;
    entries.truncate(args.limit.max(1));
    let human = format!(
        "Analyzed {} local run(s) ({} failed, {} unreadable).\n{} fingerprint(s): {} new, {} recurring, {} regressed, {} unknown; {} currently unresolved.\n{}",
        filtered.scanned_runs,
        filtered.failed_runs,
        filtered.unreadable_runs,
        total,
        counts.get("new").copied().unwrap_or(0),
        counts.get("recurring").copied().unwrap_or(0),
        counts.get("regressed").copied().unwrap_or(0),
        counts.get("unknown").copied().unwrap_or(0),
        unresolved,
        entries
            .iter()
            .map(|entry| format!(
                "  {}  {}  x{}  {}{}\n",
                entry.status.as_str(),
                entry.fingerprint,
                entry.occurrence_count,
                entry
                    .package
                    .as_deref()
                    .or(Some(entry.category.as_str()))
                    .unwrap_or("-"),
                if entry.currently_resolved {
                    "  (resolved)"
                } else {
                    ""
                }
            ))
            .collect::<String>()
    );
    Ok(success(
        "report.recurrences",
        serde_json::json!({
            "scanned_runs": filtered.scanned_runs,
            "failed_runs": filtered.failed_runs,
            "unreadable_runs": filtered.unreadable_runs,
            "count": total,
            "returned": entries.len(),
            "unresolved": unresolved,
            "counts": counts,
            "fingerprints": entries,
        }),
        human,
    ))
}

async fn prune(ctx: &CliContext, args: &crate::cli::ReportPruneArgs) -> Result<CommandSuccess> {
    if !ctx.yes && !ctx.dry_run {
        return Err(ForgeError::new(
            ErrorCode::InvalidArgument,
            "pruning run artifacts is destructive; pass --yes",
        )
        .with_suggestion("Use --dry-run to preview which runs would be deleted."));
    }
    let runs = list_runs(&ctx.paths.artifacts_dir)?;
    // Never prune the currently active run: its pointer may be global or
    // per-session; the running-status check below covers per-session runs
    // the global lookup cannot see, and this covers the global pointer.
    let active_run_id = get_active_run(&ctx.paths, None)
        .ok()
        .flatten()
        .map(|active| active.run_id);
    let keep_last = args.keep_last.unwrap_or(0);
    let older_than = match &args.older_than {
        Some(value) => parse_duration(value).map_err(ForgeError::invalid_argument)?,
        None => Duration::from_secs(u64::from(ctx.config.file.project.retention_days) * 86_400),
    };
    let now = chrono::Utc::now();
    let mut removable = Vec::new();
    for (index, run) in runs.iter().enumerate() {
        if index < keep_last {
            continue;
        }
        if run.status == RunStatus::Running {
            continue;
        }
        if active_run_id.as_deref() == Some(run.run_id.as_str()) {
            continue;
        }
        let age = chrono::DateTime::parse_from_rfc3339(&run.started_at)
            .map(|started| now.signed_duration_since(started.with_timezone(&chrono::Utc)))
            .map(|duration| duration.to_std().unwrap_or_default())
            .unwrap_or_default();
        if age >= older_than {
            removable.push(run.clone());
        }
    }
    // Validate every deletion target before deleting anything: the recorded
    // run.path must canonicalize inside the artifacts directory. A tampered
    // report.json must not turn prune into an arbitrary recursive delete.
    let base = std::fs::canonicalize(&ctx.paths.artifacts_dir).map_err(|error| {
        ForgeError::new(
            ErrorCode::ArtifactWriteFailed,
            format!("could not canonicalize artifacts dir: {error}"),
        )
    })?;
    // The deletion target must be a DIRECT child of the canonical runs
    // directory: the artifacts root or the runs root itself (reachable via
    // a planted symlink) must never be a prune target.
    let runs_base = std::fs::canonicalize(base.join("runs")).unwrap_or_else(|_| base.join("runs"));
    let mut validated: Vec<(String, std::path::PathBuf)> = Vec::new();
    let mut unsafe_paths: Vec<String> = Vec::new();
    let mut missing_paths: Vec<String> = Vec::new();
    for run in &removable {
        let candidate = ctx.paths.artifacts_dir.join(&run.path);
        match std::fs::canonicalize(&candidate) {
            Ok(canonical) if canonical.parent() == Some(runs_base.as_path()) => {
                fn contains_symlink(dir: &Path, depth: usize) -> bool {
                    // Fail closed: depth exhaustion or an unreadable subtree
                    // is unsafe, never "safe".
                    if depth > 8 {
                        return true;
                    }
                    let Ok(entries) = std::fs::read_dir(dir) else {
                        return true;
                    };
                    for entry in entries.flatten() {
                        let Ok(ft) = entry.file_type() else { continue };
                        if ft.is_symlink() {
                            return true;
                        }
                        if ft.is_dir() && contains_symlink(&entry.path(), depth + 1) {
                            return true;
                        }
                    }
                    false
                }
                if contains_symlink(&canonical, 0) {
                    unsafe_paths.push(run.run_id.clone());
                } else {
                    validated.push((run.run_id.clone(), canonical));
                }
            }
            Ok(_) => unsafe_paths.push(run.run_id.clone()),
            Err(_) => missing_paths.push(run.run_id.clone()),
        }
    }
    if !unsafe_paths.is_empty() && !ctx.dry_run {
        return Err(ForgeError::new(
            ErrorCode::InvalidArgument,
            "refusing to prune runs whose recorded paths escape the artifacts directory",
        )
        .with_context("unsafe_run_ids", serde_json::json!(unsafe_paths))
        .with_suggestion("Inspect the affected report.json files; their recorded paths were tampered with or moved."));
    }
    let mut deleted = Vec::new();
    for (run_id, path) in &validated {
        if !ctx.dry_run {
            std::fs::remove_dir_all(path).map_err(|error| {
                ForgeError::new(
                    ErrorCode::ArtifactWriteFailed,
                    format!("could not delete {}: {error}", path.display()),
                )
            })?;
        }
        deleted.push(run_id.clone());
    }
    let result = serde_json::json!({
        "dry_run": ctx.dry_run,
        "deleted_runs": deleted,
        "kept_runs": runs.len().saturating_sub(deleted.len()),
        "unsafe_paths": unsafe_paths,
        "missing_paths": missing_paths,
        "older_than_seconds": older_than.as_secs(),
        "keep_last": keep_last,
    });
    Ok(success(
        "report.prune",
        result,
        format!(
            "{} {} run(s); {} kept.\n",
            if ctx.dry_run {
                "Would delete"
            } else {
                "Deleted"
            },
            deleted.len(),
            runs.len().saturating_sub(removable.len())
        ),
    ))
}

/// Resolve a run in the current artifacts directory, then fall back to
/// project-local `.artifacts/runs` directories. Conformance runs live under the
/// adapter's project root; agents often inspect them from the repository root
/// without repeating `--project`.
fn candidate_artifact_roots(ctx: &CliContext) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    roots.push(ctx.paths.artifacts_dir.clone());
    collect_artifact_roots(&ctx.paths.project_root, 0, &mut roots);
    collect_artifact_roots(&ctx.paths.cwd, 0, &mut roots);
    for start in [&ctx.paths.project_root, &ctx.paths.cwd] {
        let mut current = start.parent();
        for _ in 0..4 {
            let Some(parent) = current else {
                break;
            };
            collect_artifact_roots(parent, 0, &mut roots);
            current = parent.parent();
        }
    }
    roots.sort();
    roots.dedup();
    roots
}

fn same_project_scope(left: &str, right: &str) -> bool {
    let normalize = |value: &str| {
        let normalized = value.replace('\\', "/");
        let trimmed = normalized.trim_end_matches('/');
        if cfg!(windows) {
            trimmed.to_ascii_lowercase()
        } else {
            trimmed.to_string()
        }
    };
    normalize(left) == normalize(right)
}

/// Filters applied when resolving `latest` / `latest-failure`, listing reports
/// and selecting a comparison baseline.
///
/// Every field is optional: an absent session id, serial, tag list or `since`
/// means the selection stays project-wide, which preserves the 1.0.0 default
/// behavior. `tags` uses AND semantics — a run must carry every requested tag.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(crate) struct ReportScope {
    pub session_id: Option<String>,
    pub device_serial: Option<String>,
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_rfc3339: Option<String>,
}

impl ReportScope {
    /// Build a scope from the globally selected session/serial plus explicit
    /// `--tag` and `--since` values supplied by the calling command.
    pub(crate) fn from_context(
        ctx: &CliContext,
        tags: Option<&[String]>,
        since: Option<&str>,
    ) -> Result<Self> {
        let device_serial = ctx
            .serial_arg
            .as_deref()
            .map(str::trim)
            .filter(|serial| !serial.is_empty())
            .map(str::to_string)
            .or_else(|| {
                std::env::var("ANDROIDFORGE_SERIAL")
                    .ok()
                    .map(|serial| serial.trim().to_string())
                    .filter(|serial| !serial.is_empty())
            });
        Ok(Self {
            session_id: ctx.session_id()?,
            device_serial,
            tags: tags
                .map(validate_report_tags)
                .transpose()?
                .unwrap_or_default(),
            since_rfc3339: parse_since_filter(since)?,
        })
    }

    fn matches(&self, report: &RunReport) -> bool {
        let started_after = match &self.since_rfc3339 {
            None => true,
            Some(since) => {
                let Some(started) = chrono::DateTime::parse_from_rfc3339(&report.started_at).ok()
                else {
                    return false;
                };
                let Some(since) = chrono::DateTime::parse_from_rfc3339(since).ok() else {
                    return false;
                };
                started >= since
            }
        };
        started_after
            && self
                .session_id
                .as_ref()
                .is_none_or(|session| report.session_id.as_deref() == Some(session.as_str()))
            && self
                .device_serial
                .as_ref()
                .is_none_or(|serial| report.device_serial.as_deref() == Some(serial.as_str()))
            && self
                .tags
                .iter()
                .all(|tag| report.tags.iter().any(|candidate| candidate == tag))
    }

    fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(session) = &self.session_id {
            parts.push(format!("session {session}"));
        }
        if let Some(serial) = &self.device_serial {
            parts.push(format!("device {serial}"));
        }
        if !self.tags.is_empty() {
            parts.push(format!("tags [{}]", self.tags.join(", ")));
        }
        if let Some(since) = &self.since_rfc3339 {
            parts.push(format!("since {since}"));
        }
        if parts.is_empty() {
            String::new()
        } else {
            format!(" (scope: {})", parts.join(", "))
        }
    }
}

/// Single entry point for report selection filters. All call sites (list,
/// explain, bundle and compare baseline selection) share this resolver.
pub(crate) fn resolve_report_scope(
    ctx: &CliContext,
    tags: Option<&[String]>,
    since: Option<&str>,
) -> Result<ReportScope> {
    ReportScope::from_context(ctx, tags, since)
}

/// Resolve `latest` and `latest-failure` consistently for reports and bundles.
/// Only runs whose recorded `project_root` matches the selected project are
/// eligible, so one app can never receive another app's evidence. A non-empty
/// [`ReportScope`] narrows the candidates further by session, device and tags.
pub(crate) fn resolve_latest_run_dir(
    ctx: &CliContext,
    failures_only: bool,
    scope: &ReportScope,
) -> Result<PathBuf> {
    let project_root = ctx.paths.project_root.to_string_lossy().into_owned();
    let mut runs: Vec<(androidforge_core::run::RunSummary, PathBuf)> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for root in candidate_artifact_roots(ctx) {
        let Ok(summaries) = list_runs(&root) else {
            continue;
        };
        for summary in summaries {
            if !summary.status.is_terminal() || !seen.insert(summary.run_id.clone()) {
                continue;
            }
            let path = root.join(&summary.path);
            let report_path = path.join("report.json");
            let Ok(report) = androidforge_core::util::read_json::<RunReport>(&report_path) else {
                continue;
            };
            if !same_project_scope(&report.project_root, &project_root) || !scope.matches(&report) {
                continue;
            }
            runs.push((summary, path));
        }
    }
    let detail = scope.describe();
    if runs.is_empty() {
        return Err(ForgeError::new(
            ErrorCode::InvalidArgument,
            format!("no completed AndroidForge runs exist for project {project_root}{detail}"),
        )
        .with_suggestion("Run a command that creates a run report for this project first.")
        .with_suggestion("Pass --project <dir> to select another project."));
    }
    if let Some(selected) = select_latest_run(runs, failures_only) {
        return Ok(selected);
    }
    Err(ForgeError::new(
        ErrorCode::InvalidArgument,
        format!("no failed AndroidForge runs exist for project {project_root}{detail}"),
    )
    .with_suggestion("Use `latest` to inspect the newest completed run."))
}

fn select_latest_run(
    mut runs: Vec<(androidforge_core::run::RunSummary, PathBuf)>,
    failures_only: bool,
) -> Option<PathBuf> {
    runs.sort_by(|(left, _), (right, _)| {
        left.started_at
            .cmp(&right.started_at)
            .then_with(|| left.run_id.cmp(&right.run_id))
    });
    let selected = if failures_only {
        runs.iter()
            .rev()
            .find(|(summary, _)| summary.status != RunStatus::Passed)
    } else {
        runs.last()
    };
    selected.map(|(_, path)| path.clone())
}

fn resolve_report_dir(ctx: &CliContext, spec: &str) -> Result<PathBuf> {
    let original = match resolve_run_dir(&ctx.paths.artifacts_dir, spec) {
        Ok(dir) => return Ok(dir),
        Err(error) => error,
    };
    if Path::new(spec).is_dir() {
        return Err(original);
    }
    let roots = candidate_artifact_roots(ctx);
    let mut matches = Vec::new();
    for root in &roots {
        if let Ok(dir) = resolve_run_dir(root, spec)
            && !matches.contains(&dir)
        {
            matches.push(dir);
        }
    }
    match matches.len() {
        0 => Err(original.with_suggestion(
            "If the run belongs to a configured project, pass --project <dir> or run from that project.",
        )),
        1 => Ok(matches.remove(0)),
        _ if spec == "latest" => {
            matches.sort_by_key(|path| run_dir_name(path));
            Ok(matches.pop().expect("non-empty matches"))
        }
        _ => {
            let candidates = matches
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ");
            Err(ForgeError::new(
                ErrorCode::InvalidArgument,
                format!("run '{spec}' exists in more than one project: {candidates}"),
            )
            .with_suggestion("Pass --project <dir> to choose the project."))
        }
    }
}

fn run_dir_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn collect_artifact_roots(root: &Path, depth: usize, roots: &mut Vec<PathBuf>) {
    if depth > 3 {
        return;
    }
    let artifacts = root.join(".artifacts");
    if artifacts.join("runs").is_dir() {
        roots.push(artifacts);
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.')
            || matches!(
                name.as_ref(),
                "target" | "node_modules" | "build" | "dist" | "vendor" | "crates" | "src"
            )
        {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            collect_artifact_roots(&path, depth + 1, roots);
        }
    }
}

fn resolve_active_run(ctx: &CliContext) -> Result<(String, Option<String>, Option<String>)> {
    let session_id = ctx.session_id()?;
    if let Some(run) = &ctx.run_arg {
        return Ok((run.clone(), session_id.clone(), session_id));
    }
    if let Ok(run) = std::env::var("ANDROIDFORGE_RUN_ID")
        && !run.trim().is_empty()
    {
        return Ok((run, session_id.clone(), session_id));
    }
    let active = get_active_run(&ctx.paths, session_id.as_deref())?.ok_or_else(|| {
        ForgeError::new(ErrorCode::InvalidArgument, "no active run was found")
            .with_suggestion("Start one with `androidforge run start --name <name>`.")
            .with_suggestion("Or set ANDROIDFORGE_RUN_ID.")
    })?;
    Ok((active.run_id, session_id.clone(), session_id))
}

fn resolve_optional_run(ctx: &CliContext) -> Result<Option<String>> {
    if let Some(run) = &ctx.run_arg {
        return Ok(Some(run.clone()));
    }
    if let Ok(run) = std::env::var("ANDROIDFORGE_RUN_ID")
        && !run.trim().is_empty()
    {
        return Ok(Some(run));
    }
    let session_id = ctx.session_id()?;
    let Some(active) = get_active_run(&ctx.paths, session_id.as_deref())? else {
        return Ok(None);
    };
    // A crashed or externally finalized run can leave a pointer behind. Do not
    // make every later command fail against a finished run: clear the stale
    // pointer and let the command start an implicit run instead.
    let report_path = ctx.paths.run_dir(&active.run_id).join("report.json");
    if let Ok(report) = androidforge_core::util::read_json::<RunReport>(&report_path)
        && report.status != RunStatus::Running
    {
        clear_active_run(&ctx.paths, session_id.as_deref())?;
        return Ok(None);
    }
    Ok(Some(active.run_id))
}

fn report_human(report: &RunReport, dir: &std::path::Path) -> String {
    let mut human = format!(
        "Run {} ({:?})\ncommand: {}\nproject: {}\nstarted: {}\nduration: {}ms\nsession: {}\ndevice: {}\n\n",
        report.run_id,
        report.status,
        report.command,
        report.project,
        report.started_at,
        report.duration_ms,
        report.session_id.as_deref().unwrap_or("-"),
        report.device_serial.as_deref().unwrap_or("-"),
    );
    for step in &report.steps {
        human.push_str(&format!(
            "  [{:?}] {} ({})\n",
            step.status, step.name, step.duration_ms
        ));
        for artifact in &step.artifacts {
            human.push_str(&format!("      [{}] {}\n", artifact.kind, artifact.path));
        }
    }
    if let Some(failure) = &report.failure {
        human.push_str(&format!(
            "\nFailure [{}]: {}\n",
            failure.code.as_str(),
            failure.message
        ));
        for suggestion in &failure.suggestions {
            human.push_str(&format!("  - {suggestion}\n"));
        }
    }
    human.push_str(&format!(
        "\nReport: {}\n",
        dir.join("report.json").display()
    ));
    human
}

fn summary_json(report: &RunReport, dir: &std::path::Path) -> serde_json::Value {
    serde_json::json!({
        "run_id": report.run_id,
        "status": report.status,
        "command": report.command,
        "project": report.project,
        "started_at": report.started_at,
        "ended_at": report.ended_at,
        "duration_ms": report.duration_ms,
        "session_id": report.session_id,
        "device_serial": report.device_serial,
        "steps": report.steps.len(),
        "failed_steps": report.failed_steps(),
        "artifacts": report.artifacts.len(),
        "report_path": dir.join("report.json"),
        "manifest_path": dir.join("manifest.json"),
    })
}

async fn explain(ctx: &CliContext, args: &ReportExplainArgs) -> Result<CommandSuccess> {
    let scope = resolve_report_scope(ctx, Some(&args.tags), args.since.as_deref())?;
    let using_latest = matches!(args.run.as_str(), "latest" | "latest-failure");
    let dir = match args.run.as_str() {
        "latest" => resolve_latest_run_dir(ctx, false, &scope)?,
        "latest-failure" => resolve_latest_run_dir(ctx, true, &scope)?,
        _ => resolve_report_dir(ctx, &args.run)?,
    };
    let report: RunReport = androidforge_core::util::read_json(&dir.join("report.json"))?;
    let explanation = explain_report(&report);
    let recurrence = if report.status != RunStatus::Passed {
        let (reports, unreadable) = load_reports_for_memory(ctx, false);
        let history = build_history(&reports, unreadable);
        find_fingerprint_in_project(&history, &explanation.fingerprint, &report.project_root)
            .cloned()
    } else {
        None
    };
    let mut result = serde_json::to_value(&explanation)?;
    if args.run == "latest"
        && report.status == RunStatus::Passed
        && let Some(actions) = result
            .get_mut("next_actions")
            .and_then(serde_json::Value::as_array_mut)
    {
        actions.insert(
            0,
            serde_json::json!({
                "reason": "The newest completed run passed. Use latest-failure to inspect the newest failed run.",
                "priority": "high",
                "command": {
                    "argv": [
                        "androidforge",
                        "report",
                        "explain",
                        "latest-failure",
                        "--project",
                        ctx.paths.project_root.to_string_lossy(),
                        "--json"
                    ]
                },
                "destructive": false
            }),
        );
    }
    if let Some(object) = result.as_object_mut() {
        object.insert(
            "run_dir".to_string(),
            serde_json::json!(dir.to_string_lossy()),
        );
        // Expose the filter that was actually applied. Explicit run ids bypass
        // latest-selection, so their reported scope is empty.
        let applied_scope = if using_latest {
            scope
        } else {
            ReportScope::default()
        };
        object.insert("scope".to_string(), serde_json::to_value(applied_scope)?);
        if let Some(recurrence) = &recurrence {
            object.insert("recurrence".to_string(), serde_json::to_value(recurrence)?);
        }
        if args.full {
            object.insert("report".to_string(), serde_json::to_value(&report)?);
            object.insert(
                "evidence_excerpts".to_string(),
                serde_json::json!(evidence_excerpts(&explanation, &dir)),
            );
        }
    }
    let markdown = explain_markdown(&explanation, &dir, args.full);
    let recurrence_line = recurrence
        .as_ref()
        .map(|recurrence| {
            format!(
                "recurrence: {} ({} occurrence(s), first {});\n",
                recurrence.status.as_str(),
                recurrence.occurrence_count,
                recurrence.first_seen
            )
        })
        .unwrap_or_default();
    let human = if args.markdown && !ctx.json {
        markdown.clone()
    } else {
        format!(
            "{} [{} / {} confidence]\nrun: {}\n{recurrence_line}next actions:\n{}\n",
            explanation.diagnosis.summary,
            explanation.diagnosis.category.as_str(),
            confidence_label(explanation.diagnosis.confidence),
            explanation.run_id,
            explanation
                .next_actions
                .iter()
                .map(|action| format!("  {}  ({})\n", action.command.argv.join(" "), action.reason))
                .collect::<String>()
        )
    };
    Ok(success("report.explain", result, human))
}

fn confidence_label(confidence: androidforge_core::diagnosis::Confidence) -> &'static str {
    use androidforge_core::diagnosis::Confidence;
    match confidence {
        Confidence::High => "high",
        Confidence::Medium => "medium",
        Confidence::Low => "low",
        Confidence::InsufficientEvidence => "insufficient evidence",
    }
}

fn evidence_excerpts(explanation: &DiagnosticExplanation, dir: &Path) -> Vec<serde_json::Value> {
    let mut excerpts = Vec::new();
    for evidence in &explanation.evidence {
        let path = dir.join(&evidence.source);
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        if metadata.len() > 2 * 1024 * 1024 {
            continue;
        }
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(
            extension.as_str(),
            "txt" | "log" | "xml" | "json" | "md" | "csv"
        ) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let mut preview = text.chars().take(4000).collect::<String>();
        if text.chars().count() > 4000 {
            preview.push_str("\n[... excerpt truncated ...]");
        }
        excerpts.push(serde_json::json!({
            "path": evidence.source,
            "description": evidence.description,
            "preview": preview,
        }));
        if excerpts.len() >= 12 {
            break;
        }
    }
    excerpts
}

fn explain_markdown(explanation: &DiagnosticExplanation, dir: &Path, full: bool) -> String {
    let mut out = format!(
        "# Failure explanation: `{}`\n\n- Project: `{}`\n- Project root: `{}`\n- Scenario: `{}`\n- Status: **{}**\n- Category: **{}**\n- Confidence: **{}**\n- Fingerprint: `{}`\n\n## Summary\n\n{}\n",
        explanation.run_id,
        explanation.project,
        explanation.project_root,
        explanation.scenario,
        format!("{:?}", explanation.status).to_ascii_lowercase(),
        explanation.diagnosis.category.as_str(),
        confidence_label(explanation.diagnosis.confidence),
        explanation.fingerprint,
        explanation.diagnosis.summary
    );
    if let Some(code) = &explanation.diagnosis.code {
        out.push_str(&format!("\n- Error code: `{code}`"));
    }
    if let Some(operation) = &explanation.diagnosis.failed_operation {
        out.push_str(&format!("\n- Failed operation: `{operation}`"));
    }
    out.push('\n');
    if !explanation.alternatives.is_empty() {
        out.push_str("\n## Alternatives\n\n");
        for alternative in &explanation.alternatives {
            out.push_str(&format!(
                "- **{}** ({}) — {}\n",
                alternative.category.as_str(),
                confidence_label(alternative.confidence),
                alternative.summary
            ));
        }
    }
    if !explanation.uncertainty.is_empty() {
        out.push_str("\n## Uncertainty\n\n");
        for line in &explanation.uncertainty {
            out.push_str(&format!("- {line}\n"));
        }
    }
    out.push_str("\n## Evidence\n\n");
    if explanation.evidence.is_empty() {
        out.push_str("No artifact evidence was recorded.\n");
    } else {
        for evidence in &explanation.evidence {
            out.push_str(&format!(
                "- `{}` — {}\n",
                evidence.source, evidence.description
            ));
        }
    }
    out.push_str("\n## Next actions\n\n");
    if explanation.next_actions.is_empty() {
        out.push_str("No deterministic next action was available.\n");
    } else {
        for action in &explanation.next_actions {
            out.push_str(&format!(
                "### {}\n\n```powershell\n{}\n```\n",
                action.reason,
                action.command.argv.join(" ")
            ));
            if action.destructive {
                out.push_str("\n> **Destructive:** confirm this is intended before running it.\n");
            }
        }
    }
    out.push_str(&format!(
        "\n## Artifact directory\n\n```text\n{}\n```\n",
        dir.display()
    ));
    if full {
        out.push_str(
            "\n_Full explanation requested; use `--json --full` for expanded evidence._\n",
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn parse_all(report: &RunReport) {
        let explanation = explain_report(report);
        for action in &explanation.next_actions {
            crate::cli::Cli::try_parse_from(action.command.argv.clone()).unwrap_or_else(|error| {
                panic!(
                    "generated next action does not parse: {:?}\n{error}",
                    action.command.argv
                )
            });
        }
    }

    fn test_context(project: &std::path::Path) -> CliContext {
        let cli = crate::cli::Cli::try_parse_from([
            "androidforge",
            "--project",
            project.to_str().unwrap(),
            "report",
            "explain",
            "latest",
        ])
        .expect("parse test CLI");
        CliContext::new(&cli).expect("build test context")
    }

    fn write_scoped_report(
        ctx: &CliContext,
        run_id: &str,
        session: Option<&str>,
        serial: Option<&str>,
        tags: &[&str],
        status: RunStatus,
        started_at: &str,
    ) {
        let dir = ctx.paths.artifacts_dir.join("runs").join(run_id);
        std::fs::create_dir_all(&dir).unwrap();
        let mut report = RunReport::new(
            run_id,
            "test.run",
            "Example",
            ctx.paths.project_root.to_string_lossy(),
        );
        report.session_id = session.map(str::to_string);
        report.device_serial = serial.map(str::to_string);
        report.tags = tags.iter().map(|tag| tag.to_string()).collect();
        report.status = status;
        report.started_at = started_at.to_string();
        report.ended_at = Some(started_at.to_string());
        if status != RunStatus::Passed {
            report.failure = Some(androidforge_core::run::FailureInfo {
                code: ErrorCode::SelectorNotFound,
                message: "no UI element matched".to_string(),
                failed_operation: "ui.tap".to_string(),
                recoverable: true,
                suggestions: Vec::new(),
                context: BTreeMap::new(),
                artifacts: Vec::new(),
            });
        }
        std::fs::write(
            dir.join("report.json"),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();
    }

    fn selected(path: PathBuf) -> String {
        path.file_name().unwrap().to_string_lossy().into_owned()
    }

    #[test]
    fn latest_selection_honors_session_and_device_scope() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path();
        let mut ctx = test_context(project);
        write_scoped_report(
            &ctx,
            "ses-a-fail",
            Some("ses-a"),
            Some("dev-1"),
            &[],
            RunStatus::Failed,
            "2026-01-01T00:00:00Z",
        );
        write_scoped_report(
            &ctx,
            "ses-a-pass",
            Some("ses-a"),
            Some("dev-1"),
            &[],
            RunStatus::Passed,
            "2026-01-02T00:00:00Z",
        );
        write_scoped_report(
            &ctx,
            "ses-b-fail",
            Some("ses-b"),
            Some("dev-2"),
            &[],
            RunStatus::Failed,
            "2026-01-03T00:00:00Z",
        );
        write_scoped_report(
            &ctx,
            "ses-b-pass",
            Some("ses-b"),
            Some("dev-2"),
            &[],
            RunStatus::Passed,
            "2026-01-04T00:00:00Z",
        );

        let unfiltered = ReportScope::default();
        assert_eq!(
            selected(resolve_latest_run_dir(&ctx, false, &unfiltered).unwrap()),
            "ses-b-pass"
        );
        assert_eq!(
            selected(resolve_latest_run_dir(&ctx, true, &unfiltered).unwrap()),
            "ses-b-fail"
        );

        ctx.session_arg = Some("ses-a".to_string());
        let scope = resolve_report_scope(&ctx, None, None).unwrap();
        assert_eq!(scope.session_id.as_deref(), Some("ses-a"));
        assert_eq!(
            selected(resolve_latest_run_dir(&ctx, false, &scope).unwrap()),
            "ses-a-pass"
        );
        assert_eq!(
            selected(resolve_latest_run_dir(&ctx, true, &scope).unwrap()),
            "ses-a-fail"
        );

        ctx.session_arg = None;
        ctx.serial_arg = Some("dev-1".to_string());
        let scope = resolve_report_scope(&ctx, None, None).unwrap();
        assert_eq!(scope.device_serial.as_deref(), Some("dev-1"));
        assert_eq!(
            selected(resolve_latest_run_dir(&ctx, false, &scope).unwrap()),
            "ses-a-pass"
        );
        assert_eq!(
            selected(resolve_latest_run_dir(&ctx, true, &scope).unwrap()),
            "ses-a-fail"
        );

        ctx.session_arg = Some("ses-b".to_string());
        ctx.serial_arg = Some("dev-2".to_string());
        let scope = resolve_report_scope(&ctx, None, None).unwrap();
        assert_eq!(
            selected(resolve_latest_run_dir(&ctx, false, &scope).unwrap()),
            "ses-b-pass"
        );
        assert_eq!(
            selected(resolve_latest_run_dir(&ctx, true, &scope).unwrap()),
            "ses-b-fail"
        );

        // A combination that matches nothing must fail instead of falling back
        // to another session's or device's run.
        ctx.session_arg = Some("ses-a".to_string());
        ctx.serial_arg = Some("dev-2".to_string());
        let scope = resolve_report_scope(&ctx, None, None).unwrap();
        let error = resolve_latest_run_dir(&ctx, false, &scope).unwrap_err();
        assert!(
            error
                .message()
                .to_string()
                .contains("scope: session ses-a, device dev-2"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn latest_selection_honors_tag_scope() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path();
        let mut ctx = test_context(project);
        write_scoped_report(
            &ctx,
            "tagged-pass",
            Some("ses-a"),
            None,
            &["release", "smoke"],
            RunStatus::Passed,
            "2026-01-05T00:00:00Z",
        );
        write_scoped_report(
            &ctx,
            "tagged-fail",
            Some("ses-a"),
            None,
            &["release"],
            RunStatus::Failed,
            "2026-01-06T00:00:00Z",
        );
        write_scoped_report(
            &ctx,
            "untagged-pass",
            Some("ses-a"),
            None,
            &[],
            RunStatus::Passed,
            "2026-01-07T00:00:00Z",
        );

        ctx.session_arg = Some("ses-a".to_string());

        let tags = vec!["smoke".to_string()];
        let scope = resolve_report_scope(&ctx, Some(&tags), None).unwrap();
        assert_eq!(scope.tags, tags);
        assert_eq!(
            selected(resolve_latest_run_dir(&ctx, false, &scope).unwrap()),
            "tagged-pass"
        );
        // The newest failure does not carry the smoke tag.
        assert!(resolve_latest_run_dir(&ctx, true, &scope).is_err());

        let tags = vec!["release".to_string()];
        let scope = resolve_report_scope(&ctx, Some(&tags), None).unwrap();
        assert_eq!(
            selected(resolve_latest_run_dir(&ctx, true, &scope).unwrap()),
            "tagged-fail"
        );

        // Multiple tags use AND semantics and must all be present.
        let tags = vec!["release".to_string(), "smoke".to_string()];
        let scope = resolve_report_scope(&ctx, Some(&tags), None).unwrap();
        assert_eq!(
            selected(resolve_latest_run_dir(&ctx, false, &scope).unwrap()),
            "tagged-pass"
        );
        let tags = vec!["smoke".to_string(), "missing".to_string()];
        let scope = resolve_report_scope(&ctx, Some(&tags), None).unwrap();
        assert!(resolve_latest_run_dir(&ctx, false, &scope).is_err());
    }

    #[test]
    fn diagnosis_next_actions_match_real_cli_syntax() {
        let cases = [
            (ErrorCode::SelectorNotFound, "no UI element matched"),
            (ErrorCode::SelectorAmbiguous, "multiple elements matched"),
            (ErrorCode::DeviceNotFound, "device missing"),
            (ErrorCode::ToolNotFound, "adb missing"),
            (ErrorCode::InstallFailed, "INSTALL_FAILED_VERSION_DOWNGRADE"),
            (
                ErrorCode::InstallSignatureMismatch,
                "signatures do not match",
            ),
            (ErrorCode::UiAssertionFailed, "assertion failed"),
            (ErrorCode::PermissionDenied, "permission denied"),
            (ErrorCode::CommandTimeout, "timed out"),
            (ErrorCode::CommandFailed, "ANR in com.example"),
        ];
        for (code, message) in cases {
            let mut report = RunReport::new("run-test", "conformance.run", "App", "C:\\App");
            report.status = RunStatus::Failed;
            report.build.apk_path = Some("C:\\builds\\app-debug.apk".to_string());
            report.failure = Some(androidforge_core::run::FailureInfo {
                code,
                message: message.to_string(),
                failed_operation: "ui.tap".to_string(),
                recoverable: true,
                suggestions: Vec::new(),
                context: [
                    ("package".to_string(), serde_json::json!("com.example.app")),
                    (
                        "selector".to_string(),
                        serde_json::json!({"text": "Save", "index": 1}),
                    ),
                    (
                        "permission".to_string(),
                        serde_json::json!("android.permission.CAMERA"),
                    ),
                ]
                .into_iter()
                .collect(),
                artifacts: Vec::new(),
            });
            parse_all(&report);
        }
    }

    fn write_export_run(ctx: &CliContext, run_id: &str) -> PathBuf {
        let dir = ctx.paths.artifacts_dir.join("runs").join(run_id);
        std::fs::create_dir_all(dir.join("logs")).unwrap();
        std::fs::create_dir_all(dir.join("hierarchy")).unwrap();
        let project_root = ctx.paths.project_root.to_string_lossy().into_owned();
        let mut report = RunReport::new(
            run_id,
            "ui tap --serial emulator-5554",
            "Example",
            &project_root,
        );
        report.status = RunStatus::Passed;
        report.device_serial = Some("emulator-5554".to_string());
        report.artifacts = vec![
            androidforge_core::model::ArtifactRef::new("screenshot", "shot.png"),
            androidforge_core::model::ArtifactRef::new("logcat", "logs/logcat.txt"),
            androidforge_core::model::ArtifactRef::new("hierarchy", "hierarchy/window.xml"),
            androidforge_core::model::ArtifactRef::new("text", "notes.txt"),
        ];
        std::fs::write(
            dir.join("report.json"),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();
        std::fs::write(dir.join("manifest.json"), b"{}\n").unwrap();
        std::fs::write(
            dir.join("events.ndjson"),
            format!(
                "{{\"cwd\":\"{}\",\"device\":\"emulator-5554\",\"token\":\"export-secret-12345\"}}\n",
                project_root.replace('\\', "\\\\")
            ),
        )
        .unwrap();
        std::fs::write(dir.join("shot.png"), b"\x89PNG\r\n\x1a\nfake").unwrap();
        std::fs::write(
            dir.join("logs/logcat.txt"),
            format!("cwd={project_root} device=emulator-5554 token=export-secret-12345\n"),
        )
        .unwrap();
        std::fs::write(
            dir.join("hierarchy/window.xml"),
            "<node password=\"false\" serial=\"emulator-5554\" />\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("notes.txt"),
            format!("home token=export-secret-12345 in {project_root}\n"),
        )
        .unwrap();
        dir
    }

    fn export_request(run: &str, output: PathBuf) -> ExportRequest {
        ExportRequest {
            run: run.to_string(),
            output: Some(output),
            ..ExportRequest::default()
        }
    }

    #[test]
    fn export_directory_sanitizes_hashes_and_leaves_source_alone() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path();
        let ctx = test_context(project);
        let run_dir = write_export_run(&ctx, "export-run-1");
        let output = project.join("out-export");
        let mut req = export_request("export-run-1", output.clone());
        req.include_logs = true;
        req.include_hierarchy = true;

        let result = execute_export(&ctx, &req).unwrap();
        assert_eq!(result.command, "report.export");
        assert_eq!(result.result["format"], "directory");

        let exported_report = std::fs::read_to_string(output.join("report.json")).unwrap();
        assert!(
            !exported_report.contains("emulator-5554"),
            "{exported_report}"
        );
        assert!(exported_report.contains("<DEVICE>"), "{exported_report}");
        assert!(exported_report.contains("<PROJECT>"), "{exported_report}");
        let project_root = ctx.paths.project_root.to_string_lossy().into_owned();
        assert!(
            !exported_report.contains(project_root.as_str()),
            "{exported_report}"
        );

        let notes = std::fs::read_to_string(output.join("notes.txt")).unwrap();
        assert!(!notes.contains("export-secret-12345"), "{notes}");
        assert!(notes.contains("[REDACTED]"), "{notes}");
        let logcat = std::fs::read_to_string(output.join("logs/logcat.txt")).unwrap();
        assert!(!logcat.contains("emulator-5554"), "{logcat}");
        assert!(!logcat.contains("export-secret-12345"), "{logcat}");
        let hierarchy = std::fs::read_to_string(output.join("hierarchy/window.xml")).unwrap();
        assert!(hierarchy.contains("password=\"false\""), "{hierarchy}");
        assert!(!hierarchy.contains("emulator-5554"), "{hierarchy}");
        let events = std::fs::read_to_string(output.join("events.ndjson")).unwrap();
        assert!(!events.contains("export-secret-12345"), "{events}");
        assert!(!events.contains("emulator-5554"), "{events}");

        let manifest_text = std::fs::read_to_string(output.join("export-manifest.json")).unwrap();
        let manifest: serde_json::Value = serde_json::from_str(&manifest_text).unwrap();
        assert_eq!(manifest["schema_version"], 1);
        assert_eq!(manifest["run"]["run_id"], "export-run-1");
        assert_eq!(manifest["run"]["status"], "passed");
        assert!(
            manifest["run"]["command"]
                .as_str()
                .unwrap()
                .contains("<DEVICE>")
        );
        assert_eq!(manifest["source"]["project_root"], "<PROJECT>");
        assert!(
            manifest_text.contains("\"secret:key_value\""),
            "{manifest_text}"
        );
        assert!(
            manifest_text.contains("\"device_serial\""),
            "{manifest_text}"
        );
        assert!(
            !manifest_text.contains("export-secret-12345"),
            "{manifest_text}"
        );
        assert!(!manifest_text.contains("emulator-5554"), "{manifest_text}");
        assert!(
            !manifest_text.contains(project_root.as_str()),
            "{manifest_text}"
        );
        // Screenshots are opt-in and therefore excluded by default.
        assert!(!output.join("shot.png").exists());
        assert!(manifest_text.contains("shot.png"), "{manifest_text}");
        assert!(
            manifest_text.contains("screenshots are opt-in"),
            "{manifest_text}"
        );

        let notes_entry = manifest["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["source"] == "notes.txt")
            .expect("notes.txt entry");
        assert_eq!(
            notes_entry["sha256"],
            sha256_hex(&std::fs::read(output.join("notes.txt")).unwrap())
        );
        assert_eq!(notes_entry["sanitized"], true);

        // The stored run is evidence: exporting never modifies it.
        let original_notes = std::fs::read_to_string(run_dir.join("notes.txt")).unwrap();
        assert!(original_notes.contains("export-secret-12345"));
    }

    #[test]
    fn export_preview_and_dry_run_have_no_side_effects() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path();
        let mut ctx = test_context(project);
        write_export_run(&ctx, "export-preview-run");
        let output = project.join("preview-out");

        let mut req = export_request("export-preview-run", output.clone());
        req.preview = true;
        req.include_logs = true;
        let result = execute_export(&ctx, &req).unwrap();
        assert_eq!(result.result["preview"], true);
        assert_eq!(
            result.result["manifest"]["run"]["run_id"],
            "export-preview-run"
        );
        assert!(!output.exists(), "preview must not write output");
        assert!(result.result["manifest"]["files"].as_array().unwrap().len() >= 3);

        ctx.dry_run = true;
        let plain = export_request("export-preview-run", output.clone());
        let dry = execute_export(&ctx, &plain).unwrap();
        assert_eq!(dry.result["dry_run"], true);
        assert!(!output.exists(), "dry-run must not write output");
    }

    #[test]
    fn export_refuses_overwrite_without_force() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path();
        let ctx = test_context(project);
        write_export_run(&ctx, "export-overwrite-run");
        let output = project.join("existing-export");
        std::fs::create_dir_all(&output).unwrap();
        std::fs::write(output.join("keep.txt"), b"keep me").unwrap();

        let req = export_request("export-overwrite-run", output.clone());
        let error = execute_export(&ctx, &req).unwrap_err();
        assert_eq!(error.body().code, ErrorCode::InvalidArgument);
        assert_eq!(
            std::fs::read_to_string(output.join("keep.txt")).unwrap(),
            "keep me"
        );
        assert!(!output.join("export-manifest.json").exists());

        let mut forced = req.clone();
        forced.force = true;
        execute_export(&ctx, &forced).unwrap();
        assert!(!output.join("keep.txt").exists());
        assert!(output.join("export-manifest.json").is_file());
    }

    #[test]
    fn export_zip_contains_sanitized_files_and_manifest() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path();
        let ctx = test_context(project);
        write_export_run(&ctx, "export-zip-run");
        let output = project.join("evidence.zip");
        let mut req = export_request("export-zip-run", output.clone());
        req.include_screenshots = true;

        let result = execute_export(&ctx, &req).unwrap();
        assert_eq!(result.result["format"], "zip");
        assert_eq!(result.result["verified"], true);

        // A second write without --force refuses.
        assert!(execute_export(&ctx, &req).is_err());

        let bytes = std::fs::read(&output).unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut names = Vec::new();
        let mut manifest: Option<serde_json::Value> = None;
        let mut notes_text = String::new();
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).unwrap();
            let name = entry.name().unwrap().into_owned();
            let mut content = Vec::new();
            entry.read_to_end(&mut content).unwrap();
            if name == "export-manifest.json" {
                manifest = Some(serde_json::from_slice(&content).unwrap());
            }
            if name == "notes.txt" {
                notes_text = String::from_utf8(content).unwrap();
            }
            names.push(name);
        }
        assert!(names.iter().any(|name| name == "report.json"), "{names:?}");
        assert!(names.iter().any(|name| name == "shot.png"), "{names:?}");
        assert!(!notes_text.contains("export-secret-12345"), "{notes_text}");
        let manifest = manifest.expect("manifest entry");
        let notes_entry = manifest["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["source"] == "notes.txt")
            .unwrap();
        assert_eq!(notes_entry["sha256"], sha256_hex(notes_text.as_bytes()));
    }

    #[test]
    fn export_cli_surface_parses_export_and_bundle_sanitize() {
        let cli = crate::cli::Cli::try_parse_from([
            "androidforge",
            "report",
            "export",
            "run-1",
            "--output",
            "out.zip",
            "--include-screenshots",
            "--include-logs",
            "--include-hierarchy",
            "--keep-serials",
            "--preview",
            "--force",
        ])
        .expect("export parses");
        match &cli.command {
            crate::cli::Command::Report { command } => match command {
                ReportCommand::Export(args) => {
                    assert_eq!(args.run, "run-1");
                    assert!(args.include_screenshots);
                    assert!(args.include_logs);
                    assert!(args.include_hierarchy);
                    assert!(args.keep_serials);
                    assert!(args.preview);
                    assert!(args.force);
                }
                other => panic!("expected export, got {other:?}"),
            },
            other => panic!("expected report, got {other:?}"),
        }

        let cli = crate::cli::Cli::try_parse_from([
            "androidforge",
            "report",
            "bundle",
            "run-1",
            "--sanitize",
            "--output",
            "out.zip",
            "--force",
        ])
        .expect("bundle --sanitize parses");
        match &cli.command {
            crate::cli::Command::Report { command } => match command {
                ReportCommand::Bundle(args) => {
                    assert!(args.sanitize);
                    assert!(args.force);
                }
                other => panic!("expected bundle, got {other:?}"),
            },
            other => panic!("expected report, got {other:?}"),
        }
    }
}
