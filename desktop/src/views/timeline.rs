use std::collections::HashMap;
use std::path::Path;

use eframe::egui;
use egui::{RichText, Vec2};

use crate::app::App;
use crate::backend::evidence;
use crate::components::*;
use crate::models::*;
use crate::state::*;
use crate::theme;
use crate::views::format_duration;

const KIND_FILTERS: [(&str, &str); 10] = [
    ("all", "All events"),
    ("step", "Steps"),
    ("run", "Run"),
    ("screenshot", "Screenshots"),
    ("hierarchy", "Hierarchy"),
    ("logcat", "Logcat"),
    ("iteration", "Iterations"),
    ("checkpoint", "Checkpoints"),
    ("artifact", "Artifacts"),
    ("other", "Other"),
];
const LOG_LEVELS: [&str; 6] = ["verbose", "debug", "info", "warn", "error", "fatal"];
const MAX_LOG_ROWS_SHOWN: usize = 250;

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let Some(detail) = app.run_detail.as_ref() else {
        no_run_state(app, ui);
        return;
    };
    let report = detail.detail.report.clone();
    let run_dir_str = detail.detail.path.path.clone();
    let key = format!("{}|{}", report.run_id, run_dir_str);

    if app.timeline.loaded_for.as_deref() != Some(key.as_str())
        && app.timeline.loading_for.as_deref() != Some(key.as_str())
    {
        app.timeline.reset_for_run();
        app.timeline.loading_for = Some(key.clone());
        app.timeline.requested_run_id = Some(report.run_id.clone());
        let run_dir = std::path::PathBuf::from(&run_dir_str);
        let bundle_report = report.clone();
        let event_key = key.clone();
        app.spawn_event(ui.ctx(), move || AppEvent::TimelineBundle {
            key: event_key,
            result: Ok(evidence::load_timeline_bundle(&run_dir, &bundle_report)),
        });
    }
    if app.timeline.bundle.is_none() {
        ui.spinner();
        ui.label("Loading timeline…");
        if let Some(error) = &app.timeline.load_error {
            ui.label(error.as_str());
        }
        return;
    }

    // Locate the selected event (cloned out so later mutable state updates
    // in this frame do not fight the bundle borrow).
    let (event_count, selected_abs, selected_event, warnings, rc_summary) = {
        let bundle = app.timeline.bundle.as_ref();
        match bundle {
            Some(bundle) => {
                let selected = app
                    .timeline
                    .selected_event
                    .filter(|i| *i < bundle.events.len())
                    .or_else(|| bundle.events.first().map(|_| 0));
                (
                    bundle.events.len(),
                    selected,
                    selected.and_then(|i| bundle.events.get(i)).cloned(),
                    bundle.warnings.clone(),
                    Some(evidence::build_release_summary(&report, bundle)),
                )
            }
            None => (0, None, None, Vec::new(), None),
        }
    };

    // One bounded decode / hierarchy read per frame, before rendering.
    if let Some(event) = &selected_event {
        if event.kind == TimelineEventKind::Screenshot {
            if let Some(path) = &event.artifact_path {
                ensure_cached_image(
                    &mut app.timeline.image_cache,
                    &mut app.timeline.image_errors,
                    &mut app.timeline.image_order,
                    Path::new(&run_dir_str),
                    path,
                    ui.ctx(),
                    "timeline",
                );
            }
        }
        if event.kind == TimelineEventKind::Hierarchy {
            if let Some(path) = &event.artifact_path {
                if app.timeline.hierarchy_key.as_deref() != Some(path.as_str()) {
                    load_hierarchy_text(app, &run_dir_str, path);
                }
            }
        }
    }

    // Local copies of filter fields (written back at the end of the frame).
    let mut event_search = app.timeline.event_search.clone();
    let mut kind_filter = app.timeline.kind_filter.clone();
    let mut log_package = app.timeline.log_package.clone();
    let mut log_level = app.timeline.log_level.clone();
    let mut log_crash_only = app.timeline.log_crash_only;
    let mut log_search = app.timeline.log_search.clone();
    let mut show_rc = app.timeline.show_rc_summary;

    let mut pending_select: Option<usize> = None;
    let mut pending_decode: Option<String> = None;
    let mut pending_open: Option<String> = None;
    let mut pending_refresh = false;
    let mut pending_back = false;
    let mut pending_compare = false;

    page_header(
        ui,
        "Evidence timeline",
        "Steps, events.ndjson, screenshots, hierarchy observations, logcat and scenario iterations merged by time (step order when a timestamp is missing).",
    );

    ui.horizontal(|ui| {
        if ghost_button(ui, "Back to runs").clicked() {
            pending_back = true;
        }
        ui.label(RichText::new(&report.run_id).size(15.0).strong());
        status_pill(ui, &report.status, theme::status_color(&report.status));
        if app.run_loading {
            ui.spinner();
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if secondary_button(ui, "Open folder").clicked() && !run_dir_str.is_empty() {
                pending_open = Some(run_dir_str.clone());
            }
            if ghost_button(ui, "Copy path").clicked() && !run_dir_str.is_empty() {
                ui.ctx().copy_text(run_dir_str.clone());
            }
            if ghost_button(ui, "Compare").clicked() {
                pending_compare = true;
            }
            if secondary_button(ui, "Reload timeline").clicked() {
                pending_refresh = true;
            }
        });
    });
    ui.label(
        RichText::new(format!(
            "{} · {} · started {} · {} · {} event(s)",
            report.project,
            report.command,
            report.started_at,
            format_duration(report.duration_ms),
            event_count
        ))
        .size(10.0)
        .color(theme::MUTED),
    );
    for warning in &warnings {
        warning_banner(ui, warning);
    }
    if let Some(error) = &app.timeline.load_error {
        error_banner(ui, error);
    }
    ui.add_space(4.0);

    // ---- Release-candidate summary -------------------------------------
    ui.horizontal(|ui| {
        ui.checkbox(&mut show_rc, "Release-candidate summary");
    });
    if show_rc {
        if let Some(summary) = &rc_summary {
            rc_summary_card(ui, summary, &report);
        }
    }

    // ---- Screenshot strip ----------------------------------------------
    screenshot_strip(app, ui, &mut pending_select, &mut pending_decode);

    // ---- Scenario iterations -------------------------------------------
    iterations_strip(app, ui, &mut pending_select);

    // ---- Scrubber --------------------------------------------------------
    if event_count > 0 {
        card(ui, |ui| {
            section_title(ui, "Scrubber");
            let mut pos = selected_abs.unwrap_or(0) as f32;
            let max = (event_count - 1) as f32;
            ui.horizontal(|ui| {
                if secondary_button(ui, "‹ Prev").clicked() {
                    let next = selected_abs.unwrap_or(0).saturating_sub(1);
                    pending_select = Some(next);
                }
                let slider = ui.add(egui::Slider::new(&mut pos, 0.0..=max).show_value(false));
                if slider.changed() {
                    pending_select = Some(pos.round() as usize);
                }
                if secondary_button(ui, "Next ›").clicked() {
                    let next = (selected_abs.unwrap_or(0) + 1).min(event_count - 1);
                    pending_select = Some(next);
                }
                small(
                    ui,
                    format!(
                        "event {} / {}",
                        selected_abs.map(|i| i + 1).unwrap_or(0),
                        event_count
                    ),
                );
            });
            if let Some(event) = &selected_event {
                small(
                    ui,
                    format!(
                        "{} · {} · {}",
                        event.kind.label(),
                        event.timestamp.as_deref().unwrap_or("no timestamp"),
                        event.title
                    ),
                );
            }
        });
        ui.add_space(theme::PAGE_GAP);
    }

    // ---- Filters ---------------------------------------------------------
    card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Kind").size(10.0).color(theme::MUTED));
            let label = KIND_FILTERS
                .iter()
                .find(|(k, _)| *k == kind_filter)
                .map(|(_, label)| *label)
                .unwrap_or("All events")
                .to_string();
            egui::ComboBox::from_id_salt("timeline-kind")
                .width(140.0)
                .selected_text(label)
                .show_ui(ui, |ui| {
                    for (k, label) in KIND_FILTERS {
                        ui.selectable_value(&mut kind_filter, k.to_string(), label);
                    }
                });
            ui.label(RichText::new("Search").size(10.0).color(theme::MUTED));
            ui.add(
                egui::TextEdit::singleline(&mut event_search)
                    .desired_width(220.0)
                    .hint_text("title, detail, artifact path"),
            );
        });
    });
    ui.add_space(theme::PAGE_GAP);

    // ---- Event list + detail pane ---------------------------------------
    let filtered: Vec<usize> = {
        let query = event_search.trim().to_ascii_lowercase();
        app.timeline
            .bundle
            .as_ref()
            .map(|bundle| {
                bundle
                    .events
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| kind_filter == "all" || e.kind.filter_key() == kind_filter)
                    .filter(|(_, e)| {
                        query.is_empty()
                            || e.title.to_ascii_lowercase().contains(&query)
                            || e.detail.to_ascii_lowercase().contains(&query)
                            || e.artifact_path
                                .as_deref()
                                .is_some_and(|p| p.to_ascii_lowercase().contains(&query))
                    })
                    .map(|(i, _)| i)
                    .collect()
            })
            .unwrap_or_default()
    };

    if event_count == 0 {
        empty_state(
            ui,
            "No timeline events",
            "This run has no steps and no events.ndjson entries. Open the run folder to inspect the raw files.",
        );
    } else {
        let app_shared: &App = app;
        ui.columns(2, |columns| {
            columns[0].set_min_width(300.0);
            columns[0].set_max_width(460.0);
            egui::ScrollArea::vertical()
                .id_salt("timeline-events")
                .max_height(540.0)
                .show(&mut columns[0], |ui| {
                    if filtered.is_empty() {
                        muted(ui, "No events match the current filters.");
                    }
                    if let Some(bundle) = app_shared.timeline.bundle.as_ref() {
                        for index in &filtered {
                            let Some(event) = bundle.events.get(*index) else {
                                continue;
                            };
                            let selected = selected_abs == Some(*index);
                            let when = event.timestamp.clone().unwrap_or_else(|| "—".to_string());
                            let status = event.status.clone().unwrap_or_default();
                            let text = format!(
                                "{} {}  {}  {}",
                                kind_icon(event.kind),
                                when,
                                event.title,
                                status
                            );
                            let rich = if event.crash {
                                RichText::new(text).size(10.0).color(theme::RED)
                            } else {
                                RichText::new(text).size(10.0)
                            };
                            if ui.selectable_label(selected, rich).clicked() {
                                pending_select = Some(*index);
                            }
                        }
                    }
                });
            columns[1].set_min_width(320.0);
            egui::ScrollArea::vertical()
                .id_salt("timeline-detail")
                .max_height(540.0)
                .show(&mut columns[1], |ui| match &selected_event {
                    Some(event) => detail_pane(
                        app_shared,
                        ui,
                        event,
                        &report,
                        &run_dir_str,
                        &mut pending_select,
                        &mut pending_open,
                    ),
                    None => empty_state(
                        ui,
                        "Nothing selected",
                        "Pick an event above, or use the scrubber.",
                    ),
                });
        });
    }
    ui.add_space(theme::PAGE_GAP);

    // ---- Logcat panel -----------------------------------------------------
    logcat_panel(
        app,
        ui,
        &mut log_package,
        &mut log_level,
        &mut log_crash_only,
        &mut log_search,
    );

    // ---- Apply frame-local intents ---------------------------------------
    if let Some(index) = pending_select {
        app.timeline.selected_event = Some(index);
    }
    if let Some(path) = pending_decode {
        ensure_cached_image(
            &mut app.timeline.image_cache,
            &mut app.timeline.image_errors,
            &mut app.timeline.image_order,
            Path::new(&run_dir_str),
            &path,
            ui.ctx(),
            "timeline",
        );
    }
    if pending_refresh {
        app.timeline.loaded_for = None;
        app.timeline.bundle = None;
        app.timeline.selected_event = None;
    }
    app.timeline.event_search = event_search;
    app.timeline.kind_filter = kind_filter;
    app.timeline.log_package = log_package;
    app.timeline.log_level = log_level;
    app.timeline.log_crash_only = log_crash_only;
    app.timeline.log_search = log_search;
    app.timeline.show_rc_summary = show_rc;
    if let Some(path) = pending_open {
        if let Ok(joined) = evidence::safe_join(Path::new(&run_dir_str), &path) {
            let _ = open::that(joined);
        }
    }
    if pending_back {
        app.clear_run_detail();
        app.set_page(Page::Runs);
    }
    if pending_compare {
        app.compare_form.current = Some(report.run_id.clone());
        app.set_page(Page::Compare);
    }
}

