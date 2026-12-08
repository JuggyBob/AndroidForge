//! Embedded JSON Schemas for AndroidForge command results.
//!
//! This crate is the single publishable home of the 38 schema files under
//! `schema/`. The CLI embeds them through this registry so a packaged
//! `androidforge` binary carries its schemas without depending on the
//! repository layout.

/// Every embedded schema as `(file name, schema text)` pairs, in registry order.
pub fn schema_files() -> Vec<(&'static str, &'static str)> {
    vec![
        ("androidforge.schema.json", include_str!("../schema/androidforge.schema.json")),
        ("adapter.schema.json", include_str!("../schema/adapter.schema.json")),
        ("fixture.schema.json", include_str!("../schema/fixture.schema.json")),
        ("hook.schema.json", include_str!("../schema/hook.schema.json")),
        ("conformance.schema.json", include_str!("../schema/conformance.schema.json")),
        ("analysis.schema.json", include_str!("../schema/analysis.schema.json")),
        ("maintenance.schema.json", include_str!("../schema/maintenance.schema.json")),
        ("context.schema.json", include_str!("../schema/context.schema.json")),
        ("observation.schema.json", include_str!("../schema/observation.schema.json")),
        ("ui-diff.schema.json", include_str!("../schema/ui-diff.schema.json")),
        ("diagnosis.schema.json", include_str!("../schema/diagnosis.schema.json")),
        ("session-ensure.schema.json", include_str!("../schema/session-ensure.schema.json")),
        ("repair-plan.schema.json", include_str!("../schema/repair-plan.schema.json")),
        ("agent-test.schema.json", include_str!("../schema/agent-test.schema.json")),
        ("action-receipt.schema.json", include_str!("../schema/action-receipt.schema.json")),
        ("recurrence.schema.json", include_str!("../schema/recurrence.schema.json")),
        ("apk-resolution.schema.json", include_str!("../schema/apk-resolution.schema.json")),
        ("apk-diff.schema.json", include_str!("../schema/apk-diff.schema.json")),
        ("app-verify.schema.json", include_str!("../schema/app-verify.schema.json")),
        ("app-data.schema.json", include_str!("../schema/app-data.schema.json")),
        ("ui-wait.schema.json", include_str!("../schema/ui-wait.schema.json")),
        ("network-mock.schema.json", include_str!("../schema/network-mock.schema.json")),
        ("visual-diff.schema.json", include_str!("../schema/visual-diff.schema.json")),
        ("session-list.schema.json", include_str!("../schema/session-list.schema.json")),
        ("tools-catalog.schema.json", include_str!("../schema/tools-catalog.schema.json")),
        ("bundle.schema.json", include_str!("../schema/bundle.schema.json")),
        ("health.schema.json", include_str!("../schema/health.schema.json")),
        ("matrix.schema.json", include_str!("../schema/matrix.schema.json")),
        ("performance.schema.json", include_str!("../schema/performance.schema.json")),
        ("agent-brief.schema.json", include_str!("../schema/agent-brief.schema.json")),
        ("wireless.schema.json", include_str!("../schema/wireless.schema.json")),
        ("frames.schema.json", include_str!("../schema/frames.schema.json")),
        ("capture-launch.schema.json", include_str!("../schema/capture-launch.schema.json")),
        ("network-mock-scenario.schema.json", include_str!("../schema/network-mock-scenario.schema.json")),
        ("visual-baseline.schema.json", include_str!("../schema/visual-baseline.schema.json")),
        ("a11y.schema.json", include_str!("../schema/a11y.schema.json")),
        ("scenario.schema.json", include_str!("../schema/scenario.schema.json")),
        ("report.schema.json", include_str!("../schema/report.schema.json")),
    ]
}

/// Look up one schema by file name.
pub fn schema(name: &str) -> Option<&'static str> {
    schema_files().into_iter().find(|(candidate, _)| *candidate == name).map(|(_, text)| text)
}

/// Number of embedded schemas.
pub const SCHEMA_COUNT: usize = 38;
