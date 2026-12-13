use androidforge_core::error::{ErrorCode, ForgeError, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        if !value.starts_with('[') {
            return None;
        }
        let mut numbers = Vec::new();
        let mut current = String::new();
        for ch in value.chars() {
            if ch.is_ascii_digit() || ch == '-' {
                current.push(ch);
            } else if !current.is_empty() {
                numbers.push(current.parse::<i32>().ok()?);
                current.clear();
            }
        }
        if !current.is_empty() {
            numbers.push(current.parse::<i32>().ok()?);
        }
        if numbers.len() != 4 {
            return None;
        }
        Some(Self {
            left: numbers[0],
            top: numbers[1],
            right: numbers[2],
            bottom: numbers[3],
        })
    }

    pub fn width(&self) -> i32 {
        (i64::from(self.right) - i64::from(self.left)).clamp(0, i64::from(i32::MAX)) as i32
    }

    pub fn height(&self) -> i32 {
        (i64::from(self.bottom) - i64::from(self.top)).clamp(0, i64::from(i32::MAX)) as i32
    }

    pub fn area(&self) -> i64 {
        i64::from(self.width()) * i64::from(self.height())
    }

    pub fn center(&self) -> (i32, i32) {
        (
            self.left.saturating_add(self.width() / 2),
            self.top.saturating_add(self.height() / 2),
        )
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }

    /// Whether every point of other lies inside this rect. Inclusive on
    /// all edges (like contains), so a rect contains an equal rect.
    pub fn contains_rect(&self, other: &Rect) -> bool {
        other.left >= self.left
            && other.top >= self.top
            && other.right <= self.right
            && other.bottom <= self.bottom
    }

    /// Whether this rect contains the centre point of other. This is the
    /// geometric half of the covering_nodes tap-centre test; it is purely
    /// geometric (no visibility, ordering or relatedness conditions).
    pub fn contains_center_of(&self, other: &Rect) -> bool {
        let (center_x, center_y) = other.center();
        self.contains(center_x, center_y)
    }

    /// The positive-area intersection with other, or None when the rects
    /// are disjoint or merely touch at an edge or corner.
    pub fn intersection(&self, other: &Rect) -> Option<Rect> {
        let left = self.left.max(other.left);
        let top = self.top.max(other.top);
        let right = self.right.min(other.right);
        let bottom = self.bottom.min(other.bottom);
        (right > left && bottom > top).then_some(Rect {
            left,
            top,
            right,
            bottom,
        })
    }

    /// Whether the two rects share a positive-area region. Edge or corner
    /// contact alone does not count as overlapping.
    pub fn overlaps(&self, other: &Rect) -> bool {
        self.intersection(other).is_some()
    }

    /// Area shared with other; zero when the rects do not positively overlap.
    pub fn intersection_area(&self, other: &Rect) -> i64 {
        self.intersection(other).map_or(0, |rect| rect.area())
    }

    /// Fraction of other covered by this rect, in 0.0..=1.0. Zero when
    /// other has no area.
    pub fn covered_fraction_of(&self, other: &Rect) -> f64 {
        let total = other.area();
        if total <= 0 {
            0.0
        } else {
            self.intersection_area(other) as f64 / total as f64
        }
    }

    pub fn intersects(&self, width: u32, height: u32) -> bool {
        self.right > 0
            && self.bottom > 0
            && self.left < width as i32
            && self.top < height as i32
            && self.area() > 0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiNode {
    pub id: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<usize>,
    pub depth: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_desc: Option<String>,
    /// Some UIAutomator builds expose an EditText hint/placeholder. When they
    /// do, it is separate from real user text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    pub bounds: Rect,
    pub bounds_raw: String,
    pub clickable: bool,
    pub long_clickable: bool,
    pub enabled: bool,
    pub focused: bool,
    pub selected: bool,
    pub scrollable: bool,
    pub checked: bool,
    pub password: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub displayed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_attr: Option<String>,
    pub path: String,
}

impl UiNode {
    pub fn visible(&self) -> bool {
        self.displayed != Some(false) && self.bounds.area() > 0
    }

    /// Whether this node's bounds contain the target centre point. Purely
    /// geometric; see UiHierarchy::is_covering_at_center for the full
    /// occlusion predicate (visibility, traversal order, relatedness).
    pub fn covers_center_of(&self, target: &UiNode) -> bool {
        self.bounds.contains_center_of(&target.bounds)
    }

    /// Whether this node's bounds share a positive-area region with the
    /// other node's bounds.
    pub fn overlaps_node(&self, other: &UiNode) -> bool {
        self.bounds.overlaps(&other.bounds)
    }

    pub fn editable_like(&self) -> bool {
        let class = self.class.as_deref().unwrap_or("").to_ascii_lowercase();
        class.contains("edittext")
            || class.contains("textfield")
            || class.contains("autocompletetextview")
            || class.contains("searchview")
    }

    /// Stable semantic role used by selector v2, observations and MCP tools.
    pub fn semantic_role(&self) -> &'static str {
        let class = self.class.as_deref().unwrap_or("").to_ascii_lowercase();
        if self.editable_like() {
            "edit_text"
        } else if class.contains("button") {
            "button"
        } else if class.contains("checkbox") || class.contains("switch") {
            "toggle"
        } else if class.contains("tab") {
            "tab"
        } else if self.scrollable {
            "scrollable"
        } else if self.clickable || self.long_clickable {
            "actionable"
        } else if class.contains("image") {
            "image"
        } else if class.contains("textview") || class.contains("text") {
            "text"
        } else {
            "other"
        }
    }

    /// Text is empty, or exactly matches an explicit hint/placeholder.
    /// Safe to use before typing: a real value that happens to equal a
    /// content description is not treated as empty.
    pub fn text_is_hint(&self) -> bool {
        let Some(text) = self.text.as_deref() else {
            return true;
        };
        text.is_empty() || self.hint.as_deref().is_some_and(|hint| hint == text)
    }

    /// Text should be treated as empty after a clear attempt. Android Settings
    /// and some OEM fields expose their hint as `text` after the real contents
    /// are gone; a few expose the field label as text instead. Only editable
    /// fields can use the content-description fallback.
    pub fn text_is_placeholder_after_clear(&self) -> bool {
        if self.text_is_hint() {
            return true;
        }
        let Some(text) = self.text.as_deref() else {
            return true;
        };
        self.editable_like()
            && self
                .content_desc
                .as_deref()
                .is_some_and(|description| description == text)
    }

    pub fn short_label(&self) -> String {
        let mut parts = Vec::new();
        if let Some(text) = &self.text {
            if self.password {
                parts.push("text=\"[password]\"".to_string());
            } else {
                parts.push(format!("text={text:?}"));
            }
        }
        if let Some(desc) = &self.content_desc {
            parts.push(format!("desc={desc:?}"));
        }
        if let Some(id) = &self.resource_id {
            parts.push(format!("id={id:?}"));
        }
        if let Some(class) = &self.class {
            parts.push(format!("class={class:?}"));
        }
        parts.push(format!(
            "bounds=[{},{}][{},{}]",
            self.bounds.left, self.bounds.top, self.bounds.right, self.bounds.bottom
        ));
        if self.clickable {
            parts.push("clickable=true".to_string());
        }
        if self.focused {
            parts.push("focused=true".to_string());
        }
        if self.password {
            parts.push("password=true".to_string());
        }
        parts.join(" ")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiHierarchy {
    pub xml: String,
    pub rotation: Option<i32>,
    pub nodes: Vec<UiNode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<usize>,
    pub package_name: Option<String>,
}

impl UiHierarchy {
    pub fn parse(xml: &str) -> Result<Self> {
        let document = roxmltree::Document::parse(xml).map_err(|error| {
            ForgeError::new(
                ErrorCode::UiHierarchyInvalid,
                format!("UI hierarchy XML is invalid: {error}"),
            )
            .with_suggestion(
                "Retry the UI dump. UIAutomator occasionally writes a partial hierarchy while the screen is changing.",
            )
        })?;
        let root_element = document.root_element();
        let rotation = root_element
            .attribute("rotation")
            .and_then(|value| value.parse::<i32>().ok());
        let mut nodes = Vec::new();
        let mut synthetic_root = None;
        let mut package_name = None;
        let mut password_secrets: Vec<String> = Vec::new();
        for child in root_element.children().filter(|child| child.is_element()) {
            if child.tag_name().name() == "node" {
                let id = add_node(child, None, 0, &mut nodes, &mut password_secrets);
                if synthetic_root.is_none() {
                    synthetic_root = Some(id);
                }
            }
        }
        if let Some(id) = synthetic_root {
            package_name = nodes[id].package.clone();
        }
        // If the document root itself is a node (unusual but valid), include it.
        if nodes.is_empty() && root_element.tag_name().name() == "node" {
            let id = add_node(root_element, None, 0, &mut nodes, &mut password_secrets);
            synthetic_root = Some(id);
            package_name = nodes[id].package.clone();
        }
        if nodes.is_empty() {
            return Err(ForgeError::new(
                ErrorCode::UiHierarchyInvalid,
                "UI hierarchy XML contained no <node> elements",
            )
            .with_suggestion("Retry the dump or inspect the current screen."));
        }
        // Scrub password values from the retained raw XML as well: masking
        // node text alone would still leak the secret via serialization.
        let mut scrubbed_xml = xml.to_string();
        for secret in &password_secrets {
            if !secret.is_empty() {
                scrubbed_xml = scrubbed_xml
                    .replace(&format!("\"{secret}\""), "\"[password]\"")
                    .replace(&format!("'{secret}'"), "'[password]'");
            }
        }
        Ok(Self {
            xml: scrubbed_xml,
            rotation,
            nodes,
            root: synthetic_root,
            package_name,
        })
    }

    pub fn focused(&self) -> Vec<&UiNode> {
        self.nodes.iter().filter(|node| node.focused).collect()
    }

    pub fn node(&self, id: usize) -> Option<&UiNode> {
        self.nodes.get(id)
    }

    pub fn clickable_ancestor(&self, node: &UiNode) -> Option<&UiNode> {
        let mut current = node.parent;
        for _ in 0..self.nodes.len() {
            let id = current?;
            let candidate = self.nodes.get(id)?;
            if candidate.clickable && candidate.bounds.area() > 0 {
                return Some(candidate);
            }
            current = candidate.parent;
        }
        None
    }

    /// Nearest strict ancestor that is scrollable (bounded walk).
    pub fn scrollable_ancestor(&self, node: &UiNode) -> Option<&UiNode> {
        let mut current = node.parent;
        for _ in 0..self.nodes.len() {
            let id = current?;
            let candidate = self.nodes.get(id)?;
            if candidate.scrollable && candidate.bounds.area() > 0 {
                return Some(candidate);
            }
            current = candidate.parent;
        }
        None
    }

    /// Nearest strict ancestor that is clickable or long-clickable (bounded).
    pub fn actionable_ancestor(&self, node: &UiNode) -> Option<&UiNode> {
        let mut current = node.parent;
        for _ in 0..self.nodes.len() {
            let id = current?;
            let candidate = self.nodes.get(id)?;
            if (candidate.clickable || candidate.long_clickable) && candidate.bounds.area() > 0 {
                return Some(candidate);
            }
            current = candidate.parent;
        }
        None
    }

    /// Whether any strict ancestor is disabled (bounded walk).
    pub fn has_disabled_ancestor(&self, node: &UiNode) -> bool {
        let mut current = node.parent;
        for _ in 0..self.nodes.len() {
            let Some(id) = current else { return false };
            let Some(candidate) = self.nodes.get(id) else {
                return false;
            };
            if !candidate.enabled {
                return true;
            }
            current = candidate.parent;
        }
        false
    }

    /// Whether this node or any ancestor consumes touch (clickable,
    /// long-clickable or scrollable). A purely visual leaf inside a
    /// clickable sheet branch still belongs to a touch-consuming surface;
    /// a standalone decorative overlay does not block taps.
    /// Touch-consumer walk bounded at the lowest common ancestor of the
    /// candidate and the target (exclusive): shared ancestors legitimately
    /// contain both branches and are never the occluder, a consumer must be
    /// enabled, displayed, and contain the target centre, and a hidden leg
    /// of the exclusive path cannot receive touch at all.
    fn branch_consumes_touch_above(&self, candidate: &UiNode, target: &UiNode) -> bool {
        let centre = target.bounds.center();
        let mut target_ancestors: Vec<usize> = Vec::new();
        let mut current = Some(target.id);
        for _ in 0..=self.nodes.len() {
            let Some(id) = current else { break };
            target_ancestors.push(id);
            current = self.node(id).and_then(|node| node.parent);
        }
        let mut found = false;
        let mut current = Some(candidate);
        for _ in 0..=self.nodes.len() {
            let Some(node) = current else { break };
            if target_ancestors.contains(&node.id) {
                break;
            }
            if node.displayed == Some(false) {
                return false;
            }
            if node.enabled
                && (node.clickable || node.long_clickable || node.scrollable)
                && node.bounds.contains(centre.0, centre.1)
            {
                found = true;
            }
            current = node.parent.and_then(|id| self.nodes.get(id));
        }
        found
    }

    /// Whether ancestor_id is a strict ancestor of node_id in this
    /// hierarchy. Returns false when either id is unknown, when the ids are
    /// equal, or when a (synthetic) parent cycle is detected.
    pub fn is_ancestor_of(&self, ancestor_id: usize, node_id: usize) -> bool {
        let mut current = self.node(node_id).and_then(|node| node.parent);
        // Bound the walk by the node count so a corrupt parent cycle in a
        // hand-built hierarchy cannot spin forever.
        for _ in 0..self.nodes.len() {
            let Some(id) = current else {
                return false;
            };
            if id == ancestor_id {
                return true;
            }
            current = self.node(id).and_then(|node| node.parent);
        }
        false
    }

    /// Position of a node in preorder traversal order (the order nodes are
    /// stored in, which is the order UIAutomator emits and Android paints
    /// and hit-tests siblings in). None when the id is unknown. A later
    /// position paints above an earlier one.
    pub fn preorder_index(&self, node_id: usize) -> Option<usize> {
        self.nodes.iter().position(|node| node.id == node_id)
    }

    /// Whether ancestor_id is node_id itself or a strict ancestor of it.
    /// False when node_id is unknown, or a parent cycle is detected.
    pub fn is_ancestor_or_self_of(&self, ancestor_id: usize, node_id: usize) -> bool {
        if self.node(node_id).is_none() {
            return false;
        }
        let mut current = Some(node_id);
        for _ in 0..=self.nodes.len() {
            let Some(id) = current else {
                break;
            };
            if id == ancestor_id {
                return true;
            }
            current = self.node(id).and_then(|node| node.parent);
        }
        false
    }

    /// Whether two nodes are on the same branch: equal, or one is an
    /// ancestor of the other. Siblings and unrelated branches are not
    /// related; unknown ids are related to nothing, not even themselves.
    pub fn is_related_to(&self, left_id: usize, right_id: usize) -> bool {
        self.is_ancestor_or_self_of(left_id, right_id)
            || self.is_ancestor_or_self_of(right_id, left_id)
    }

    /// The per-node occlusion predicate behind covering_nodes, without the
    /// leaf-dedup and result cap: candidate is visible, later in preorder
    /// than target, unrelated to target, and its bounds contain the target
    /// centre. False for zero-area or unknown targets.
    pub fn is_covering_at_center(&self, candidate: &UiNode, target: &UiNode) -> bool {
        if target.bounds.area() == 0 || !candidate.visible() {
            return false;
        }
        let (Some(candidate_position), Some(target_position)) = (
            self.preorder_index(candidate.id),
            self.preorder_index(target.id),
        ) else {
            return false;
        };
        candidate_position > target_position
            && candidate.covers_center_of(target)
            && !self.is_ancestor_or_self_of(candidate.id, target.id)
            && self.branch_consumes_touch_above(candidate, target)
    }

    /// Visible nodes that cover the target tap centre, topmost first.
    ///
    /// Occlusion is deliberately conservative and purely structural (no
    /// device calls): a candidate counts only when it is later than the
    /// target in preorder traversal order (the order UIAutomator emits and
    /// Android paints/hit-tests siblings in), it is visible, its bounds
    /// contain the target centre point, and it is unrelated to the target
    /// (neither an ancestor, which legitimately contains its descendants,
    /// nor a descendant, which legitimately sits inside the target). A
    /// candidate is not required to differ in package: bottom sheets,
    /// dialogs and bottom-navigation surfaces usually share the app package
    /// and appear in the same dump, while a later different-package surface
    /// (for example a system overlay in the same dump) counts on the same
    /// terms. Boundaries are inclusive, matching Rect::contains.
    ///
    /// Only the tap centre is tested, so a node that is merely overlapped
    /// away from its centre is not flagged. Qualifying ancestors of another
    /// qualifying node are dropped, keeping one leaf (topmost hit-test)
    /// representative per covering branch, and the result is capped at
    /// MAX_COVERING_NODES.
    pub fn covering_nodes(&self, target: &UiNode) -> Vec<&UiNode> {
        if target.bounds.area() == 0 {
            return Vec::new();
        }
        let Some(target_position) = self.nodes.iter().position(|node| node.id == target.id) else {
            return Vec::new();
        };
        let candidates: Vec<(usize, &UiNode)> = self
            .nodes
            .iter()
            .enumerate()
            .skip(target_position + 1)
            .filter(|(_, node)| {
                node.visible()
                    && node.covers_center_of(target)
                    && !self.is_ancestor_or_self_of(node.id, target.id)
                    && self.branch_consumes_touch_above(node, target)
            })
            .collect();
        let mut covering: Vec<(usize, &UiNode)> = candidates
            .iter()
            .copied()
            .filter(|(_, candidate)| {
                !candidates.iter().any(|(_, other)| {
                    other.id != candidate.id && self.is_ancestor_of(candidate.id, other.id)
                })
            })
            .collect();
        // Topmost first: later in traversal order paints/hit-tests above
        // earlier siblings; depth breaks any remaining ordering doubt.
        covering.sort_by(|left, right| {
            right
                .0
                .cmp(&left.0)
                .then_with(|| right.1.depth.cmp(&left.1.depth))
        });
        covering.truncate(Self::MAX_COVERING_NODES);
        covering.into_iter().map(|(_, node)| node).collect()
    }

    /// Whether covering_nodes found any node obscuring the target tap centre.
    pub fn is_obscured(&self, target: &UiNode) -> bool {
        !self.covering_nodes(target).is_empty()
    }

    /// Inferred screen extent: the root node bounds when it has positive
    /// area. UIAutomator dumps have no explicit display size, and the root
    /// frame is the full-screen surface in practice. None when there is no
    /// usable root (for example a hand-built hierarchy).
    pub fn screen_bounds(&self) -> Option<Rect> {
        let root = self.root.and_then(|id| self.node(id))?;
        (root.bounds.area() > 0).then_some(root.bounds)
    }

    /// Whether node is visible and exactly fills the inferred screen
    /// bounds. The root itself qualifies; so does a later full-screen
    /// sibling surface, but not a partial sheet or dialog card.
    pub fn is_full_screen_node(&self, node: &UiNode) -> bool {
        node.visible()
            && self
                .screen_bounds()
                .is_some_and(|screen| screen == node.bounds)
    }

    /// Surface kind of whatever covers target, for diagnostics: one of
    /// Self::COVER_KIND_NONE, Self::COVER_KIND_FULL_SCREEN_MODAL or
    /// Self::COVER_KIND_PARTIAL_OVERLAY. The kind is taken from the topmost
    /// covering node (covering_nodes first entry): walks that node's branch
    /// up to, but not including, the first ancestor it shares with target,
    /// and reports a full-screen modal when any node on that branch exactly
    /// fills the screen (for example a full-screen scrim holding a dialog
    /// button). The shared root is excluded for the same reason; a bottom
    /// sheet branch therefore stays a partial overlay. Purely structural
    /// and geometric: no class or package guessing. This classification is
    /// diagnostic only and never makes an obscured target tappable.
    pub fn covering_surface_kind(&self, target: &UiNode) -> &'static str {
        let Some(topmost) = self.covering_nodes(target).into_iter().next() else {
            return Self::COVER_KIND_NONE;
        };
        if self.covering_branch_is_full_screen(topmost, target) {
            Self::COVER_KIND_FULL_SCREEN_MODAL
        } else {
            Self::COVER_KIND_PARTIAL_OVERLAY
        }
    }

    /// Whether the topmost node covering target belongs to a branch that
    /// fills the whole screen (see covering_surface_kind).
    pub fn is_full_screen_modal_covering(&self, target: &UiNode) -> bool {
        self.covering_surface_kind(target) == Self::COVER_KIND_FULL_SCREEN_MODAL
    }

    fn covering_branch_is_full_screen(&self, covering: &UiNode, target: &UiNode) -> bool {
        let mut current = Some(covering);
        for _ in 0..=self.nodes.len() {
            let Some(node) = current else {
                break;
            };
            if node.id == target.id || self.is_ancestor_of(node.id, target.id) {
                break;
            }
            if self.is_full_screen_node(node) {
                return true;
            }
            current = node.parent.and_then(|id| self.node(id));
        }
        false
    }

    /// covering_surface_kind value when nothing covers the target centre.
    pub const COVER_KIND_NONE: &'static str = "none";
    /// covering_surface_kind value when the covering branch fills the screen.
    pub const COVER_KIND_FULL_SCREEN_MODAL: &'static str = "full_screen_modal";
    /// covering_surface_kind value when the covering branch is partial.
    pub const COVER_KIND_PARTIAL_OVERLAY: &'static str = "partial_overlay";

    /// Maximum number of covering nodes reported by covering_nodes.
    pub const MAX_COVERING_NODES: usize = 4;
}

fn add_node(
    xml_node: roxmltree::Node<'_, '_>,
    parent: Option<usize>,
    depth: usize,
    nodes: &mut Vec<UiNode>,
    password_secrets: &mut Vec<String>,
) -> usize {
    let id = nodes.len();
    let path = match parent {
        Some(parent) => format!("{}.{id}", nodes[parent].path),
        None => id.to_string(),
    };
    let bounds_raw = xml_node.attribute("bounds").unwrap_or("").to_string();
    let is_password = bool_attr(xml_node.attribute("password"));
    let raw_text = non_empty(xml_node.attribute("text"));
    if is_password && let Some(secret) = &raw_text {
        password_secrets.push(secret.clone());
    }
    let node = UiNode {
        id,
        parent,
        children: Vec::new(),
        depth,
        text: if is_password {
            raw_text.as_ref().map(|_| "[password]".to_string())
        } else {
            raw_text
        },
        content_desc: non_empty(xml_node.attribute("content-desc")),
        hint: non_empty(
            xml_node
                .attribute("hint")
                .or_else(|| xml_node.attribute("hint-text")),
        ),
        resource_id: non_empty(xml_node.attribute("resource-id")),
        class: non_empty(xml_node.attribute("class")),
        package: non_empty(xml_node.attribute("package")),
        bounds: Rect::parse(&bounds_raw).unwrap_or_default(),
        bounds_raw,
        clickable: bool_attr(xml_node.attribute("clickable")),
        long_clickable: bool_attr(xml_node.attribute("long-clickable")),
        enabled: bool_attr_default(xml_node.attribute("enabled"), true),
        focused: bool_attr(xml_node.attribute("focused")),
        selected: bool_attr(xml_node.attribute("selected")),
        scrollable: bool_attr(xml_node.attribute("scrollable")),
        checked: bool_attr(xml_node.attribute("checked")),
        password: is_password,
        displayed: xml_node
            .attribute("displayed")
            .and_then(|value| value.parse::<bool>().ok()),
        index_attr: xml_node.attribute("index").map(str::to_string),
        path,
    };
    nodes.push(node);
    for child in xml_node.children().filter(|child| child.is_element()) {
        if child.tag_name().name() == "node" {
            let child_id = add_node(child, Some(id), depth + 1, nodes, password_secrets);
            nodes[id].children.push(child_id);
        }
    }
    id
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn bool_attr(value: Option<&str>) -> bool {
    value
        .map(|value| value.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn bool_attr_default(value: Option<&str>, default: bool) -> bool {
    value
        .map(|value| value.eq_ignore_ascii_case("true"))
        .unwrap_or(default)
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version='1.0' encoding='UTF-8' standalone='yes' ?>
<hierarchy rotation="0">
  <node index="0" text="" resource-id="" class="android.widget.FrameLayout" package="com.example" content-desc="" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1080,2400]">
    <node index="0" text="Save" resource-id="com.example:id/save" class="android.widget.Button" package="com.example" content-desc="Save changes" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,200][300,300]" />
    <node index="1" text="" resource-id="com.example:id/name" class="android.widget.EditText" package="com.example" content-desc="Name" clickable="true" enabled="true" focused="true" scrollable="false" password="false" bounds="[100,400][900,500]" />
  </node>
</hierarchy>"#;

    #[test]
    fn parses_hierarchy_and_ancestors() {
        let hierarchy = UiHierarchy::parse(XML).unwrap();
        assert_eq!(hierarchy.nodes.len(), 3);
        assert_eq!(hierarchy.package_name.as_deref(), Some("com.example"));
        let save = &hierarchy.nodes[1];
        assert_eq!(save.text.as_deref(), Some("Save"));
        assert_eq!(save.bounds.center(), (200, 250));
        assert_eq!(save.bounds.area(), 20000);
        assert!(save.visible());
        let editable = hierarchy.nodes.iter().find(|node| node.focused).unwrap();
        assert!(editable.editable_like());
        assert_eq!(
            hierarchy
                .clickable_ancestor(&hierarchy.nodes[0])
                .map(|node| node.id),
            None
        );
    }

    #[test]
    fn hint_and_content_desc_mark_placeholder_text() {
        let xml = r#"<?xml version='1.0' encoding='UTF-8' standalone='yes' ?>
<hierarchy rotation="0">
  <node index="0" text="Search settings" resource-id="com.example:id/search" class="android.widget.EditText" package="com.example" content-desc="Search settings" hint="Search settings" clickable="true" enabled="true" focused="true" scrollable="false" bounds="[0,0][900,100]" />
  <node index="1" text="typed query" resource-id="com.example:id/search" class="android.widget.EditText" package="com.example" content-desc="Search settings" hint="Search settings" clickable="true" enabled="true" focused="true" scrollable="false" bounds="[0,100][900,200]" />
</hierarchy>"#;
        let hierarchy = UiHierarchy::parse(xml).unwrap();
        assert!(hierarchy.nodes[0].text_is_hint());
        assert!(hierarchy.nodes[0].text_is_placeholder_after_clear());
        assert!(!hierarchy.nodes[1].text_is_hint());
        assert!(!hierarchy.nodes[1].text_is_placeholder_after_clear());

        let mut content_desc_only = hierarchy.nodes[1].clone();
        content_desc_only.hint = None;
        content_desc_only.text = Some("Search settings".to_string());
        content_desc_only.content_desc = Some("Search settings".to_string());
        assert!(!content_desc_only.text_is_hint());
        assert!(content_desc_only.text_is_placeholder_after_clear());
    }

    #[test]
    fn parses_bounds_robustly() {
        assert_eq!(
            Rect::parse("[10,20][30,40]").unwrap(),
            Rect {
                left: 10,
                top: 20,
                right: 30,
                bottom: 40
            }
        );
        assert!(Rect::parse("garbage").is_none());
    }

    #[test]
    fn rejects_invalid_xml() {
        let error = UiHierarchy::parse("<hierarchy><node></hierarchy>").unwrap_err();
        assert_eq!(error.code(), ErrorCode::UiHierarchyInvalid);
    }

    #[test]
    fn later_sibling_covering_centre_is_obscured() {
        let hierarchy = UiHierarchy::parse(
            r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="Save" resource-id="com.example:id/save" class="android.widget.Button" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]" />
    <node index="1" text="" resource-id="com.example:id/overlay" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,0][500,500]" />
  </node>
</hierarchy>"#,
        )
        .unwrap();
        let target = hierarchy
            .nodes
            .iter()
            .find(|node| node.resource_id.as_deref() == Some("com.example:id/save"))
            .unwrap();
        assert!(hierarchy.is_ancestor_of(0, target.id));
        assert!(!hierarchy.is_ancestor_of(target.id, 0));
        assert!(!hierarchy.is_ancestor_of(target.id, target.id));
        assert!(hierarchy.is_obscured(target));
        let covering = hierarchy.covering_nodes(target);
        assert_eq!(covering.len(), 1);
        assert_eq!(
            covering[0].resource_id.as_deref(),
            Some("com.example:id/overlay")
        );
    }

    #[test]
    fn ancestor_and_descendant_covering_centre_are_not_obscured() {
        let hierarchy = UiHierarchy::parse(
            r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="Save" resource-id="com.example:id/save" class="android.widget.Button" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]">
      <node index="0" text="Save" resource-id="" class="android.widget.TextView" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]" />
    </node>
  </node>
</hierarchy>"#,
        )
        .unwrap();
        let target = hierarchy
            .nodes
            .iter()
            .find(|node| node.resource_id.as_deref() == Some("com.example:id/save"))
            .unwrap();
        // The root ancestor and the label descendant both cover the centre,
        // but neither is an unrelated covering surface.
        assert!(!hierarchy.is_obscured(target));
        assert!(hierarchy.covering_nodes(target).is_empty());
    }

    #[test]
    fn partially_covered_but_centre_free_is_not_obscured() {
        let hierarchy = UiHierarchy::parse(
            r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="Save" resource-id="com.example:id/save" class="android.widget.Button" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]" />
    <node index="1" text="" resource-id="com.example:id/overlay" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,0][150,300]" />
  </node>