fn no_run_state(app: &mut App, ui: &mut egui::Ui) {
    page_header(
        ui,
        "Evidence timeline",
        "Chronological steps, events, screenshots, hierarchy, logcat and iterations for one run.",
    );
    let runs = app.runs.value.runs.clone();
    let mut picker = app
        .timeline
        .requested_run_id
        .clone()
        .or_else(|| app.selected_run.clone())
        .or_else(|| runs.first().map(|r| r.run_id.clone()));
    let mut open_id: Option<String> = None;
    card(ui, |ui| {
        if runs.is_empty() {
            if app.runs.loading {
                ui.horizontal(|ui| {
                    ui.spinner();
                    muted(ui, "Loading runs...");
                });
            } else {
                muted(
                    ui,
                    "No runs are available yet. Run a fixture or scenario from the Runs page first.",
                );
            }
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Run").size(10.0).color(theme::MUTED));
            let label = picker.clone().unwrap_or_else(|| "Select a run".to_string());
            egui::ComboBox::from_id_salt("timeline-run")
                .width(340.0)
                .selected_text(label)
                .show_ui(ui, |ui| {
                    for run in &runs {
                        if ui
                            .selectable_label(
                                picker.as_deref() == Some(run.run_id.as_str()),
                                format!("{} · {} · {}", run.run_id, run.status, run.started_at),
                            )
                            .clicked()
                        {
                            picker = Some(run.run_id.clone());
                        }
                    }
                });
            if primary_button(ui, "Open in timeline").clicked() {
                open_id = picker.clone();
            }
            if app.run_loading {
                ui.spinner();
                small(ui, "loading run report via CLI...");
            }
        });
        if app.timeline.requested_run_id.is_some() && !app.run_loading {
            small(
                ui,
                "If nothing loads, the CLI could not return that report; pick the run again.",
            );
        }
    });
    if let Some(id) = open_id {
        app.timeline.requested_run_id = Some(id.clone());
        app.open_timeline(id, ui.ctx());
    }
    ui.add_space(theme::PAGE_GAP);
    empty_state(
        ui,
        "No run selected",
        "Choose a run above (or open one from Runs › Timeline). The timeline reads the CLI-provided report plus the run folder events/artifacts.",
    );
}

