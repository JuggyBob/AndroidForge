use std::time::{Duration, Instant};

use androidforge_adb::AdbClient;
use androidforge_core::error::{ErrorCode, ForgeError, Result};
use androidforge_core::util::short_id;
use androidforge_process::escape_input_text;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hierarchy::{Rect, UiHierarchy, UiNode};
use crate::selector::{Selection, Selector, UiMatch, find, select, selector_not_found};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FindResult {
    pub matches: Vec<UiMatch>,
    pub ambiguous: bool,
    #[serde(default)]
    pub ocr_used: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TapResult {
    pub matched: UiMatch,
    pub tap_x: i32,
    pub tap_y: i32,
    pub used_clickable_ancestor: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ancestor: Option<UiMatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_size: Option<(u32, u32)>,
    pub rotation: Option<i32>,
    /// Tap-to-first-painted-frame latency when paint measurement was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paint_latency_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TextResult {
    pub text: String,
    pub cleared: bool,
    pub verified: bool,
    pub focused: UiMatch,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyboard_was_visible: Option<bool>,
    pub keyboard_hidden: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaitResult {
    pub present: bool,
    pub matched: bool,
    pub attempts: u32,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_element: Option<UiMatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hierarchy_package: Option<String>,
}

/// Result of waiting for a set of user-visible strings to disappear.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TextAbsenceResult {
    pub absent: bool,
    pub attempts: u32,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lingering: Vec<UiMatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hierarchy_package: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettleResult {
    pub stable: bool,
    pub attempts: u32,
    pub duration_ms: u64,
    pub xml_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScrollResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container_path: Option<String>,
    pub direction: String,
    pub start_x: i32,
    pub start_y: i32,
    pub end_x: i32,
    pub end_y: i32,
    pub target_bounds: Rect,
    pub used_scrollable_node: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScrollToResult {
    pub found: bool,
    pub swipes: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_element: Option<UiMatch>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackResult {
    pub keyboard_was_visible: Option<bool>,
    pub keyboard_hidden: bool,
    pub back_sent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_package_before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_package_after: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_activity_after: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyResult {
    pub keycode: String,
}

/// A device-independent snapshot of a UI element's bounds.
///
/// Produced by exactly one read-only selector resolution. All values are
/// integer device pixels in the current display orientation; `width`,
/// `height`, `center_x` and `center_y` are derived from `Rect` so every caller
/// sees the same numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub width: i32,
    pub height: i32,
    pub center_x: i32,
    pub center_y: i32,
}

impl Bounds {
    /// The bottom edge coordinate asserted by `ui assert-bounds`.
    pub fn bottom_y(&self) -> i32 {
        self.bottom
    }
}

impl From<Rect> for Bounds {
    fn from(rect: Rect) -> Self {
        let (center_x, center_y) = rect.center();
        Self {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
            width: rect.width(),
            height: rect.height(),
            center_x,
            center_y,
        }
    }
}

/// The relation evaluated by a bounds comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BoundsRelation {
    #[serde(rename = "eq")]
    Equal,
    #[serde(rename = "gt")]
    GreaterThan,
    #[serde(rename = "lt")]
    LessThan,
}

impl BoundsRelation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Equal => "eq",
            Self::GreaterThan => "gt",
            Self::LessThan => "lt",
        }
    }
}

/// Structured result of a `bottom_y` assertion.
///
/// `eq` passes when `abs(actual - expected) <= tolerance`. `gt` passes when
/// `actual > expected + tolerance`, and `lt` passes when
/// `actual < expected - tolerance`; the tolerance therefore widens the dead
/// band that must be exceeded before a strict comparison passes. Negative
/// tolerances are clamped to zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundsComparison {
    pub relation: BoundsRelation,
    pub expected: i32,
    pub actual: i32,
    pub tolerance: i32,
    pub passed: bool,
}

impl BoundsComparison {
    /// Turn a comparison into an assertion result.
    ///
    /// A passing comparison is returned unchanged. A failing comparison
    /// becomes `E_UI_ASSERTION_FAILED` and carries the structured comparison
    /// in its error context, so callers never have to reinterpret raw numbers.
    pub fn require_passed(self) -> Result<Self> {
        if self.passed {
            return Ok(self);
        }
        Err(ForgeError::new(
            ErrorCode::UiAssertionFailed,
            format!(
                "bottom_y {} failed: expected {} (tolerance {}), actual {}",
                self.relation.as_str(),
                self.expected,
                self.tolerance,
                self.actual
            ),
        )
        .with_context(
            "comparison",
            serde_json::to_value(self).unwrap_or(Value::Null),
        )
        .with_context("relation", self.relation.as_str())
        .with_context("expected", self.expected)
        .with_context("actual", self.actual)
        .with_context("tolerance", self.tolerance)
        .with_context("passed", self.passed))
    }
}

/// Result of [`UiManager::wait_for_bounds_stable`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoundsStabilityResult {
    pub stable: bool,
    pub bounds: Bounds,
    pub attempts: u32,
    pub duration_ms: u64,
    pub stable_for_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GestureKind {
    Tap,
    LongPress,
}

#[derive(Debug, Clone)]
pub struct UiManager {
    pub adb: AdbClient,
    pub default_timeout: Duration,
    pub poll_interval: Duration,
    pub settle_interval: Duration,
    pub tap_clickable_ancestor: bool,
    pub text_verify: bool,
    /// Opt-in raw tap dispatch for visible but non-clickable nodes. Default
    /// false: selector taps fail closed with E_ELEMENT_NOT_ACTIONABLE instead
    /// of silently tapping a label and reporting success.
    pub allow_non_clickable: bool,
    /// When true, dumps are checked against the current foreground package
    /// and a persistent mismatch is E_HIERARCHY_STALE instead of a stale tree.
    pub verify_hierarchy_freshness: bool,
    /// Per-character typing delay in ms (IME-cadence mode). `None`/0 sends
    /// the whole string in one `input text` invocation.
    pub text_cadence_ms: Option<u64>,
    /// Measure tap-to-paint latency via gfxinfo framestats when obtaining TapResults.
    pub measure_paint_latency: bool,
}

impl UiManager {
    pub fn new(
        adb: AdbClient,
        default_timeout: Duration,
        poll_interval: Duration,
        settle_interval: Duration,
        tap_clickable_ancestor: bool,
        text_verify: bool,
    ) -> Self {
        Self {
            adb,
            default_timeout,
            poll_interval,
            settle_interval,
            tap_clickable_ancestor,
            text_verify,
            allow_non_clickable: false,
            verify_hierarchy_freshness: false,
            text_cadence_ms: None,
            measure_paint_latency: false,
        }
    }

    pub fn with_allow_non_clickable(mut self, allow: bool) -> Self {
        self.allow_non_clickable = allow;
        self
    }

    pub fn with_measure_paint_latency(mut self, measure: bool) -> Self {
        self.measure_paint_latency = measure;
        self
    }

    pub fn with_text_cadence_ms(mut self, cadence_ms: Option<u64>) -> Self {
        self.text_cadence_ms = cadence_ms.filter(|ms| *ms > 0);
        self
    }

    pub fn with_hierarchy_freshness_check(mut self, verify: bool) -> Self {
        self.verify_hierarchy_freshness = verify;
        self
    }

    pub async fn dump(&self, serial: &str) -> Result<UiHierarchy> {
        let remote = format!("/data/local/tmp/androidforge-ui-{}.xml", short_id());
        let mut last_error = None;
        let mut stale_detail: Option<(String, String)> = None;
        let mut recovery_attempted = false;
        for attempt in 0..3 {
            let dump_output = self
                .adb
                .shell_args(
                    serial,
                    &[
                        "uiautomator".to_string(),
                        "dump".to_string(),
                        remote.clone(),
                    ],
                    Some(Duration::from_secs(30)),
                    Some(2 * 1024 * 1024),
                )
                .await;
            match dump_output {
                Ok(output) => {
                    let text = output.combined_text();
                    if text.contains("ERROR: could not get idle state")
                        || text.contains("ERROR: null root node")
                        || text.contains("ERROR: could not parse")
                    {
                        last_error = Some(text.trim().to_string());
                    } else {
                        match self
                            .adb
                            .exec_out_args(
                                serial,
                                &["cat".to_string(), remote.clone()],
                                Some(Duration::from_secs(30)),
                                Some(16 * 1024 * 1024),
                            )
                            .await
                        {
                            Ok(xml_output) => {
                                if xml_output.stdout_truncated {
                                    last_error = Some(
                                        "UI hierarchy exceeded the 16 MiB capture limit"
                                            .to_string(),
                                    );
                                } else {
                                    let xml = xml_output.stdout_text();
                                    if xml.contains("<hierarchy") {
                                        match UiHierarchy::parse(&xml) {
                                            Ok(hierarchy) => {
                                                let _ = self
                                                    .adb
                                                    .shell_args(
                                                        serial,
                                                        &[
                                                            "rm".to_string(),
                                                            "-f".to_string(),
                                                            remote.clone(),
                                                        ],
                                                        Some(Duration::from_secs(10)),
                                                        None,
                                                    )
                                                    .await;
                                                let stale = if self.verify_hierarchy_freshness
                                                    && !hierarchy.nodes.is_empty()
                                                {
                                                    match self.adb.current_focus(serial).await {
                                                        Some(focus)
                                                            if focus.package
                                                                != "com.android.systemui" =>
                                                        {
                                                            hierarchy
                                                                .package_name
                                                                .as_ref()
                                                                .is_some_and(|package| {
                                                                    !package.is_empty()
                                                                        && *package != focus.package
                                                                })
                                                                .then(|| {
                                                                    (
                                                                        hierarchy
                                                                            .package_name
                                                                            .clone()
                                                                            .unwrap_or_default(),
                                                                        focus.package.clone(),
                                                                    )
                                                                })
                                                        }
                                                        // Unknown focus cannot prove staleness; only a positively different foreground package is stale.
                                                        _ => None,
                                                    }
                                                } else {
                                                    None
                                                };
                                                if let Some((
                                                    hierarchy_package,
                                                    foreground_package,
                                                )) = &stale
                                                {
                                                    stale_detail = Some((
                                                        hierarchy_package.clone(),
                                                        foreground_package.clone(),
                                                    ));
                                                    last_error = Some(format!(
                                                        "hierarchy package {hierarchy_package} does not match foreground {foreground_package}"
                                                    ));
                                                } else if hierarchy.nodes.is_empty() {
                                                    // A rapid screen transition can
                                                    // produce a valid but empty
                                                    // hierarchy. Treat it as
                                                    // transient rather than
                                                    // reporting a blank screen.
                                                    last_error = Some(
                                                        "uiautomator returned an empty hierarchy"
                                                            .to_string(),
                                                    );
                                                } else {
                                                    return Ok(hierarchy);
                                                }
                                            }
                                            Err(error) => {
                                                last_error = Some(error.message().to_string());
                                            }
                                        }
                                    } else {
                                        last_error = Some(
                                            "uiautomator produced empty or partial XML".to_string(),
                                        );
                                    }
                                }
                            }
                            Err(error) => {
                                last_error = Some(error.message().to_string());
                            }
                        }
                    }
                }
                Err(error) => {
                    last_error = Some(error.message().to_string());
                    if error.code() == ErrorCode::UnsupportedOperation {
                        break;
                    }
                }
            }
            if attempt < 2 {
                let transient = last_error
                    .as_deref()
                    .is_some_and(is_transient_uiautomator_failure);
                if transient {
                    recovery_attempted = true;
                    recover_uiautomator(&self.adb, serial, &remote).await;
                }
                tokio::time::sleep(Duration::from_millis(if transient { 750 } else { 450 })).await;
            }
        }
        let _ = self
            .adb
            .shell_args(
                serial,
                &["rm".to_string(), "-f".to_string(), remote],
                Some(Duration::from_secs(10)),
                None,
            )
            .await;
        if let Some((hierarchy_package, foreground_package)) = stale_detail {
            return Err(ForgeError::new(
                ErrorCode::HierarchyStale,
                "UI hierarchy does not match the current foreground window",
            )
            .with_context_string("hierarchy_package", hierarchy_package)
            .with_context_string("foreground_package", foreground_package)
            .with_suggestion(
                "The dump came from a background or previous window. Retry after the screen settles, or run androidforge ui observe.",
            )
            .device(serial.to_string()));
        }
        Err(ForgeError::new(
            ErrorCode::UiAutomatorUnavailable,
            "could not obtain a usable UIAutomator hierarchy",
        )
        .with_context_string(
            "last_error",
            last_error.unwrap_or_else(|| "unknown UIAutomator failure".to_string()),
        )
        .with_context("attempts", serde_json::json!(3))
        .with_context("recovery_attempted", serde_json::json!(recovery_attempted))
        .with_suggestion(
            "Retry; AndroidForge already attempted to clear a stuck UIAutomator helper.",
        )
        .with_suggestion(
            "If it persists, run `androidforge adb shell pkill -9 -f uiautomator` and retry.",
        )
        .with_suggestion("Inspect the device with `androidforge diagnostics collect`.")
        .device(serial.to_string()))
    }

    pub async fn find(&self, serial: &str, selector: &Selector) -> Result<FindResult> {
        let hierarchy = self.dump(serial).await?;
        let matches = find(&hierarchy, selector)?;
        Ok(FindResult {
            ambiguous: matches.len() > 1,
            matches,
            ocr_used: false,
        })
    }

    pub async fn select(&self, serial: &str, selector: &Selector) -> Result<Selection> {
        let hierarchy = self.dump(serial).await?;
        select(hierarchy, selector)
    }

    /// Resolve `selector` once and return a stable bounds snapshot.
    ///
    /// This is read-only: one hierarchy dump, one [`select`] call and no
    /// coordinate or tap fallback. Ambiguous selectors fail closed with
    /// `E_SELECTOR_AMBIGUOUS` through the existing selector logic.
    pub async fn bounds(&self, serial: &str, selector: &Selector) -> Result<Bounds> {
        let hierarchy = self.dump(serial).await?;
        bounds_from_hierarchy(&hierarchy, selector)
    }

    /// Compare the resolved element's `bottom_y` without asserting the result.
    pub async fn check_bottom_y(
        &self,
        serial: &str,
        selector: &Selector,
        expected: i32,
        tolerance: i32,
    ) -> Result<BoundsComparison> {
        let bounds = self.bounds(serial, selector).await?;
        Ok(compare_bottom_y(bounds.bottom_y(), expected, tolerance))
    }

