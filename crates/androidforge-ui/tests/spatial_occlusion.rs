//! Integration tests for the spatial-model helpers in hierarchy.rs:
//! rect contains/overlaps/centre relations, hierarchy relatedness and
//! preorder, and the full-screen modal vs partial overlay classification
//! behind occlusion-aware taps. Public API only; synthetic XML, no device.

use androidforge_ui::{Rect, UiHierarchy, UiNode};

fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
    Rect {
        left,
        top,
        right,
        bottom,
    }
}

fn by_resource<'a>(hierarchy: &'a UiHierarchy, resource_id: &str) -> &'a UiNode {
    hierarchy
        .nodes
        .iter()
        .find(|node| node.resource_id.as_deref() == Some(resource_id))
        .unwrap()
}

#[test]
fn rect_contains_rect_is_inclusive_and_directional() {
    let outer = rect(0, 0, 100, 100);
    assert!(outer.contains_rect(&rect(10, 10, 20, 20)));
    assert!(outer.contains_rect(&outer));
    assert!(!rect(10, 10, 20, 20).contains_rect(&outer));
    assert!(!outer.contains_rect(&rect(90, 10, 110, 20)));
    assert!(!outer.contains_rect(&rect(0, 0, 100, 101)));
    assert!(outer.contains_rect(&rect(0, 0, 100, 100)));
}

#[test]
fn rect_contains_center_of_uses_inclusive_centre_point() {
    let target = rect(100, 100, 300, 300);
    assert_eq!(target.center(), (200, 200));
    // Centre exactly on the right or left edge counts (inclusive bounds).
    assert!(rect(0, 0, 200, 300).contains_center_of(&target));
    assert!(rect(200, 0, 400, 400).contains_center_of(&target));
    assert!(!rect(0, 0, 199, 300).contains_center_of(&target));
    assert!(!rect(201, 0, 400, 400).contains_center_of(&target));
}

#[test]
fn rect_overlaps_and_intersection_require_positive_area() {
    let base = rect(0, 0, 100, 100);
    let overlapping = rect(50, 50, 150, 150);
    assert!(base.overlaps(&overlapping));
    assert_eq!(
        base.intersection(&overlapping),
        Some(rect(50, 50, 100, 100))
    );
    assert_eq!(base.intersection_area(&overlapping), 2500);
    // Edge contact, corner contact, disjoint and zero-area: no overlap.
    assert!(!base.overlaps(&rect(100, 0, 200, 100)));
    assert_eq!(base.intersection(&rect(100, 0, 200, 100)), None);
    assert!(!base.overlaps(&rect(100, 100, 200, 200)));
    assert!(!base.overlaps(&rect(200, 200, 300, 300)));
    assert!(!base.overlaps(&rect(50, 50, 50, 150)));
    assert_eq!(base.intersection_area(&rect(200, 200, 300, 300)), 0);
}

#[test]
fn rect_covered_fraction_of_reports_share_of_other() {
    let whole = rect(0, 0, 100, 100);
    let half = rect(0, 0, 50, 100);
    assert_eq!(half.covered_fraction_of(&whole), 0.5);
    assert_eq!(whole.covered_fraction_of(&half), 1.0);
    assert_eq!(rect(0, 0, 50, 50).covered_fraction_of(&whole), 0.25);
    assert_eq!(rect(200, 200, 300, 300).covered_fraction_of(&whole), 0.0);
    assert_eq!(whole.covered_fraction_of(&rect(10, 10, 10, 10)), 0.0);
}

#[test]
fn node_level_spatial_helpers_delegate_to_bounds() {
    let hierarchy = UiHierarchy::parse(
        r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="Save" resource-id="com.example:id/save" class="android.widget.Button" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]" />
    <node index="1" text="" resource-id="com.example:id/overlay" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,0][500,500]" />
    <node index="2" text="" resource-id="com.example:id/aside" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[400,400][600,600]" />
  </node>
