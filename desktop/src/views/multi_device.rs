use eframe::egui;
use egui::{RichText, Vec2};

use crate::app::App;
use crate::backend::evidence;
use crate::components::*;
use crate::models::*;
use crate::state::*;
use crate::theme;
use crate::views::format_duration;
use crate::views::timeline::ensure_cached_image;

#[derive(Debug, Clone)]
enum WallAction {
    Observe(String, Option<String>),
    Screenshot(String, Option<String>),
    Health(String),
    Logcat(String, String),
    Timeline(String),
    Toggle(String),
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    page_header(
        ui,
        "Multi-device wall",
        "Connected devices at a glance. Thumbnails and foreground data come from the already-loaded run or Inspector frame; nothing is captured unless you use an existing Observe/Screenshot action.",
    );
    sync_compare_defaults(app);

    let devices = app.devices.value.devices.clone();
    let mut pending: Vec<WallAction> = Vec::new();
    let ctx = ui.ctx().clone();

    toolbar(ui, |ui| {
        if secondary_button(ui, "Refresh").clicked() {
            app.manual_refresh(ui.ctx());
        }
        if secondary_button(ui, "Clear comparison selection").clicked()
            && !app.multi_device.selected_serials.is_empty()
        {
            app.multi_device.selected_serials.clear();
            app.multi_device.compare_serial_a = None;
            app.multi_device.compare_serial_b = None;
        }
        muted(
            ui,
            format!(
                "{} device(s) · {} selected for comparison",
                devices.len(),
                app.multi_device.selected_serials.len()
            ),
        );
        if app.devices.loading {
            ui.spinner();
        }
    });
    stale_note(ui, &app.devices, "Device list");
    ui.add_space(4.0);

    if devices.is_empty() {
        if app.devices.loading {
            ui.horizontal(|ui| {
                ui.spinner();
                muted(ui, "Loading devices...");
            });
        } else {
            empty_state(
                ui,
                "No devices connected",
                "Start an emulator session or connect a USB-debugging device, then refresh.",
            );
        }
    } else {
        // Pre-decode at most one run screenshot thumbnail (the loaded run
        // belongs to a single device) plus reuse the Inspector frame.
        decode_loaded_run_thumbnail(app, &ctx);
        let cells = build_cells(app);
        let rows: Vec<(DeviceWallCell, Option<egui::TextureHandle>, bool)> = cells
            .into_iter()
            .map(|cell| {
                let texture = cell_texture(app, &cell);
                let selected = app
                    .multi_device
                    .selected_serials
                    .iter()
                    .any(|s| s == &cell.serial);
                (cell, texture, selected)
            })
            .collect();
        for chunk in rows.chunks(2) {
            ui.columns(2, |columns| {
                for (i, (cell, texture, selected)) in chunk.iter().enumerate() {
                    device_cell(
                        &mut columns[i],
                        cell,
                        *selected,
                        texture.clone(),
                        &mut pending,
                    );
                }
            });
            ui.add_space(theme::PAGE_GAP);
        }
    }

    comparison_panel(app, ui);

    for action in pending {
        apply_action(app, action, &ctx);
    }
}

fn decode_loaded_run_thumbnail(app: &mut App, ctx: &egui::Context) {
    let Some(detail) = app.run_detail.as_ref() else {
        return;
    };
    let Some(serial) = detail.detail.report.device_serial.clone() else {
        return;
    };
    if !app.devices.value.devices.iter().any(|d| d.serial == serial) {
        return;
    }
    let run_dir = detail.detail.path.path.clone();
    if app.multi_device.thumbnail_run_dir.as_deref() != Some(run_dir.as_str()) {
        app.multi_device.image_cache.clear();
        app.multi_device.image_errors.clear();
        app.multi_device.image_order.clear();
        app.multi_device.thumbnail_run_dir = Some(run_dir.clone());
    }
    let shot = detail
        .detail
        .report
        .artifacts
        .iter()
        .rev()
        .find(|a| evidence::classify_artifact(a) == ArtifactClass::Screenshot)
        .map(|a| a.path.clone());
    if let Some(path) = shot {
        ensure_cached_image(
            &mut app.multi_device.image_cache,
            &mut app.multi_device.image_errors,
            &mut app.multi_device.image_order,
            std::path::Path::new(&run_dir),
            &path,
            ctx,
            "wall",
        );
    }
}