    /// Assert equality of `bottom_y` within `tolerance`.
    pub async fn assert_bottom_y(
        &self,
        serial: &str,
        selector: &Selector,
        expected: i32,
        tolerance: i32,
    ) -> Result<BoundsComparison> {
        let comparison = self
            .check_bottom_y(serial, selector, expected, tolerance)
            .await?;
        comparison
            .require_passed()
            .map_err(|error| error.device(serial.to_string()))
    }

    /// Compare whether `bottom_y` exceeds `expected` by more than `tolerance`.
    pub async fn check_bottom_y_gt(
        &self,
        serial: &str,
        selector: &Selector,
        expected: i32,
        tolerance: i32,
    ) -> Result<BoundsComparison> {
        let bounds = self.bounds(serial, selector).await?;
        Ok(compare_bottom_y_gt(bounds.bottom_y(), expected, tolerance))
    }

    /// Assert that `bottom_y` is greater than `expected + tolerance`.
    pub async fn assert_bottom_y_gt(
        &self,
        serial: &str,
        selector: &Selector,
        expected: i32,
        tolerance: i32,
    ) -> Result<BoundsComparison> {
        let comparison = self
            .check_bottom_y_gt(serial, selector, expected, tolerance)
            .await?;
        comparison
            .require_passed()
            .map_err(|error| error.device(serial.to_string()))
    }

    /// Compare whether `bottom_y` falls below `expected` by more than `tolerance`.
    pub async fn check_bottom_y_lt(
        &self,
        serial: &str,
        selector: &Selector,
        expected: i32,
        tolerance: i32,
    ) -> Result<BoundsComparison> {
        let bounds = self.bounds(serial, selector).await?;
        Ok(compare_bottom_y_lt(bounds.bottom_y(), expected, tolerance))
    }

    /// Assert that `bottom_y` is less than `expected - tolerance`.
    pub async fn assert_bottom_y_lt(
        &self,
        serial: &str,
        selector: &Selector,
        expected: i32,
        tolerance: i32,
    ) -> Result<BoundsComparison> {
        let comparison = self
            .check_bottom_y_lt(serial, selector, expected, tolerance)
            .await?;
        comparison
            .require_passed()
            .map_err(|error| error.device(serial.to_string()))
    }

    pub async fn tap(&self, serial: &str, selector: &Selector) -> Result<TapResult> {
        let selection = self.select(serial, selector).await?;
        self.tap_selection(serial, selection).await
    }

    /// Tap a node from a previous observation after proving that the node still
    /// has the recorded identity. No selector or coordinate fallback is used.
    pub async fn tap_expected(
        &self,
        serial: &str,
        expected: &crate::reference::NodeExpectation,
    ) -> Result<TapResult> {
        let hierarchy = self.dump(serial).await?;
        let node_id = expected
            .find(&hierarchy)
            .map_err(|error| Self::target_disappeared(error, expected))?
            .id;
        self.tap_selection(
            serial,
            Selection {
                hierarchy,
                indices: vec![node_id],
                selected: node_id,
            },
        )
        .await
    }

    pub async fn tap_xy(&self, serial: &str, x: i32, y: i32) -> Result<Option<(u32, u32)>> {
        let display = self.display_size(serial, None).await;
        if x < 0 || y < 0 {
            return Err(ForgeError::new(
                ErrorCode::InvalidArgument,
                format!("tap coordinate ({x}, {y}) must be non-negative"),
            )
            .with_suggestion("Prefer semantic selectors such as --text or --resource-id.")
            .device(serial.to_string()));
        }
        if let Some((width, height)) = display
            && (x >= width as i32 || y >= height as i32)
        {
            return Err(ForgeError::new(
                    ErrorCode::InvalidArgument,
                    format!("tap coordinate ({x}, {y}) is outside the current display {width}x{height}"),
                )
                .with_suggestion(
                    "Coordinates are real device pixels in the current display orientation. Do not scale them from an unrelated screenshot.",
                )
                .with_suggestion("Prefer semantic selectors such as --text or --resource-id.")
                .device(serial.to_string()));
        }
        self.adb.input_tap(serial, x as u32, y as u32).await?;
        Ok(display)
    }

    pub async fn long_press(&self, serial: &str, selector: &Selector) -> Result<TapResult> {
        self.long_press_with_duration(serial, selector, 900).await
    }

    pub async fn long_press_with_duration(
        &self,
        serial: &str,
        selector: &Selector,
        duration_ms: u64,
    ) -> Result<TapResult> {
        let selection = self.select(serial, selector).await?;
        self.long_press_selection(serial, selection, duration_ms)
            .await
    }

    /// Long-press a node from a previous observation after identity validation.
    pub async fn long_press_expected(
        &self,
        serial: &str,
        expected: &crate::reference::NodeExpectation,
        duration_ms: u64,
    ) -> Result<TapResult> {
        let hierarchy = self.dump(serial).await?;
        let node_id = expected
            .find(&hierarchy)
            .map_err(|error| Self::target_disappeared(error, expected))?
            .id;
        self.long_press_selection(
            serial,
            Selection {
                hierarchy,
                indices: vec![node_id],
                selected: node_id,
            },
            duration_ms,
        )
        .await
    }

    async fn long_press_selection(
        &self,
        serial: &str,
        selection: Selection,
        duration_ms: u64,
    ) -> Result<TapResult> {
        let hierarchy = &selection.hierarchy;
        let node = selection.selected_node();
        let (target, ancestor) = self.tap_target_for(hierarchy, node, GestureKind::LongPress)?;
        let (x, y) = target.bounds.center();
        let display = self.display_size(serial, hierarchy.rotation).await;
        self.validate_point(serial, x, y, display)?;
        if !target.enabled {
            return Err(ForgeError::new(
                ErrorCode::ElementNotActionable,
                "the matched UI element is disabled",
            )
            .with_context(
                "element",
                serde_json::to_value(UiMatch::from_node(hierarchy, 0, target))
                    .unwrap_or(Value::Null),
            )
            .with_suggestion("Wait until the control is enabled or inspect the screen state.")
            .device(serial.to_string()));
        }
        self.adb
            .input_swipe(
                serial,
                x as u32,
                y as u32,
                x as u32,
                y as u32,
                duration_ms.max(1).min(u64::from(u32::MAX)) as u32,
            )
            .await?;
        Ok(TapResult {
            matched: UiMatch::from_node(hierarchy, 0, node),
            tap_x: x,
            tap_y: y,
            used_clickable_ancestor: ancestor.is_some(),
            ancestor: ancestor.map(|node| UiMatch::from_node(hierarchy, 0, node)),
            display_size: display,
            rotation: hierarchy.rotation,
            paint_latency_ms: None,
        })
    }

    /// Inject a raw motion event. Used by drag/long-press orchestration that
    /// needs holds and mid-gesture screenshots.
    pub async fn input_motion(&self, serial: &str, action: &str, x: i32, y: i32) -> Result<()> {
        self.adb
            .shell_args(
                serial,
                &[
                    "input".to_string(),
                    "motionevent".to_string(),
                    action.to_string(),
                    x.to_string(),
                    y.to_string(),
                ],
                Some(Duration::from_secs(15)),
                None,
            )
            .await?;
        Ok(())
    }

    /// One continuous pointer stream executed device-side in a single shell
    /// invocation: DOWN, optional hold, interpolated MOVEs, optional hold,
    /// UP. Unlike separate host-side motionevent calls, no host latency can
    /// turn the hold into a cancel or a slop-crossing jump.
    #[allow(clippy::too_many_arguments)]
    pub async fn drag_touch_sequence(
        &self,
        serial: &str,
        from: (i32, i32),
        to: (i32, i32),
        duration_ms: u64,
        hold_before_ms: u64,
        hold_after_ms: u64,
        steps: u64,
    ) -> Result<()> {
        let script =
            touch_sequence_script(from, to, duration_ms, hold_before_ms, hold_after_ms, steps);
        let total_ms = duration_ms
            .saturating_add(hold_before_ms)
            .saturating_add(hold_after_ms);
        let timeout =
            Duration::from_millis(total_ms.saturating_add(60_000)).max(Duration::from_secs(60));
        self.adb
            .shell_args_with_stdin(
                serial,
                &["sh".to_string()],
                script.into_bytes(),
                Some(timeout),
                None,
            )
            .await?;
        Ok(())
    }

    pub async fn swipe(
        &self,
        serial: &str,
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        duration_ms: u32,
    ) -> Result<Option<(u32, u32)>> {
        let display = self.display_size(serial, None).await;
        self.validate_point(serial, x1, y1, display)?;
        self.validate_point(serial, x2, y2, display)?;
        self.adb
            .input_swipe(
                serial,
                x1 as u32,
                y1 as u32,
                x2 as u32,
                y2 as u32,
                duration_ms,
            )
            .await?;
        Ok(display)
    }

    /// Clear the focused field, or the field matched by `selector`.
    ///
    /// Unlike text entry, clearing with no selector should fail with a
    /// selector/focus explanation rather than a generic text-verification
    /// error: there is nothing to verify if no editable field is focused.
    pub async fn clear(&self, serial: &str, selector: Option<&Selector>) -> Result<TextResult> {
        if selector.is_none() {
            let hierarchy = self.dump(serial).await?;
            let focused = hierarchy
                .nodes
                .iter()
                .filter(|node| node.focused)
                .map(|node| UiMatch::from_node(&hierarchy, 0, node))
                .collect::<Vec<_>>();
            if !hierarchy
                .nodes
                .iter()
                .any(|node| node.focused && node.editable_like())
            {
                return Err(ForgeError::new(
                    ErrorCode::SelectorNotFound,
                    "no editable field is focused; refusing to clear an unknown target",
                )
                .with_context(
                    "focused_nodes",
                    serde_json::to_value(focused).unwrap_or(Value::Null),
                )
                .with_suggestion("Tap the field first, or pass --text, --resource-id, --content-desc or --class.")
                .with_suggestion("Run `androidforge ui focused` to inspect the focused node.")
                .device(serial.to_string()));
            }
        }
        self.text(serial, "", selector, true, false).await
    }

