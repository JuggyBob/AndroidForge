use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use super::{DesktopError, Result};
use crate::models::{
    ArtifactClass, ArtifactRef, HierarchySummary, Manifest, ManifestEntry, ReleaseSummary,
    RunReport, ScenarioIterationInfo, ScreenshotInfo, TimelineBundle, TimelineEvent,
    TimelineEventKind, TimelineLogLine,
};

const TEXT_PREVIEW_LIMIT: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct TextPreview {
    pub text: String,
    pub size_bytes: u64,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct ManifestStatus {
    pub path: String,
    pub expected: String,
    pub actual: Option<String>,
    pub size_bytes: u64,
    pub status: &'static str,
}

#[derive(Debug, Clone, Default)]
pub struct ManifestVerification {
    pub entries: Vec<ManifestStatus>,
    pub ok: usize,
    pub missing: usize,
    pub mismatched: usize,
    pub total: usize,
    pub manifest_present: bool,
    pub error: Option<String>,
}

pub fn safe_join(run_dir: &Path, relative: &str) -> Result<PathBuf> {
    let relative = Path::new(relative);
    if relative.is_absolute() {
        return Err(DesktopError::PathOutsideRun);
    }
    for component in relative.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            _ => return Err(DesktopError::PathOutsideRun),
        }
    }
    let joined = run_dir.join(relative);
    // Gate on symlink_metadata (present for dangling links too), never on
    // exists(): a dangling symlink must not skip the containment check and
    // then be followed by a later read/open.
    if joined.symlink_metadata().is_ok() {
        let run_canonical = normalize_path(
            run_dir
                .canonicalize()
                .map_err(|_| DesktopError::PathOutsideRun)?,
        );
        let joined_canonical = normalize_path(
            joined
                .canonicalize()
                .map_err(|_| DesktopError::PathOutsideRun)?,
        );
        if !joined_canonical.starts_with(&run_canonical) {
            return Err(DesktopError::PathOutsideRun);
        }
    }
    Ok(joined)
}

fn normalize_path(path: PathBuf) -> PathBuf {
    if let Some(value) = path.to_str() {
        if let Some(stripped) = value.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    path
}

pub fn read_text_preview(path: &Path) -> Result<TextPreview> {
    let metadata = std::fs::metadata(path)?;
    let size_bytes = metadata.len();
    if size_bytes as usize <= TEXT_PREVIEW_LIMIT {
        let bytes = std::fs::read(path)?;
        return Ok(TextPreview {
            text: String::from_utf8_lossy(&bytes).into_owned(),
            size_bytes,
            truncated: false,
        });
    }

    let head_limit = TEXT_PREVIEW_LIMIT.saturating_mul(3) / 4;
    let tail_limit = TEXT_PREVIEW_LIMIT.saturating_sub(head_limit);
    let mut bytes = Vec::with_capacity(TEXT_PREVIEW_LIMIT + 128);
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let mut head = vec![0u8; head_limit];
    let head_read = file.read(&mut head)?;
    bytes.extend_from_slice(&head[..head_read]);
    bytes.extend_from_slice(
        format!(
            "\n\n[... {} bytes omitted from preview; open externally for the full file ...]\n\n",
            size_bytes.saturating_sub((head_read + tail_limit) as u64)
        )
        .as_bytes(),
    );
    let tail_start = size_bytes.saturating_sub(tail_limit as u64);
    file.seek(SeekFrom::Start(tail_start))?;
    let mut tail = Vec::new();
    file.take(tail_limit as u64).read_to_end(&mut tail)?;
    bytes.extend_from_slice(&tail);
    Ok(TextPreview {
        text: String::from_utf8_lossy(&bytes).into_owned(),
        size_bytes,
        truncated: true,
    })
}

pub fn read_json_file<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let text = std::fs::read_to_string(path)?;
    Ok(serde_json::from_str(&text)?)
}

pub fn verify_manifest(run_dir: &Path) -> ManifestVerification {
    let manifest_path = run_dir.join("manifest.json");
    if !manifest_path.is_file() {
        return ManifestVerification {
            manifest_present: false,
            error: Some("manifest.json is not present".to_string()),
            ..Default::default()
        };
    }
    let manifest: Manifest = match read_json_file(&manifest_path) {
        Ok(manifest) => manifest,
        Err(error) => {
            return ManifestVerification {
                manifest_present: true,
                error: Some(error.to_string()),
                ..Default::default()
            };
        }
    };
    let mut verification = ManifestVerification {
        manifest_present: true,
        total: manifest.files.len(),
        ..Default::default()
    };
    for entry in manifest.files {
        verification
            .entries
            .push(check_manifest_entry(run_dir, &entry));
    }
    for entry in &verification.entries {
        match entry.status {
            "ok" => verification.ok += 1,
            "missing" => verification.missing += 1,
            _ => verification.mismatched += 1,
        }
    }
    verification
}