</hierarchy>"#,
    )
    .unwrap();
    let save = by_resource(&hierarchy, "com.example:id/save");
    let overlay = by_resource(&hierarchy, "com.example:id/overlay");
    let aside = by_resource(&hierarchy, "com.example:id/aside");
    assert!(overlay.covers_center_of(save));
    assert!(!aside.covers_center_of(save));
    assert!(overlay.overlaps_node(save));
    assert!(!aside.overlaps_node(save));
}

#[test]
fn hierarchy_preorder_index_and_relatedness_describe_the_tree() {
    let hierarchy = UiHierarchy::parse(
        r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="Save" resource-id="com.example:id/save" class="android.widget.Button" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]">
      <node index="0" text="Save" resource-id="com.example:id/label" class="android.widget.TextView" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]" />
    </node>
    <node index="1" text="" resource-id="com.example:id/overlay" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,0][500,500]" />
  </node>
</hierarchy>"#,
    )
    .unwrap();
    let root = by_resource(&hierarchy, "com.example:id/root");
    let save = by_resource(&hierarchy, "com.example:id/save");
    let label = by_resource(&hierarchy, "com.example:id/label");
    let overlay = by_resource(&hierarchy, "com.example:id/overlay");
    assert_eq!(hierarchy.preorder_index(root.id), Some(0));
    assert_eq!(hierarchy.preorder_index(save.id), Some(1));
    assert_eq!(hierarchy.preorder_index(label.id), Some(2));
    assert_eq!(hierarchy.preorder_index(overlay.id), Some(3));
    assert_eq!(hierarchy.preorder_index(999), None);
    assert!(hierarchy.is_ancestor_or_self_of(save.id, label.id));
    assert!(hierarchy.is_ancestor_or_self_of(save.id, save.id));
    assert!(!hierarchy.is_ancestor_or_self_of(label.id, save.id));
    assert!(!hierarchy.is_ancestor_or_self_of(999, save.id));
    assert!(!hierarchy.is_ancestor_or_self_of(save.id, 999));
    assert!(hierarchy.is_related_to(save.id, label.id));
    assert!(hierarchy.is_related_to(root.id, overlay.id));
    assert!(hierarchy.is_related_to(save.id, save.id));
    assert!(!hierarchy.is_related_to(save.id, overlay.id));
    assert!(!hierarchy.is_related_to(999, 999));
}

#[test]
fn is_covering_at_center_requires_later_unrelated_visible_centre_cover() {
    let later = UiHierarchy::parse(
        r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="Save" resource-id="com.example:id/save" class="android.widget.Button" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]">
      <node index="0" text="Save" resource-id="com.example:id/label" class="android.widget.TextView" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]" />
    </node>
    <node index="1" text="" resource-id="com.example:id/overlay" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,0][500,500]" />
    <node index="2" text="" resource-id="com.example:id/partial" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,0][150,300]" />
    <node index="3" text="" resource-id="com.example:id/ghost" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" displayed="false" bounds="[0,0][500,500]" />
  </node>
</hierarchy>"#,
    )
    .unwrap();
    let save = by_resource(&later, "com.example:id/save");
    assert!(later.is_covering_at_center(by_resource(&later, "com.example:id/overlay"), save));
    // Ancestor and descendant geometrically cover the centre but are related.
    assert!(!later.is_covering_at_center(by_resource(&later, "com.example:id/root"), save));
    assert!(!later.is_covering_at_center(by_resource(&later, "com.example:id/label"), save));
    // Overlaps the target but leaves its centre free.
    let partial = by_resource(&later, "com.example:id/partial");
    assert!(partial.overlaps_node(save));
    assert!(!later.is_covering_at_center(partial, save));
    assert!(!later.is_covering_at_center(by_resource(&later, "com.example:id/ghost"), save));

    let earlier = UiHierarchy::parse(
        r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="" resource-id="com.example:id/overlay" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,0][500,500]" />
    <node index="1" text="Save" resource-id="com.example:id/save" class="android.widget.Button" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]" />
  </node>