fn cell_texture(app: &App, cell: &DeviceWallCell) -> Option<egui::TextureHandle> {
    if let Some(session_id) = &cell.session_id {
        if app.inspector.session_id.as_deref() == Some(session_id.as_str()) {
            if let Some(texture) = &app.inspector.image {
                return Some(texture.clone());
            }
        }
    }
    if let (Some(path), Some(dir)) = (&cell.latest_screenshot_path, &cell.screenshot_run_dir) {
        // Exact run-scoped key only: a suffix match can pick another run's
        // frame when relative screenshot paths collide across runs.
        let key = crate::views::timeline::image_cache_key(std::path::Path::new(dir), path);
        return app.multi_device.image_cache.get(&key).cloned();
    }
    None
}

fn build_cells(app: &App) -> Vec<DeviceWallCell> {
    let loaded = app.run_detail.as_ref().map(|d| {
        (
            d.detail.report.device_serial.clone(),
            d.detail.report.run_id.clone(),
            d.detail.report.status.clone(),
            d.detail.report.build.package.clone(),
            d.detail
                .report
                .artifacts
                .iter()
                .rev()
                .find(|a| evidence::classify_artifact(a) == ArtifactClass::Screenshot)
                .map(|a| a.path.clone()),
            d.detail.path.path.clone(),
        )
    });
    app.devices
        .value
        .devices
        .iter()
        .map(|device| {
            let session_id = app
                .sessions
                .value
                .sessions
                .iter()
                .find(|s| s.serial.as_deref() == Some(device.serial.as_str()))
                .map(|s| s.id.clone());
            let (foreground_app, foreground_source) =
                foreground_for(app, device, session_id.as_deref());
            let matches_loaded = loaded.as_ref().is_some_and(|(serial, _, _, _, _, _)| {
                serial.as_deref() == Some(device.serial.as_str())
            });
            DeviceWallCell {
                serial: device.serial.clone(),
                model: device.model.clone(),
                manufacturer: device.manufacturer.clone(),
                state: device.state.clone(),
                android_version: device.android_version.clone(),
                api_level: device.api_level,
                battery_level: device.battery_level,
                resolution: device.resolution.clone(),
                owner_label: device
                    .owner
                    .as_ref()
                    .map(|o| format!("{} · {} · {}", o.owner, o.session_id, o.state)),
                session_id,
                foreground_app,
                foreground_source,
                latest_screenshot_path: if matches_loaded {
                    loaded
                        .as_ref()
                        .and_then(|(_, _, _, _, shot, _)| shot.clone())
                } else {
                    None
                },
                screenshot_run_dir: if matches_loaded {
                    loaded.as_ref().map(|(_, _, _, _, _, dir)| dir.clone())
                } else {
                    None
                },
                latest_run_id: if matches_loaded {
                    loaded.as_ref().map(|(_, id, _, _, _, _)| id.clone())
                } else {
                    None
                },
                latest_run_status: if matches_loaded {
                    loaded
                        .as_ref()
                        .map(|(_, _, status, _, _, _)| status.clone())
                } else {
                    None
                },
            }
        })
        .collect()
}

fn foreground_for(
    app: &App,
    device: &Device,
    session_id: Option<&str>,
) -> (Option<String>, Option<String>) {
    // 1) Device health snapshot, when it was read for this serial.
    if app.health_serial.as_deref() == Some(device.serial.as_str()) {
        if let Some(health) = &app.health {
            if let Some(pkg) = probe_str(health, &["screen", "foreground", "package"])
                .or_else(|| probe_str(health, &["foreground_package"]))
                .or_else(|| {
                    let foreground = health
                        .get("app")
                        .and_then(|a| a.get("foreground"))
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if foreground {
                        probe_str(health, &["app", "package"])
                    } else {
                        None
                    }
                })
            {
                return (Some(pkg), Some("device health".to_string()));
            }
        }
    }
    // 2) Inspector hierarchy for this device's session.
    if let Some(session_id) = session_id {
        if app.inspector.session_id.as_deref() == Some(session_id) {
            if let Some(pkg) = app
                .inspector
                .hierarchy
                .as_ref()
                .and_then(|h| h.package_name.clone())
            {
                return (Some(pkg), Some("inspector hierarchy".to_string()));
            }
        }
    }
    // 3) Build package of the loaded run for this device (labelled as such).
    if let Some(detail) = &app.run_detail {
        if detail.detail.report.device_serial.as_deref() == Some(device.serial.as_str()) {
            if let Some(pkg) = &detail.detail.report.build.package {
                return (
                    Some(pkg.clone()),
                    Some("loaded run build package".to_string()),
                );
            }
        }
    }
    (None, None)
}