fn check_manifest_entry(run_dir: &Path, entry: &ManifestEntry) -> ManifestStatus {
    let Ok(path) = safe_join(run_dir, &entry.path) else {
        return ManifestStatus {
            path: entry.path.clone(),
            expected: entry.sha256.clone(),
            actual: None,
            size_bytes: entry.size_bytes,
            status: "invalid path",
        };
    };
    if !path.is_file() {
        return ManifestStatus {
            path: entry.path.clone(),
            expected: entry.sha256.clone(),
            actual: None,
            size_bytes: entry.size_bytes,
            status: "missing",
        };
    }
    match sha256_file(&path) {
        Ok(actual) if actual.eq_ignore_ascii_case(&entry.sha256) => ManifestStatus {
            path: entry.path.clone(),
            expected: entry.sha256.clone(),
            actual: Some(actual),
            size_bytes: entry.size_bytes,
            status: "ok",
        },
        Ok(actual) => ManifestStatus {
            path: entry.path.clone(),
            expected: entry.sha256.clone(),
            actual: Some(actual),
            size_bytes: entry.size_bytes,
            status: "mismatch",
        },
        Err(_) => ManifestStatus {
            path: entry.path.clone(),
            expected: entry.sha256.clone(),
            actual: None,
            size_bytes: entry.size_bytes,
            status: "unreadable",
        },
    }
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(hex::encode(hasher.finalize()))
}

pub fn format_xml(text: &str) -> String {
    let Ok(document) = roxmltree::Document::parse(text) else {
        return text.to_string();
    };
    let mut output = String::new();
    format_node(document.root_element(), 0, &mut output);
    output
}

fn format_node(node: roxmltree::Node<'_, '_>, indent: usize, output: &mut String) {
    if indent > 100 {
        output.push_str(&"  ".repeat(indent));
        output.push_str("[... nested XML truncated at depth 100 ...]\n");
        return;
    }
    if node.is_text() {
        let text = node.text().unwrap_or("").trim();
        if !text.is_empty() {
            output.push_str(&"  ".repeat(indent));
            output.push_str(text);
            output.push('\n');
        }
        return;
    }
    if !node.is_element() {
        return;
    }
    output.push_str(&"  ".repeat(indent));
    output.push('<');
    output.push_str(node.tag_name().name());
    for attribute in node.attributes() {
        output.push(' ');
        output.push_str(attribute.name());
        output.push_str("=\"");
        output.push_str(attribute.value());
        output.push('"');
    }
    if node
        .children()
        .any(|child| child.is_element() || child.is_text())
    {
        output.push_str(">\n");
        for child in node.children() {
            format_node(child, indent + 1, output);
        }
        output.push_str(&"  ".repeat(indent));
        output.push_str("</");
        output.push_str(node.tag_name().name());
        output.push_str(">\n");
    } else {
        output.push_str(" />\n");
    }
}

pub fn truncate_middle(value: &str, max_chars: usize) -> String {
    let count = value.chars().count();
    if count <= max_chars || max_chars < 8 {
        return value.to_string();
    }
    let head = (max_chars - 3) / 2;
    let tail = max_chars - 3 - head;
    let start: String = value.chars().take(head).collect();
    let end: String = value.chars().skip(count - tail).collect();
    format!("{start}...{end}")
}

// ---------------------------------------------------------------------------
// Milestone 5: timeline aggregation helpers. Everything here is read-only
// and tolerant: malformed lines, missing files and missing timestamps
// degrade to warnings / step-index ordering instead of errors or panics.
// ---------------------------------------------------------------------------

pub const TIMELINE_MAX_EVENT_LINES: usize = 20_000;
pub const TIMELINE_MAX_LOG_LINES: usize = 4_000;
const TIMELINE_MAX_HIERARCHIES: usize = 50;
const TIMELINE_MAX_LOG_FILES: usize = 4;

pub fn classify_artifact(artifact: &ArtifactRef) -> ArtifactClass {
    let kind = artifact.kind.to_ascii_lowercase();
    let path = artifact.path.to_ascii_lowercase();
    let ext = path.rsplit('.').next().unwrap_or("");
    if kind.contains("screenshot") || matches!(ext, "png" | "jpg" | "jpeg") {
        ArtifactClass::Screenshot
    } else if kind.contains("hierarch")
        || kind == "ui"
        || kind.contains("uiautomator")
        || ext == "xml"
    {
        ArtifactClass::Hierarchy
    } else if kind.contains("log") || matches!(ext, "txt" | "log" | "ndjson") {
        ArtifactClass::Log
    } else {
        ArtifactClass::Other
    }
}

pub fn parse_rfc3339_ms(value: &str) -> Option<i64> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|parsed| parsed.timestamp_millis())
        .or_else(|| {
            chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f")
                .ok()
                .map(|parsed| parsed.and_utc().timestamp_millis())
        })
}

fn level_word(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "v" | "verbose" => "verbose".to_string(),
        "d" | "debug" => "debug".to_string(),
        "i" | "info" | "information" => "info".to_string(),
        "w" | "warn" | "warning" => "warn".to_string(),
        "e" | "error" => "error".to_string(),
        "f" | "fatal" | "assert" | "a" => "fatal".to_string(),
        other => other.to_string(),
    }
}

pub fn log_level_rank(level: &str) -> i32 {
    match level_word(level).as_str() {
        "verbose" => 0,
        "debug" => 1,
        "info" => 2,
        "warn" => 3,
        "error" => 4,
        "fatal" => 5,
        _ => 0,
    }
}