    pub async fn text(
        &self,
        serial: &str,
        text: &str,
        selector: Option<&Selector>,
        clear: bool,
        hide_keyboard: bool,
    ) -> Result<TextResult> {
        let mut tapped_root: Option<String> = None;
        if let Some(selector) = selector {
            let tap_result = self.tap(serial, selector).await?;
            tapped_root = Some(
                tap_result
                    .ancestor
                    .as_ref()
                    .map(|ancestor| ancestor.path.clone())
                    .unwrap_or_else(|| tap_result.matched.path.clone()),
            );
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        self.text_impl(
            serial,
            text,
            clear,
            hide_keyboard,
            selector.is_some(),
            None,
            tapped_root,
        )
        .await
    }

    /// Enter text into the node identified by a previous observation. The tap
    /// is dispatched only after identity validation, and the focused field's
    /// path and core identity must still match before any text is sent.
    pub async fn text_expected(
        &self,
        serial: &str,
        expected: &crate::reference::NodeExpectation,
        text: &str,
        clear: bool,
        hide_keyboard: bool,
    ) -> Result<TextResult> {
        let hierarchy = self.dump(serial).await?;
        let node = expected
            .find(&hierarchy)
            .map_err(|error| Self::target_disappeared(error, expected))?;
        if !node.editable_like() {
            return Err(ForgeError::new(
                ErrorCode::ElementNotActionable,
                "the referenced element is not an editable text field",
            )
            .with_context_string("path", expected.path.clone())
            .with_suggestion("Choose an EditText/TextField ref from `ui observe --json`.")
            .device(serial.to_string()));
        }
        let selection = Selection {
            selected: node.id,
            indices: vec![node.id],
            hierarchy,
        };
        self.tap_selection(serial, selection).await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
        self.text_impl(
            serial,
            text,
            clear,
            hide_keyboard,
            true,
            Some(expected),
            None,
        )
        .await
    }

    /// Clear the field identified by a previous observation. Identity and
    /// editability are validated before the field is tapped.
    pub async fn clear_expected(
        &self,
        serial: &str,
        expected: &crate::reference::NodeExpectation,
    ) -> Result<TextResult> {
        self.text_expected(serial, expected, "", true, false).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn text_impl(
        &self,
        serial: &str,
        text: &str,
        clear: bool,
        hide_keyboard: bool,
        targeted: bool,
        expected: Option<&crate::reference::NodeExpectation>,
        tapped_root: Option<String>,
    ) -> Result<TextResult> {
        let mut notes = Vec::new();
        let (hierarchy, focused_id, keyboard_visible) =
            self.wait_for_focused_field(serial, targeted).await?;
        let focused_node = hierarchy.nodes.get(focused_id).cloned().ok_or_else(|| {
            ForgeError::new(
                ErrorCode::TextVerificationFailed,
                "focused field disappeared",
            )
        })?;
        if let Some(expected) = expected
            && (focused_node.path != expected.path || !expected.matches_core(&focused_node))
        {
            return Err(ForgeError::new(
                ErrorCode::ElementIdentityChanged,
                "text input would go to a different field than the referenced element",
            )
            .with_context_string("expected_path", expected.path.clone())
            .with_context_string("focused_path", focused_node.path.clone())
            .with_context(
                "focused_node",
                serde_json::to_value(UiMatch::from_node(&hierarchy, 0, &focused_node))
                    .unwrap_or(Value::Null),
            )
            .with_suggestion(
                "The referenced field did not take focus. Observe again and choose a new ref.",
            )
            .with_suggestion("AndroidForge will not send text to an unverified field.")
            .device(serial.to_string()));
        }
        if let Some(root_path) = &tapped_root {
            let focused_ok = focused_node.path == *root_path
                || focused_node.path.starts_with(&format!("{root_path}."));
            if !focused_ok {
                return Err(ForgeError::new(
                    ErrorCode::ElementIdentityChanged,
                    "text input would go to a different field than the tapped element",
                )
                .with_context_string("tapped_path", root_path.clone())
                .with_context_string("focused_path", focused_node.path.clone())
                .with_context(
                    "focused_node",
                    serde_json::to_value(UiMatch::from_node(&hierarchy, 0, &focused_node))
                        .unwrap_or(Value::Null),
                )
                .with_suggestion("The tapped element did not focus an editable field inside it. Observe again and target the field directly.")
                .with_suggestion("AndroidForge will not send text to an unverified field.")
                .device(serial.to_string()));
            }
        }
        let mut before_text = focused_node.text.clone();
        if focused_node.text_is_hint() {
            if !before_text.as_deref().unwrap_or("").is_empty() {
                notes.push(
                    "the field exposes its hint/placeholder as text; treating it as empty before input"
                        .to_string(),
                );
            }
            before_text = None;
        }
        // Validate BEFORE any destructive clear: a rejected text must never
        // leave the field emptied. In cadence mode validate per character
        // (newline maps to KEYCODE_ENTER; other control chars rejected);
        // in bulk mode the whole-text escape below decides.
        let cadence_enabled = self.text_cadence_ms.is_some_and(|ms| ms > 0);
        let encoded = if cadence_enabled {
            for ch in text.chars() {
                if ch == '\n' {
                    continue;
                }
                if ch.is_control() {
                    return Err(ForgeError::new(
                        ErrorCode::InvalidArgument,
                        format!(
                            "control character U+{:04X} cannot be typed in cadence mode",
                            ch as u32
                        ),
                    )
                    .device(serial.to_string()));
                }
                if keycode_for_char(ch).is_none() {
                    escape_input_text(&ch.to_string()).map_err(|message| {
                        ForgeError::new(ErrorCode::InvalidArgument, message)
                            .device(serial.to_string())
                    })?;
                }
            }
            String::new()
        } else {
            escape_input_text(text).map_err(|message| {
                ForgeError::new(ErrorCode::InvalidArgument, message)
                    .with_suggestion("Use `androidforge adb shell input ...` for text that the standard input command cannot represent.")
                    .device(serial.to_string())
            })?
        };
        let mut cleared = false;
        let mut placeholder_unchanged = false;
        if clear {
            (cleared, placeholder_unchanged) = self
                .clear_focused_field(serial, &focused_node, &mut notes)
                .await?;
        }
        let mut output_notes = Vec::new();
        if !text.is_empty() && self.text_cadence_ms.is_some_and(|ms| ms > 0) {
            // IME-cadence mode: one input invocation per character with a
            // human-like pause, for fields that react to composition cadence
            // or drop bulk-injected text.
            let cadence = Duration::from_millis(self.text_cadence_ms.unwrap_or(0));
            for ch in text.chars() {
                // Mappable ASCII goes through real key events (the IME
                // composition path); other chars fall back to per-char
                // `input text` (adb exposes no composition-region API).
                let output = match keycode_for_char(ch) {
                    Some(code) => self.adb.keyevent(serial, code, None).await?,
                    None => {
                        let char_encoded =
                            escape_input_text(&ch.to_string()).map_err(|message| {
                                ForgeError::new(ErrorCode::InvalidArgument, message)
                                    .device(serial.to_string())
                            })?;
                        self.adb.input_text(serial, &char_encoded).await?
                    }
                };
                let stderr = output.stderr_text();
                if !stderr.trim().is_empty() {
                    output_notes.push(format!("input text stderr: {}", stderr.trim()));
                }
                tokio::time::sleep(cadence).await;
            }
        } else if !text.is_empty() {
            let output = self.adb.input_text(serial, &encoded).await?;
            let stderr = output.stderr_text();
            if !stderr.trim().is_empty() {
                output_notes.push(format!("input text stderr: {}", stderr.trim()));
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        } else {
            notes.push("no text was sent because the requested text was empty".to_string());
        }

        let hierarchy_after = self.dump(serial).await?;
        let focused_after = hierarchy_after
            .nodes
            .iter()
            .filter(|node| node.focused)
            .collect::<Vec<_>>();
        let Some(focused_after) = focused_after.first() else {
            return Err(ForgeError::new(
                ErrorCode::TextVerificationFailed,
                "text was sent, but no UI field is focused afterward",
            )
            .with_context_string(
                "requested_text",
                if focused_node.password {
                    "[password]".to_string()
                } else {
                    text.to_string()
                },
            )
            .with_suggestion("The field may have lost focus or the screen changed.")
            .with_suggestion("Run `androidforge ui dump` and inspect the current screen.")
            .device(serial.to_string()));
        };
        if focused_after.path != focused_node.path {
            return Err(ForgeError::new(ErrorCode::TextVerificationFailed, "focus moved to a different field during text input; refusing to verify against the wrong field")
                .with_context("focused_node", serde_json::to_value(UiMatch::from_node(&hierarchy_after, 0, focused_after)).unwrap_or(Value::Null))
                .with_context_string("expected_path", focused_node.path.clone())
                .with_context_string("actual_path", focused_after.path.clone())
                .with_suggestion("Tap the intended field again and retry.")
                .device(serial.to_string()));
        }
        let after_text = focused_after.text.clone();
        let mut verified = false;
        if focused_after.password {
            notes.push(
                "field is a password field; text entry cannot be read back or verified".to_string(),
            );
        } else if self.text_verify {
            let expected = if clear {
                text.to_string()
            } else {
                format!("{}{}", before_text.clone().unwrap_or_default(), text)
            };
            let placeholder_after_clear = clear
                && text.is_empty()
                && (focused_after.text_is_placeholder_after_clear() || placeholder_unchanged);
            let actual = after_text.as_deref().unwrap_or("");
            if text_verification_matches(actual, text, &expected) || placeholder_after_clear {
                verified = true;
                if !clear && actual == text && !before_text.as_deref().unwrap_or("").is_empty() {
                    let note =
                        "the field replaced its existing/hint text; accepted the requested text";
                    if !notes.iter().any(|existing| existing == note) {
                        notes.push(note.to_string());
                    }
                }
                if placeholder_after_clear && !after_text.as_deref().unwrap_or("").is_empty() {
                    let note = "the field exposes its hint/placeholder as text after clearing; treating it as empty";
                    if !notes.iter().any(|existing| existing == note) {
                        notes.push(note.to_string());
                    }
                }
            } else {
                let input_stderr = output_notes.join("; ");
                notes.extend(output_notes);
                return Err(ForgeError::new(
                    ErrorCode::TextVerificationFailed,
                    "the field text does not match the requested text after input",
                )
                .with_context_string(
                    "requested_text",
                    if focused_node.password || focused_after.password {
                        "[password]".to_string()
                    } else {
                        text.to_string()
                    },
                )
                .with_context_string(
                    "expected_text",
                    if focused_node.password || focused_after.password {
                        "[password]".to_string()
                    } else {
                        expected
                    },
                )
                .with_context_string(
                    "actual_text",
                    if focused_node.password || focused_after.password {
                        "[password]".to_string()
                    } else {
                        after_text.clone().unwrap_or_default()
                    },
                )
                .with_context(
                    "focused_node",
                    serde_json::to_value(UiMatch::from_node(&hierarchy_after, 0, focused_after))
                        .unwrap_or(Value::Null),
                )
                .with_context(
                    "note",
                    "The IME may have dropped unsupported characters, or the field transformed the input.",
                )
                .with_context_string("input_stderr", input_stderr)
                .with_suggestion("Verify the text with `androidforge ui find --text ...`.")
                .with_suggestion("Use --clear when replacing existing field contents.")
                .with_suggestion("Non-ASCII text support depends on the device IME; inspect the focused field.")
                .device(serial.to_string()));
            }
        } else {
            notes.push("text verification was disabled with --no-verify".to_string());
        }

        let mut keyboard_hidden = false;
        if hide_keyboard {
            match self.adb.hide_keyboard(serial).await {
                Ok(_) => keyboard_hidden = true,
                Err(error) => notes.push(format!("could not hide keyboard: {}", error.message())),
            }
        }

        notes.extend(output_notes);
        let is_password_field = focused_node.password || focused_after.password;
        Ok(TextResult {
            text: if is_password_field {
                "[password]".to_string()
            } else {
                text.to_string()
            },
            cleared,
            verified,
            focused: UiMatch::from_node(&hierarchy_after, 0, focused_after),
            before_text: if is_password_field { None } else { before_text },
            after_text: if is_password_field { None } else { after_text },
            keyboard_was_visible: keyboard_visible,
            keyboard_hidden,
            notes,
        })
    }

    pub async fn wait(
        &self,
        serial: &str,
        selector: &Selector,
        timeout: Duration,
        absent: bool,
    ) -> Result<WaitResult> {
        let started = Instant::now();
        let mut attempts = 0u32;
        let mut last_hierarchy = None;
        while started.elapsed() <= timeout || attempts == 0 {
            attempts += 1;
            let hierarchy = self.dump(serial).await?;
            let matches = find(&hierarchy, selector)?;
            let present = !matches.is_empty();
            if absent {
                if !present {
                    return Ok(WaitResult {
                        present: false,
                        matched: true,
                        attempts,
                        duration_ms: elapsed_ms(started),
                        matched_element: None,
                        hierarchy_package: hierarchy.package_name,
                    });
                }
            } else if let Some(first) = matches.first() {
                return Ok(WaitResult {
                    present: true,
                    matched: true,
                    attempts,
                    duration_ms: elapsed_ms(started),
                    matched_element: Some(first.clone()),
                    hierarchy_package: hierarchy.package_name,
                });
            }
            last_hierarchy = Some((hierarchy, matches));
            if started.elapsed() >= timeout {
                break;
            }
            tokio::time::sleep(self.poll_interval).await;
        }
        let (hierarchy, matches) = last_hierarchy.unwrap_or_else(|| {
            (
                UiHierarchy {
                    xml: String::new(),
                    rotation: None,
                    nodes: Vec::new(),
                    root: None,
                    package_name: None,
                },
                Vec::new(),
            )
        });
        if absent {
            Err(ForgeError::new(
                ErrorCode::UiAssertionFailed,
                "element still exists after waiting for its absence",
            )
            .with_context("selector", selector.describe())
            .with_context(
                "matches",
                serde_json::to_value(matches).unwrap_or(Value::Null),
            )
            .with_suggestion(
                "Inspect the current hierarchy and check whether the element is stale.",
            )
            .device(serial.to_string()))
        } else {
            let error = selector_not_found(&hierarchy, selector)
                .with_context("wait_attempts", Value::from(attempts))
                .with_context("wait_timeout_ms", Value::from(timeout.as_millis() as u64));
            Err(error)
        }
    }

    pub async fn assert(
        &self,
        serial: &str,
        selector: &Selector,
        timeout: Duration,
        absent: bool,
    ) -> Result<WaitResult> {
        self.wait(serial, selector, timeout, absent).await
    }

    /// Wait until none of the supplied strings appear as text or content
    /// description. Returns the lingering matches instead of failing, so the
    /// caller can choose wait-vs-assert semantics.
    pub async fn wait_texts_absent(
        &self,
        serial: &str,
        texts: &[String],
        timeout: Duration,
    ) -> Result<TextAbsenceResult> {
        let started = Instant::now();
        let mut attempts = 0u32;
        let mut last_package = None;
        let mut lingering = Vec::new();
        while started.elapsed() <= timeout || attempts == 0 {
            attempts += 1;
            let hierarchy = self.dump(serial).await?;
            last_package = hierarchy.package_name.clone();
            lingering = texts_visible_in(&hierarchy, texts);
            if lingering.is_empty() {
                return Ok(TextAbsenceResult {
                    absent: true,
                    attempts,
                    duration_ms: elapsed_ms(started),
                    lingering,
                    hierarchy_package: last_package,
                });
            }
            if started.elapsed() >= timeout {
                break;
            }
            tokio::time::sleep(self.poll_interval).await;
        }
        Ok(TextAbsenceResult {
            absent: false,
            attempts,
            duration_ms: elapsed_ms(started),
            lingering,
            hierarchy_package: last_package,
        })
    }

    /// Wait for the node identified by a previous observation. Identity is
    /// re-checked on every poll; a changed node never proves absence.
    pub async fn wait_expected(
        &self,
        serial: &str,
        expected: &crate::reference::NodeExpectation,
        timeout: Duration,
        absent: bool,
    ) -> Result<WaitResult> {
        let started = Instant::now();
        let mut attempts = 0u32;
        let mut last_package = None;
        let mut last_identity_changed = false;
        let mut last_element = None;
        while started.elapsed() <= timeout || attempts == 0 {
            attempts += 1;
            let hierarchy = self.dump(serial).await?;
            last_package = hierarchy.package_name.clone();
            let at_path = hierarchy
                .nodes
                .iter()
                .find(|node| node.path == expected.path);
            if absent && at_path.is_none() {
                return Ok(WaitResult {
                    present: false,
                    matched: true,
                    attempts,
                    duration_ms: elapsed_ms(started),
                    matched_element: None,
                    hierarchy_package: hierarchy.package_name,
                });
            }
            if let Some(node) = at_path {
                if !absent && expected.matches_identity(node) {
                    return Ok(WaitResult {
                        present: true,
                        matched: true,
                        attempts,
                        duration_ms: elapsed_ms(started),
                        matched_element: Some(UiMatch::from_node(&hierarchy, 0, node)),
                        hierarchy_package: hierarchy.package_name,
                    });
                }
                last_identity_changed = !expected.matches_identity(node);
                last_element = Some(UiMatch::from_node(&hierarchy, 0, node));
            }
            if started.elapsed() >= timeout {
                break;
            }
            tokio::time::sleep(self.poll_interval).await;
        }
        let mut error = if last_identity_changed {
            ForgeError::new(
                ErrorCode::ElementIdentityChanged,
                "the element at the referenced path changed identity while waiting",
            )
            .with_context(
                "observed",
                serde_json::to_value(expected).unwrap_or(Value::Null),
            )
            .with_context(
                "current",
                serde_json::to_value(last_element.clone()).unwrap_or(Value::Null),
            )
            .with_suggestion(
                "Run `androidforge ui observe --session <ID> --json` and choose a new ref.",
            )
            .with_suggestion("AndroidForge never treats a changed node as the observed node.")
        } else if absent {
            ForgeError::new(
                ErrorCode::UiAssertionFailed,
                "the referenced element still exists after waiting for its absence",
            )
            .with_context("ref_path", expected.path.clone())
            .with_context(
                "matches",
                serde_json::to_value(last_element.clone()).unwrap_or(Value::Null),
            )
            .with_suggestion(
                "Inspect the current hierarchy and check whether the element is stale.",
            )
        } else {
            ForgeError::new(
                ErrorCode::UiAssertionFailed,
                "the referenced element did not reach its recorded identity before the timeout",
            )
            .with_context("ref_path", expected.path.clone())
            .with_context(
                "matches",
                serde_json::to_value(last_element.clone()).unwrap_or(Value::Null),
            )
            .with_suggestion(
                "Run `androidforge ui observe --session <ID> --json` and choose a new ref.",
            )
        };
        error = error
            .with_context("wait_attempts", Value::from(attempts))
            .with_context("wait_timeout_ms", Value::from(timeout.as_millis() as u64))
            .with_context(
                "hierarchy_package",
                serde_json::to_value(last_package).unwrap_or(Value::Null),
            )
            .device(serial.to_string());
        Err(error)
    }
    pub async fn settle(&self, serial: &str, timeout: Duration) -> Result<SettleResult> {
        let started = Instant::now();
        let mut attempts = 0u32;
        let mut previous: Option<String> = None;
        loop {
            attempts += 1;
            let hierarchy = self.dump(serial).await?;
            let xml = hierarchy.xml.clone();
            if previous.as_deref() == Some(xml.as_str()) {
                return Ok(SettleResult {
                    stable: true,
                    attempts,
                    duration_ms: elapsed_ms(started),
                    xml_sha256: androidforge_core::util::sha256_hex(xml.as_bytes()),
                });
            }
            previous = Some(xml);
            if started.elapsed() >= timeout {
                return Err(ForgeError::new(
                    ErrorCode::UiAssertionFailed,
                    "UI hierarchy did not settle before the timeout",
                )
                .with_suggestion(
                    "Increase the timeout or inspect the current screen for ongoing animation.",
                )
                .device(serial.to_string()));
            }
            tokio::time::sleep(self.settle_interval).await;
        }
    }

    /// Wait until the hierarchy has stayed byte-identical for `stable_for`.
    pub async fn settle_for(
        &self,
        serial: &str,
        stable_for: Duration,
        timeout: Duration,
    ) -> Result<SettleResult> {
        let started = Instant::now();
        let mut attempts = 0u32;
        let mut last_hash: Option<String> = None;
        let mut stable_since = Instant::now();
        loop {
            attempts += 1;
            let hierarchy = self.dump(serial).await?;
            let hash = androidforge_core::util::sha256_hex(hierarchy.xml.as_bytes());
            if last_hash.as_deref() != Some(hash.as_str()) {
                last_hash = Some(hash);
                stable_since = Instant::now();
            } else if stable_since.elapsed() >= stable_for {
                return Ok(SettleResult {
                    stable: true,
                    attempts,
                    duration_ms: elapsed_ms(started),
                    xml_sha256: last_hash.unwrap_or_default(),
                });
            }
            if started.elapsed() >= timeout {
                return Err(ForgeError::new(
                    ErrorCode::UiAssertionFailed,
                    "UI hierarchy did not remain stable before the timeout",
                )
                .with_context(
                    "stable_for_ms",
                    serde_json::json!(stable_for.as_millis() as u64),
                )
                .with_suggestion("Increase --stable-for or --timeout for slow animations.")
                .device(serial.to_string()));
            }
            tokio::time::sleep(self.settle_interval).await;
        }
    }

    /// Wait until the same selector resolves to identical bounds for
    /// `stable_for` within `timeout`.
    ///
    /// Every poll re-resolves the selector through [`Self::bounds`], so a lost
    /// element (`E_SELECTOR_NOT_FOUND`) or an ambiguous one
    /// (`E_SELECTOR_AMBIGUOUS`) fails closed instead of being treated as
    /// stable. A change in bounds restarts the stability window. This method
    /// only reads the hierarchy; no input is dispatched.
    pub async fn wait_for_bounds_stable(
        &self,
        serial: &str,
        selector: &Selector,
        stable_for: Duration,
        timeout: Duration,
    ) -> Result<BoundsStabilityResult> {
        selector.validate()?;
        let started = Instant::now();
        let mut tracker = BoundsStabilityTracker::new();
        loop {
            let bounds = self.bounds(serial, selector).await?;
            let now = Instant::now();
            match bounds_stability_step(&mut tracker, bounds, now, started, stable_for, timeout) {
                StabilityStep::Stable => {
                    return Ok(BoundsStabilityResult {
                        stable: true,
                        bounds,
                        attempts: tracker.attempts,
                        duration_ms: elapsed_ms(started),
                        stable_for_ms: stable_for.as_millis().min(u128::from(u64::MAX)) as u64,
                    });
                }
                StabilityStep::TimedOut => {
                    return Err(ForgeError::new(
                        ErrorCode::UiAssertionFailed,
                        "UI element bounds did not remain stable before the timeout",
                    )
                    .with_context("selector", selector.describe())
                    .with_context(
                        "last_bounds",
                        serde_json::to_value(bounds).unwrap_or(Value::Null),
                    )
                    .with_context(
                        "stable_for_ms",
                        serde_json::json!(stable_for.as_millis().min(u128::from(u64::MAX)) as u64),
                    )
                    .with_context(
                        "timeout_ms",
                        serde_json::json!(timeout.as_millis().min(u128::from(u64::MAX)) as u64),
                    )
                    .with_context("attempts", serde_json::json!(tracker.attempts))
                    .with_suggestion("Increase the timeout or wait for animations to finish.")
                    .device(serial.to_string()));
                }
                StabilityStep::Continue => {}
            }
            tokio::time::sleep(self.poll_interval).await;
        }
    }

    pub async fn focused(&self, serial: &str) -> Result<Vec<UiMatch>> {
        let hierarchy = self.dump(serial).await?;
        Ok(hierarchy
            .focused()
            .into_iter()
            .enumerate()
            .map(|(index, node)| UiMatch::from_node(&hierarchy, index, node))
            .collect())
    }

    pub async fn scroll(
        &self,
        serial: &str,
        direction: &str,
        selector: Option<&Selector>,
    ) -> Result<ScrollResult> {
        let hierarchy = self.dump(serial).await?;
        let display = self.display_size(serial, hierarchy.rotation).await;
        let selected_scrollable = if let Some(selector) = selector {
            let selection = select(hierarchy.clone(), selector)?;
            let node = selection.selected_node();
            if node.scrollable && node.visible() {
                Some(node.clone())
            } else if let Some(ancestor) = hierarchy
                .scrollable_ancestor(node)
                .filter(|ancestor| ancestor.visible())
            {
                Some(ancestor.clone())
            } else {
                // Fail closed: guessing the largest scrollable can scroll the
                // underlying page and dismiss a modal sheet as a side effect.
                let candidates = scrollable_candidates(&hierarchy);
                let matches: Vec<UiMatch> = candidates
                    .iter()
                    .enumerate()
                    .map(|(index, candidate)| UiMatch::from_node(&hierarchy, index, candidate))
                    .collect();
                return Err(ForgeError::new(
                    ErrorCode::ElementNotActionable,
                    "the selected element is not scrollable and has no scrollable ancestor; refusing to guess another container",
                )
                .with_context(
                    "element",
                    serde_json::to_value(UiMatch::from_node(&hierarchy, 0, node))
                        .unwrap_or(Value::Null),
                )
                .with_context(
                    "scrollable_candidates",
                    serde_json::to_value(&matches).unwrap_or(Value::Null),
                )
                .with_suggestion(
                    "Pass --ref and --expect-token for the exact scroll container from ui observe, or --index N from the candidate list.",
                )
                .device(serial.to_string()));
            }
        } else {
            let candidates = scrollable_candidates(&hierarchy);
            match candidates.len() {
                0 => None,
                1 => candidates.into_iter().next(),
                _ => {
                    let focused: Vec<&UiNode> =
                        candidates.iter().filter(|node| node.focused).collect();
                    if focused.len() == 1 {
                        focused.first().map(|node| (*node).clone())
                    } else {
                        let (width, height) = display.unwrap_or((1080, 2400));
                        let centre = (width as i32 / 2, height as i32 / 2);
                        let mut containing: Vec<&UiNode> = candidates
                            .iter()
                            .filter(|node| node.bounds.contains(centre.0, centre.1))
                            .collect();
                        containing.sort_by_key(|node| node.bounds.area());
                        match containing.first() {
                            Some(node)
                                if containing.len() == 1
                                    || containing[0].bounds.area()
                                        != containing[1].bounds.area() =>
                            {
                                Some((*node).clone())
                            }
                            _ => {
                                let matches: Vec<UiMatch> = candidates
                                    .iter()
                                    .enumerate()
                                    .map(|(index, candidate)| {
                                        UiMatch::from_node(&hierarchy, index, candidate)
                                    })
                                    .collect();
                                let mut error = ForgeError::new(
                                    ErrorCode::SelectorAmbiguous,
                                    format!(
                                        "selector matched {} scrollable containers; refusing to choose one arbitrarily",
                                        candidates.len()
                                    ),
                                )
                                .with_context(
                                    "scrollable_candidates",
                                    serde_json::to_value(&matches).unwrap_or(Value::Null),
                                )
                                .with_suggestion(
                                    "Pass --ref and --expect-token for the exact container, or --index N from the candidate list.",
                                );
                                for item in &matches {
                                    error = error.with_suggestion(format!(
                                        "--index {}: ref={} bounds=[{},{}][{},{}] focused={}",
                                        item.index,
                                        item.reference.as_deref().unwrap_or("-"),
                                        item.bounds.left,
                                        item.bounds.top,
                                        item.bounds.right,
                                        item.bounds.bottom,
                                        item.focused
                                    ));
                                }
                                return Err(error.device(serial.to_string()));
                            }
                        }
                    }
                }
            }
        };
        self.scroll_in_bounds(
            serial,
            direction,
            &hierarchy,
            display,
            selected_scrollable,
            None,
        )
        .await
    }

    /// Scroll the largest visible scrollable container (the historical
    /// scroll-to fallback). Used only by scroll-to, where reaching the
    /// target matters more than modal-container precision.
    pub async fn scroll_largest(&self, serial: &str, direction: &str) -> Result<ScrollResult> {
        let hierarchy = self.dump(serial).await?;
        let display = self.display_size(serial, hierarchy.rotation).await;
        let selected = hierarchy
            .nodes
            .iter()
            .filter(|node| node.scrollable && node.visible())
            .max_by_key(|node| node.bounds.area())
            .cloned();
        self.scroll_in_bounds(serial, direction, &hierarchy, display, selected, None)
            .await
    }

    /// Scroll inside an explicit gesture rectangle (device pixels). This is
    /// a swipe area, unlike the ui --region node-selector filter.
    pub async fn scroll_in_region(
        &self,
        serial: &str,
        direction: &str,
        region: Rect,
    ) -> Result<ScrollResult> {
        let hierarchy = self.dump(serial).await?;
        let display = self.display_size(serial, hierarchy.rotation).await;
        self.scroll_in_bounds(serial, direction, &hierarchy, display, None, Some(region))
            .await
    }

    async fn scroll_in_bounds(
        &self,
        serial: &str,
        direction: &str,
        hierarchy: &UiHierarchy,
        display: Option<(u32, u32)>,
        selected_scrollable: Option<UiNode>,
        target_override: Option<Rect>,
    ) -> Result<ScrollResult> {
        let container_ref = selected_scrollable
            .as_ref()
            .map(crate::selector::observation_ref);
        let container_path = selected_scrollable.as_ref().map(|node| node.path.clone());
        let covering_pair = selected_scrollable.as_ref().and_then(|node| {
            hierarchy
                .covering_nodes(node)
                .into_iter()
                .next()
                .map(|covering| (node, covering))
        });
        if let Some((node, covering)) = covering_pair {
            return Err(ForgeError::new(ErrorCode::ElementObscured, "the scroll container centre is covered by a later element; refusing to scroll through the covering surface")
                .with_context("element", serde_json::to_value(UiMatch::from_node(hierarchy, 0, node)).unwrap_or(Value::Null))
                .with_context("covering", serde_json::to_value(UiMatch::from_node(hierarchy, 0, covering)).unwrap_or(Value::Null))
                .with_suggestion("Dismiss the covering surface first, or target the covering scroll container explicitly.")
                .device(serial.to_string()));
        }

        let (target, used_node) = if let Some(region) = target_override {
            (region, false)
        } else if let Some(node) = selected_scrollable {
            (node.bounds, true)
        } else {
            let (width, height) = display.unwrap_or((1080, 2400));
            (
                Rect {
                    left: 0,
                    top: 0,
                    right: width as i32,
                    bottom: height as i32,
                },
                false,
            )
        };
        let (x1, y1, x2, y2) = scroll_points(target, direction)?;
        if [x1, y1, x2, y2].iter().any(|value| *value < 0) {
            return Err(ForgeError::new(
                ErrorCode::InvalidArgument,
                "scroll bounds produced a negative coordinate",
            )
            .with_suggestion("Re-observe the screen; the node bounds are malformed.")
            .device(serial.to_string()));
        }
        self.adb
            .input_swipe(serial, x1 as u32, y1 as u32, x2 as u32, y2 as u32, 350)
            .await?;
        Ok(ScrollResult {
            direction: direction.to_string(),
            start_x: x1,
            start_y: y1,
            end_x: x2,
            end_y: y2,
            target_bounds: target,
            used_scrollable_node: used_node,
            container_ref,
            container_path,
        })
    }

    /// Scroll inside the node identified by a previous observation. Unlike the
    /// selector path, there is no fallback to an unrelated scrollable node: the
    /// referenced node itself must be scrollable.
    pub async fn scroll_expected(
        &self,
        serial: &str,
        direction: &str,
        expected: &crate::reference::NodeExpectation,
    ) -> Result<ScrollResult> {
        let hierarchy = self.dump(serial).await?;
        let node = expected
            .find(&hierarchy)
            .map_err(|error| Self::target_disappeared(error, expected))?;
        if !node.scrollable {
            return Err(ForgeError::new(
                ErrorCode::ElementNotActionable,
                "the referenced element is not scrollable",
            )
            .with_context_string("path", expected.path.clone())
            .with_suggestion("Choose a scrollable container ref from `ui observe --json`.")
            .device(serial.to_string()));
        }
        let target = node.bounds;
        let (x1, y1, x2, y2) = scroll_points(target, direction)?;
        if [x1, y1, x2, y2].iter().any(|value| *value < 0) {
            return Err(ForgeError::new(
                ErrorCode::InvalidArgument,
                "scroll bounds produced a negative coordinate",
            )
            .with_suggestion("Re-observe the screen; the node bounds are malformed.")
            .device(serial.to_string()));
        }
        self.adb
            .input_swipe(serial, x1 as u32, y1 as u32, x2 as u32, y2 as u32, 350)
            .await?;
        Ok(ScrollResult {
            container_ref: Some(crate::selector::observation_ref(node)),
            container_path: Some(node.path.clone()),
            direction: direction.to_string(),
            start_x: x1,
            start_y: y1,
            end_x: x2,
            end_y: y2,
            target_bounds: target,
            used_scrollable_node: true,
        })
    }
    pub async fn scroll_to(
        &self,
        serial: &str,
        selector: &Selector,
        direction: &str,
        max_swipes: u32,
        timeout: Duration,
    ) -> Result<ScrollToResult> {
        selector.validate()?;
        let started = Instant::now();
        let mut attempts = 0u32;
        let mut last_hierarchy = None;
        let mut notes = Vec::new();
        while attempts <= max_swipes && started.elapsed() < timeout {
            let hierarchy = self.dump(serial).await?;
            let matches = find(&hierarchy, selector)?;
            if let Some(first) = matches.first() {
                return Ok(ScrollToResult {
                    found: true,
                    swipes: attempts,
                    matched_element: Some(first.clone()),
                    notes,
                });
            }
            if attempts >= max_swipes {
                last_hierarchy = Some(hierarchy);
                break;
            }
            last_hierarchy = Some(hierarchy);
            let scroll = self.scroll_largest(serial, direction).await?;
            if !scroll.used_scrollable_node {
                notes.push("no scrollable container was found; used the display area".to_string());
            }
            attempts += 1;
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        let hierarchy = last_hierarchy.unwrap_or_else(|| UiHierarchy {
            xml: String::new(),
            rotation: None,
            nodes: Vec::new(),
            root: None,
            package_name: None,
        });
        let mut error = if hierarchy.nodes.is_empty() {
            ForgeError::new(
                ErrorCode::SelectorNotFound,
                "selector was not found before scrolling exhausted",
            )
            .with_suggestion("Run `androidforge ui dump` and inspect the current hierarchy.")
        } else {
            selector_not_found(&hierarchy, selector)
        };
        let timed_out = started.elapsed() >= timeout;
        error = error
            .with_context_string("scroll_direction", direction)
            .with_context_string("swipes", attempts.to_string())
            .with_context("requested_max_swipes", serde_json::json!(max_swipes))
            .with_context("effective_max_swipes", serde_json::json!(max_swipes))
            .with_context("swipes_performed", serde_json::json!(attempts))
            .with_context("timed_out", serde_json::json!(timed_out));
        error = if timed_out {
            error.with_suggestion(format!(
                "Only {attempts} of {max_swipes} requested swipes ran before the timeout. Raise --timeout or rerun ui scroll-to; the target may still be below the fold."
            ))
        } else {
            error.with_suggestion(format!(
                "Reached --max-swipes {max_swipes} ({attempts} performed) without finding the element. Increase --max-swipes, or use ui scroll and check the visible labels."
            ))
        };
        Err(error)
    }

    pub async fn back(&self, serial: &str, hide_keyboard: bool) -> Result<BackResult> {
        let foreground_before = self.adb.current_focus(serial).await;
        let keyboard_was_visible = self.adb.keyboard_shown(serial).await;
        let mut keyboard_hidden = false;
        if keyboard_was_visible == Some(true) {
            if !hide_keyboard {
                return Err(ForgeError::new(
                    ErrorCode::ImeVisible,
                    "the soft keyboard is visible; refusing to send Back because it would dismiss the keyboard instead of navigating",
                )
                .with_suggestion("Run `androidforge ui hide-keyboard` first.")
                .with_suggestion("Or pass --hide-keyboard to dismiss the IME and then press Back.")
                .device(serial.to_string()));
            }
            self.adb.hide_keyboard(serial).await?;
            if self.adb.keyboard_shown(serial).await == Some(true) {
                return Err(ForgeError::new(
                    ErrorCode::ImeVisible,
                    "the soft keyboard is still visible after attempting to hide it",
                )
                .with_suggestion("Dismiss the keyboard manually or retry.")
                .device(serial.to_string()));
            }
            keyboard_hidden = true;
        }
        self.adb.keyevent(serial, "KEYCODE_BACK", None).await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let foreground_after = self.adb.current_focus(serial).await;
        Ok(BackResult {
            keyboard_was_visible,
            keyboard_hidden,
            back_sent: true,
            foreground_package_before: foreground_before.map(|focus| focus.package),
            foreground_package_after: foreground_after.as_ref().map(|focus| focus.package.clone()),
            foreground_activity_after: foreground_after.and_then(|focus| focus.activity),
        })
    }

    pub async fn home(&self, serial: &str) -> Result<KeyResult> {
        self.adb.keyevent(serial, "KEYCODE_HOME", None).await?;
        Ok(KeyResult {
            keycode: "KEYCODE_HOME".to_string(),
        })
    }

    pub async fn keyevent(&self, serial: &str, keycode: &str) -> Result<KeyResult> {
        self.adb.keyevent(serial, keycode, None).await?;
        Ok(KeyResult {
            keycode: keycode.to_string(),
        })
    }

    pub async fn hide_keyboard(&self, serial: &str) -> Result<bool> {
        self.adb.hide_keyboard(serial).await
    }

    fn target_disappeared(
        error: ForgeError,
        expected: &crate::reference::NodeExpectation,
    ) -> ForgeError {
        if error.code() == ErrorCode::ElementRefStale {
            ForgeError::new(
                ErrorCode::TargetDisappeared,
                format!(
                    "element disappeared between observation and dispatch: path {}",
                    expected.path
                ),
            )
            .with_context_string("path", expected.path.clone())
            .with_context(
                "expected",
                serde_json::to_value(expected).unwrap_or(Value::Null),
            )
            .with_suggestion(
                "The screen changed since the observation. Run androidforge ui observe again and choose a fresh ref, or scroll the element into view first.",
            )
        } else {
            error
        }
    }

    /// Two-finger pinch-out/in gesture via the kernel input protocol
    /// (`sendevent`, protocol B multitouch), scaled from display pixels to
    /// device units using the touchscreen's reported ABS ranges.
    pub async fn pinch(
        &self,
        serial: &str,
        center_x: i32,
        center_y: i32,
        start_sep: i32,
        end_sep: i32,
        steps: usize,
    ) -> Result<()> {
        if start_sep <= 0 || end_sep <= 0 {
            return Err(ForgeError::invalid_argument(
                "pinch separations must be positive",
            ));
        }
        if center_x < 0 || center_y < 0 {
            return Err(ForgeError::invalid_argument(
                "pinch centre must be non-negative",
            ));
        }
        if steps == 0 || steps > 200 {
            return Err(ForgeError::invalid_argument(
                "pinch steps must be between 1 and 200",
            ));
        }
        let (device, max_x, max_y) = self.discover_touch(serial).await?;
        let (disp_w, disp_h) = match self.adb.display_size(serial).await {
            Some((w, h)) => (w as i32, h as i32),
            None => {
                return Err(ForgeError::new(
                    ErrorCode::UnsupportedOperation,
                    "pinch requires a readable display size",
                )
                .device(serial.to_string()));
            }
        };
        if center_x >= disp_w.max(1) || center_y >= disp_h.max(1) {
            return Err(ForgeError::invalid_argument(format!(
                "pinch centre ({center_x},{center_y}) is outside the display {disp_w}x{disp_h}"
            )));
        }
        let scale = |x: i32, max: i32, disp: i32| {
            if disp > 0 {
                (x as i64 * max as i64 / disp as i64) as i32
            } else {
                x
            }
        };
        let cx = scale(center_x, max_x, disp_w);
        let cy = scale(center_y, max_y, disp_h);
        let start = scale(start_sep, max_x, disp_w);
        let end = scale(end_sep, max_x, disp_w);
        if !(1..=max_x).contains(&start) || !(1..=max_x).contains(&end) {
            return Err(ForgeError::invalid_argument(
                "pinch separations exceed the touchscreen range",
            ));
        }
        let frames = pinch_frames(cx, cy, start, end, steps);
        let mut script = String::new();
        for (index, frame) in frames.iter().enumerate() {
            if index > 0 {
                script.push_str("sleep 0.05; ");
            }
            for (ty, code, value) in frame {
                script.push_str(&format!("sendevent {device} {ty} {code} {value}; "));
            }
        }
        self.adb
            .shell_args(
                serial,
                &["sh".to_string(), "-c".to_string(), script],
                Some(Duration::from_millis(steps as u64 * 50 + 30_000)),
                None,
            )
            .await?;
        Ok(())
    }

    async fn discover_touch(&self, serial: &str) -> Result<(String, i32, i32)> {
        let output = self
            .adb
            .shell_args(
                serial,
                &["getevent".to_string(), "-pl".to_string()],
                Some(Duration::from_secs(15)),
                Some(256 * 1024),
            )
            .await?;
        let text = output.stdout_text();
        let mut device = String::new();
        let mut max_x: Option<i32> = None;
        let mut max_y: Option<i32> = None;
        let parse_max = |line: &str| -> Option<i32> {
            line.split("max ")
                .nth(1)
                .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
                .and_then(|num| num.parse().ok())
        };
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("add device") {
                if !device.is_empty() && max_x.is_some() && max_y.is_some() {
                    break;
                }
                // getevent prints "add device 1: /dev/input/event6 ...":
                // the token after the first colon is the device path.
                device = rest
                    .split_once(':')
                    .map(|(_, path)| path.split_whitespace().next().unwrap_or("").to_string())
                    .unwrap_or_default();
                if !device.starts_with("/dev/input/event") {
                    device = String::new();
                }
                max_x = None;
                max_y = None;
            } else if trimmed.contains("ABS_MT_POSITION_X") {
                max_x = parse_max(trimmed);
            } else if trimmed.contains("ABS_MT_POSITION_Y") {
                max_y = parse_max(trimmed);
            }
        }
        match (device.is_empty(), max_x, max_y) {
            (false, Some(x), Some(y)) => Ok((device, x, y)),
            _ => Err(ForgeError::new(ErrorCode::UnsupportedOperation, "could not locate a multitouch touchscreen via getevent -pl").with_suggestion("Run `androidforge adb shell getevent -pl` and check the device exposes ABS_MT_POSITION_X/Y.")),
        }
    }

    async fn uptime_ns(&self, serial: &str) -> Option<u128> {
        let output = self
            .adb
            .shell_args(
                serial,
                &["cat".to_string(), "/proc/uptime".to_string()],
                Some(Duration::from_secs(5)),
                None,
            )
            .await
            .ok()?;
        output
            .stdout_text()
            .split_whitespace()
            .next()?
            .parse::<f64>()
            .ok()
            .map(|secs| (secs * 1_000_000_000.0) as u128)
    }

    async fn paint_latency_after(
        &self,
        serial: &str,
        package: &str,
        tap_uptime_ns: u128,
    ) -> Option<u64> {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(output) = self
                .adb
                .shell_args(
                    serial,
                    &[
                        "dumpsys".to_string(),
                        "gfxinfo".to_string(),
                        package.to_string(),
                        "framestats".to_string(),
                    ],
                    Some(Duration::from_secs(10)),
                    Some(4 * 1024 * 1024),
                )
                .await
            {
                let text = output.stdout_text();
                // Resolve columns from the CSV header (positions differ by
                // Android generation); fall back to dialect defaults by
                // row width. Header names: FrameCompleted, HandleInputStart.
                let mut completed_idx: Option<usize> = None;
                let mut handle_idx: Option<usize> = None;
                for line in text.lines() {
                    let cols: Vec<&str> = line.trim().split(',').collect();
                    if let Some(pos) = cols.iter().position(|n| n.trim() == "FrameCompleted") {
                        completed_idx = Some(pos);
                    }
                    if let Some(pos) = cols.iter().position(|n| n.trim() == "HandleInputStart") {
                        handle_idx = Some(pos);
                    }
                    if completed_idx.is_some() && handle_idx.is_some() {
                        break;
                    }
                }
                for line in text.lines() {
                    let cols: Vec<&str> = line.trim().split(',').collect();
                    let (completed_col, handle_col) = match (completed_idx, handle_idx) {
                        (Some(c), Some(h)) => (c, h),
                        _ if cols.len() >= 17 => (16, 5),
                        _ if cols.len() >= 14 => (13, 4),
                        _ => continue,
                    };
                    let Some(completed_raw) = cols.get(completed_col) else {
                        continue;
                    };
                    let Some(handle_raw) = cols.get(handle_col) else {
                        continue;
                    };
                    let completed = completed_raw.trim().parse::<u128>().ok();
                    let handle_input = handle_raw.trim().parse::<u128>().ok();
                    if let (Some(completed), Some(handle_input)) = (completed, handle_input)
                        && completed != 0
                        && completed != i64::MAX as u128
                        && handle_input != 0
                        && completed > tap_uptime_ns
                        && handle_input >= tap_uptime_ns
                    {
                        // First qualifying frame, device-side span: immune
                        // to host transit and clock-domain mismatch.
                        return Some(((completed - handle_input) / 1_000_000) as u64);
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        None
    }

    async fn tap_selection(&self, serial: &str, selection: Selection) -> Result<TapResult> {
        let hierarchy = &selection.hierarchy;
        let node = selection.selected_node();
        let (target, ancestor) = self.tap_target(hierarchy, node)?;
        let (x, y) = target.bounds.center();
        let display = self.display_size(serial, hierarchy.rotation).await;
        self.validate_point(serial, x, y, display)?;
        if !target.enabled {
            return Err(ForgeError::new(
                ErrorCode::ElementNotActionable,
                "the matched UI element is disabled",
            )
            .with_context(
                "element",
                serde_json::to_value(UiMatch::from_node(hierarchy, 0, target))
                    .unwrap_or(Value::Null),
            )
            .with_suggestion("Wait until the control is enabled or inspect the screen state.")
            .device(serial.to_string()));
        }
        let tap_uptime_ns = if self.measure_paint_latency {
            self.uptime_ns(serial).await
        } else {
            None
        };
        self.adb.input_tap(serial, x as u32, y as u32).await?;
        let paint_latency_ms = match tap_uptime_ns {
            Some(mark) => {
                let package = target
                    .package
                    .clone()
                    .or_else(|| hierarchy.package_name.clone());
                match package {
                    Some(pkg) => self.paint_latency_after(serial, &pkg, mark).await,
                    None => None,
                }
            }
            None => None,
        };
        Ok(TapResult {
            matched: UiMatch::from_node(hierarchy, 0, node),
            tap_x: x,
            tap_y: y,
            used_clickable_ancestor: ancestor.is_some(),
            ancestor: ancestor.map(|node| UiMatch::from_node(hierarchy, 0, node)),
            display_size: display,
            rotation: hierarchy.rotation,
            paint_latency_ms,
        })
    }

    /// Gesture kind for target resolution: tap requires clickable (or
    /// editable), long-press requires long-clickable. See resolve below.
    ///
    /// Resolve the node a tap (or long-press, which shares this path) will
    /// actually dispatch to, failing closed with E_ELEMENT_OBSCURED when a
    /// later, unrelated visible node covers that target centre.
    ///
    /// Occlusion is evaluated only for an otherwise dispatchable target:
    /// resolve_tap_target keeps its existing fail-closed errors (disabled
    /// clickable ancestor, non-clickable without opt-in) ahead of this
    /// check, and unobscured targets are returned unchanged. The
    /// allow_non_clickable opt-in deliberately does NOT bypass this check:
    /// it opts into raw taps on visible non-clickable nodes, it is not an
    /// obscuration override, and there is no allow-obscured flag. Callers
    /// who meant the covering surface should target it explicitly.
    fn tap_target<'a>(
        &self,
        hierarchy: &'a UiHierarchy,
        node: &'a UiNode,
    ) -> Result<(&'a UiNode, Option<&'a UiNode>)> {
        self.tap_target_for(hierarchy, node, GestureKind::Tap)
    }

    fn tap_target_for<'a>(
        &self,
        hierarchy: &'a UiHierarchy,
        node: &'a UiNode,
        kind: GestureKind,
    ) -> Result<(&'a UiNode, Option<&'a UiNode>)> {
        let (target, ancestor) = self.resolve_tap_target_for(hierarchy, node, kind)?;
        let covering = hierarchy.covering_nodes(target);
        if covering.is_empty() {
            return Ok((target, ancestor));
        }
        let (x, y) = target.bounds.center();
        let covering_matches: Vec<UiMatch> = covering
            .iter()
            .enumerate()
            .map(|(index, covering_node)| UiMatch::from_node(hierarchy, index, covering_node))
            .collect();
        let mut error = ForgeError::new(
            ErrorCode::ElementObscured,
            format!(
                "the matched element is obscured at its tap centre ({x}, {y}); a later element covers that point"
            ),
        )
        .with_context(
            "element",
            serde_json::to_value(UiMatch::from_node(hierarchy, 0, target)).unwrap_or(Value::Null),
        )
        .with_context(
            "covering",
            serde_json::to_value(&covering_matches).unwrap_or(Value::Null),
        )
        .with_context("tap_point", serde_json::json!({ "x": x, "y": y }))
        .with_context("tap_x", x)
        .with_context("tap_y", y)
        .with_suggestion(
            "Dismiss the covering sheet, dialog or overlay first (for example press Back or tap outside it), then retry.",
        )
        .with_suggestion(
            "Scroll the target into view or scroll the covering surface away, then retry.",
        )
        .with_suggestion(
            "Target the covering element explicitly (see the covering matches and covering_ref) if that surface is what you meant to interact with.",
        );
        if let Some(covering_ref) = covering_matches
            .first()
            .and_then(|covering| covering.reference.clone())
        {
            error = error.with_context("covering_ref", covering_ref);
        }
        if node.id != target.id {
            error = error
                .with_context(
                    "matched_element",
                    serde_json::to_value(UiMatch::from_node(hierarchy, 0, node))
                        .unwrap_or(Value::Null),
                )
                .with_context(
                    "ancestor",
                    serde_json::to_value(UiMatch::from_node(hierarchy, 0, target))
                        .unwrap_or(Value::Null),
                );
        }
        Err(error)
    }

    fn resolve_tap_target_for<'a>(
        &self,
        hierarchy: &'a UiHierarchy,
        node: &'a UiNode,
        kind: GestureKind,
    ) -> Result<(&'a UiNode, Option<&'a UiNode>)> {
        let kind_ok = |candidate: &UiNode| match kind {
            GestureKind::Tap => candidate.clickable,
            GestureKind::LongPress => candidate.long_clickable,
        };
        if node.visible() && (node.clickable || node.long_clickable) {
            let editable_tap = matches!(kind, GestureKind::Tap) && node.editable_like();
            if kind_ok(node) || editable_tap || self.allow_non_clickable {
                if hierarchy.has_disabled_ancestor(node) {
                    return Err(ForgeError::new(
                        ErrorCode::ElementNotActionable,
                        "the matched element is inside a disabled ancestor; the touch would be dropped",
                    )
                    .with_context(
                        "element",
                        serde_json::to_value(UiMatch::from_node(hierarchy, 0, node))
                            .unwrap_or(Value::Null),
                    )
                    .with_suggestion("Target an element outside the disabled subtree, or wait until it is enabled."));
                }
                return Ok((node, None));
            }
            let (message, suggestion) = match kind {
                GestureKind::Tap => (
                    "the matched element is long-clickable only; a tap would be a silent no-op",
                    "Use a long-press for this element, or pass --allow-non-clickable to dispatch a raw coordinate tap anyway.",
                ),
                GestureKind::LongPress => (
                    "the matched element is clickable only; a long-press swipe would fire a click instead",
                    "Use a tap for this element, or pass --allow-non-clickable to dispatch the raw gesture anyway.",
                ),
            };
            return Err(ForgeError::new(ErrorCode::ElementNotActionable, message)
                .with_context(
                    "element",
                    serde_json::to_value(UiMatch::from_node(hierarchy, 0, node))
                        .unwrap_or(Value::Null),
                )
                .with_suggestion(suggestion));
        }
        // Editable fields are actionable by definition for tap/text: test
        // them BEFORE the clickable-ancestor branch so an EditText inside a
        // clickable card is tapped at its own centre, not the card centre.
        if matches!(kind, GestureKind::Tap)
            && node.visible()
            && node.enabled
            && node.editable_like()
            && !hierarchy.has_disabled_ancestor(node)
        {
            return Ok((node, None));
        }
        if self.tap_clickable_ancestor
            && let Some(ancestor) = hierarchy.actionable_ancestor(node)
            && ancestor.visible()
            && kind_ok(ancestor)
        {
            if ancestor.enabled {
                return Ok((ancestor, Some(ancestor)));
            }
            let enabled_actions: Vec<UiMatch> = hierarchy
                .nodes
                .iter()
                .filter(|candidate| {
                    candidate.path.starts_with(&ancestor.path)
                        && candidate.clickable
                        && candidate.enabled
                        && candidate.visible()
                })
                .take(4)
                .map(|candidate| UiMatch::from_node(hierarchy, 0, candidate))
                .collect();
            return Err(ForgeError::new(
                ErrorCode::ElementNotActionable,
                "the clickable ancestor of the matched element is disabled",
            )
            .with_context(
                "element",
                serde_json::to_value(UiMatch::from_node(hierarchy, 0, node))
                    .unwrap_or(Value::Null),
            )
            .with_context(
                "ancestor",
                serde_json::to_value(UiMatch::from_node(hierarchy, 0, ancestor))
                    .unwrap_or(Value::Null),
            )
            .with_context(
                "enabled_actions",
                serde_json::to_value(&enabled_actions).unwrap_or(Value::Null),
            )
            .with_suggestion(
                "Target an enabled action directly, or wait until the ancestor is enabled. AndroidForge will not tap a disabled ancestor.",
            ));
        }
        if node.visible() && self.allow_non_clickable {
            return Ok((node, None));
        }
        if node.visible() {
            return Err(ForgeError::new(
                ErrorCode::ElementNotActionable,
                "the matched element is not clickable and has no clickable ancestor; refusing a silent no-op tap",
            )
            .with_context(
                "element",
                serde_json::to_value(UiMatch::from_node(hierarchy, 0, node))
                    .unwrap_or(Value::Null),
            )
            .with_suggestion(
                "Target the clickable ancestor or control (for example --clickable), or pass --allow-non-clickable to dispatch a raw coordinate tap on the label anyway.",
            ));
        }
        Err(ForgeError::new(
            ErrorCode::SelectorNotFound,
            "the matched element has no tappable bounds",
        )
        .with_context(
            "element",
            serde_json::to_value(UiMatch::from_node(hierarchy, 0, node)).unwrap_or(Value::Null),
        )
        .with_suggestion("Use `androidforge ui dump` to inspect the current bounds.")
        .with_suggestion("Use a clickable ancestor selector or --x/--y as a fallback."))
    }

    async fn display_size(&self, serial: &str, rotation: Option<i32>) -> Option<(u32, u32)> {
        let size = self.adb.display_size(serial).await?;
        if matches!(rotation, Some(1) | Some(3)) {
            Some((size.1, size.0))
        } else {
            Some(size)
        }
    }

    fn validate_point(
        &self,
        serial: &str,
        x: i32,
        y: i32,
        display: Option<(u32, u32)>,
    ) -> Result<()> {
        if let Some((width, height)) = display
            && (x < 0 || y < 0 || x >= width as i32 || y >= height as i32)
        {
            return Err(ForgeError::new(
                    ErrorCode::InvalidArgument,
                    format!(
                        "coordinate ({x}, {y}) is outside the current display {width}x{height}"
                    ),
                )
                .with_suggestion(
                    "Coordinates are real device pixels in the current display orientation. Never scale from an unrelated screenshot.",
                )
                .device(serial.to_string()));
        }
        Ok(())
    }

    async fn wait_for_focused_field(
        &self,
        serial: &str,
        targeted: bool,
    ) -> Result<(UiHierarchy, usize, Option<bool>)> {
        let started = Instant::now();
        let timeout = Duration::from_secs(5);
        let mut last_focused = Vec::new();
        while started.elapsed() <= timeout {
            let hierarchy = self.dump(serial).await?;
            let keyboard = self.adb.keyboard_shown(serial).await;
            let focused_ids = hierarchy
                .nodes
                .iter()
                .filter(|node| node.focused)
                .map(|node| node.id)
                .collect::<Vec<_>>();
            if focused_ids.is_empty() {
                last_focused = Vec::new();
            } else {
                last_focused = focused_ids
                    .iter()
                    .map(|id| UiMatch::from_node(&hierarchy, 0, &hierarchy.nodes[*id]))
                    .collect();
                let editable = focused_ids
                    .iter()
                    .copied()
                    .find(|id| hierarchy.nodes[*id].editable_like());
                let chosen = editable.or_else(|| {
                    if focused_ids.len() == 1
                        && (keyboard == Some(true)
                            || (targeted && hierarchy.nodes[focused_ids[0]].clickable))
                    {
                        Some(focused_ids[0])
                    } else {
                        None
                    }
                });
                if let Some(id) = chosen {
                    return Ok((hierarchy, id, keyboard));
                }
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        let mut error = ForgeError::new(
            ErrorCode::TextVerificationFailed,
            "no editable field appears to be focused; refusing to send text to an unknown target",
        )
        .with_context(
            "focused_nodes",
            serde_json::to_value(last_focused).unwrap_or(Value::Null),
        )
        .with_suggestion("Tap the field first (androidforge ui tap --role edit_text), pass a selector to ui text, or retry with --focus-first and a selector such as --role edit_text.")
        .with_suggestion("Run `androidforge ui dump` and inspect the focused node.")
        .with_suggestion(
            "The soft keyboard may be hidden or the field may use nonstandard semantics.",
        )
        .device(serial.to_string());
        if !targeted {
            error = error.with_suggestion("Use `androidforge ui text <text> --selector ...`.");
        }
        Err(error)
    }

    async fn clear_focused_field(
        &self,
        serial: &str,
        node: &UiNode,
        notes: &mut Vec<String>,
    ) -> Result<(bool, bool)> {
        let current = node.text.clone().unwrap_or_default();
        // Password fields often report empty/masked text; never treat that
        // as "already clear" (the old secret would silently prefix the new
        // one). Always run the over-delete below for password fields.
        if !node.password && current.is_empty() {
            return Ok((false, false));
        }
        if !node.password && node.text_is_hint() {
            notes.push(
                "the field only contains its hint/placeholder; no deletion was necessary"
                    .to_string(),
            );
            return Ok((false, true));
        }
        self.adb.keyevent(serial, "KEYCODE_MOVE_END", None).await?;
        let delete_count = if node.password {
            let reported = current.chars().count();
            if reported == 0 {
                64
            } else {
                reported.clamp(64, 300)
            }
        } else {
            current.chars().count().min(300)
        };
        let mut remaining = delete_count;
        while remaining > 0 {
            let batch = remaining.min(80);
            let mut args = vec!["input".to_string(), "keyevent".to_string()];
            for _ in 0..batch {
                args.push("KEYCODE_DEL".to_string());
            }
            self.adb
                .shell_args(serial, &args, Some(Duration::from_secs(20)), None)
                .await?;
            remaining -= batch;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        let after = self.dump(serial).await?;
        let focused_after = after.nodes.iter().find(|candidate| candidate.focused);
        if node.password {
            notes.push(
                "password field cannot be read back after clearing; cleared is reported unverified"
                    .to_string(),
            );
            return Ok((false, false));
        }
        if let Some(after_node) = focused_after {
            if after_node.path != node.path
                || after_node.class != node.class
                || after_node.resource_id != node.resource_id
            {
                return Err(ForgeError::new(
                    ErrorCode::TextVerificationFailed,
                    "the focused field changed during clear; refusing to report success for the wrong field",
                )
                .with_suggestion("Tap the intended field again and retry.")
                .device(serial.to_string()));
            }
            if after_node.text_is_placeholder_after_clear() {
                if !after_node.text.as_deref().unwrap_or("").is_empty() {
                    notes.push(
                        "the field exposes its hint/placeholder as text after clearing; treating it as empty"
                            .to_string(),
                    );
                }
                return Ok((true, true));
            }
            // Some apps expose a placeholder only as `text` and ignore the
            // delete keys. If the text is byte-identical after clearing, treat
            // it as a placeholder; the subsequent input verification still
            // fails if the field was really holding user text.
            if after_node.text.as_deref().unwrap_or("").is_empty() {
                return Ok((true, true));
            }
            self.adb.keyevent(serial, "KEYCODE_MOVE_END", None).await?;
            self.adb.keyevent(serial, "KEYCODE_DEL", None).await?;
            tokio::time::sleep(Duration::from_millis(200)).await;
            let probe = self.dump(serial).await?;
            let probe_node = probe.nodes.iter().find(|candidate| candidate.focused);
            let Some(probe_node) = probe_node else {
                return Err(ForgeError::new(
                    ErrorCode::TextVerificationFailed,
                    "focus was lost during the clear probe",
                )
                .with_suggestion("Tap the field again and retry.")
                .device(serial.to_string()));
            };
            if probe_node.path != node.path
                || probe_node.class != node.class
                || probe_node.resource_id != node.resource_id
            {
                return Err(ForgeError::new(
                    ErrorCode::TextVerificationFailed,
                    "the focused field changed during the clear probe",
                )
                .with_suggestion("Tap the intended field again and retry.")
                .device(serial.to_string()));
            }
            let probe_text = probe_node.text.clone();
            if probe_text == after_node.text {
                return Err(ForgeError::new(ErrorCode::TextVerificationFailed, "a probe delete did not change the remaining text; the field was not cleared")
                    .with_context("element", serde_json::to_value(UiMatch::from_node(&probe, 0, probe_node)).unwrap_or(Value::Null))
                    .with_suggestion("The deletes may be intercepted by the IME or a custom editor; retry after tapping the field.")
                    .device(serial.to_string()));
            }
            if probe_text.as_deref().unwrap_or("").is_empty() {
                notes.push("a probe delete cleared the remaining text".to_string());
                return Ok((true, true));
            }
            return Err(ForgeError::new(
                ErrorCode::TextVerificationFailed,
                "the field still contains text after the clear operation",
            )
            .with_context(
                "element",
                serde_json::to_value(UiMatch::from_node(&after, 0, after_node)).unwrap_or(Value::Null),
            )
            .with_suggestion("The field may have a custom editor or the deletes were intercepted by the IME.")
            .with_suggestion("Re-run the operation after tapping the field; use --no-verify only when necessary.")
            .device(serial.to_string()));
        }
        Err(ForgeError::new(
            ErrorCode::TextVerificationFailed,
            "focus was lost while clearing the field",
        )
        .with_suggestion("Tap the field again and retry.")
        .device(serial.to_string()))
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
}

/// Resolve a selector against an already captured hierarchy in one step.
///
/// Delegates to [`select`] so ambiguity, `index` and not-found handling stay
/// identical to every other UI surface; only the selected node's `Rect` is
/// converted into the shared [`Bounds`] shape.
fn bounds_from_hierarchy(hierarchy: &UiHierarchy, selector: &Selector) -> Result<Bounds> {
    let selection = select(hierarchy.clone(), selector)?;
    Ok(Bounds::from(selection.selected_node().bounds))
}

/// Compare `bottom_y` to `expected` with an absolute tolerance.
pub fn compare_bottom_y(actual: i32, expected: i32, tolerance: i32) -> BoundsComparison {
    let tolerance = tolerance.max(0);
    let delta = (i64::from(actual) - i64::from(expected)).abs();
    BoundsComparison {
        relation: BoundsRelation::Equal,
        expected,
        actual,
        tolerance,
        passed: delta <= i64::from(tolerance),
    }
}

/// Compare `bottom_y > expected + tolerance` (strictly beyond the dead band).
pub fn compare_bottom_y_gt(actual: i32, expected: i32, tolerance: i32) -> BoundsComparison {
    let tolerance = tolerance.max(0);
    BoundsComparison {
        relation: BoundsRelation::GreaterThan,
        expected,
        actual,
        tolerance,
        passed: i64::from(actual) > i64::from(expected) + i64::from(tolerance),
    }
}

/// Compare `bottom_y < expected - tolerance` (strictly beyond the dead band).
pub fn compare_bottom_y_lt(actual: i32, expected: i32, tolerance: i32) -> BoundsComparison {
    let tolerance = tolerance.max(0);
    BoundsComparison {
        relation: BoundsRelation::LessThan,
        expected,
        actual,
        tolerance,
        passed: i64::from(actual) < i64::from(expected) - i64::from(tolerance),
    }
}

/// Tracks whether one bounds value has been observed continuously.
#[derive(Debug, Clone)]
struct BoundsStabilityTracker {
    bounds: Option<Bounds>,
    stable_since: Option<Instant>,
    attempts: u32,
}

impl BoundsStabilityTracker {
    fn new() -> Self {
        Self {
            bounds: None,
            stable_since: None,
            attempts: 0,
        }
    }

    /// Record one observation. Returns true only when the bounds have stayed
    /// identical for at least `stable_for` as of `now`.
    fn observe(&mut self, bounds: Bounds, now: Instant, stable_for: Duration) -> bool {
        self.attempts += 1;
        if self.bounds != Some(bounds) {
            self.bounds = Some(bounds);
            self.stable_since = Some(now);
            return false;
        }
        self.stable_since
            .is_some_and(|since| now.duration_since(since) >= stable_for)
    }
}

/// Outcome of one poll of the bounds-stability loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StabilityStep {
    Stable,
    Continue,
    TimedOut,
}

/// Pure policy for one bounds-stability poll, kept separate from ADB polling
/// so success and timeout behaviour can be tested without a device.
fn bounds_stability_step(
    tracker: &mut BoundsStabilityTracker,
    bounds: Bounds,
    now: Instant,
    started: Instant,
    stable_for: Duration,
    timeout: Duration,
) -> StabilityStep {
    if tracker.observe(bounds, now, stable_for) {
        return StabilityStep::Stable;
    }
    if now.duration_since(started) >= timeout {
        return StabilityStep::TimedOut;
    }
    StabilityStep::Continue
}

/// Protocol-B multitouch frames for a pinch: slot down/move/up events.
/// Event tuples are (type, code, value): EV_ABS=3, EV_KEY=1, EV_SYN=0.
fn pinch_frames(
    cx: i32,
    cy: i32,
    start_sep: i32,
    end_sep: i32,
    steps: usize,
) -> Vec<Vec<(i32, i32, i32)>> {
    const BTN_TOUCH: i32 = 330;
    const SLOT: i32 = 47;
    const TRACKING: i32 = 57;
    const POS_X: i32 = 53;
    const POS_Y: i32 = 54;
    let mut frames = Vec::new();
    let down = |slot: i32, x: i32, tid: i32| {
        vec![
            (3, SLOT, slot),
            (3, TRACKING, tid),
            (3, POS_X, x),
            (3, POS_Y, cy),
            (1, BTN_TOUCH, 1),
            (0, 0, 0),
        ]
    };
    let clamp_pos = |value: i64| value.clamp(0, i32::MAX as i64) as i32;
    frames.push({
        let mut first = down(0, clamp_pos(cx as i64 - start_sep as i64 / 2), 100);
        first.extend(down(1, clamp_pos(cx as i64 + start_sep as i64 / 2), 101));
        first
    });
    for step in 1..=steps {
        let sep = start_sep as i64
            + (end_sep as i64 - start_sep as i64) * step as i64 / steps.max(1) as i64;
        frames.push(vec![
            (3, SLOT, 0),
            (3, POS_X, clamp_pos(cx as i64 - sep / 2)),
            (3, POS_Y, cy),
            (0, 0, 0),
            (3, SLOT, 1),
            (3, POS_X, clamp_pos(cx as i64 + sep / 2)),
            (3, POS_Y, cy),
            (0, 0, 0),
        ]);
    }
    frames.push(vec![
        (3, SLOT, 0),
        (3, TRACKING, -1),
        (0, 0, 0),
        (3, SLOT, 1),
        (3, TRACKING, -1),
        (1, BTN_TOUCH, 0),
        (0, 0, 0),
    ]);
    frames
}

fn keycode_for_char(ch: char) -> Option<&'static str> {
    Some(match ch {
        'a' => "KEYCODE_A",
        'b' => "KEYCODE_B",
        'c' => "KEYCODE_C",
        'd' => "KEYCODE_D",
        'e' => "KEYCODE_E",
        'f' => "KEYCODE_F",
        'g' => "KEYCODE_G",
        'h' => "KEYCODE_H",
        'i' => "KEYCODE_I",
        'j' => "KEYCODE_J",
        'k' => "KEYCODE_K",
        'l' => "KEYCODE_L",
        'm' => "KEYCODE_M",
        'n' => "KEYCODE_N",
        'o' => "KEYCODE_O",
        'p' => "KEYCODE_P",
        'q' => "KEYCODE_Q",
        'r' => "KEYCODE_R",
        's' => "KEYCODE_S",
        't' => "KEYCODE_T",
        'u' => "KEYCODE_U",
        'v' => "KEYCODE_V",
        'w' => "KEYCODE_W",
        'x' => "KEYCODE_X",
        'y' => "KEYCODE_Y",
        'z' => "KEYCODE_Z",
        '0' => "KEYCODE_0",
        '1' => "KEYCODE_1",
        '2' => "KEYCODE_2",
        '3' => "KEYCODE_3",
        '4' => "KEYCODE_4",
        '5' => "KEYCODE_5",
        '6' => "KEYCODE_6",
        '7' => "KEYCODE_7",
        '8' => "KEYCODE_8",
        '9' => "KEYCODE_9",
        ' ' => "KEYCODE_SPACE",
        '.' => "KEYCODE_PERIOD",
        ',' => "KEYCODE_COMMA",
        '-' => "KEYCODE_MINUS",
        '=' => "KEYCODE_EQUALS",
        '\n' => "KEYCODE_ENTER",
        _ => return None,
    })
}

fn text_verification_matches(actual: &str, requested: &str, expected: &str) -> bool {
    actual == expected || (!requested.is_empty() && actual == requested)
}

/// Find visible nodes whose text or content description contains one of the
/// requested strings.
fn texts_visible_in(hierarchy: &UiHierarchy, texts: &[String]) -> Vec<UiMatch> {
    let mut matches = Vec::new();
    for node in hierarchy.nodes.iter().filter(|node| node.visible()) {
        let text = node.text.as_deref().unwrap_or_default();
        let desc = node.content_desc.as_deref().unwrap_or_default();
        let hit = texts.iter().any(|wanted| {
            !wanted.is_empty() && (text.contains(wanted.as_str()) || desc.contains(wanted.as_str()))
        });
        if hit {
            matches.push(UiMatch::from_node(hierarchy, matches.len(), node));
        }
    }
    matches
}

fn touch_sequence_script(
    from: (i32, i32),
    to: (i32, i32),
    duration_ms: u64,
    hold_before_ms: u64,
    hold_after_ms: u64,
    steps: u64,
) -> String {
    fn sleep_line(ms: u64) -> String {
        format!("sleep {}.{:03}", ms / 1000, ms % 1000)
    }
    let steps = steps.max(1);
    let per_step_ms = (duration_ms / steps).max(1);
    let mut lines = vec![format!("input motionevent DOWN {} {}", from.0, from.1)];
    if hold_before_ms > 0 {
        lines.push(sleep_line(hold_before_ms));
    }
    for step in 1..=steps {
        let x = from.0 as i64 + (to.0 as i64 - from.0 as i64) * step as i64 / steps as i64;
        let y = from.1 as i64 + (to.1 as i64 - from.1 as i64) * step as i64 / steps as i64;
        lines.push(format!("input motionevent MOVE {x} {y}"));
        if step < steps {
            lines.push(sleep_line(per_step_ms));
        }
    }
    if hold_after_ms > 0 {
        lines.push(sleep_line(hold_after_ms));
    }
    lines.push(format!("input motionevent UP {} {}", to.0, to.1));
    lines.join(
        "
",
    )
}

fn scrollable_candidates(hierarchy: &UiHierarchy) -> Vec<UiNode> {
    hierarchy
        .nodes
        .iter()
        .filter(|node| node.scrollable && node.visible())
        .cloned()
        .collect()
}

fn scroll_points(bounds: Rect, direction: &str) -> Result<(i32, i32, i32, i32)> {
    let width = bounds.width();
    let height = bounds.height();
    if width < 20 || height < 20 {
        return Err(ForgeError::new(
            ErrorCode::UiAssertionFailed,
            "scroll target has no usable bounds",
        ));
    }
    let cx = bounds.left + width / 2;
    let cy = bounds.top + height / 2;
    let inset_x = (width as f64 * 0.18) as i32;
    let inset_y = (height as f64 * 0.18) as i32;
    Ok(match direction {
        "down" => (cx, bounds.bottom - inset_y, cx, bounds.top + inset_y),
        "up" => (cx, bounds.top + inset_y, cx, bounds.bottom - inset_y),
        "right" => (bounds.left + inset_x, cy, bounds.right - inset_x, cy),
        "left" => (bounds.right - inset_x, cy, bounds.left + inset_x, cy),
        _ => {
            return Err(ForgeError::invalid_argument(format!(
                "unsupported scroll direction '{direction}'; expected up, down, left or right"
            )));
        }
    })
}

fn is_transient_uiautomator_failure(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    if lower.contains("not found") || lower.contains("no such file") {
        return false;
    }
    lower.contains("exit code 137")
        || lower.contains("could not get idle state")
        || lower.contains("null root node")
        || lower.contains("empty or partial xml")
        || lower.contains("empty hierarchy")
        || (lower.contains("uiautomator")
            && (lower.contains("killed")
                || lower.contains("timeout")
                || lower.contains("timed out")
                || lower.contains("not responding")))
}

async fn recover_uiautomator(adb: &AdbClient, serial: &str, remote_path: &str) {
    // Best effort, narrowly targeted: kill only the wedged dump invocation
    // this call started (its remote XML path is unique per dump), never every
    // uiautomator process on the device - a blanket pkill would kill other
    // sessions' in-flight dumps without any consent gate.
    let pattern = format!("uiautomator dump {remote_path}");
    let _ = adb
        .shell_args(
            serial,
            &[
                "pkill".to_string(),
                "-9".to_string(),
                "-f".to_string(),
                pattern,
            ],
            Some(Duration::from_secs(5)),
            None,
        )
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_uiautomator_failures_are_recognized() {
        assert!(is_transient_uiautomator_failure(
            "ADB command failed with exit code 137"
        ));
        assert!(is_transient_uiautomator_failure(
            "ERROR: could not get idle state"
        ));
        assert!(is_transient_uiautomator_failure("ERROR: null root node"));
        assert!(is_transient_uiautomator_failure(
            "uiautomator produced empty or partial XML"
        ));
        assert!(is_transient_uiautomator_failure(
            "uiautomator returned an empty hierarchy"
        ));
        assert!(!is_transient_uiautomator_failure(
            "uiautomator: executable not found"
        ));
    }

    #[test]
    fn touch_sequence_holds_before_moving_in_one_stream() {
        let script = touch_sequence_script((100, 200), (300, 400), 800, 400, 100, 4);
        let lines: Vec<&str> = script.lines().collect();
        assert_eq!(lines[0], "input motionevent DOWN 100 200");
        assert_eq!(lines[1], "sleep 0.400");
        assert_eq!(lines.last().unwrap(), &"input motionevent UP 300 400");
        let down = script.find("DOWN").unwrap();
        let hold = script.find("sleep 0.400").unwrap();
        let first_move = script.find("MOVE").unwrap();
        assert!(down < hold && hold < first_move, "{script}");
        assert!(script.contains("sleep 0.100"), "{script}");
    }

    #[test]
    fn pinch_frames_encode_down_move_up() {
        let frames = pinch_frames(500, 500, 100, 300, 2);
        assert_eq!(frames.len(), 4);
        assert_eq!(frames[0].iter().filter(|e| **e == (1, 330, 1)).count(), 2);
        assert!(frames[3].contains(&(3, 57, -1)));
        assert!(frames[3].contains(&(1, 330, 0)));
        assert!(frames[1].contains(&(3, 53, 400))); // step 1/2: sep=200, x=500-100
    }

    #[test]
    fn scroll_points_respect_direction() {
        let bounds = Rect {
            left: 0,
            top: 0,
            right: 1000,
            bottom: 2000,
        };
        let (_, y1, _, y2) = scroll_points(bounds, "down").unwrap();
        assert!(y1 > y2);
        let (_, y1, _, y2) = scroll_points(bounds, "up").unwrap();
        assert!(y1 < y2);
    }

    #[test]
    fn text_verification_accepts_replaced_placeholder() {
        assert!(text_verification_matches("query", "query", "Searchquery"));
        assert!(text_verification_matches(
            "Searchquery",
            "query",
            "Searchquery"
        ));
        assert!(!text_verification_matches("other", "query", "Searchquery"));
        assert!(!text_verification_matches("", "", "Search"));
    }

    const BOUNDS_XML: &str = r#"<hierarchy rotation="0">
   <node index="0" text="Save" resource-id="com.example:id/save" class="android.widget.Button" package="com.example" content-desc="Save changes" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,200][300,300]" />
   <node index="1" text="Save" resource-id="com.example:id/save2" class="android.widget.Button" package="com.example" content-desc="Save draft" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,400][300,500]" />
 </hierarchy>"#;

    #[test]
    fn bounds_snapshot_derives_edges_size_and_center() {
        let bounds = Bounds::from(Rect {
            left: 100,
            top: 200,
            right: 300,
            bottom: 340,
        });
        assert_eq!(bounds.left, 100);
        assert_eq!(bounds.top, 200);
        assert_eq!(bounds.right, 300);
        assert_eq!(bounds.bottom, 340);
        assert_eq!(bounds.width, 200);
        assert_eq!(bounds.height, 140);
        assert_eq!(bounds.center_x, 200);
        assert_eq!(bounds.center_y, 270);
        assert_eq!(bounds.bottom_y(), 340);
    }

    #[test]
    fn bounds_resolution_reuses_selectors_and_fails_closed_on_ambiguity() {
        let hierarchy = UiHierarchy::parse(BOUNDS_XML).unwrap();
        let ambiguous = Selector {
            text: Some("Save".to_string()),
            ..Selector::default()
        };
        let error = bounds_from_hierarchy(&hierarchy, &ambiguous).unwrap_err();
        assert_eq!(error.code(), ErrorCode::SelectorAmbiguous);

        let missing = Selector {
            text: Some("Nope".to_string()),
            ..Selector::default()
        };
        let error = bounds_from_hierarchy(&hierarchy, &missing).unwrap_err();
        assert_eq!(error.code(), ErrorCode::SelectorNotFound);

        let exact = Selector {
            resource_id: Some("com.example:id/save".to_string()),
            ..Selector::default()
        };
        let bounds = bounds_from_hierarchy(&hierarchy, &exact).unwrap();
        assert_eq!(bounds.bottom_y(), 300);
        assert_eq!(bounds.center_y, 250);
    }

    #[test]
    fn bottom_y_comparison_covers_exact_tolerance_gt_and_lt() {
        let exact = compare_bottom_y(300, 300, 0);
        assert_eq!(exact.relation, BoundsRelation::Equal);
        assert_eq!(exact.expected, 300);
        assert_eq!(exact.actual, 300);
        assert_eq!(exact.tolerance, 0);
        assert!(exact.passed);
        assert!(!compare_bottom_y(301, 300, 0).passed);
        assert!(compare_bottom_y(304, 300, 5).passed);
        assert!(!compare_bottom_y(306, 300, 5).passed);
        // Negative tolerances are clamped, never inverted.
        assert!(!compare_bottom_y(301, 300, -5).passed);

        let gt = compare_bottom_y_gt(306, 300, 5);
        assert_eq!(gt.relation, BoundsRelation::GreaterThan);
        assert!(gt.passed);
        assert!(!compare_bottom_y_gt(305, 300, 5).passed);
        assert!(!compare_bottom_y_gt(300, 300, 5).passed);

        let lt = compare_bottom_y_lt(294, 300, 5);
        assert_eq!(lt.relation, BoundsRelation::LessThan);
        assert!(lt.passed);
        assert!(!compare_bottom_y_lt(295, 300, 5).passed);
        assert!(!compare_bottom_y_lt(306, 300, 5).passed);
    }

    #[test]
    fn failed_bottom_y_comparison_uses_ui_assertion_failed_with_context() {
        let error = compare_bottom_y(320, 300, 2).require_passed().unwrap_err();
        assert_eq!(error.code(), ErrorCode::UiAssertionFailed);
        assert_eq!(error.body().context["expected"], serde_json::json!(300));
        assert_eq!(error.body().context["actual"], serde_json::json!(320));
        assert_eq!(error.body().context["tolerance"], serde_json::json!(2));
        assert_eq!(error.body().context["passed"], serde_json::json!(false));
        assert_eq!(
            error.body().context["comparison"]["relation"],
            serde_json::json!("eq")
        );
        assert!(compare_bottom_y(301, 300, 2).require_passed().is_ok());
    }

    fn stability_bounds(bottom: i32) -> Bounds {
        Bounds::from(Rect {
            left: 0,
            top: 0,
            right: 100,
            bottom,
        })
    }

    #[test]
    fn bounds_stability_succeeds_only_after_holding_the_same_bounds() {
        let base = Instant::now();
        let mut tracker = BoundsStabilityTracker::new();
        let stable_for = Duration::from_millis(1000);
        let timeout = Duration::from_secs(5);
        let first = stability_bounds(200);
        let moved = stability_bounds(240);

        assert_eq!(
            bounds_stability_step(&mut tracker, first, base, base, stable_for, timeout),
            StabilityStep::Continue
        );
        assert_eq!(
            bounds_stability_step(
                &mut tracker,
                moved,
                base + Duration::from_millis(200),
                base,
                stable_for,
                timeout
            ),
            StabilityStep::Continue
        );
        assert_eq!(
            bounds_stability_step(
                &mut tracker,
                moved,
                base + Duration::from_millis(900),
                base,
                stable_for,
                timeout
            ),
            StabilityStep::Continue
        );
        assert_eq!(
            bounds_stability_step(
                &mut tracker,
                moved,
                base + Duration::from_millis(1300),
                base,
                stable_for,
                timeout
            ),
            StabilityStep::Stable
        );
        assert_eq!(tracker.attempts, 4);
    }

    #[test]
    fn bounds_stability_times_out_while_bounds_keep_changing() {
        let base = Instant::now();
        let mut tracker = BoundsStabilityTracker::new();
        let stable_for = Duration::from_millis(1000);
        let timeout = Duration::from_millis(700);

        assert_eq!(
            bounds_stability_step(
                &mut tracker,
                stability_bounds(200),
                base,
                base,
                stable_for,
                timeout
            ),
            StabilityStep::Continue
        );
        assert_eq!(
            bounds_stability_step(
                &mut tracker,
                stability_bounds(240),
                base + Duration::from_millis(250),
                base,
                stable_for,
                timeout
            ),
            StabilityStep::Continue
        );
        assert_eq!(
            bounds_stability_step(
                &mut tracker,
                stability_bounds(200),
                base + Duration::from_millis(500),
                base,
                stable_for,
                timeout
            ),
            StabilityStep::Continue
        );
        assert_eq!(
            bounds_stability_step(
                &mut tracker,
                stability_bounds(240),
                base + Duration::from_millis(750),
                base,
                stable_for,
                timeout
            ),
            StabilityStep::TimedOut
        );
    }

    fn occlusion_test_manager(allow_non_clickable: bool) -> UiManager {
        UiManager::new(
            AdbClient::new(
                std::path::PathBuf::from("adb"),
                false,
                Duration::from_secs(5),
            ),
            Duration::from_secs(5),
            Duration::from_millis(100),
            Duration::from_millis(100),
            true,
            false,
        )
        .with_allow_non_clickable(allow_non_clickable)
    }

    fn node_by_resource_id<'a>(hierarchy: &'a UiHierarchy, resource_id: &str) -> &'a UiNode {
        hierarchy
            .nodes
            .iter()
            .find(|node| node.resource_id.as_deref() == Some(resource_id))
            .unwrap()
    }

    const OCCLUDED_XML: &str = r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="Save" resource-id="com.example:id/save" class="android.widget.Button" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]" />
    <node index="1" text="" resource-id="com.example:id/overlay" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,0][500,500]" />
  </node>