</hierarchy>"#,
    )
    .unwrap();
    let save = by_resource(&earlier, "com.example:id/save");
    assert!(!earlier.is_covering_at_center(by_resource(&earlier, "com.example:id/overlay"), save));
}

#[test]
fn screen_bounds_and_is_full_screen_node_use_root_extent() {
    let hierarchy = UiHierarchy::parse(
        r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="" resource-id="com.example:id/sheet" class="android.widget.FrameLayout" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,700][1000,1000]" />
    <node index="1" text="" resource-id="com.example:id/ghost" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" displayed="false" bounds="[0,0][1000,1000]" />
  </node>
</hierarchy>"#,
    )
    .unwrap();
    assert_eq!(hierarchy.screen_bounds(), Some(rect(0, 0, 1000, 1000)));
    let root = hierarchy.node(hierarchy.root.unwrap()).unwrap();
    assert!(hierarchy.is_full_screen_node(root));
    assert!(!hierarchy.is_full_screen_node(by_resource(&hierarchy, "com.example:id/sheet")));
    assert!(!hierarchy.is_full_screen_node(by_resource(&hierarchy, "com.example:id/ghost")));
}

#[test]
fn covering_surface_kind_none_when_centre_is_free() {
    let hierarchy = UiHierarchy::parse(
        r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="Save" resource-id="com.example:id/save" class="android.widget.Button" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]" />
    <node index="1" text="" resource-id="com.example:id/partial" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,0][150,300]" />
  </node>
</hierarchy>"#,
    )
    .unwrap();
    let save = by_resource(&hierarchy, "com.example:id/save");
    assert!(!hierarchy.is_obscured(save));
    assert_eq!(
        hierarchy.covering_surface_kind(save),
        UiHierarchy::COVER_KIND_NONE
    );
    assert_eq!(UiHierarchy::COVER_KIND_NONE, "none");
    assert!(!hierarchy.is_full_screen_modal_covering(save));
}

#[test]
fn covering_surface_kind_full_screen_modal_for_direct_full_screen_overlay() {
    let hierarchy = UiHierarchy::parse(
        r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="Save" resource-id="com.example:id/save" class="android.widget.Button" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]" />
    <node index="1" text="" resource-id="com.example:id/overlay" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]" />
  </node>
</hierarchy>"#,
    )
    .unwrap();
    let save = by_resource(&hierarchy, "com.example:id/save");
    let covering = hierarchy.covering_nodes(save);
    assert_eq!(covering.len(), 1);
    assert!(hierarchy.is_full_screen_node(covering[0]));
    assert_eq!(
        hierarchy.covering_surface_kind(save),
        UiHierarchy::COVER_KIND_FULL_SCREEN_MODAL
    );
    assert!(hierarchy.is_full_screen_modal_covering(save));
}

#[test]
fn covering_surface_kind_full_screen_modal_for_scrim_branch_leaf() {
    let hierarchy = UiHierarchy::parse(
        r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="Save" resource-id="com.example:id/save" class="android.widget.Button" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]" />
    <node index="1" text="" resource-id="com.example:id/scrim" class="android.widget.FrameLayout" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
      <node index="0" text="OK" resource-id="com.example:id/dialog_ok" class="android.widget.Button" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]" />
    </node>
  </node>
</hierarchy>"#,
    )
    .unwrap();
    let save = by_resource(&hierarchy, "com.example:id/save");
    let covering = hierarchy.covering_nodes(save);
    // Leaf-dedup reports the dialog button, not the full-screen scrim.
    assert_eq!(covering.len(), 1);
    assert_eq!(
        covering[0].resource_id.as_deref(),
        Some("com.example:id/dialog_ok")
    );
    assert!(!hierarchy.is_full_screen_node(covering[0]));
    // The branch through the scrim still classifies as a full-screen modal.
    assert_eq!(
        hierarchy.covering_surface_kind(save),
        UiHierarchy::COVER_KIND_FULL_SCREEN_MODAL
    );
    assert!(hierarchy.is_full_screen_modal_covering(save));
}