fn probe_str(value: &serde_json::Value, path: &[&str]) -> Option<String> {
    let mut current = value;
    for key in path {
        current = current.get(*key)?;
    }
    current.as_str().map(str::to_string)
}

fn device_cell(
    ui: &mut egui::Ui,
    cell: &DeviceWallCell,
    selected: bool,
    texture: Option<egui::TextureHandle>,
    pending: &mut Vec<WallAction>,
) {
    card(ui, |ui| {
        let mut checked = selected;
        ui.horizontal(|ui| {
            if ui.checkbox(&mut checked, "").changed() {
                pending.push(WallAction::Toggle(cell.serial.clone()));
            }
            ui.label(RichText::new(&cell.serial).size(12.0).strong().monospace());
            status_pill(ui, &cell.state, theme::status_color(&cell.state));
            if selected {
                small(ui, "in comparison");
            }
        });
        small(
            ui,
            format!(
                "{} · {} · Android {} (API {})",
                cell.model.as_deref().unwrap_or("-"),
                cell.manufacturer.as_deref().unwrap_or("-"),
                cell.android_version.as_deref().unwrap_or("-"),
                cell.api_level
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "-".to_string())
            ),
        );
        small(
            ui,
            format!(
                "battery {} · {} · session {}",
                cell.battery_level
                    .map(|v| format!("{v}%"))
                    .unwrap_or_else(|| "-".to_string()),
                cell.resolution.as_deref().unwrap_or("-"),
                cell.session_id.as_deref().unwrap_or("none")
            ),
        );
        if let Some(owner) = &cell.owner_label {
            small(ui, format!("owner: {owner}"));
        }
        match (&cell.foreground_app, &cell.foreground_source) {
            (Some(pkg), Some(source)) => {
                small(ui, format!("foreground: {pkg} ({source})"));
            }
            (Some(pkg), None) => small(ui, format!("foreground: {pkg}")),
            _ => small(
                ui,
                "foreground: unknown (read Health, open Inspector, or load a run for this device)",
            ),
        }
        ui.add_space(4.0);
        match texture {
            Some(texture) => {
                ui.image((texture.id(), Vec2::new(132.0, 196.0)));
            }
            None => {
                muted(
                    ui,
                    "No screenshot thumbnail available for this device yet. Observe it in the Inspector, or load its latest run in the timeline.",
                );
            }
        }
        ui.add_space(4.0);
        match (&cell.latest_run_id, &cell.latest_run_status) {
            (Some(run_id), Some(status)) => {
                ui.horizontal(|ui| {
                    small(ui, format!("loaded run {run_id}"));
                    status_pill(ui, status, theme::status_color(status));
                    if secondary_button(ui, "Timeline").clicked() {
                        pending.push(WallAction::Timeline(run_id.clone()));
                    }
                });
            }
            _ => small(
                ui,
                "no loaded run for this device (the run list carries no device serial; open the run from Runs)",
            ),
        }
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let has_session = cell.session_id.is_some();
            if secondary_button(ui, "Observe").clicked() {
                pending.push(WallAction::Observe(
                    cell.serial.clone(),
                    cell.session_id.clone(),
                ));
            }
            if secondary_button(ui, "Screenshot").clicked() {
                pending.push(WallAction::Screenshot(
                    cell.serial.clone(),
                    cell.session_id.clone(),
                ));
            }
            if secondary_button(ui, "Health").clicked() {
                pending.push(WallAction::Health(cell.serial.clone()));
            }
            if has_session {
                if secondary_button(ui, "Logcat").clicked() {
                    if let Some(session) = &cell.session_id {
                        pending.push(WallAction::Logcat(cell.serial.clone(), session.clone()));
                    }
                }
            } else {
                small(ui, "no live session — start one from Sessions");
            }
        });
    });
}

