use std::time::{Duration, Instant};

use androidforge_adb::AdbClient;
use androidforge_core::error::{ErrorCode, ForgeError, Result};
use androidforge_core::model::ArtifactRef;
use androidforge_core::run::RunContext;
use androidforge_core::session::Session;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstrumentationResult {
    pub success: bool,
    pub package: String,
    pub runner: String,
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub numtests: Option<u32>,
    #[serde(default)]
    pub passed: u32,
    #[serde(default)]
    pub failed: u32,
    #[serde(default)]
    pub errors: u32,
    #[serde(default)]
    pub skipped: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failing_tests: Vec<String>,
    #[serde(default)]
    pub timed_out: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<ArtifactRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_preview: Option<String>,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct InstrumentationCounts {
    pub(crate) numtests: Option<u32>,
    pub(crate) passed: u32,
    pub(crate) failed: u32,
    pub(crate) errors: u32,
    pub(crate) skipped: u32,
    pub(crate) failing_tests: Vec<String>,
    pub(crate) last_test: Option<String>,
}

/// Parse the am instrument status stream into structured counts. Status codes:
/// 1 = test started, 0 = passed, -1 = failed, -2 = error, -3 = skipped
/// (assumption violation).
pub(crate) fn parse_instrumentation_counts(text: &str) -> InstrumentationCounts {
    let mut counts = InstrumentationCounts::default();
    let mut current_test: Option<String> = None;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if let Some(rest) = line.strip_prefix("INSTRUMENTATION_STATUS:") {
            for token in rest.split_whitespace() {
                if let Some(value) = token.strip_prefix("numtests=") {
                    counts.numtests = value.parse().ok();
                } else if let Some(value) = token.strip_prefix("test=") {
                    current_test = Some(value.to_string());
                    counts.last_test = Some(value.to_string());
                }
            }
        } else if let Some(rest) = line.strip_prefix("INSTRUMENTATION_STATUS_CODE:") {
            match rest.trim() {
                "0" => counts.passed += 1,
                "-1" => {
                    counts.failed += 1;
                    if let Some(test) = &current_test {
                        counts.failing_tests.push(test.clone());
                    }
                }
                "-2" => {
                    counts.errors += 1;
                    if let Some(test) = &current_test {
                        counts.failing_tests.push(test.clone());
                    }
                }
                "-3" => counts.skipped += 1,
                _ => {}
            }
        }
    }
    counts
}

/// Build the -e arguments for am instrument. When both class and method are
/// present they are combined into the canonical single class#method filter,
/// which every AndroidJUnitRunner version honours; separate class/method
/// extras are ignored by some runner versions, silently running the whole
/// class.
pub(crate) fn instrumentation_extras_args(extras: &[(String, String)]) -> Vec<String> {
    // Last-wins dedupe for every key so duplicate class extras cannot emit conflicting filters (M19).
    let mut deduped: Vec<(String, String)> = Vec::new();
    for (key, value) in extras {
        if let Some(existing) = deduped.iter_mut().find(|(k, _)| k == key) {
            existing.1 = value.clone();
        } else {
            deduped.push((key.clone(), value.clone()));
        }
    }
    let extras = &deduped;
    let class = extras
        .iter()
        .find(|(key, _)| key == "class")
        .map(|(_, value)| value.clone());
    let method = extras
        .iter()
        .find(|(key, _)| key == "method")
        .map(|(_, value)| value.clone());
    let mut args = Vec::new();
    let mut emitted_class = false;
    let mut emitted_method = false;
    for (key, value) in extras {
        if key == "class" && !emitted_class {
            emitted_class = true;
            args.push("-e".to_string());
            args.push("class".to_string());
            match (&class, &method) {
                (Some(class), Some(method)) => args.push(format!("{class}#{method}")),
                (Some(class), None) => args.push(class.clone()),
                _ => args.push(value.clone()),
            }
        } else if key == "method" && !emitted_method {
            emitted_method = true;
            if class.is_none() {
                args.push("-e".to_string());
                args.push("method".to_string());
                args.push(value.clone());
            }
            // With a class present the method is already in class#method.
        } else {
            args.push("-e".to_string());
            args.push(key.clone());
            args.push(value.clone());
        }
    }
    args
}