/// Tolerant logcat line parser for the shapes the CLI captures:
/// threadtime ("01-02 03:04:05.123  1234  5678 D Tag: msg"), brief
/// ("D/Tag(1234): msg") and plain "LEVEL Tag: msg" lines. Never panics;
/// unrecognised lines come back as verbose with the whole line as message.
pub fn parse_logcat_line(raw: &str) -> TimelineLogLine {
    let line = raw.trim_end();
    let lower = line.to_ascii_lowercase();
    let mut level = "verbose".to_string();
    let mut tag = String::new();
    let mut message = line.to_string();
    let mut timestamp: Option<String> = None;

    // Brief format: L/Tag(pid): message
    let brief = line.find('/');
    let mut handled = false;
    if let Some(slash) = brief {
        if slash == 1 {
            let letter = &line[0..1];
            if matches!(
                letter,
                "V" | "D" | "I" | "W" | "E" | "F" | "v" | "d" | "i" | "w" | "e" | "f"
            ) {
                level = level_word(letter);
                let rest = &line[slash + 1..];
                if let Some(paren) = rest.find('(') {
                    tag = rest[..paren].trim().to_string();
                    let after = &rest[paren..];
                    message = after
                        .split_once("):")
                        .map(|(_, msg)| msg.trim().to_string())
                        .unwrap_or_else(|| {
                            after.trim_start_matches(['(', ')', ':']).trim().to_string()
                        });
                } else if let Some(colon) = rest.find(':') {
                    tag = rest[..colon].trim().to_string();
                    message = rest[colon + 1..].trim().to_string();
                }
                handled = true;
            }
        }
    }

    if !handled {
        // Threadtime / plain: scan whitespace-separated tokens.
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let mut idx = 0usize;
        // Optional date + time tokens (01-02 03:04:05.123 or an ISO stamp).
        if let Some(first) = tokens.first() {
            let looks_date = first.chars().filter(|c| c.is_ascii_digit()).count() >= 4
                && (first.contains('-') || first.contains('T') || first.contains('/'));
            let looks_time = first.contains(':') && first.chars().any(|c| c.is_ascii_digit());
            if looks_date || looks_time {
                let mut stamp = first.to_string();
                idx = 1;
                if looks_date && tokens.get(1).is_some_and(|t| t.contains(':')) {
                    stamp.push(' ');
                    stamp.push_str(tokens[1]);
                    idx = 2;
                }
                timestamp = Some(stamp);
            }
        }
        // Skip pid/tid numeric tokens.
        while let Some(tok) = tokens.get(idx) {
            if !tok.is_empty() && tok.chars().all(|c| c.is_ascii_digit()) {
                idx += 1;
            } else {
                break;
            }
        }
        if let Some(tok) = tokens.get(idx) {
            let word = level_word(tok.trim_matches(|c| c == '[' || c == ']'));
            if log_level_rank(&word) > 0 || matches!(word.as_str(), "verbose" | "debug" | "info") {
                // Only treating it as a level when it is a known level token.
                if matches!(
                    word.as_str(),
                    "verbose" | "debug" | "info" | "warn" | "error" | "fatal"
                ) {
                    level = word;
                    idx += 1;
                }
            } else if tok.len() == 1 && matches!(*tok, "V" | "D" | "I" | "W" | "E" | "F") {
                level = level_word(tok);
                idx += 1;
            }
        }
        // Tag is the next token (threadtime) or text before the first ": ".
        let remainder = tokens[idx.min(tokens.len())..].join(" ");
        if let Some(colon) = remainder.find(": ") {
            let head = remainder[..colon].trim();
            if !head.is_empty() && !head.contains(' ') {
                tag = head.to_string();
                message = remainder[colon + 2..].trim().to_string();
            } else if !remainder.is_empty() {
                message = remainder;
            }
        } else if !remainder.is_empty() {
            message = remainder;
        }
    }

    let crash = lower.contains("fatal exception")
        || (tag.eq_ignore_ascii_case("AndroidRuntime")
            && matches!(level.as_str(), "error" | "fatal"))
        || (level == "fatal" && lower.contains("fatal"));
    TimelineLogLine {
        raw: line.to_string(),
        timestamp,
        level,
        tag,
        message,
        crash,
    }
}

pub fn parse_logcat_lines(text: &str, max: usize) -> (Vec<TimelineLogLine>, bool) {
    let mut out = Vec::new();
    let mut truncated = false;
    for line in text.lines() {
        if out.len() >= max {
            truncated = true;
            break;
        }
        out.push(parse_logcat_line(line));
    }
    (out, truncated)
}

/// Summarise a UIAutomator hierarchy XML document: element count, first
/// package attribute and a few visible texts. Malformed XML yields zeroes.
pub fn summarize_hierarchy_xml(text: &str) -> (usize, Option<String>, Vec<String>) {
    let Ok(document) = roxmltree::Document::parse(text) else {
        return (0, None, Vec::new());
    };
    let mut count = 0usize;
    let mut package: Option<String> = None;
    let mut visible: Vec<String> = Vec::new();
    for node in document.descendants() {
        if !node.is_element() {
            continue;
        }
        count += 1;
        for attr in node.attributes() {
            if package.is_none() && attr.name() == "package" && !attr.value().trim().is_empty() {
                package = Some(attr.value().trim().to_string());
            }
            if visible.len() < 12 && matches!(attr.name(), "text" | "content-desc") {
                let value = attr.value().trim();
                if !value.is_empty() && !visible.iter().any(|v| v == value) {
                    visible.push(truncate_middle(value, 80));
                }
            }
        }
    }
    (count, package, visible)
}

fn kind_for_class(class: ArtifactClass) -> TimelineEventKind {
    match class {
        ArtifactClass::Screenshot => TimelineEventKind::Screenshot,
        ArtifactClass::Hierarchy => TimelineEventKind::Hierarchy,
        ArtifactClass::Log => TimelineEventKind::Logcat,
        ArtifactClass::Other => TimelineEventKind::Artifact,
    }
}