fn apply_action(app: &mut App, action: WallAction, ctx: &egui::Context) {
    match action {
        WallAction::Toggle(serial) => app.multi_device.toggle_serial(&serial),
        WallAction::Health(serial) => {
            app.selected_device = Some(serial.clone());
            app.refresh_health(&serial, ctx);
        }
        WallAction::Timeline(run_id) => app.open_timeline(run_id, ctx),
        WallAction::Observe(serial, session_id) => {
            let Some(session_id) = session_id else {
                app.toast(
                    "No live session for this device; start one from Sessions first",
                    ToastLevel::Warning,
                );
                return;
            };
            app.selected_device = Some(serial);
            app.selected_session = Some(session_id.clone());
            app.inspector_select_session(Some(session_id));
            app.set_page(Page::Inspector);
        }
        WallAction::Screenshot(serial, session_id) => {
            let Some(session_id) = session_id else {
                app.toast(
                    "No live session for this device; start one from Sessions first",
                    ToastLevel::Warning,
                );
                return;
            };
            app.selected_device = Some(serial);
            app.selected_session = Some(session_id.clone());
            app.inspector_select_session(Some(session_id));
            // Existing Inspector capture path (capture frame + hierarchy).
            app.start_inspector(ctx);
            app.set_page(Page::Inspector);
        }
        WallAction::Logcat(serial, session_id) => {
            app.selected_device = Some(serial);
            app.selected_session = Some(session_id.clone());
            app.logcat_select_session(Some(session_id));
            app.set_page(Page::Logcat);
        }
    }
}

fn sync_compare_defaults(app: &mut App) {
    let serials: Vec<String> = app
        .devices
        .value
        .devices
        .iter()
        .map(|d| d.serial.clone())
        .collect();
    let run_ids: Vec<String> = app
        .runs
        .value
        .runs
        .iter()
        .map(|r| r.run_id.clone())
        .collect();
    let loaded_run = app
        .run_detail
        .as_ref()
        .map(|d| d.detail.report.run_id.clone());
    let md = &mut app.multi_device;
    let a_ok = md
        .compare_serial_a
        .as_ref()
        .map(|s| serials.contains(s))
        .unwrap_or(false);
    if !a_ok {
        md.compare_serial_a = md
            .selected_serials
            .first()
            .cloned()
            .or_else(|| serials.first().cloned());
    }
    let b_ok = md
        .compare_serial_b
        .as_ref()
        .map(|s| serials.contains(s) && Some(s) != md.compare_serial_a.as_ref())
        .unwrap_or(false);
    if !b_ok {
        md.compare_serial_b = md
            .selected_serials
            .iter()
            .find(|s| Some(*s) != md.compare_serial_a.as_ref())
            .cloned()
            .or_else(|| {
                serials
                    .iter()
                    .find(|s| Some(*s) != md.compare_serial_a.as_ref())
                    .cloned()
            });
    }
    let ra_ok = md
        .compare_run_a
        .as_ref()
        .map(|r| run_ids.contains(r))
        .unwrap_or(false);
    if !ra_ok {
        md.compare_run_a = loaded_run
            .clone()
            .filter(|id| run_ids.contains(id))
            .or_else(|| run_ids.first().cloned());
    }
    let rb_ok = md
        .compare_run_b
        .as_ref()
        .map(|r| run_ids.contains(r) && Some(r) != md.compare_run_a.as_ref())
        .unwrap_or(false);
    if !rb_ok {
        md.compare_run_b = run_ids
            .iter()
            .find(|r| Some(*r) != md.compare_run_a.as_ref())
            .cloned();
    }
}

fn pass_rate(run: &RunSummary) -> Option<f64> {
    if run.steps == 0 {
        None
    } else {
        Some((run.steps - run.failed_steps.min(run.steps)) as f64 * 100.0 / run.steps as f64)
    }
}