fn rc_summary_card(ui: &mut egui::Ui, summary: &ReleaseSummary, report: &RunReport) {
    section_label(ui, "Release-candidate summary");
    card(ui, |ui| {
        ui.columns(4, |columns| {
            let pass_rate = summary
                .pass_rate_percent
                .map(|v| format!("{v:.0}%"))
                .unwrap_or_else(|| "-".to_string());
            metric(
                &mut columns[0],
                "Result",
                &theme::status_label(&summary.status),
                theme::status_color(&summary.status),
                &format!(
                    "{} passed · {} failed · {} skipped",
                    summary.pass_count, summary.fail_count, summary.skip_count
                ),
            );
            metric(
                &mut columns[1],
                "Pass rate",
                &pass_rate,
                if summary.fail_count == 0 {
                    theme::GREEN
                } else {
                    theme::YELLOW
                },
                &format!("{} steps", summary.total_steps),
            );
            metric(
                &mut columns[2],
                "Duration",
                &format_duration(summary.duration_ms),
                theme::BLUE,
                &summary.started_at,
            );
            metric(
                &mut columns[3],
                "Evidence",
                &summary.artifact_count.to_string(),
                theme::MUTED,
                &format!(
                    "{} screenshots · {} hierarchy · {} log lines",
                    summary.screenshot_count, summary.hierarchy_count, summary.log_count
                ),
            );
        });
        ui.add_space(6.0);
        kv_grid(
            ui,
            "timeline-rc",
            &[
                ("Build", summary.build_line.clone()),
                ("Device", summary.device_line.clone()),
                (
                    "Scenario",
                    format!("{} · {}", summary.project, summary.command),
                ),
                (
                    "Iterations",
                    summary
                        .iteration_summary
                        .clone()
                        .unwrap_or_else(|| "single-pass run".to_string()),
                ),
            ],
        );
        if let Some(failure_line) = &summary.failure_line {
            ui.add_space(4.0);
            error_banner(ui, &format!("Failure: {failure_line}"));
        }
        let _ = report;
        if !summary.slowest_steps.is_empty() {
            ui.add_space(4.0);
            ui.label(RichText::new("Slowest steps").size(10.0).strong());
            for step in &summary.slowest_steps {
                small(ui, step.clone());
            }
        }
        for highlight in summary.flaky_highlights.iter().take(4) {
            warning_banner(ui, &format!("Flake watch: {highlight}"));
        }
        for highlight in summary.perf_highlights.iter().take(4) {
            info_banner(ui, &format!("Perf: {highlight}"));
        }
    });
    ui.add_space(theme::PAGE_GAP);
}
fn kind_icon(kind: TimelineEventKind) -> &'static str {
    match kind {
        TimelineEventKind::Run => "▶",
        TimelineEventKind::Step => "▸",
        TimelineEventKind::Screenshot => "▣",
        TimelineEventKind::Hierarchy => "⌘",
        TimelineEventKind::Logcat => "≡",
        TimelineEventKind::Iteration => "↻",
        TimelineEventKind::Checkpoint => "⚑",
        TimelineEventKind::Artifact => "◇",
        TimelineEventKind::Other => "·",
    }
}