#[allow(clippy::too_many_arguments)]
pub async fn run_instrumentation(
    adb: &AdbClient,
    session: &Session,
    run: &mut RunContext,
    package: &str,
    runner: &str,
    extras: &[(String, String)],
    timeout: Duration,
    trace: bool,
) -> Result<InstrumentationResult> {
    if package.trim().is_empty() || runner.trim().is_empty() {
        return Err(ForgeError::invalid_argument(
            "instrumentation requires a test package and runner",
        )
        .with_suggestion("Example: androidforge test instrumentation com.example.test/androidx.test.runner.AndroidJUnitRunner"));
    }
    let serial = session.serial()?.to_string();
    let component = if package.contains('/') {
        package.to_string()
    } else {
        format!("{package}/{runner}")
    };
    let extra_args = instrumentation_extras_args(extras);
    let step = run.start_step(
        format!("instrumentation:{component}"),
        format!("am instrument -w -r {} {component}", extra_args.join(" ")),
    )?;
    let started = Instant::now();
    let mut args = vec![
        "am".to_string(),
        "instrument".to_string(),
        "-w".to_string(),
        "-r".to_string(),
    ];
    args.extend(extra_args);
    args.push(component.clone());
    // Unchecked: a timeout kill or non-zero am exit must still produce a
    // persisted log and structured counts instead of a generic ADB error
    // with exit_code unknown.
    let output = adb
        .shell_args_unchecked(&serial, &args, Some(timeout), Some(16 * 1024 * 1024))
        .await;
    let (output, artifacts) = match output {
        Ok(output) => {
            let text = output.combined_text();
            let artifact = run.write_text_artifact(
                "logs/instrumentation.txt",
                "instrumentation_output",
                Some("Instrumentation stdout/stderr"),
                &text,
            )?;
            (output, vec![artifact])
        }
        Err(error) => {
            run.finish_step_failure(step, &error, Vec::new())?;
            return Err(error);
        }
    };
    let text = output.combined_text();
    let lower = text.to_ascii_lowercase();
    let failed = lower.contains("failures!!!")
        || lower.contains("process crashed")
        || lower.contains("instrumentation_failed")
        || lower.contains("instrumentation failed");
    let counts = parse_instrumentation_counts(&text);
    let executed = counts.passed + counts.failed + counts.errors + counts.skipped;
    let complete = counts
        .numtests
        .is_some_and(|expected| expected > 0 && executed == expected);
    let success = complete
        && output.success
        && !output.timed_out
        && !failed
        && counts.failed == 0
        && counts.errors == 0
        && counts.passed > 0;
    let result = InstrumentationResult {
        success,
        package: package.to_string(),
        runner: runner.to_string(),
        exit_code: output.exit_code,
        numtests: counts.numtests,
        passed: counts.passed,
        failed: counts.failed,
        errors: counts.errors,
        skipped: counts.skipped,
        failing_tests: counts.failing_tests.clone(),
        timed_out: output.timed_out,
        artifacts: artifacts.clone(),
        output_preview: Some(text.chars().take(12000).collect()),
        duration_ms: started.elapsed().as_millis() as u64,
        warnings: if success && counts.skipped > 0 {
            vec![format!(
                "{} test(s) were skipped (assumption violations); {} passed",
                counts.skipped, counts.passed
            )]
        } else if success {
            Vec::new()
        } else if output.timed_out {
            vec![format!(
                "Instrumentation timed out after {}ms; partial output is preserved.",
                timeout.as_millis()
            )]
        } else {
            vec![
                "Instrumentation output indicates test failure; the complete output is preserved."
                    .to_string(),
            ]
        },
    };
    let _ = trace;
    if success {
        run.finish_step_success(
            step,
            serde_json::json!({
                "package": package,
                "runner": runner,
                "exit_code": output.exit_code,
                "numtests": result.numtests,
                "passed": result.passed,
                "failed": result.failed,
                "errors": result.errors,
                "skipped": result.skipped,
            }),
            artifacts,
        )?;
        Ok(result)
    } else if output.timed_out {
        let foreground = adb.current_focus(&serial).await;
        let mut error = ForgeError::new(
            ErrorCode::InstrumentationTimeout,
            format!("instrumentation timed out after {}ms", timeout.as_millis()),
        )
        .with_context("timed_out", serde_json::json!(true))
        .with_context("duration_ms", serde_json::json!(result.duration_ms))
        .with_context("numtests", serde_json::json!(result.numtests))
        .with_context("passed", serde_json::json!(result.passed))
        .with_context("failed", serde_json::json!(result.failed))
        .with_context("errors", serde_json::json!(result.errors))
        .with_context("skipped", serde_json::json!(result.skipped))
        .with_context("failing_tests", serde_json::json!(result.failing_tests))
        .with_context_string("command", format!("am instrument -w -r {} {component}", instrumentation_extras_args(extras).join(" ")) )
        .with_context_string("output", text.chars().take(6000).collect::<String>())
        .with_artifacts(artifacts)
        .with_suggestion("The last announced test is in last_test; a test that never reaches its assertions usually means the target Activity never became foreground. Run androidforge app launch for the target Activity and retry.")
        .session(session.id.clone())
        .device(serial.clone());
        if let Some(test) = &counts.last_test {
            error = error.with_context_string("last_test", test.clone());
        }
        if let Some(foreground) = foreground {
            error = error
                .with_context_string("foreground_package", foreground.package.clone())
                .with_context_string(
                    "foreground_activity",
                    foreground.activity.clone().unwrap_or_default(),
                );
        }
        run.finish_step_failure(step, &error, result.artifacts.clone())?;
        Err(error)
    } else {
        let error = ForgeError::new(
            ErrorCode::CommandFailed,
            "instrumentation tests reported failure",
        )
        .with_context("numtests", serde_json::json!(result.numtests))
        .with_context("passed", serde_json::json!(result.passed))
        .with_context("failed", serde_json::json!(result.failed))
        .with_context("errors", serde_json::json!(result.errors))
        .with_context("skipped", serde_json::json!(result.skipped))
        .with_context("failing_tests", serde_json::json!(result.failing_tests))
        .with_context_string("output", text.chars().take(6000).collect::<String>())
        .with_artifacts(artifacts)
        .with_suggestion(
            "Import the JUnit XML into the same run with androidforge report import junit.",
        )
        .session(session.id.clone());
        run.finish_step_failure(step, &error, result.artifacts.clone())?;
        Err(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_and_method_combine_into_one_filter() {
        let extras = vec![
            ("class".to_string(), "com.example.UiTest".to_string()),
            ("method".to_string(), "timerPresets".to_string()),
        ];
        assert_eq!(
            instrumentation_extras_args(&extras),
            vec![
                "-e".to_string(),
                "class".to_string(),
                "com.example.UiTest#timerPresets".to_string()
            ]
        );
        let class_only = vec![("class".to_string(), "com.example.UiTest".to_string())];
        assert_eq!(
            instrumentation_extras_args(&class_only),
            vec![
                "-e".to_string(),
                "class".to_string(),
                "com.example.UiTest".to_string()
            ]
        );
    }

    #[test]
    fn counts_parse_status_stream() {
        let text = "INSTRUMENTATION_STATUS: numtests=3\nINSTRUMENTATION_STATUS: test=alpha\nINSTRUMENTATION_STATUS_CODE: 1\nINSTRUMENTATION_STATUS_CODE: 0\nINSTRUMENTATION_STATUS: test=beta\nINSTRUMENTATION_STATUS_CODE: -1\nINSTRUMENTATION_STATUS: test=gamma\nINSTRUMENTATION_STATUS_CODE: -3\n";
        let counts = parse_instrumentation_counts(text);
        assert_eq!(counts.numtests, Some(3));
        assert_eq!(counts.passed, 1);
        assert_eq!(counts.failed, 1);
        assert_eq!(counts.skipped, 1);
        assert_eq!(counts.failing_tests, vec!["beta".to_string()]);
        assert_eq!(counts.last_test.as_deref(), Some("gamma"));
    }
}