fn comparison_panel(app: &mut App, ui: &mut egui::Ui) {
    section_label(ui, "Run comparison (read-only)");
    let runs = app.runs.value.runs.clone();
    if runs.is_empty() {
        empty_state(
            ui,
            "No runs to compare",
            "Create at least one report first (Runs page).",
        );
        return;
    }
    let comparison = app.compare.comparison.clone();
    let compare_error = app.compare.error.clone();
    let mut run_a = app.multi_device.compare_run_a.clone();
    let mut run_b = app.multi_device.compare_run_b.clone();
    let mut serial_a = app.multi_device.compare_serial_a.clone();
    let mut serial_b = app.multi_device.compare_serial_b.clone();
    let serials: Vec<String> = app
        .devices
        .value
        .devices
        .iter()
        .map(|d| d.serial.clone())
        .collect();
    let mut do_compare = false;
    let mut use_defaults = false;
    let mut open_run: Option<String> = None;

    card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Device A").size(10.0).color(theme::MUTED));
            serial_picker(ui, "wall-serial-a", &serials, &mut serial_a);
            ui.label(RichText::new("Device B").size(10.0).color(theme::MUTED));
            serial_picker(ui, "wall-serial-b", &serials, &mut serial_b);
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Run A").size(10.0).color(theme::MUTED));
            run_picker(ui, "wall-run-a", &runs, &mut run_a);
            ui.label(RichText::new("vs").size(10.0).color(theme::MUTED));
            ui.label(RichText::new("Run B").size(10.0).color(theme::MUTED));
            run_picker(ui, "wall-run-b", &runs, &mut run_b);
        });
        ui.horizontal_wrapped(|ui| {
            if primary_button(ui, "Compare via CLI").clicked() {
                do_compare = true;
            }
            if secondary_button(ui, "Use loaded run for its device").clicked() {
                use_defaults = true;
            }
            if app.compare.loading {
                ui.spinner();
            }
            if run_a == run_b && run_a.is_some() {
                small(ui, "pick two different runs (or clear B for auto-baseline)");
            }
        });
        if let Some(error) = &compare_error {
            error_banner(ui, error);
        }
        small(
            ui,
            "The run list has no device serial, so per-device latest runs can only be suggested when that device's run is already loaded above. Comparison itself uses the existing report compare command.",
        );
    });
    ui.add_space(6.0);

    if let Some(cmp) = &comparison {
        let matches_pick = cmp.current_run_id == run_a.clone().unwrap_or_default()
            && (run_b.is_none() || cmp.baseline_run_id == run_b.clone().unwrap_or_default());
        if !matches_pick {
            muted(
                ui,
                format!(
                    "Showing comparison {} vs {}; press Compare for the current pickers.",
                    cmp.current_run_id, cmp.baseline_run_id
                ),
            );
        }
        if !cmp.comparable {
            warning_banner(
                ui,
                "These runs are not comparable (different project or scenario); step rows are shown for reference only.",
            );
        }
        let sum_a = runs.iter().find(|r| r.run_id == cmp.current_run_id);
        let sum_b = runs.iter().find(|r| r.run_id == cmp.baseline_run_id);
        ui.columns(4, |columns| {
            metric(
                &mut columns[0],
                "Run A (current)",
                &theme::status_label(&cmp.current_status),
                theme::status_color(&cmp.current_status),
                &cmp.current_run_id,
            );
            metric(
                &mut columns[1],
                "Run B (baseline)",
                &theme::status_label(&cmp.baseline_status),
                theme::status_color(&cmp.baseline_status),
                &cmp.baseline_run_id,
            );
            metric(
                &mut columns[2],
                "Duration A vs B",
                &format_duration(cmp.current_duration_ms),
                if cmp.duration_delta_ms > 0 {
                    theme::YELLOW
                } else {
                    theme::GREEN
                },
                &format!(
                    "{:+.1}s · B {}",
                    cmp.duration_delta_ms as f64 / 1000.0,
                    format_duration(cmp.baseline_duration_ms)
                ),
            );
            let (a_rate, b_rate) = (sum_a.and_then(pass_rate), sum_b.and_then(pass_rate));
            metric(
                &mut columns[3],
                "Pass rate A vs B",
                &a_rate
                    .map(|v| format!("{v:.0}%"))
                    .unwrap_or_else(|| "-".to_string()),
                theme::BLUE,
                &format!(
                    "B {} · {} new failure(s)",
                    b_rate
                        .map(|v| format!("{v:.0}%"))
                        .unwrap_or_else(|| "-".to_string()),
                    cmp.new_failures.len()
                ),
            );
        });
        ui.add_space(8.0);
        section_label(ui, "Side-by-side steps (changed rows highlighted)");
        steps_table(ui, cmp);
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if secondary_button(ui, "Open run A").clicked() {
                open_run = Some(cmp.current_run_id.clone());
            }
            if secondary_button(ui, "Open run B").clicked() {
                open_run = Some(cmp.baseline_run_id.clone());
            }
        });
    } else {
        empty_state(
            ui,
            "Not compared yet",
            "Pick two runs above and press Compare via CLI. The result is read-only and comes from the authoritative CLI comparison.",
        );
    }

    app.multi_device.compare_run_a = run_a.clone();
    app.multi_device.compare_run_b = run_b.clone();
    app.multi_device.compare_serial_a = serial_a;
    app.multi_device.compare_serial_b = serial_b;
    if use_defaults {
        app.multi_device.compare_run_a = None;
        app.multi_device.compare_run_b = None;
        sync_compare_defaults(app);
        app.toast(
            "Run pickers reset to loaded-run / latest suggestions",
            ToastLevel::Info,
        );
    }
    if do_compare {
        if let Some(a) = run_a.clone() {
            let baseline = run_b
                .clone()
                .filter(|b| Some(b.as_str()) != run_a.as_deref());
            app.compare_form.current = Some(a);
            app.compare_form.baseline = baseline;
            let ctx = ui.ctx().clone();
            app.start_comparison(&ctx);
        }
    }
    if let Some(run_id) = open_run {
        let ctx = ui.ctx().clone();
        app.open_run(run_id, &ctx);
        app.set_page(Page::Runs);
    }
}