fn screenshot_strip(
    app: &App,
    ui: &mut egui::Ui,
    pending_select: &mut Option<usize>,
    pending_decode: &mut Option<String>,
) {
    let Some(bundle) = app.timeline.bundle.as_ref() else {
        return;
    };
    section_label(ui, "Screenshots");
    if bundle.screenshots.is_empty() {
        muted(ui, "No screenshot artifacts in this run.");
        return;
    }
    // Map screenshot path -> absolute event index, for selection jumps.
    let shots = bundle.screenshots.clone();
    let event_index_for = |path: &str| {
        app.timeline.bundle.as_ref().and_then(|b| {
            b.events
                .iter()
                .position(|e| e.artifact_path.as_deref() == Some(path))
        })
    };
    egui::ScrollArea::horizontal()
        .id_salt("timeline-screenshots")
        .max_height(150.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for shot in &shots {
                    let name = shot
                        .path
                        .rsplit('/')
                        .next()
                        .unwrap_or(&shot.path)
                        .to_string();
                    let when = shot.timestamp.clone().unwrap_or_default();
                    let label = if when.is_empty() {
                        name.clone()
                    } else {
                        format!("{name}\n{when}")
                    };
                    let texture = app
                        .timeline
                        .image_cache
                        .get(&image_cache_key(Path::new(&bundle.run_dir), &shot.path))
                        .cloned();
                    ui.vertical(|ui| {
                        match texture {
                            Some(texture) => {
                                let response = ui.image((texture.id(), Vec2::new(54.0, 86.0)));
                                if response.clicked() {
                                    if let Some(i) = event_index_for(&shot.path) {
                                        *pending_select = Some(i);
                                    }
                                }
                            }
                            None => {
                                if secondary_button(ui, "▣ thumb").clicked() {
                                    *pending_decode = Some(shot.path.clone());
                                    if let Some(i) = event_index_for(&shot.path) {
                                        *pending_select = Some(i);
                                    }
                                }
                                if let Some(error) = app
                                    .timeline
                                    .image_errors
                                    .get(&image_cache_key(Path::new(&bundle.run_dir), &shot.path))
                                {
                                    small(ui, format!("unavailable: {error}"));
                                }
                            }
                        }
                        if ui
                            .selectable_label(false, RichText::new(label).size(9.0))
                            .clicked()
                        {
                            *pending_decode = Some(shot.path.clone());
                            if let Some(i) = event_index_for(&shot.path) {
                                *pending_select = Some(i);
                            }
                        }
                    });
                }
            });
        });
    ui.add_space(6.0);
}