fn value_str(value: &serde_json::Value, key: &str) -> Option<String> {
    value.get(key).and_then(|v| v.as_str()).map(str::to_string)
}

fn push_event(events: &mut Vec<TimelineEvent>, mut event: TimelineEvent) {
    event.seq = events.len();
    events.push(event);
}

/// Aggregate one run's steps, events.ndjson, artifacts, logcat captures,
/// hierarchy observations and scenario iterations into a TimelineBundle.
/// Missing events.ndjson or log/hierarchy files are warnings, not errors.
pub fn load_timeline_bundle(run_dir: &Path, report: &RunReport) -> TimelineBundle {
    let mut bundle = TimelineBundle {
        run_id: report.run_id.clone(),
        run_dir: run_dir.display().to_string(),
        ..Default::default()
    };
    let mut events: Vec<TimelineEvent> = Vec::new();
    // path -> epoch from the append-only event log (artifacts carry no ts).
    let mut artifact_epoch: std::collections::HashMap<String, i64> = Default::default();
    let mut artifact_stamp: std::collections::HashMap<String, String> = Default::default();
    // path -> (step_index, step_name, step_epoch, step_stamp)
    let mut artifact_step: std::collections::HashMap<
        String,
        (usize, String, Option<i64>, Option<String>),
    > = Default::default();

    // --- Steps first: they define step-index order for untimestamped items.
    let run_epoch = parse_rfc3339_ms(&report.started_at);
    let mut synthetic = run_epoch;
    for (index, step) in report.steps.iter().enumerate() {
        let mut epoch =
            parse_rfc3339_ms(&step.started_at).or_else(|| parse_rfc3339_ms(&step.ended_at));
        if epoch.is_none() {
            epoch = synthetic;
        }
        if let Some(ms) = epoch {
            synthetic = Some(ms.saturating_add(step.duration_ms as i64));
        }
        let stamp = if !step.started_at.trim().is_empty() {
            Some(step.started_at.clone())
        } else if !step.ended_at.trim().is_empty() {
            Some(step.ended_at.clone())
        } else {
            None
        };
        let mut detail = step.command.clone();
        if let Some(code) = step.exit_code {
            detail.push_str(&format!(" (exit {code})"));
        }
        if step.retries > 0 {
            detail.push_str(&format!(" · {} retries", step.retries));
        }
        if let Some(failure) = &step.failure {
            detail.push_str(&format!(" · {}: {}", failure.code, failure.message));
        }
        push_event(
            &mut events,
            TimelineEvent {
                timestamp: stamp.clone(),
                epoch_ms: epoch,
                kind: TimelineEventKind::Step,
                title: if step.name.trim().is_empty() {
                    step.id.clone()
                } else {
                    step.name.clone()
                },
                detail,
                status: Some(step.status.clone()),
                step_index: Some(index),
                step_id: Some(step.id.clone()),
                ..Default::default()
            },
        );
        for artifact in &step.artifacts {
            artifact_step
                .entry(artifact.path.clone())
                .or_insert_with(|| (index, step.name.clone(), epoch, stamp.clone()));
        }
    }

    // --- events.ndjson (append-only; tolerant of malformed lines).
    let events_path = run_dir.join("events.ndjson");
    let mut iterations: Vec<ScenarioIterationInfo> = Vec::new();
    if events_path.is_file() {
        use std::io::{BufRead, BufReader};
        match std::fs::File::open(&events_path) {
            Ok(file) => {
                let reader = BufReader::new(file);
                let mut malformed = 0usize;
                for (seen_lines, line) in reader.lines().enumerate() {
                    if seen_lines >= TIMELINE_MAX_EVENT_LINES {
                        bundle.warnings.push(format!(
                            "events.ndjson exceeded {TIMELINE_MAX_EVENT_LINES} lines; later events are not shown"
                        ));
                        break;
                    }
                    let Ok(line) = line else { continue };
                    if line.trim().is_empty() {
                        continue;
                    }
                    let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
                        malformed += 1;
                        continue;
                    };
                    let stamp = value_str(&value, "ts")
                        .or_else(|| value_str(&value, "timestamp"))
                        .or_else(|| value_str(&value, "at"));
                    let epoch = stamp.as_deref().and_then(parse_rfc3339_ms);
                    let name = value_str(&value, "event").unwrap_or_else(|| "event".to_string());
                    let data = value
                        .get("data")
                        .cloned()
                        .unwrap_or(serde_json::Value::Null);
                    match name.as_str() {
                        "artifact" => {
                            if let Some(path) = value_str(&data, "path") {
                                if let Some(ms) = epoch {
                                    artifact_epoch.entry(path.clone()).or_insert(ms);
                                }
                                if let Some(stamp) = &stamp {
                                    artifact_stamp.entry(path).or_insert_with(|| stamp.clone());
                                }
                            }
                        }
                        "iteration" => {
                            let iteration =
                                data.get("iteration").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                            let status = value_str(&data, "status").unwrap_or_default();
                            let duration_ms = data.get("duration_ms").and_then(|v| v.as_u64());
                            let steps = data
                                .get("steps")
                                .and_then(|v| v.as_array())
                                .map(|a| a.len());
                            let summary = match steps {
                                Some(n) => format!("{n} step(s)"),
                                None => String::new(),
                            };
                            if iteration > 0 {
                                iterations.push(ScenarioIterationInfo {
                                    iteration,
                                    status: status.clone(),
                                    duration_ms,
                                    summary: summary.clone(),
                                });
                            }
                            push_event(
                                &mut events,
                                TimelineEvent {
                                    timestamp: stamp.clone(),
                                    epoch_ms: epoch,
                                    kind: TimelineEventKind::Iteration,
                                    title: format!("Iteration {iteration}"),
                                    detail: summary,
                                    status: (!status.is_empty()).then_some(status),
                                    ..Default::default()
                                },
                            );
                        }
                        "checkpoint" => {
                            let title = value_str(&data, "name")
                                .unwrap_or_else(|| "Checkpoint".to_string());
                            let note = value_str(&data, "note").unwrap_or_default();
                            push_event(
                                &mut events,
                                TimelineEvent {
                                    timestamp: stamp.clone(),
                                    epoch_ms: epoch,
                                    kind: TimelineEventKind::Checkpoint,
                                    title,
                                    detail: note,
                                    status: value_str(&data, "status"),
                                    ..Default::default()
                                },
                            );
                        }
                        "step_started" | "step_finished" => {
                            // Report steps are authoritative for finished
                            // steps; only surface ndjson steps with no report
                            // counterpart (e.g. a still-running step).
                            let step_id = value_str(&data, "step_id");
                            let known = step_id
                                .as_ref()
                                .is_some_and(|id| report.steps.iter().any(|s| &s.id == id));
                            if !known {
                                push_event(
                                    &mut events,
                                    TimelineEvent {
                                        timestamp: stamp.clone(),
                                        epoch_ms: epoch,
                                        kind: TimelineEventKind::Step,
                                        title: value_str(&data, "name")
                                            .or_else(|| step_id.clone())
                                            .unwrap_or_else(|| name.clone()),
                                        detail: value_str(&data, "message").unwrap_or_default(),
                                        status: value_str(&data, "status")
                                            .or_else(|| Some(name.clone())),
                                        step_id,
                                        ..Default::default()
                                    },
                                );
                            }
                        }
                        "run_started"
                        | "run_finished"
                        | "run_completed"
                        | "run_completed_with_failure" => {
                            push_event(
                                &mut events,
                                TimelineEvent {
                                    timestamp: stamp.clone(),
                                    epoch_ms: epoch,
                                    kind: TimelineEventKind::Run,
                                    title: name.clone(),
                                    detail: value_str(&data, "command").unwrap_or_default(),
                                    ..Default::default()
                                },
                            );
                        }
                        other => {
                            push_event(
                                &mut events,
                                TimelineEvent {
                                    timestamp: stamp.clone(),
                                    epoch_ms: epoch,
                                    kind: TimelineEventKind::Other,
                                    title: other.to_string(),
                                    detail: truncate_middle(&data.to_string(), 300),
                                    ..Default::default()
                                },
                            );
                        }
                    }
                }
                if malformed > 0 {
                    bundle.warnings.push(format!(
                        "{malformed} malformed events.ndjson line(s) were skipped"
                    ));
                }
            }
            Err(error) => bundle
                .warnings
                .push(format!("events.ndjson could not be read: {error}")),
        }
    } else {
        bundle.warnings.push(
            "No events.ndjson in this run directory; ordering falls back to step timestamps/index."
                .to_string(),
        );
    }

    // Scenario iterations recorded inside step details (scenario runs).
    for step in &report.steps {
        if let Some(items) = step.details.get("iterations").and_then(|v| v.as_array()) {
            for item in items {
                let iteration = item.get("iteration").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                if iteration == 0 || iterations.iter().any(|i| i.iteration == iteration) {
                    continue;
                }
                iterations.push(ScenarioIterationInfo {
                    iteration,
                    status: value_str(item, "status").unwrap_or_default(),
                    duration_ms: item.get("duration_ms").and_then(|v| v.as_u64()),
                    summary: item
                        .get("steps")
                        .and_then(|v| v.as_array())
                        .map(|a| format!("{} step(s)", a.len()))
                        .unwrap_or_default(),
                });
            }
        }
    }
    if iterations.is_empty() {
        if let Ok(path) = safe_join(run_dir, "scenario/result.json") {
            if let Ok(value) = read_json_file::<serde_json::Value>(&path) {
                if let Some(items) = value.get("iterations").and_then(|v| v.as_array()) {
                    for item in items {
                        let iteration =
                            item.get("iteration").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                        let passed = item
                            .get("passed")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        if iteration == 0 || iterations.iter().any(|i| i.iteration == iteration) {
                            continue;
                        }
                        iterations.push(ScenarioIterationInfo {
                            iteration,
                            status: if passed {
                                "passed".to_string()
                            } else {
                                "failed".to_string()
                            },
                            duration_ms: item.get("duration_ms").and_then(|v| v.as_u64()),
                            summary: item
                                .get("steps")
                                .and_then(|v| v.as_array())
                                .map(|a| format!("{} step(s)", a.len()))
                                .unwrap_or_default(),
                        });
                    }
                }
            }
        }
    }
    iterations.sort_by_key(|i| i.iteration);

    // --- Artifacts (deduped by path): classification events + views.
    let mut all_artifacts: Vec<ArtifactRef> = Vec::new();
    let mut seen_paths: std::collections::HashSet<String> = Default::default();
    for artifact in report
        .steps
        .iter()
        .flat_map(|s| s.artifacts.iter())
        .chain(report.artifacts.iter())
    {
        if seen_paths.insert(artifact.path.clone()) {
            all_artifacts.push(artifact.clone());
        }
    }
    let mut log_lines: Vec<TimelineLogLine> = Vec::new();
    let mut log_files_seen = 0usize;
    for artifact in &all_artifacts {
        let class = classify_artifact(artifact);
        let step_info = artifact_step.get(&artifact.path);
        let epoch = artifact_epoch
            .get(&artifact.path)
            .copied()
            .or_else(|| step_info.and_then(|(_, _, e, _)| *e));
        let stamp = artifact_stamp
            .get(&artifact.path)
            .cloned()
            .or_else(|| step_info.and_then(|(_, _, _, s)| s.clone()));
        let file_name = artifact
            .path
            .rsplit('/')
            .next()
            .unwrap_or(&artifact.path)
            .to_string();
        push_event(
            &mut events,
            TimelineEvent {
                timestamp: stamp,
                epoch_ms: epoch,
                kind: kind_for_class(class),
                title: file_name,
                detail: artifact.description.clone().unwrap_or_default(),
                step_index: step_info.map(|(i, _, _, _)| *i),
                step_id: step_info
                    .and_then(|(i, _, _, _)| report.steps.get(*i))
                    .map(|s| s.id.clone()),
                artifact_path: Some(artifact.path.clone()),
                artifact_kind: Some(artifact.kind.clone()),
                ..Default::default()
            },
        );
        match class {
            ArtifactClass::Screenshot => bundle.screenshots.push(ScreenshotInfo {
                path: artifact.path.clone(),
                timestamp: artifact_stamp
                    .get(&artifact.path)
                    .cloned()
                    .or_else(|| step_info.and_then(|(_, _, _, s)| s.clone())),
                step_index: step_info.map(|(i, _, _, _)| *i),
                step_name: step_info.map(|(_, n, _, _)| n.clone()).or_else(|| {
                    step_info
                        .and_then(|(i, _, _, _)| report.steps.get(*i))
                        .map(|s| s.name.clone())
                }),
            }),
            ArtifactClass::Hierarchy => {
                if bundle.hierarchies.len() < TIMELINE_MAX_HIERARCHIES {
                    let summary = hierarchy_summary_for(
                        run_dir,
                        artifact,
                        &bundle,
                        &artifact_epoch,
                        &artifact_stamp,
                        &artifact_step,
                        report,
                    );
                    bundle.hierarchies.push(summary);
                }
            }
            ArtifactClass::Log => {
                if log_files_seen < TIMELINE_MAX_LOG_FILES {
                    log_files_seen += 1;
                    match safe_join(run_dir, &artifact.path).and_then(|p| read_text_preview(&p)) {
                        Ok(preview) => {
                            let (mut lines, truncated) = parse_logcat_lines(
                                &preview.text,
                                TIMELINE_MAX_LOG_LINES.saturating_sub(log_lines.len()),
                            );
                            log_lines.append(&mut lines);
                            if truncated {
                                bundle.warnings.push(format!(
                                    "Log artifact {} was truncated to the first {TIMELINE_MAX_LOG_LINES} parsed lines for display",
                                    artifact.path
                                ));
                            }
                        }
                        Err(error) => bundle.warnings.push(format!(
                            "Log artifact {} could not be read: {error}",
                            artifact.path
                        )),
                    }
                } else {
                    bundle.warnings.push(format!("Log artifact {} skipped: beyond the {TIMELINE_MAX_LOG_FILES} log-file display cap", artifact.path));
                }
            }
            ArtifactClass::Other => {}
        }
    }
    if bundle.hierarchies.len() >= TIMELINE_MAX_HIERARCHIES {
        bundle.warnings.push(format!(
            "Only the first {TIMELINE_MAX_HIERARCHIES} hierarchy artifacts are summarised"
        ));
    }

    // Fill still-missing epochs from the previous known epoch (insertion
    // order is steps first, then the event log), then sort stably.
    let mut last_epoch: Option<i64> = None;
    for event in &mut events {
        match event.epoch_ms {
            Some(ms) => last_epoch = Some(ms),
            None => event.epoch_ms = last_epoch,
        }
    }
    events.sort_by(|a, b| {
        a.epoch_ms
            .unwrap_or(i64::MAX)
            .cmp(&b.epoch_ms.unwrap_or(i64::MAX))
            .then(a.seq.cmp(&b.seq))
    });
    for (index, event) in events.iter_mut().enumerate() {
        event.seq = index;
    }

    bundle.events = events;
    bundle.log_lines = log_lines;
    bundle.iterations = iterations;
    bundle
}