fn serial_picker(ui: &mut egui::Ui, id: &str, serials: &[String], value: &mut Option<String>) {
    let label = value.clone().unwrap_or_else(|| "—".to_string());
    egui::ComboBox::from_id_salt(id)
        .width(190.0)
        .selected_text(label)
        .show_ui(ui, |ui| {
            for serial in serials {
                if ui
                    .selectable_label(value.as_deref() == Some(serial.as_str()), serial.as_str())
                    .clicked()
                {
                    *value = Some(serial.clone());
                }
            }
        });
}

fn run_picker(ui: &mut egui::Ui, id: &str, runs: &[RunSummary], value: &mut Option<String>) {
    let label = value.clone().unwrap_or_else(|| "Auto / none".to_string());
    egui::ComboBox::from_id_salt(id)
        .width(300.0)
        .selected_text(label)
        .show_ui(ui, |ui| {
            if ui.selectable_label(value.is_none(), "Auto").clicked() {
                *value = None;
            }
            for run in runs {
                if ui
                    .selectable_label(
                        value.as_deref() == Some(run.run_id.as_str()),
                        format!("{} · {} · {}", run.run_id, run.status, run.started_at),
                    )
                    .clicked()
                {
                    *value = Some(run.run_id.clone());
                }
            }
        });
}

fn steps_table(ui: &mut egui::Ui, cmp: &RunComparison) {
    let width = ui.available_width();
    let widths = proportional_widths(width, &[0.40, 0.14, 0.14, 0.12, 0.20], 10.0);
    table_header(
        ui,
        &[
            ("Step", widths[0]),
            ("A", widths[1]),
            ("B", widths[2]),
            ("Δ ms", widths[3]),
            ("Change", widths[4]),
        ],
    );
    for step in &cmp.step_changes {
        let changed = step.current_status != step.baseline_status
            || !matches!(
                step.change.to_ascii_lowercase().as_str(),
                "unchanged" | "same" | "" | "none"
            );
        selectable_row(ui, changed, theme::ROW_HEIGHT, |ui| {
            row_cell(ui, widths[0], |ui| {
                let marker = if changed { "● " } else { "  " };
                ui.add(
                    egui::Label::new(RichText::new(format!("{marker}{}", step.name)).size(10.0))
                        .truncate(),
                )
                .on_hover_text(step.command.clone());
            });
            row_cell(ui, widths[1], |ui| match &step.current_status {
                Some(status) => {
                    status_pill(ui, status, theme::status_color(status));
                }
                None => small(ui, "missing"),
            });
            row_cell(ui, widths[2], |ui| match &step.baseline_status {
                Some(status) => {
                    status_pill(ui, status, theme::status_color(status));
                }
                None => small(ui, "missing"),
            });
            row_cell(ui, widths[3], |ui| match step.duration_delta_ms {
                Some(delta) => {
                    let color = if delta > 0 {
                        theme::YELLOW
                    } else if delta < 0 {
                        theme::GREEN
                    } else {
                        theme::MUTED
                    };
                    ui.label(RichText::new(format!("{delta:+}ms")).size(9.5).color(color));
                }
                None => small(ui, "-"),
            });
            row_cell(ui, widths[4], |ui| {
                let color = if changed {
                    theme::YELLOW
                } else {
                    theme::status_color(&step.change)
                };
                status_pill(ui, &step.change, color);
            });
        });
        ui.add_space(2.0);
    }
    if cmp.step_changes.is_empty() {
        muted(ui, "The CLI comparison reported no step rows.");
    }
}