</hierarchy>"#;

    const PARTIALLY_COVERED_XML: &str = r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="Save" resource-id="com.example:id/save" class="android.widget.Button" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]" />
    <node index="1" text="" resource-id="com.example:id/overlay" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,0][150,300]" />
  </node>
</hierarchy>"#;

    #[test]
    fn tap_target_rejects_centre_covered_by_later_sibling() {
        let hierarchy = UiHierarchy::parse(OCCLUDED_XML).unwrap();
        let manager = occlusion_test_manager(false);
        let node = node_by_resource_id(&hierarchy, "com.example:id/save");
        let error = manager.tap_target(&hierarchy, node).unwrap_err();
        assert_eq!(error.code(), ErrorCode::ElementObscured);
        let body = error.body();
        assert_eq!(
            body.context["element"]["resource_id"],
            "com.example:id/save"
        );
        assert_eq!(body.context["element"]["obscured"], true);
        let covering = body.context["covering"].as_array().unwrap();
        assert_eq!(covering.len(), 1);
        assert_eq!(covering[0]["resource_id"], "com.example:id/overlay");
        assert_eq!(body.context["covering_ref"], covering[0]["ref"]);
        assert_eq!(body.context["tap_point"]["x"], 200);
        assert_eq!(body.context["tap_point"]["y"], 200);
        assert_eq!(body.context["tap_x"], 200);
        assert_eq!(body.context["tap_y"], 200);
        assert!(
            body.suggestions
                .iter()
                .any(|text| text.contains("Dismiss the covering"))
        );
        assert!(
            body.suggestions
                .iter()
                .any(|text| text.contains("Scroll the target into view"))
        );
        assert!(
            body.suggestions
                .iter()
                .any(|text| text.contains("covering element explicitly"))
        );
    }

    #[test]
    fn tap_target_allows_unobscured_and_centre_free_targets() {
        let hierarchy = UiHierarchy::parse(PARTIALLY_COVERED_XML).unwrap();
        let manager = occlusion_test_manager(false);
        let node = node_by_resource_id(&hierarchy, "com.example:id/save");
        let (target, ancestor) = manager.tap_target(&hierarchy, node).unwrap();
        assert_eq!(target.id, node.id);
        assert!(ancestor.is_none());

        // The covering overlay itself remains tappable in the obscured tree.
        let hierarchy = UiHierarchy::parse(OCCLUDED_XML).unwrap();
        let overlay = node_by_resource_id(&hierarchy, "com.example:id/overlay");
        let (target, _) = manager.tap_target(&hierarchy, overlay).unwrap();
        assert_eq!(target.id, overlay.id);
    }

    #[test]
    fn tap_target_checks_occlusion_of_the_resolved_clickable_ancestor() {
        let unobscured = UiHierarchy::parse(
            r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="" resource-id="com.example:id/row" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,100][400,400]">
      <node index="0" text="Save" resource-id="com.example:id/label" class="android.widget.TextView" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[100,100][400,400]" />
    </node>
  </node>
</hierarchy>"#,
        )
        .unwrap();
        let manager = occlusion_test_manager(false);
        let label = node_by_resource_id(&unobscured, "com.example:id/label");
        // The label descendant covers the row centre, but descendants are
        // legitimately inside the row, so the ancestor tap proceeds.
        let (target, ancestor) = manager.tap_target(&unobscured, label).unwrap();
        assert_eq!(target.resource_id.as_deref(), Some("com.example:id/row"));
        assert!(ancestor.is_some());

        let obscured = UiHierarchy::parse(
            r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="" resource-id="com.example:id/row" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,100][400,400]">
      <node index="0" text="Save" resource-id="com.example:id/label" class="android.widget.TextView" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[100,100][400,400]" />
    </node>
    <node index="1" text="" resource-id="com.example:id/overlay" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,0][500,500]" />
  </node>