#[allow(clippy::type_complexity)]
fn hierarchy_summary_for(
    run_dir: &Path,
    artifact: &ArtifactRef,
    bundle: &TimelineBundle,
    artifact_epoch: &std::collections::HashMap<String, i64>,
    artifact_stamp: &std::collections::HashMap<String, String>,
    artifact_step: &std::collections::HashMap<String, (usize, String, Option<i64>, Option<String>)>,
    report: &RunReport,
) -> HierarchySummary {
    let step_index = artifact_step.get(&artifact.path).map(|(i, _, _, _)| *i);
    let mut summary = HierarchySummary {
        path: artifact.path.clone(),
        timestamp: artifact_stamp.get(&artifact.path).cloned().or_else(|| {
            artifact_step
                .get(&artifact.path)
                .and_then(|(_, _, _, s)| s.clone())
        }),
        step_index,
        ..Default::default()
    };
    let _ = (bundle, artifact_epoch, report);
    match safe_join(run_dir, &artifact.path).and_then(|p| read_text_preview(&p)) {
        Ok(preview) => {
            let (count, package, texts) = summarize_hierarchy_xml(&preview.text);
            summary.node_count = count;
            summary.package = package;
            summary.visible_texts = texts;
        }
        Err(_) => {
            summary.node_count = 0;
        }
    }
    summary
}