fn iterations_strip(app: &App, ui: &mut egui::Ui, pending_select: &mut Option<usize>) {
    let Some(bundle) = app.timeline.bundle.as_ref() else {
        return;
    };
    if bundle.iterations.is_empty() {
        return;
    }
    section_label(ui, "Scenario iterations");
    ui.horizontal_wrapped(|ui| {
        for iteration in &bundle.iterations {
            let duration = iteration
                .duration_ms
                .map(format_duration)
                .unwrap_or_else(|| "-".to_string());
            let label = format!(
                "↻ {} · {} · {}",
                iteration.iteration, iteration.status, duration
            );
            if ui
                .selectable_label(false, RichText::new(label).size(10.0))
                .clicked()
            {
                if let Some(bundle) = app.timeline.bundle.as_ref() {
                    let nth = bundle
                        .events
                        .iter()
                        .enumerate()
                        .filter(|(_, e)| e.kind == TimelineEventKind::Iteration)
                        .nth((iteration.iteration.saturating_sub(1)) as usize)
                        .map(|(i, _)| i);
                    *pending_select = nth;
                }
            }
        }
    });
    ui.add_space(6.0);
}

fn detail_pane(
    app: &App,
    ui: &mut egui::Ui,
    event: &TimelineEvent,
    report: &RunReport,
    run_dir_str: &str,
    pending_select: &mut Option<usize>,
    pending_open: &mut Option<String>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(kind_icon(event.kind)).size(13.0));
        ui.label(RichText::new(&event.title).size(13.0).strong());
        status_pill(ui, event.kind.label(), kind_color(event.kind));
        if let Some(status) = &event.status {
            status_pill(ui, status, theme::status_color(status));
        }
        if event.crash {
            status_pill(ui, "crash", theme::RED);
        }
    });
    small(
        ui,
        format!(
            "{} · {}",
            event
                .timestamp
                .as_deref()
                .unwrap_or("no timestamp (step-index order)"),
            event.step_id.clone().unwrap_or_else(|| event
                .step_index
                .map(|i| format!("step {}", i + 1))
                .unwrap_or_else(|| "-".to_string()))
        ),
    );
    if !event.detail.trim().is_empty() {
        ui.label(RichText::new(&event.detail).size(10.5).color(theme::MUTED));
    }
    ui.add_space(4.0);

    if let Some(path) = &event.artifact_path {
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::Label::new(RichText::new(path).size(9.5).monospace()).truncate())
                .on_hover_text(path.as_str());
            if ghost_button(ui, "Copy path").clicked() {
                ui.ctx().copy_text(path.clone());
            }
            if secondary_button(ui, "Open").clicked() {
                *pending_open = Some(path.clone());
            }
            if let Some(kind) = &event.artifact_kind {
                small(ui, kind.clone());
            }
        });
        ui.separator();
    }

    match event.kind {
        TimelineEventKind::Screenshot => {
            let Some(path) = &event.artifact_path else {
                muted(ui, "Screenshot event without an artifact path.");
                return;
            };
            if let Some(texture) = app
                .timeline
                .image_cache
                .get(&image_cache_key(Path::new(run_dir_str), path))
            {
                let texture = texture.clone();
                let width = ui.available_width().max(200.0);
                let size = Vec2::new(width.min(420.0), 560.0);
                egui::ScrollArea::both()
                    .id_salt("timeline-image")
                    .max_height(560.0)
                    .show(ui, |ui| {
                        ui.image((texture.id(), size));
                    });
            } else if let Some(error) = app
                .timeline
                .image_errors
                .get(&image_cache_key(Path::new(run_dir_str), path))
            {
                error_banner(ui, &format!("Screenshot could not be decoded: {error}"));
            } else {
                ui.horizontal(|ui| {
                    ui.spinner();
                    muted(ui, "Decoding screenshot (first selection loads it)...");
                });
            }
        }
        TimelineEventKind::Hierarchy => {
            let Some(path) = &event.artifact_path else {
                muted(ui, "Hierarchy event without an artifact path.");
                return;
            };
            if let Some(bundle) = app.timeline.bundle.as_ref() {
                if let Some(summary) = bundle.hierarchies.iter().find(|h| &h.path == path) {
                    kv_grid(
                        ui,
                        "timeline-hierarchy",
                        &[
                            ("Nodes", summary.node_count.to_string()),
                            (
                                "Package",
                                summary.package.clone().unwrap_or_else(|| "-".to_string()),
                            ),
                            (
                                "Visible text",
                                if summary.visible_texts.is_empty() {
                                    "-".to_string()
                                } else {
                                    summary.visible_texts.join(" · ")
                                },
                            ),
                        ],
                    );
                } else {
                    muted(ui, "No hierarchy summary was built for this artifact.");
                }
            }
            ui.add_space(4.0);
            if app.timeline.hierarchy_key.as_deref() == Some(path.as_str()) {
                if let Some(error) = &app.timeline.hierarchy_error {
                    error_banner(ui, error);
                } else if let Some(text) = &app.timeline.hierarchy_text {
                    egui::ScrollArea::vertical()
                        .id_salt("timeline-hierarchy-xml")
                        .max_height(360.0)
                        .show(ui, |ui| {
                            code_block(ui, text);
                        });
                }
            } else {
                muted(ui, "Select this event again to load the hierarchy XML.");
            }
        }
        TimelineEventKind::Step => {
            let step = event
                .step_index
                .and_then(|i| report.steps.get(i))
                .or_else(|| {
                    event
                        .step_id
                        .as_ref()
                        .and_then(|id| report.steps.iter().find(|s| &s.id == id))
                });
            match step {
                Some(step) => {
                    kv_grid(
                        ui,
                        "timeline-step",
                        &[
                            ("Command", step.command.clone()),
                            ("Started", step.started_at.clone()),
                            ("Ended", step.ended_at.clone()),
                            ("Duration", format_duration(step.duration_ms)),
                            (
                                "Exit",
                                step.exit_code
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "-".to_string()),
                            ),
                            ("Retries", step.retries.to_string()),
                        ],
                    );
                    if let Some(failure) = &step.failure {
                        ui.add_space(4.0);
                        error_banner(ui, &format!("{}: {}", failure.code, failure.message));
                    }
                    if !step.artifacts.is_empty() {
                        ui.add_space(4.0);
                        ui.label(RichText::new("Step artifacts").size(10.0).strong());
                        for artifact in &step.artifacts {
                            let label = format!("{} · {}", artifact.kind, artifact.path);
                            if ui
                                .selectable_label(false, RichText::new(label).size(10.0))
                                .clicked()
                            {
                                if let Some(bundle) = app.timeline.bundle.as_ref() {
                                    *pending_select = bundle.events.iter().position(|e| {
                                        e.artifact_path.as_deref() == Some(artifact.path.as_str())
                                    });
                                }
                            }
                        }
                    }
                    if !matches!(step.details, serde_json::Value::Null)
                        && step.details != serde_json::json!({})
                    {
                        ui.add_space(4.0);
                        ui.label(RichText::new("Step details").size(10.0).strong());
                        let rendered = serde_json::to_string_pretty(&step.details)
                            .unwrap_or_else(|_| step.details.to_string());
                        code_block(ui, &evidence::truncate_middle(&rendered, 4000));
                    }
                }
                None => muted(
                    ui,
                    "This step is not in the final report (for example a still-running step from events.ndjson).",
                ),
            }
        }
        TimelineEventKind::Iteration => {
            if let Some(bundle) = app.timeline.bundle.as_ref() {
                let infos: Vec<&ScenarioIterationInfo> = bundle.iterations.iter().collect();
                // event.seq is the absolute (sorted) index; count the
                // iteration events before it to find this iteration.
                let ordinal = bundle
                    .events
                    .iter()
                    .take(event.seq)
                    .filter(|e| e.kind == TimelineEventKind::Iteration)
                    .count();
                if let Some(info) = infos.get(ordinal) {
                    kv_grid(
                        ui,
                        "timeline-iteration",
                        &[
                            ("Iteration", info.iteration.to_string()),
                            ("Status", info.status.clone()),
                            (
                                "Duration",
                                info.duration_ms
                                    .map(format_duration)
                                    .unwrap_or_else(|| "-".to_string()),
                            ),
                            ("Steps", info.summary.clone()),
                        ],
                    );
                } else {
                    muted(ui, "Iteration metadata was not captured for this event.");
                }
            }
        }
        TimelineEventKind::Logcat => {
            let count = app
                .timeline
                .bundle
                .as_ref()
                .map(|b| b.log_lines.len())
                .unwrap_or(0);
            let crashes = app
                .timeline
                .bundle
                .as_ref()
                .map(|b| b.log_lines.iter().filter(|l| l.crash).count())
                .unwrap_or(0);
            muted(
                ui,
                format!(
                    "{count} log line(s) parsed from this run's log artifacts ({crashes} crash-like). Use the logcat panel below to filter by package, level or crash."
                ),
            );
        }
        _ => {
            if event.detail.trim().is_empty() {
                muted(ui, "No further detail recorded for this event.");
            }
        }
    }
}