</hierarchy>"#,
        )
        .unwrap();
        let target = hierarchy
            .nodes
            .iter()
            .find(|node| node.resource_id.as_deref() == Some("com.example:id/save"))
            .unwrap();
        assert_eq!(target.bounds.center(), (200, 200));
        assert!(!hierarchy.is_obscured(target));
    }

    #[test]
    fn earlier_covering_sibling_and_invisible_cover_are_not_obscured() {
        let earlier = UiHierarchy::parse(
            r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="" resource-id="com.example:id/overlay" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,0][500,500]" />
    <node index="1" text="Save" resource-id="com.example:id/save" class="android.widget.Button" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]" />
  </node>
</hierarchy>"#,
        )
        .unwrap();
        let target = earlier
            .nodes
            .iter()
            .find(|node| node.resource_id.as_deref() == Some("com.example:id/save"))
            .unwrap();
        // Earlier in traversal order paints below the target, so it cannot
        // intercept the tap at the centre.
        assert!(!earlier.is_obscured(target));

        let invisible = UiHierarchy::parse(
            r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="Save" resource-id="com.example:id/save" class="android.widget.Button" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]" />
    <node index="1" text="" resource-id="com.example:id/overlay" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" displayed="false" bounds="[0,0][500,500]" />
  </node>