/// One-screen release-candidate summary from report fields (+ iteration
/// info already aggregated in the bundle). Pure and tolerant.
pub fn build_release_summary(report: &RunReport, bundle: &TimelineBundle) -> ReleaseSummary {
    let mut summary = ReleaseSummary {
        run_id: report.run_id.clone(),
        status: report.status.clone(),
        command: report.command.clone(),
        project: report.project.clone(),
        started_at: report.started_at.clone(),
        duration_ms: report.duration_ms,
        total_steps: report.steps.len(),
        artifact_count: report.artifacts.len(),
        screenshot_count: bundle.screenshots.len(),
        hierarchy_count: bundle.hierarchies.len(),
        log_count: bundle.log_lines.len(),
        ..Default::default()
    };
    for step in &report.steps {
        match step.status.to_ascii_lowercase().as_str() {
            "passed" | "pass" | "success" | "succeeded" => summary.pass_count += 1,
            "failed" | "fail" | "failure" | "error" => summary.fail_count += 1,
            "skipped" | "skip" | "ignored" => summary.skip_count += 1,
            _ => summary.other_count += 1,
        }
        if step.retries > 0 {
            summary.flaky_highlights.push(format!(
                "{} retried {}x ({}), {}",
                step.name,
                step.retries,
                step.status,
                format_step_duration(step.duration_ms)
            ));
        }
        let perf = perf_tokens(&step.details, &step.name);
        for token in perf {
            if summary.perf_highlights.len() < 6 {
                summary.perf_highlights.push(token);
            }
        }
    }
    if summary.total_steps > 0 {
        summary.pass_rate_percent =
            Some(summary.pass_count as f64 * 100.0 / summary.total_steps as f64);
    }
    let build = &report.build;
    summary.build_line = format!(
        "{} {} ({}) · apk {} · verified {}",
        build.package.as_deref().unwrap_or("-"),
        build.version_name.as_deref().unwrap_or("-"),
        build
            .version_code
            .map(|v| v.to_string())
            .unwrap_or_else(|| "-".to_string()),
        build
            .apk_sha256
            .as_deref()
            .map(|s| truncate_middle(s, 16))
            .unwrap_or_else(|| "-".to_string()),
        if build.verified { "yes" } else { "no" }
    );
    let device_model = report
        .device
        .as_ref()
        .and_then(|d| d.get("model"))
        .and_then(|v| v.as_str())
        .unwrap_or("-");
    summary.device_line = format!(
        "{} · {}",
        report.device_serial.as_deref().unwrap_or("-"),
        device_model
    );
    if let Some(failure) = &report.failure {
        summary.failure_line = Some(format!("{}: {}", failure.code, failure.message));
    }
    let mut slowest: Vec<&crate::models::Step> = report.steps.iter().collect();
    slowest.sort_by_key(|step| std::cmp::Reverse(step.duration_ms));
    summary.slowest_steps = slowest
        .iter()
        .take(3)
        .map(|s| format!("{} — {}", s.name, format_step_duration(s.duration_ms)))
        .collect();
    if !bundle.iterations.is_empty() {
        let passed = bundle
            .iterations
            .iter()
            .filter(|i| {
                matches!(
                    i.status.to_ascii_lowercase().as_str(),
                    "passed" | "pass" | "success"
                )
            })
            .count();
        let failed = bundle
            .iterations
            .iter()
            .filter(|i| {
                matches!(
                    i.status.to_ascii_lowercase().as_str(),
                    "failed" | "fail" | "failure" | "error"
                )
            })
            .count();
        summary.iteration_summary = Some(format!(
            "{} iteration(s): {passed} passed, {failed} failed",
            bundle.iterations.len()
        ));
        if passed > 0 && failed > 0 {
            summary.flaky_highlights.push(format!(
                "Scenario iterations are mixed ({passed} passed / {failed} failed) — possible flake"
            ));
        }
    }
    summary
}