#[test]
fn covering_surface_kind_partial_overlay_for_bottom_sheet_branch() {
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
    let target = by_resource(&hierarchy, "com.example:id/open");
    assert!(hierarchy.is_obscured(target));
    assert_eq!(hierarchy.covering_nodes(target).len(), 1);
    // The shared full-screen root must not turn the sheet into a modal.
    assert_eq!(
        hierarchy.covering_surface_kind(target),
        UiHierarchy::COVER_KIND_PARTIAL_OVERLAY
    );
    assert!(!hierarchy.is_full_screen_modal_covering(target));
}

#[test]
fn fully_vs_partially_covered_centre_cover_can_be_told_apart() {
    let fully = UiHierarchy::parse(
        r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="Save" resource-id="com.example:id/save" class="android.widget.Button" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]" />
    <node index="1" text="" resource-id="com.example:id/sheet" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,0][500,1000]" />
  </node>
</hierarchy>"#,
    )
    .unwrap();
    let save = by_resource(&fully, "com.example:id/save");
    let covering = fully.covering_nodes(save);
    assert_eq!(covering.len(), 1);
    assert!(covering[0].bounds.contains_rect(&save.bounds));
    assert_eq!(covering[0].bounds.covered_fraction_of(&save.bounds), 1.0);

    let partially = UiHierarchy::parse(
        r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="Save" resource-id="com.example:id/save" class="android.widget.Button" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,100][500,300]" />
    <node index="1" text="" resource-id="com.example:id/overlay" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,0][300,300]" />
  </node>
</hierarchy>"#,
    )
    .unwrap();
    let save = by_resource(&partially, "com.example:id/save");
    assert_eq!(save.bounds.center(), (300, 200));
    let covering = partially.covering_nodes(save);
    assert_eq!(covering.len(), 1);
    assert!(!covering[0].bounds.contains_rect(&save.bounds));
    assert_eq!(covering[0].bounds.covered_fraction_of(&save.bounds), 0.5);
}

#[test]
fn centre_on_overlay_edge_counts_as_obscured_but_overlap_before_centre_does_not() {
    let on_edge = UiHierarchy::parse(
        r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="Save" resource-id="com.example:id/save" class="android.widget.Button" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]" />
    <node index="1" text="" resource-id="com.example:id/overlay" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,0][200,300]" />
  </node>
</hierarchy>"#,
    )
    .unwrap();
    let save = by_resource(&on_edge, "com.example:id/save");
    assert_eq!(save.bounds.center(), (200, 200));
    assert!(on_edge.is_obscured(save));

    let before_centre = UiHierarchy::parse(
        r#"<hierarchy rotation="0">
  <node index="0" text="" resource-id="com.example:id/root" class="android.widget.FrameLayout" package="com.example" clickable="false" enabled="true" focused="false" scrollable="false" bounds="[0,0][1000,1000]">
    <node index="0" text="Save" resource-id="com.example:id/save" class="android.widget.Button" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[100,100][300,300]" />
    <node index="1" text="" resource-id="com.example:id/overlay" class="android.view.View" package="com.example" clickable="true" enabled="true" focused="false" scrollable="false" bounds="[0,0][199,300]" />
  </node>
</hierarchy>"#,
    )
    .unwrap();
    let save = by_resource(&before_centre, "com.example:id/save");
    let overlay = by_resource(&before_centre, "com.example:id/overlay");
    assert!(overlay.overlaps_node(save));
    assert!(!before_centre.is_obscured(save));
    assert_eq!(
        before_centre.covering_surface_kind(save),
        UiHierarchy::COVER_KIND_NONE
    );
}