</hierarchy>"#,
        )
        .unwrap();
        let label = node_by_resource_id(&obscured, "com.example:id/label");
        let error = manager.tap_target(&obscured, label).unwrap_err();
        assert_eq!(error.code(), ErrorCode::ElementObscured);
        let body = error.body();
        assert_eq!(body.context["element"]["resource_id"], "com.example:id/row");
        assert_eq!(
            body.context["matched_element"]["resource_id"],
            "com.example:id/label"
        );
        assert_eq!(
            body.context["ancestor"]["resource_id"],
            "com.example:id/row"
        );
        assert_eq!(body.context["tap_x"], 250);
        assert_eq!(body.context["tap_y"], 250);
    }

    #[test]
    fn allow_non_clickable_still_honours_obscuration() {
        let covered = UiHierarchy::parse(
            r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="Save" resource-id="com.example:id/label" class="android.widget.TextView" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]" />
    <node index="1" text="" resource-id="com.example:id/overlay" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,0][500,500]" />
  </node>
</hierarchy>"#,
        )
        .unwrap();
        let raw = occlusion_test_manager(true);
        let label = node_by_resource_id(&covered, "com.example:id/label");
        // --allow-non-clickable opts into this raw tap, but it is not an
        // obscuration override: the covered centre still fails closed.
        let error = raw.tap_target(&covered, label).unwrap_err();
        assert_eq!(error.code(), ErrorCode::ElementObscured);

        let uncovered = UiHierarchy::parse(
            r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="Save" resource-id="com.example:id/label" class="android.widget.TextView" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]" />
  </node>
</hierarchy>"#,
        )
        .unwrap();
        let label = node_by_resource_id(&uncovered, "com.example:id/label");
        let (target, _) = raw.tap_target(&uncovered, label).unwrap();
        assert_eq!(target.id, label.id);

        // Without the opt-in the pre-existing not-actionable error is kept.
        let strict = occlusion_test_manager(false);
        let error = strict.tap_target(&uncovered, label).unwrap_err();
        assert_eq!(error.code(), ErrorCode::ElementNotActionable);
    }
}