fn format_step_duration(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else {
        format!("{:.1}s", ms as f64 / 1000.0)
    }
}

/// Pull a few perf-looking key=value tokens out of step detail JSON.
fn perf_tokens(value: &serde_json::Value, step_name: &str) -> Vec<String> {
    let mut out = Vec::new();
    collect_perf_tokens(value, step_name, &mut out, 0);
    out
}

fn collect_perf_tokens(
    value: &serde_json::Value,
    step_name: &str,
    out: &mut Vec<String>,
    depth: usize,
) {
    if out.len() >= 3 || depth > 4 {
        return;
    }
    match value {
        serde_json::Value::Object(map) => {
            for (key, val) in map {
                let lower = key.to_ascii_lowercase();
                if (lower.contains("jank")
                    || lower.contains("frame")
                    || lower.contains("total_time")
                    || lower.contains("this_time")
                    || lower.contains("wait_time"))
                    && !val.is_null()
                {
                    out.push(format!(
                        "{step_name}: {key}={}",
                        truncate_middle(&val.to_string(), 60)
                    ));
                    if out.len() >= 3 {
                        return;
                    }
                }
                collect_perf_tokens(val, step_name, out, depth + 1);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items.iter().take(20) {
                collect_perf_tokens(item, step_name, out, depth + 1);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_parent_directory_escape() {
        let temp = tempfile::tempdir().unwrap();
        assert!(safe_join(temp.path(), "../secret").is_err());
        assert!(safe_join(temp.path(), "C:/secret").is_err());
        assert!(safe_join(temp.path(), "logs/ok.txt").is_ok());
    }

    #[test]
    fn formats_xml_readably() {
        let formatted = format_xml("<root><child value=\"1\">text</child></root>");
        assert!(formatted.contains("<root>"));
        assert!(formatted.contains("  <child value=\"1\">"));
    }

    #[test]
    fn truncates_in_the_middle() {
        let value = "0123456789abcdef";
        let truncated = truncate_middle(value, 10);
        assert!(truncated.starts_with("012"));
        assert!(truncated.contains("..."));
        assert!(truncated.ends_with("def"));
    }
}
#[cfg(test)]
mod timeline_tests {
    use super::*;
    use crate::models::{ArtifactRef, RunReport, Step};

    fn artifact(path: &str, kind: &str) -> ArtifactRef {
        ArtifactRef {
            path: path.to_string(),
            kind: kind.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn classifies_artifacts() {
        assert_eq!(
            classify_artifact(&artifact("screenshots/a.png", "screenshot")),
            ArtifactClass::Screenshot
        );
        assert_eq!(
            classify_artifact(&artifact("ui/tree.xml", "hierarchy")),
            ArtifactClass::Hierarchy
        );
        assert_eq!(
            classify_artifact(&artifact("logs/logcat.txt", "logcat")),
            ArtifactClass::Log
        );
        assert_eq!(
            classify_artifact(&artifact("misc/blob.bin", "diagnostic")),
            ArtifactClass::Other
        );
    }

    #[test]
    fn parses_logcat_shapes() {
        let brief = parse_logcat_line("E/AndroidRuntime( 1234): FATAL EXCEPTION: main");
        assert_eq!(brief.level, "error");
        assert_eq!(brief.tag, "AndroidRuntime");
        assert!(brief.crash);

        let thread = parse_logcat_line("01-02 03:04:05.123  1234  5678 D MyTag: hello");
        assert_eq!(thread.level, "debug");
        assert_eq!(thread.tag, "MyTag");
        assert_eq!(thread.message, "hello");
        assert_eq!(thread.timestamp.as_deref(), Some("01-02 03:04:05.123"));

        let plain = parse_logcat_line("not a log line at all");
        assert_eq!(plain.level, "verbose");
        assert_eq!(plain.message, "not a log line at all");
    }

    #[test]
    fn bundle_orders_missing_timestamps_by_step_index() {
        let temp = tempfile::tempdir().unwrap();
        let report = RunReport {
            run_id: "run-1".to_string(),
            started_at: "2026-01-01T00:00:00Z".to_string(),
            steps: vec![
                Step {
                    id: "step-001".into(),
                    name: "first".into(),
                    status: "success".into(),
                    duration_ms: 100,
                    ..Default::default()
                },
                Step {
                    id: "step-002".into(),
                    name: "second".into(),
                    status: "failed".into(),
                    duration_ms: 50,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        // No events.ndjson on disk: steps still appear, in index order.
        let bundle = load_timeline_bundle(temp.path(), &report);
        let step_events: Vec<&TimelineEvent> = bundle
            .events
            .iter()
            .filter(|e| e.kind == TimelineEventKind::Step)
            .collect();
        assert_eq!(step_events.len(), 2);
        assert_eq!(step_events[0].title, "first");
        assert_eq!(step_events[1].title, "second");
        assert!(bundle.warnings.iter().any(|w| w.contains("events.ndjson")));
    }

    #[test]
    fn release_summary_counts_statuses() {
        let report = RunReport {
            run_id: "run-2".to_string(),
            status: "failed".to_string(),
            steps: vec![
                Step {
                    name: "a".into(),
                    status: "success".into(),
                    duration_ms: 10,
                    ..Default::default()
                },
                Step {
                    name: "b".into(),
                    status: "failed".into(),
                    duration_ms: 20,
                    retries: 2,
                    ..Default::default()
                },
                Step {
                    name: "c".into(),
                    status: "skipped".into(),
                    duration_ms: 0,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let bundle = TimelineBundle::default();
        let summary = build_release_summary(&report, &bundle);
        assert_eq!(summary.pass_count, 1);
        assert_eq!(summary.fail_count, 1);
        assert_eq!(summary.skip_count, 1);
        assert_eq!(summary.pass_rate_percent.map(|v| v.round()), Some(33.0));
        assert!(
            summary
                .flaky_highlights
                .iter()
                .any(|h| h.contains("retried"))
        );
        assert_eq!(
            summary.slowest_steps.first().map(|s| s.as_str()),
            Some("b — 20ms")
        );
    }

    #[test]
    fn hierarchy_summary_counts_nodes() {
        let (count, package, texts) = summarize_hierarchy_xml(
            "<hierarchy><node package=\"com.example\" text=\"Hello\" /><node text=\"\" /></hierarchy>",
        );
        assert_eq!(count, 3);
        assert_eq!(package.as_deref(), Some("com.example"));
        assert_eq!(texts, vec!["Hello".to_string()]);
        assert_eq!(summarize_hierarchy_xml("not xml").0, 0);
    }
}