fn logcat_panel(
    app: &App,
    ui: &mut egui::Ui,
    log_package: &mut String,
    log_level: &mut String,
    log_crash_only: &mut bool,
    log_search: &mut String,
) {
    section_label(ui, "Logcat (from run artifacts)");
    card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Package/tag").size(10.0).color(theme::MUTED));
            ui.add(
                egui::TextEdit::singleline(&mut *log_package)
                    .desired_width(170.0)
                    .hint_text("e.g. com.example or tag"),
            );
            ui.label(RichText::new("Min level").size(10.0).color(theme::MUTED));
            egui::ComboBox::from_id_salt("timeline-log-level")
                .width(100.0)
                .selected_text(log_level.clone())
                .show_ui(ui, |ui| {
                    for level in LOG_LEVELS {
                        ui.selectable_value(&mut *log_level, level.to_string(), level);
                    }
                });
            ui.checkbox(&mut *log_crash_only, "Crash lines only");
            ui.label(RichText::new("Search").size(10.0).color(theme::MUTED));
            ui.add(
                egui::TextEdit::singleline(&mut *log_search)
                    .desired_width(190.0)
                    .hint_text("message or tag"),
            );
        });
        ui.add_space(4.0);
        let bundle = app.timeline.bundle.as_ref();
        let Some(bundle) = bundle else {
            muted(ui, "No timeline data loaded.");
            return;
        };
        if bundle.log_lines.is_empty() {
            empty_state(
                ui,
                "No logcat lines",
                "This run has no readable log artifacts. Live logcat for a session is on the Logcat page.",
            );
            return;
        }
        let min_rank = evidence::log_level_rank(log_level);
        let package = log_package.trim().to_ascii_lowercase();
        let query = log_search.trim().to_ascii_lowercase();
        let filtered: Vec<&TimelineLogLine> = bundle
            .log_lines
            .iter()
            .filter(|line| evidence::log_level_rank(&line.level) >= min_rank)
            .filter(|line| !*log_crash_only || line.crash)
            .filter(|line| {
                package.is_empty()
                    || line.tag.to_ascii_lowercase().contains(&package)
                    || line.raw.to_ascii_lowercase().contains(&package)
            })
            .filter(|line| query.is_empty() || line.raw.to_ascii_lowercase().contains(&query))
            .collect();
        small(
            ui,
            format!(
                "showing {} of {} parsed line(s) (filters: package/tag, level ≥ {}, crash-only {})",
                filtered.len().min(MAX_LOG_ROWS_SHOWN),
                filtered.len(),
                log_level,
                if *log_crash_only { "on" } else { "off" }
            ),
        );
        if filtered.is_empty() {
            muted(ui, "No log lines match the current filters.");
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt("timeline-logcat")
            .max_height(320.0)
            .show(ui, |ui| {
                for line in filtered.iter().take(MAX_LOG_ROWS_SHOWN) {
                    let color = if line.crash {
                        theme::RED
                    } else {
                        match evidence::log_level_rank(&line.level) {
                            4 | 5 => theme::RED,
                            3 => theme::YELLOW,
                            2 => theme::GREEN,
                            1 => theme::BLUE,
                            _ => theme::MUTED,
                        }
                    };
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(
                                line.timestamp.clone().unwrap_or_else(|| "-".to_string()),
                            )
                            .size(9.0)
                            .monospace()
                            .color(theme::MUTED),
                        );
                        ui.label(
                            RichText::new(line.level.to_uppercase())
                                .size(9.0)
                                .monospace()
                                .color(color),
                        );
                        ui.label(RichText::new(&line.tag).size(9.0).monospace().color(color));
                        ui.add(egui::Label::new(RichText::new(&line.message).size(9.5)).truncate())
                            .on_hover_text(line.raw.clone());
                    });
                }
            });
    });
}