</hierarchy>"#,
        )
        .unwrap();
        let target = invisible
            .nodes
            .iter()
            .find(|node| node.resource_id.as_deref() == Some("com.example:id/save"))
            .unwrap();
        assert!(!invisible.is_obscured(target));
    }

    #[test]
    fn later_sheet_branch_covering_centre_reports_only_the_leaf() {
        let hierarchy = UiHierarchy::parse(
            r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="Open" resource-id="com.example:id/open" class="android.widget.Button" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,800][300,900]" />
    <node index="1" text="" resource-id="com.example:id/bottom_sheet" class="android.widget.FrameLayout" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,700][1000,1000]">
      <node index="0" text="Drag handle" resource-id="com.example:id/handle" class="android.widget.TextView" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[100,800][300,900]" />
    </node>
  </node>
</hierarchy>"#,
        )
        .unwrap();
        let target = hierarchy
            .nodes
            .iter()
            .find(|node| node.resource_id.as_deref() == Some("com.example:id/open"))
            .unwrap();
        assert!(hierarchy.is_obscured(target));
        let covering = hierarchy.covering_nodes(target);
        // The sheet container qualifies too, but its covering descendant is
        // the topmost hit-test representative, so only it is reported.
        assert_eq!(covering.len(), 1);
        assert_eq!(covering[0].text.as_deref(), Some("Drag handle"));
    }

    #[test]
    fn covering_node_list_is_bounded() {
        let mut xml = String::from(
            "<hierarchy rotation=\"0\">\n  <node index=\"0\" text=\"\" resource-id=\"com.example:id/root\" class=\"android.widget.FrameLayout\" package=\"com.example\" clickable=\"false\" enabled=\"true\" focused=\"false\" scrollable=\"false\" bounds=\"[0,0][1000,1000]\">\n",
        );
        xml.push_str("    <node index=\"0\" text=\"Save\" resource-id=\"com.example:id/save\" class=\"android.widget.Button\" package=\"com.example\" clickable=\"true\" enabled=\"true\" focused=\"false\" scrollable=\"false\" bounds=\"[100,100][300,300]\" />\n");
        for index in 0..6 {
            xml.push_str(&format!(
                "    <node index=\"{}\" text=\"\" resource-id=\"com.example:id/overlay{index}\" class=\"android.view.View\" package=\"com.example\" clickable=\"true\" enabled=\"true\" focused=\"false\" scrollable=\"false\" bounds=\"[0,0][500,500]\" />\n",
                index + 1
            ));
        }
        xml.push_str("  </node>\n</hierarchy>");
        let hierarchy = UiHierarchy::parse(&xml).unwrap();
        let target = hierarchy
            .nodes
            .iter()
            .find(|node| node.resource_id.as_deref() == Some("com.example:id/save"))
            .unwrap();
        assert_eq!(
            hierarchy.covering_nodes(target).len(),
            UiHierarchy::MAX_COVERING_NODES
        );
    }
}