fn kind_color(kind: TimelineEventKind) -> egui::Color32 {
    match kind {
        TimelineEventKind::Step => theme::BLUE,
        TimelineEventKind::Screenshot => theme::PURPLE,
        TimelineEventKind::Hierarchy => theme::GREEN,
        TimelineEventKind::Logcat => theme::YELLOW,
        TimelineEventKind::Iteration => theme::BLUE,
        TimelineEventKind::Checkpoint => theme::MUTED,
        TimelineEventKind::Run => theme::GREEN,
        TimelineEventKind::Artifact => theme::MUTED,
        TimelineEventKind::Other => theme::MUTED,
    }
}

fn join_display(run_dir: &str, rel: &str) -> String {
    format!("{}/{}", run_dir.replace('\\', "/"), rel)
}

fn load_hierarchy_text(app: &mut App, run_dir_str: &str, rel: &str) {
    let run_dir = Path::new(run_dir_str);
    let result = evidence::safe_join(run_dir, rel)
        .and_then(|path| evidence::read_text_preview(&path))
        .map(|preview| evidence::format_xml(&preview.text));
    {
        let state = &mut app.timeline;
        state.hierarchy_key = Some(rel.to_string());
        match result {
            Ok(text) => {
                state.hierarchy_text = Some(text);
                state.hierarchy_error = None;
            }
            Err(error) => {
                state.hierarchy_text = None;
                state.hierarchy_error = Some(error.to_string());
            }
        }
    }
}

/// Decode (once, cached) a screenshot artifact into a texture. Shared with
/// the multi-device wall. Caps file size like the run-details evidence tab
/// and evicts oldest-first beyond eight textures.
pub(crate) fn image_cache_key(run_dir: &Path, rel: &str) -> String {
    format!("{}|{}", run_dir.display(), rel)
}

pub(crate) fn ensure_cached_image(
    cache: &mut HashMap<String, egui::TextureHandle>,
    errors: &mut HashMap<String, String>,
    order: &mut Vec<String>,
    run_dir: &Path,
    rel: &str,
    ctx: &egui::Context,
    name_prefix: &str,
) {
    let key = image_cache_key(run_dir, rel);
    if cache.contains_key(&key) || errors.contains_key(&key) {
        return;
    }
    match decode_image(run_dir, rel, ctx, name_prefix) {
        Ok(texture) => {
            if !cache.contains_key(&key) {
                order.push(key.clone());
            }
            cache.insert(key.clone(), texture);
            errors.remove(&key);
            while order.len() > 8 {
                let oldest = order.remove(0);
                cache.remove(&oldest);
            }
        }
        Err(error) => {
            errors.insert(key, error);
        }
    }
}

fn decode_image(
    run_dir: &Path,
    rel: &str,
    ctx: &egui::Context,
    name_prefix: &str,
) -> Result<egui::TextureHandle, String> {
    let path = evidence::safe_join(run_dir, rel).map_err(|e| e.to_string())?;
    let metadata = std::fs::metadata(&path).map_err(|e| e.to_string())?;
    if metadata.len() > 32 * 1024 * 1024 {
        return Err("Screenshot exceeds the 32 MiB safety limit".to_string());
    }
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    let dimensions = image::ImageReader::new(std::io::Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .into_dimensions()
        .map_err(|e| e.to_string())?;
    if dimensions.0 > 16384
        || dimensions.1 > 16384
        || u64::from(dimensions.0) * u64::from(dimensions.1) > 50_000_000
    {
        return Err("Screenshot dimensions exceed the safety limit".to_string());
    }
    let image = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
    let image = image.to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    let color = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
    let texture_name: String = format!("{name_prefix}-{}-{rel}", run_dir.display())
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '-'
            }
        })
        .collect();
    Ok(ctx.load_texture(texture_name, color, egui::TextureOptions::LINEAR))
}
