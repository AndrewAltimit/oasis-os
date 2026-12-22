//! Paint pipeline tests: layout trees are recorded and replayed
//! through [`paint`] (the production record + replay path) into a
//! `MockBackend`, and the emitted draw calls are asserted.

use super::record::has_text_content;
use super::*;
use crate::css::values::Position;
use crate::css::values::types::{BackfaceVisibility, TransformStyle};
use crate::css::values::{BorderStyle, ComputedStyle, TransformFunction};
use crate::layout::box_model::{BoxType, LayoutBox};
use crate::layout::box_model::{EdgeSizes, ListMarker, ListMarkerStyle, Rect, ReplacedContent};
use crate::test_utils::{DrawCall, MockBackend};
use oasis_types::backend::Color;

/// Default test viewport (480x272 at origin, no scroll).
fn test_vp() -> PaintViewport {
    PaintViewport {
        scroll_y: 0.0,
        scroll_x: 0.0,
        x: 0,
        y: 0,
        width: 480.0,
        height: 272.0,
        visible_height: 272.0,
        focused_node: None,
        counter_styles: Vec::new(),
    }
}

fn make_block(x: f32, y: f32, w: f32, h: f32, style: ComputedStyle) -> LayoutBox {
    let mut lb = LayoutBox::new(BoxType::Block, style, Some(0));
    lb.dimensions.content = Rect {
        x,
        y,
        width: w,
        height: h,
    };
    lb
}

#[test]
fn transparent_background_skipped() {
    let mut backend = MockBackend::new();
    let style = ComputedStyle::default();
    assert_eq!(style.background_color.a, 0);

    let lb = make_block(0.0, 0.0, 100.0, 50.0, style);
    let link_map = HashMap::new();

    paint(&lb, &mut backend, test_vp(), &link_map).unwrap();

    assert_eq!(backend.fill_rect_count(), 0);
}

#[test]
fn opaque_background_painted() {
    let mut backend = MockBackend::new();
    let style = ComputedStyle {
        background_color: Color::rgb(255, 0, 0),
        ..Default::default()
    };

    let lb = make_block(10.0, 20.0, 100.0, 50.0, style);
    let link_map = HashMap::new();

    paint(&lb, &mut backend, test_vp(), &link_map).unwrap();

    assert!(backend.fill_rect_count() > 0);
    assert!(
        matches!(&&backend.calls[0], DrawCall::FillRect { .. }),
        "expected FillRect for background"
    );
    let DrawCall::FillRect { color, .. } = &&backend.calls[0] else {
        unreachable!()
    };
    assert_eq!(*color, Color::rgb(255, 0, 0));
}

#[test]
fn zero_width_borders_skipped() {
    let mut backend = MockBackend::new();
    let style = ComputedStyle::default();

    let lb = make_block(0.0, 0.0, 100.0, 50.0, style);
    let link_map = HashMap::new();

    paint(&lb, &mut backend, test_vp(), &link_map).unwrap();

    assert_eq!(backend.fill_rect_count(), 0);
}

#[test]
fn nonzero_borders_painted() {
    let mut backend = MockBackend::new();
    let style = ComputedStyle {
        border_top_width: 2.0,
        border_top_style: BorderStyle::Solid,
        border_top_color: Color::BLACK,
        ..Default::default()
    };

    let mut lb = make_block(10.0, 10.0, 100.0, 50.0, style);
    lb.dimensions.border = EdgeSizes {
        top: 2.0,
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
    };
    let link_map = HashMap::new();

    paint(&lb, &mut backend, test_vp(), &link_map).unwrap();

    assert_eq!(backend.fill_rect_count(), 1);
    assert!(
        matches!(&&backend.calls[0], DrawCall::FillRect { .. }),
        "expected border FillRect"
    );
    let DrawCall::FillRect { h, color, .. } = &&backend.calls[0] else {
        unreachable!()
    };
    assert_eq!(*h, 2);
    assert_eq!(*color, Color::BLACK);
}

#[test]
fn link_regions_recorded() {
    let mut backend = MockBackend::new();
    let style = ComputedStyle::default();

    let mut link_box = make_block(10.0, 10.0, 80.0, 16.0, style.clone());
    link_box.node = Some(5);

    let inline_child = LayoutBox::new(BoxType::Inline, style.clone(), None);
    link_box.children.push(inline_child);

    let mut root = make_block(0.0, 0.0, 480.0, 272.0, style);
    root.children.push(link_box);

    let mut link_map = HashMap::new();
    link_map.insert(5_usize, "https://example.com".to_string());

    let result = paint(&root, &mut backend, test_vp(), &link_map).unwrap();

    assert!(!result.links.is_empty());
    assert_eq!(result.links[0].href, "https://example.com");
    assert_eq!(result.links[0].node, 5);
}

#[test]
fn offscreen_above_viewport_culled() {
    let mut backend = MockBackend::new();
    let style = ComputedStyle {
        background_color: Color::rgb(255, 0, 0),
        ..Default::default()
    };

    let lb = make_block(0.0, -100.0, 100.0, 50.0, style);
    let link_map = HashMap::new();

    paint(&lb, &mut backend, test_vp(), &link_map).unwrap();

    assert_eq!(
        backend.calls.len(),
        0,
        "offscreen box above viewport should be culled"
    );
}

#[test]
fn offscreen_below_viewport_culled() {
    let mut backend = MockBackend::new();
    let style = ComputedStyle {
        background_color: Color::rgb(0, 255, 0),
        ..Default::default()
    };

    let lb = make_block(0.0, 500.0, 100.0, 50.0, style);
    let link_map = HashMap::new();

    paint(&lb, &mut backend, test_vp(), &link_map).unwrap();

    assert_eq!(
        backend.calls.len(),
        0,
        "offscreen box below viewport should be culled"
    );
}

#[test]
fn onscreen_box_not_culled() {
    let mut backend = MockBackend::new();
    let style = ComputedStyle {
        background_color: Color::rgb(0, 0, 255),
        ..Default::default()
    };

    let lb = make_block(0.0, 100.0, 100.0, 50.0, style);
    let link_map = HashMap::new();

    paint(&lb, &mut backend, test_vp(), &link_map).unwrap();

    assert!(!backend.calls.is_empty(), "onscreen box should be painted");
}

#[test]
fn list_marker_disc() {
    let mut backend = MockBackend::new();
    let style = ComputedStyle::default();

    let lb = LayoutBox::new(
        BoxType::ListItem {
            marker: ListMarker::Disc,
        },
        style,
        Some(0),
    );
    let link_map = HashMap::new();
    paint(&lb, &mut backend, test_vp(), &link_map).unwrap();

    assert!(backend.draw_text_count() > 0);
    assert!(
        matches!(&&backend.calls[0], DrawCall::DrawText { .. }),
        "expected DrawText for disc marker"
    );
    let DrawCall::DrawText { text, .. } = &&backend.calls[0] else {
        unreachable!()
    };
    assert_eq!(text, "\u{2022}");
}

#[test]
fn list_marker_decimal() {
    let mut backend = MockBackend::new();
    let style = ComputedStyle::default();

    let lb = LayoutBox::new(
        BoxType::ListItem {
            marker: ListMarker::Ordered(ListMarkerStyle::Decimal, 3),
        },
        style,
        Some(0),
    );
    let link_map = HashMap::new();
    paint(&lb, &mut backend, test_vp(), &link_map).unwrap();

    assert!(backend.draw_text_count() > 0);
    assert!(
        matches!(&&backend.calls[0], DrawCall::DrawText { .. }),
        "expected DrawText for decimal marker"
    );
    let DrawCall::DrawText { text, .. } = &&backend.calls[0] else {
        unreachable!()
    };
    assert_eq!(text, "3.");
}

#[test]
fn broken_image_placeholder() {
    let mut backend = MockBackend::new();
    let style = ComputedStyle::default();

    let mut lb = LayoutBox::new(
        BoxType::Replaced(ReplacedContent::Image {
            width: 0,
            height: 0,
            texture: None,
            alt: String::new(),
            atlas_region: None,
        }),
        style,
        Some(0),
    );
    lb.dimensions.content = Rect {
        x: 10.0,
        y: 10.0,
        width: 8.0,
        height: 8.0,
    };
    let link_map = HashMap::new();

    paint(&lb, &mut backend, test_vp(), &link_map).unwrap();

    let fill_count = backend.fill_rect_count();
    let text_count = backend.draw_text_count();
    assert_eq!(fill_count, 4, "expected 4 border lines for placeholder");
    assert_eq!(text_count, 1, "expected 1 draw_text for placeholder symbol");

    if let DrawCall::FillRect { w, h, .. } = &backend.calls[0] {
        assert!(
            *w >= 16 || *h >= 1,
            "placeholder should enforce minimum size"
        );
    }
}

#[test]
fn broken_image_with_alt_text() {
    let mut backend = MockBackend::new();
    let style = ComputedStyle::default();

    let mut lb = LayoutBox::new(
        BoxType::Replaced(ReplacedContent::Image {
            width: 0,
            height: 0,
            texture: None,
            alt: "Photo".to_string(),
            atlas_region: None,
        }),
        style,
        Some(0),
    );
    lb.dimensions.content = Rect {
        x: 10.0,
        y: 10.0,
        width: 32.0,
        height: 32.0,
    };
    let link_map = HashMap::new();

    paint(&lb, &mut backend, test_vp(), &link_map).unwrap();

    let text_call = backend
        .calls
        .iter()
        .find(|c| matches!(c, DrawCall::DrawText { .. }));
    assert!(text_call.is_some());
    if let DrawCall::DrawText { text, .. } = text_call.unwrap() {
        assert_eq!(text, "Photo");
    }
}

#[test]
fn content_height_reported() {
    let mut backend = MockBackend::new();
    let style = ComputedStyle::default();

    let mut lb = make_block(0.0, 0.0, 480.0, 500.0, style);
    lb.dimensions.margin = EdgeSizes {
        top: 10.0,
        right: 0.0,
        bottom: 10.0,
        left: 0.0,
    };
    let link_map = HashMap::new();

    let result = paint(&lb, &mut backend, test_vp(), &link_map).unwrap();

    assert!((result.content_height - 520.0).abs() < f32::EPSILON);
}

#[test]
fn link_highlight_draws_border() {
    let mut backend = MockBackend::new();
    let link = LinkRegion {
        rect: Rect {
            x: 50.0,
            y: 100.0,
            width: 80.0,
            height: 16.0,
        },
        href: "https://example.com".to_string(),
        node: 1,
        sticky: None,
    };

    paint_link_highlight(&link, &mut backend, Color::rgb(255, 255, 0)).unwrap();

    assert_eq!(backend.fill_rect_count(), 4);
}

#[test]
fn perspective_ancestor_routes_3d_child_through_polygon_path() {
    // The existing paint pipeline applies an element's transform
    // to its DESCENDANTS (the element's own background paints
    // before child_matrix is composed). So to exercise the
    // perspective projection path we need 3 levels:
    //   grandparent  – perspective: 800px (no own transform)
    //   parent       – rotateY(45deg)     (no background)
    //   child        – background: red    (no transform)
    // The parent's rotation under the grandparent's perspective
    // composes into ctx.transform, so child's paint_background
    // sees a non-trivial transform and goes through fill_polygon.
    let mut backend = MockBackend::new();

    let child_style = ComputedStyle {
        background_color: Color::rgb(255, 0, 0),
        ..Default::default()
    };
    let child = make_block(60.0, 60.0, 80.0, 80.0, child_style);

    let parent_style = ComputedStyle {
        transforms: vec![TransformFunction::RotateY(45.0)],
        ..Default::default()
    };
    let mut parent = make_block(50.0, 50.0, 100.0, 100.0, parent_style);
    parent.children.push(child);

    let grandparent_style = ComputedStyle {
        perspective: Some(800.0),
        ..Default::default()
    };
    let mut grandparent = make_block(0.0, 0.0, 200.0, 200.0, grandparent_style);
    grandparent.children.push(parent);

    paint(&grandparent, &mut backend, test_vp(), &HashMap::new()).unwrap();

    let polygon = backend
        .polygon_calls()
        .into_iter()
        .find_map(|c| {
            if let DrawCall::FillPolygon { points, color } = c
                && *color == Color::rgb(255, 0, 0)
            {
                Some(points)
            } else {
                None
            }
        })
        .expect("expected red fill_polygon from perspective path");
    assert_eq!(polygon.len(), 4);
    let max_x = polygon.iter().map(|p| p.0).max().unwrap();
    assert!(
        max_x < 140,
        "expected perspective shrink past x=140, got max_x={max_x}",
    );
}

#[test]
fn flat_3d_child_without_perspective_uses_orthographic_path() {
    let mut backend = MockBackend::new();

    let child_style = ComputedStyle {
        background_color: Color::rgb(0, 255, 0),
        ..Default::default()
    };
    let child = make_block(10.0, 10.0, 80.0, 80.0, child_style);

    let parent_style = ComputedStyle {
        transforms: vec![TransformFunction::RotateY(60.0)],
        ..Default::default()
    };
    let mut parent = make_block(0.0, 0.0, 100.0, 100.0, parent_style);
    parent.children.push(child);

    paint(&parent, &mut backend, test_vp(), &HashMap::new()).unwrap();

    assert!(
        backend.fill_polygon_count() > 0,
        "expected fill_polygon for orthographically flattened rotateY",
    );
}

#[test]
fn backface_visibility_hidden_culls_rotated_subtree() {
    let mut backend = MockBackend::new();

    let child_style = ComputedStyle {
        background_color: Color::rgb(0, 0, 255),
        ..Default::default()
    };
    let child = make_block(0.0, 0.0, 100.0, 100.0, child_style);

    let parent_style = ComputedStyle {
        transforms: vec![TransformFunction::RotateY(180.0)],
        backface_visibility: BackfaceVisibility::Hidden,
        ..Default::default()
    };
    let mut parent = make_block(0.0, 0.0, 100.0, 100.0, parent_style);
    parent.children.push(child);

    paint(&parent, &mut backend, test_vp(), &HashMap::new()).unwrap();

    assert_eq!(backend.fill_rect_count(), 0);
    assert_eq!(backend.fill_polygon_count(), 0);
}

#[test]
fn backface_hidden_child_culled_by_inherited_preserve_3d() {
    let mut backend = MockBackend::new();

    let child_style = ComputedStyle {
        background_color: Color::rgb(255, 0, 0),
        backface_visibility: BackfaceVisibility::Hidden,
        ..Default::default()
    };
    let child = make_block(0.0, 0.0, 80.0, 80.0, child_style);

    let parent_style = ComputedStyle {
        transforms: vec![TransformFunction::RotateY(180.0)],
        transform_style: TransformStyle::Preserve3d,
        ..Default::default()
    };
    let mut parent = make_block(0.0, 0.0, 100.0, 100.0, parent_style);
    parent.children.push(child);

    let gparent_style = ComputedStyle {
        perspective: Some(800.0),
        ..Default::default()
    };
    let mut gparent = make_block(0.0, 0.0, 200.0, 200.0, gparent_style);
    gparent.children.push(parent);

    paint(&gparent, &mut backend, test_vp(), &HashMap::new()).unwrap();

    assert_eq!(backend.fill_rect_count(), 0);
    assert_eq!(backend.fill_polygon_count(), 0);
}

#[test]
fn preserve_3d_propagates_parent_matrix_to_children() {
    let mut backend = MockBackend::new();

    let inner_style = ComputedStyle {
        background_color: Color::rgb(255, 255, 0),
        ..Default::default()
    };
    let inner = make_block(10.0, 10.0, 40.0, 40.0, inner_style);

    let parent_style = ComputedStyle {
        transforms: vec![TransformFunction::TranslateZ(50.0)],
        ..Default::default()
    };
    let mut parent = make_block(20.0, 20.0, 60.0, 60.0, parent_style);
    parent.children.push(inner);

    let gparent_style = ComputedStyle {
        transforms: vec![TransformFunction::RotateY(30.0)],
        transform_style: TransformStyle::Preserve3d,
        ..Default::default()
    };
    let mut gparent = make_block(50.0, 50.0, 100.0, 100.0, gparent_style);
    gparent.children.push(parent);

    let ggparent_style = ComputedStyle {
        perspective: Some(800.0),
        ..Default::default()
    };
    let mut ggparent = make_block(0.0, 0.0, 200.0, 200.0, ggparent_style);
    ggparent.children.push(gparent);

    paint(&ggparent, &mut backend, test_vp(), &HashMap::new()).unwrap();

    let yellow_polygons: Vec<_> = backend
        .polygon_calls()
        .into_iter()
        .filter(|c| {
            matches!(
                c,
                DrawCall::FillPolygon { color, .. } if *color == Color::rgb(255, 255, 0)
            )
        })
        .collect();
    assert!(
        !yellow_polygons.is_empty(),
        "expected the inner child to be projected via fill_polygon under preserve-3d",
    );
}

#[test]
fn preserve_3d_propagates_without_ancestor_perspective() {
    let mut backend = MockBackend::new();

    let child_style = ComputedStyle {
        background_color: Color::rgb(255, 0, 0),
        ..Default::default()
    };
    let child = make_block(10.0, 10.0, 80.0, 80.0, child_style);

    let parent_style = ComputedStyle {
        transforms: vec![TransformFunction::RotateY(60.0)],
        transform_style: TransformStyle::Preserve3d,
        ..Default::default()
    };
    let mut parent = make_block(0.0, 0.0, 100.0, 100.0, parent_style);
    parent.children.push(child);

    paint(&parent, &mut backend, test_vp(), &HashMap::new()).unwrap();

    let red_polygons: Vec<_> = backend
        .polygon_calls()
        .into_iter()
        .filter(|c| {
            matches!(
                c,
                DrawCall::FillPolygon { color, .. } if *color == Color::rgb(255, 0, 0)
            )
        })
        .collect();
    assert!(
        !red_polygons.is_empty(),
        "preserve-3d parent without ancestor perspective should still propagate \
         its 3D matrix to descendants — regression guard",
    );
}

#[test]
fn preserve_3d_with_2d_only_transform_still_propagates() {
    let mut backend = MockBackend::new();

    let grandchild_style = ComputedStyle {
        background_color: Color::rgb(0, 255, 0),
        ..Default::default()
    };
    let grandchild = make_block(5.0, 5.0, 30.0, 30.0, grandchild_style);

    let child_style = ComputedStyle {
        transforms: vec![TransformFunction::RotateY(60.0)],
        ..Default::default()
    };
    let mut child = make_block(20.0, 20.0, 40.0, 40.0, child_style);
    child.children.push(grandchild);

    let parent_style = ComputedStyle {
        transforms: vec![TransformFunction::Rotate(45.0)],
        transform_style: TransformStyle::Preserve3d,
        ..Default::default()
    };
    let mut parent = make_block(0.0, 0.0, 100.0, 100.0, parent_style);
    parent.children.push(child);

    paint(&parent, &mut backend, test_vp(), &HashMap::new()).unwrap();

    let green_polygons: Vec<_> = backend
        .polygon_calls()
        .into_iter()
        .filter(|c| {
            matches!(
                c,
                DrawCall::FillPolygon { color, .. } if *color == Color::rgb(0, 255, 0)
            )
        })
        .collect();
    assert!(
        !green_polygons.is_empty(),
        "preserve-3d with a 2D-only parent transform should still establish a 3D \
         rendering context per CSS Transforms 2 §6",
    );
}

#[test]
fn near_camera_plane_background_skipped_not_saturated() {
    // Regression guard for the non-finite / overflow cast in
    // `paint_background`'s 3D projection path. When a point's
    // homogeneous `w` lands just above `apply_point_3d`'s
    // `1e-6` divide-by-zero threshold, the perspective divide
    // produces finite-but-astronomical coordinates that
    // saturate on the `as i32` cast to `i32::MAX`, painting a
    // screen-spanning garbage polygon.
    let mut backend = MockBackend::new();

    #[rustfmt::skip]
    let pathological = [
        1.0, 0.0, 0.0, 0.0,
        0.0, 1.0, 0.0, 0.0,
        0.0, 0.0, 1.0, 0.0,
        10000.0, 0.0, 0.0, 2.0e-6_f32,
    ];

    let child_style = ComputedStyle {
        background_color: Color::rgb(77, 88, 99),
        ..Default::default()
    };
    let child = make_block(50.0, 50.0, 100.0, 100.0, child_style);

    let parent_style = ComputedStyle {
        transform_style: TransformStyle::Preserve3d,
        transforms: vec![TransformFunction::Matrix3d(pathological)],
        ..Default::default()
    };
    let mut parent = make_block(0.0, 0.0, 300.0, 300.0, parent_style);
    parent.children.push(child);

    paint(&parent, &mut backend, test_vp(), &HashMap::new()).unwrap();

    let offending = backend.polygon_calls().into_iter().find(|c| {
        matches!(
            c,
            DrawCall::FillPolygon { color, .. } if *color == Color::rgb(77, 88, 99)
        )
    });
    assert!(
        offending.is_none(),
        "element near the camera plane must skip `fill_polygon` \
         instead of painting a saturated-cast garbage quad",
    );
}

#[test]
fn flat_2d_child_between_3d_ancestor_and_grandchild_composes_into_ambient() {
    let mut backend = MockBackend::new();

    let gchild_style = ComputedStyle {
        background_color: Color::rgb(200, 150, 100),
        ..Default::default()
    };
    let gchild = make_block(100.0, 100.0, 20.0, 20.0, gchild_style);

    let child_style = ComputedStyle {
        transforms: vec![TransformFunction::Rotate(90.0)],
        ..Default::default()
    };
    let mut child = make_block(100.0, 100.0, 100.0, 100.0, child_style);
    child.children.push(gchild);

    let parent_style = ComputedStyle {
        transforms: vec![TransformFunction::RotateY(0.0)],
        ..Default::default()
    };
    let mut parent = make_block(50.0, 50.0, 300.0, 300.0, parent_style);
    parent.children.push(child);

    let gp_style = ComputedStyle {
        perspective: Some(1_000_000.0),
        ..Default::default()
    };
    let mut gp = make_block(0.0, 0.0, 400.0, 400.0, gp_style);
    gp.children.push(parent);

    paint(&gp, &mut backend, test_vp(), &HashMap::new()).unwrap();

    let quad = backend
        .polygon_calls()
        .into_iter()
        .find_map(|c| {
            if let DrawCall::FillPolygon { points, color } = c
                && *color == Color::rgb(200, 150, 100)
            {
                Some(points)
            } else {
                None
            }
        })
        .expect("expected grandchild polygon");
    let cx = quad.iter().map(|p| p.0).sum::<i32>() as f32 / 4.0;
    let cy = quad.iter().map(|p| p.1).sum::<i32>() as f32 / 4.0;
    assert!(
        (cx - 190.0).abs() < 3.0,
        "grandchild centroid x={cx} (expected ≈190) — \
         intervening child rotate(90) should compose into ambient",
    );
    assert!(
        (cy - 110.0).abs() < 3.0,
        "grandchild centroid y={cy} (expected ≈110) — \
         intervening child rotate(90) should compose into ambient",
    );
}

#[test]
fn steep_perspective_produces_trapezoidal_quad() {
    let mut backend = MockBackend::new();

    let child_style = ComputedStyle {
        background_color: Color::rgb(200, 100, 50),
        ..Default::default()
    };
    let child = make_block(0.0, 0.0, 100.0, 100.0, child_style);

    let parent_style = ComputedStyle {
        transforms: vec![TransformFunction::RotateY(75.0)],
        ..Default::default()
    };
    let mut parent = make_block(0.0, 0.0, 100.0, 100.0, parent_style);
    parent.children.push(child);

    let gparent_style = ComputedStyle {
        perspective: Some(200.0),
        ..Default::default()
    };
    let mut gparent = make_block(0.0, 0.0, 300.0, 300.0, gparent_style);
    gparent.children.push(parent);

    paint(&gparent, &mut backend, test_vp(), &HashMap::new()).unwrap();

    let quad = backend
        .polygon_calls()
        .into_iter()
        .find_map(|c| {
            if let DrawCall::FillPolygon { points, color } = c
                && *color == Color::rgb(200, 100, 50)
            {
                Some(points)
            } else {
                None
            }
        })
        .expect("expected rotated child polygon");
    assert_eq!(quad.len(), 4);
    let top_len_sq = {
        let dx = (quad[1].0 - quad[0].0) as f32;
        let dy = (quad[1].1 - quad[0].1) as f32;
        dx * dx + dy * dy
    };
    let bottom_len_sq = {
        let dx = (quad[2].0 - quad[3].0) as f32;
        let dy = (quad[2].1 - quad[3].1) as f32;
        dx * dx + dy * dy
    };
    let ratio = top_len_sq.max(bottom_len_sq) / top_len_sq.min(bottom_len_sq);
    assert!(
        ratio > 1.02,
        "expected top/bottom edges to differ under perspective (ratio={ratio})",
    );
}

#[test]
fn preserve_3d_children_z_sorted_back_to_front() {
    let mut backend = MockBackend::new();

    let front_style = ComputedStyle {
        background_color: Color::rgb(0, 0, 255),
        transforms: vec![TransformFunction::TranslateZ(100.0)],
        ..Default::default()
    };
    let front = make_block(10.0, 10.0, 50.0, 50.0, front_style);

    let back_style = ComputedStyle {
        background_color: Color::rgb(255, 0, 0),
        transforms: vec![TransformFunction::TranslateZ(-100.0)],
        ..Default::default()
    };
    let back = make_block(10.0, 10.0, 50.0, 50.0, back_style);

    let parent_style = ComputedStyle {
        transform_style: TransformStyle::Preserve3d,
        ..Default::default()
    };
    let mut parent = make_block(0.0, 0.0, 200.0, 200.0, parent_style);
    parent.children.push(front);
    parent.children.push(back);

    let gparent_style = ComputedStyle {
        perspective: Some(800.0),
        ..Default::default()
    };
    let mut gparent = make_block(0.0, 0.0, 400.0, 400.0, gparent_style);
    gparent.children.push(parent);

    paint(&gparent, &mut backend, test_vp(), &HashMap::new()).unwrap();

    let fills: Vec<_> = backend
        .calls
        .iter()
        .filter_map(|c| {
            if let DrawCall::FillPolygon { color, .. } = c {
                Some(*color)
            } else {
                None
            }
        })
        .collect();
    let red_idx = fills
        .iter()
        .position(|c| *c == Color::rgb(255, 0, 0))
        .expect("red (back) should paint");
    let blue_idx = fills
        .iter()
        .position(|c| *c == Color::rgb(0, 0, 255))
        .expect("blue (front) should paint");
    assert!(
        red_idx < blue_idx,
        "preserve-3d: back child (red, translateZ(-100)) must paint \
         before front child (blue, translateZ(+100)); red_idx={red_idx}, \
         blue_idx={blue_idx}",
    );
}

#[test]
fn rotate_around_box_center_produces_symmetric_quad() {
    let mut backend = MockBackend::new();

    let parent_style = ComputedStyle {
        transforms: vec![TransformFunction::Rotate(45.0)],
        ..Default::default()
    };
    let mut parent = make_block(100.0, 50.0, 80.0, 40.0, parent_style);

    let child_style = ComputedStyle {
        background_color: Color::rgb(10, 20, 30),
        ..Default::default()
    };
    let child = make_block(100.0, 50.0, 80.0, 40.0, child_style);
    parent.children.push(child);

    paint(&parent, &mut backend, test_vp(), &HashMap::new()).unwrap();

    let polygon = backend
        .polygon_calls()
        .into_iter()
        .find_map(|c| {
            if let DrawCall::FillPolygon { points, color } = c
                && *color == Color::rgb(10, 20, 30)
            {
                Some(points)
            } else {
                None
            }
        })
        .expect("expected fill_polygon for rotated box");
    assert_eq!(polygon.len(), 4);
    let cx = polygon.iter().map(|p| p.0).sum::<i32>() as f32 / 4.0;
    let cy = polygon.iter().map(|p| p.1).sum::<i32>() as f32 / 4.0;
    assert!(
        (cx - 140.0).abs() < 2.0,
        "rotated quad centroid x={cx} (expected ≈140)",
    );
    assert!(
        (cy - 70.0).abs() < 2.0,
        "rotated quad centroid y={cy} (expected ≈70)",
    );
}

#[test]
fn rotated_parent_does_not_shift_child_offset() {
    let mut backend = MockBackend::new();

    let child_style = ComputedStyle {
        background_color: Color::rgb(240, 240, 240),
        ..Default::default()
    };
    let child = make_block(110.0, 110.0, 20.0, 20.0, child_style);

    let parent_style = ComputedStyle {
        transforms: vec![TransformFunction::Rotate(180.0)],
        ..Default::default()
    };
    let mut parent = make_block(100.0, 100.0, 100.0, 100.0, parent_style);
    parent.children.push(child);

    paint(&parent, &mut backend, test_vp(), &HashMap::new()).unwrap();

    let polygon = backend
        .polygon_calls()
        .into_iter()
        .find_map(|c| {
            if let DrawCall::FillPolygon { points, color } = c
                && *color == Color::rgb(240, 240, 240)
            {
                Some(points)
            } else {
                None
            }
        })
        .expect("expected fill_polygon for rotated child");
    let cx = polygon.iter().map(|p| p.0).sum::<i32>() as f32 / 4.0;
    let cy = polygon.iter().map(|p| p.1).sum::<i32>() as f32 / 4.0;
    assert!(
        (cx - 180.0).abs() < 2.0,
        "rotated child centroid x={cx} (expected ≈180)",
    );
    assert!(
        (cy - 180.0).abs() < 2.0,
        "rotated child centroid y={cy} (expected ≈180)",
    );
}

#[test]
fn has_text_content_inline() {
    let style = ComputedStyle::default();
    let lb = LayoutBox::new(BoxType::Inline, style, None);
    assert!(has_text_content(&lb));
}

#[test]
fn has_text_content_nested() {
    let style = ComputedStyle::default();
    let inner = LayoutBox::new(BoxType::Inline, style.clone(), None);
    let mut outer = LayoutBox::new(BoxType::Block, style, None);
    outer.children.push(inner);
    assert!(has_text_content(&outer));
}

#[test]
fn has_text_content_empty_block() {
    let style = ComputedStyle::default();
    let lb = LayoutBox::new(BoxType::Block, style, None);
    assert!(!has_text_content(&lb));
}

#[test]
fn horizontal_rule_painted() {
    let mut backend = MockBackend::new();
    let style = ComputedStyle {
        border_top_color: Color::rgb(128, 128, 128),
        ..Default::default()
    };

    let mut lb = LayoutBox::new(
        BoxType::Replaced(ReplacedContent::HorizontalRule),
        style,
        Some(0),
    );
    lb.dimensions.content = Rect {
        x: 0.0,
        y: 50.0,
        width: 480.0,
        height: 1.0,
    };
    let link_map = HashMap::new();

    paint(&lb, &mut backend, test_vp(), &link_map).unwrap();

    assert_eq!(backend.fill_rect_count(), 1);
    if let DrawCall::FillRect { w, h, color, .. } = &backend.calls[0] {
        assert_eq!(*w, 480);
        assert_eq!(*h, 1);
        assert_eq!(*color, Color::rgb(128, 128, 128));
    }
}

#[test]
fn static_position_no_stacking_context() {
    let style = ComputedStyle::default();
    let lb = LayoutBox::new(BoxType::Block, style, None);
    assert!(!creates_stacking_context(&lb));
}

#[test]
fn positioned_with_z_index_creates_stacking_context() {
    let style = ComputedStyle {
        position: Position::Relative,
        z_index: 1,
        z_index_auto: false,
        ..Default::default()
    };
    let lb = LayoutBox::new(BoxType::Block, style, None);
    assert!(creates_stacking_context(&lb));
}

#[test]
fn opacity_creates_stacking_context() {
    let style = ComputedStyle {
        opacity: 0.5,
        ..Default::default()
    };
    let lb = LayoutBox::new(BoxType::Block, style, None);
    assert!(creates_stacking_context(&lb));
}

#[test]
fn transform_creates_stacking_context() {
    let style = ComputedStyle {
        transforms: vec![TransformFunction::Translate(10.0, 0.0)],
        ..Default::default()
    };
    let lb = LayoutBox::new(BoxType::Block, style, None);
    assert!(creates_stacking_context(&lb));
}

#[test]
fn positioned_z_index_auto_no_stacking_context() {
    let style = ComputedStyle {
        position: Position::Relative,
        ..Default::default()
    };
    let lb = LayoutBox::new(BoxType::Block, style, None);
    assert!(!creates_stacking_context(&lb));
}

#[test]
fn mix_blend_mode_triggers_compositing_layer() {
    let style = ComputedStyle {
        mix_blend_mode: crate::css::values::types::BlendMode::Multiply,
        ..Default::default()
    };
    let lb = LayoutBox::new(BoxType::Block, style, None);
    assert!(creates_stacking_context(&lb));
    assert!(creates_compositing_layer(&lb));
}

#[test]
fn backdrop_filter_triggers_compositing_layer() {
    let style = ComputedStyle {
        backdrop_filters: vec![crate::css::values::FilterFunction::Blur(4.0)],
        ..Default::default()
    };
    let lb = LayoutBox::new(BoxType::Block, style, None);
    assert!(creates_stacking_context(&lb));
    assert!(creates_compositing_layer(&lb));
}

#[test]
fn box_level_filter_triggers_compositing_layer() {
    let style = ComputedStyle {
        filters: vec![crate::css::values::FilterFunction::Grayscale(1.0)],
        ..Default::default()
    };
    let lb = LayoutBox::new(BoxType::Block, style, None);
    assert!(creates_stacking_context(&lb));
    assert!(creates_compositing_layer(&lb));
}

#[test]
fn isolation_isolate_triggers_compositing_layer() {
    let style = ComputedStyle {
        isolation: crate::css::values::types::Isolation::Isolate,
        ..Default::default()
    };
    let lb = LayoutBox::new(BoxType::Block, style, None);
    assert!(creates_stacking_context(&lb));
    assert!(creates_compositing_layer(&lb));
}

#[test]
fn will_change_triggers_compositing_layer() {
    let style = ComputedStyle {
        will_change_promotes_layer: true,
        ..Default::default()
    };
    let lb = LayoutBox::new(BoxType::Block, style, None);
    assert!(creates_stacking_context(&lb));
    assert!(creates_compositing_layer(&lb));
}

#[test]
fn mask_image_triggers_compositing_layer() {
    use crate::css::values::types::{GradientDirection, GradientStop, LinearGradient};
    let style = ComputedStyle {
        mask_image: crate::css::values::BackgroundImage::Gradient(LinearGradient {
            direction: GradientDirection::ToBottom,
            repeating: false,
            stops: vec![
                GradientStop {
                    color: Color::rgba(255, 255, 255, 255),
                    position: 0.0,
                },
                GradientStop {
                    color: Color::rgba(255, 255, 255, 0),
                    position: 1.0,
                },
            ],
        }),
        ..Default::default()
    };
    let lb = LayoutBox::new(BoxType::Block, style, None);
    assert!(
        creates_stacking_context(&lb),
        "mask-image must force a stacking context",
    );
    assert!(
        creates_compositing_layer(&lb),
        "mask-image must force an offscreen compositing layer",
    );
}

#[test]
fn plain_opacity_stays_on_fast_path() {
    let style = ComputedStyle {
        opacity: 0.5,
        ..Default::default()
    };
    let lb = LayoutBox::new(BoxType::Block, style, None);
    assert!(creates_stacking_context(&lb));
    assert!(
        !creates_compositing_layer(&lb),
        "plain opacity must not allocate a render target",
    );
}

#[test]
fn positioned_z_index_zero_explicit_creates_stacking_context() {
    let style = ComputedStyle {
        position: Position::Relative,
        z_index: 0,
        z_index_auto: false,
        ..Default::default()
    };
    let lb = LayoutBox::new(BoxType::Block, style, None);
    assert!(creates_stacking_context(&lb));
}

#[test]
fn stacking_context_z_order() {
    let mut backend = MockBackend::new();
    let link_map = HashMap::new();

    let root_style = ComputedStyle {
        background_color: Color::rgba(0, 0, 0, 0),
        ..Default::default()
    };
    let mut root = make_block(0.0, 0.0, 480.0, 272.0, root_style);

    let style_a = ComputedStyle {
        background_color: Color::rgb(255, 0, 0),
        position: Position::Relative,
        z_index: 2,
        z_index_auto: false,
        ..Default::default()
    };
    let child_a = make_block(10.0, 10.0, 50.0, 50.0, style_a);

    let style_b = ComputedStyle {
        background_color: Color::rgb(0, 255, 0),
        position: Position::Relative,
        z_index: 1,
        z_index_auto: false,
        ..Default::default()
    };
    let child_b = make_block(10.0, 70.0, 50.0, 50.0, style_b);

    root.children.push(child_a);
    root.children.push(child_b);

    paint(&root, &mut backend, test_vp(), &link_map).unwrap();

    let fill_calls: Vec<_> = backend
        .calls
        .iter()
        .filter_map(|c| {
            if let DrawCall::FillRect { color, .. } = c {
                Some(*color)
            } else {
                None
            }
        })
        .collect();

    assert!(fill_calls.len() >= 2, "should have at least 2 fill rects");
    let green_idx = fill_calls.iter().position(|c| *c == Color::rgb(0, 255, 0));
    let red_idx = fill_calls.iter().position(|c| *c == Color::rgb(255, 0, 0));
    assert!(
        green_idx.is_some() && red_idx.is_some(),
        "both colors should be painted",
    );
    assert!(
        green_idx.expect("green") < red_idx.expect("red"),
        "z-index=1 (green) should be painted before z-index=2 (red)",
    );
}

#[test]
fn css21_painting_order_negative_normal_positioned_positive() {
    let mut backend = MockBackend::new();
    let link_map = HashMap::new();

    let root_style = ComputedStyle {
        background_color: Color::rgba(0, 0, 0, 0),
        ..Default::default()
    };
    let mut root = make_block(0.0, 0.0, 480.0, 272.0, root_style);

    let style_neg = ComputedStyle {
        background_color: Color::rgb(0, 0, 255),
        position: Position::Relative,
        z_index: -1,
        z_index_auto: false,
        ..Default::default()
    };
    let child_neg = make_block(10.0, 10.0, 50.0, 50.0, style_neg);

    let style_normal = ComputedStyle {
        background_color: Color::rgb(255, 255, 255),
        ..Default::default()
    };
    let child_normal = make_block(10.0, 70.0, 50.0, 50.0, style_normal);

    let style_auto = ComputedStyle {
        background_color: Color::rgb(255, 255, 0),
        position: Position::Relative,
        ..Default::default()
    };
    let child_auto = make_block(10.0, 130.0, 50.0, 50.0, style_auto);

    let style_pos = ComputedStyle {
        background_color: Color::rgb(255, 0, 0),
        position: Position::Relative,
        z_index: 1,
        z_index_auto: false,
        ..Default::default()
    };
    let child_pos = make_block(10.0, 190.0, 50.0, 50.0, style_pos);

    root.children.push(child_pos);
    root.children.push(child_normal);
    root.children.push(child_neg);
    root.children.push(child_auto);

    paint(&root, &mut backend, test_vp(), &link_map).unwrap();

    let fill_calls: Vec<_> = backend
        .calls
        .iter()
        .filter_map(|c| {
            if let DrawCall::FillRect { color, .. } = c {
                Some(*color)
            } else {
                None
            }
        })
        .collect();

    let blue_idx = fill_calls
        .iter()
        .position(|c| *c == Color::rgb(0, 0, 255))
        .expect("blue (z=-1) should be painted");
    let white_idx = fill_calls
        .iter()
        .position(|c| *c == Color::rgb(255, 255, 255))
        .expect("white (normal) should be painted");
    let yellow_idx = fill_calls
        .iter()
        .position(|c| *c == Color::rgb(255, 255, 0))
        .expect("yellow (auto) should be painted");
    let red_idx = fill_calls
        .iter()
        .position(|c| *c == Color::rgb(255, 0, 0))
        .expect("red (z=1) should be painted");

    assert!(
        blue_idx < white_idx,
        "negative z-index (blue) should paint before normal flow (white)",
    );
    assert!(
        white_idx < yellow_idx,
        "normal flow (white) should paint before positioned-auto (yellow)",
    );
    assert!(
        yellow_idx < red_idx,
        "positioned-auto (yellow) should paint before positive z-index (red)",
    );
}

#[test]
fn preserve_3d_explicit_z_index_opts_out_of_z_sort() {
    // Inside a preserve-3d parent, a child with an explicit
    // z-index opts out of the 3D Z-sort and participates in
    // the regular CSS 2.1 stacking tiers instead.
    let mut backend = MockBackend::new();

    let a_style = ComputedStyle {
        background_color: Color::rgb(0, 255, 0),
        transforms: vec![TransformFunction::TranslateZ(100.0)],
        ..Default::default()
    };
    let child_a = make_block(10.0, 10.0, 50.0, 50.0, a_style);

    let b_style = ComputedStyle {
        background_color: Color::rgb(255, 0, 0),
        transforms: vec![TransformFunction::TranslateZ(-100.0)],
        ..Default::default()
    };
    let child_b = make_block(10.0, 70.0, 50.0, 50.0, b_style);

    let c_style = ComputedStyle {
        background_color: Color::rgb(0, 0, 255),
        position: Position::Relative,
        z_index: 5,
        z_index_auto: false,
        ..Default::default()
    };
    let child_c = make_block(10.0, 130.0, 50.0, 50.0, c_style);

    let parent_style = ComputedStyle {
        transform_style: TransformStyle::Preserve3d,
        ..Default::default()
    };
    let mut parent = make_block(0.0, 0.0, 200.0, 200.0, parent_style);
    parent.children.push(child_a);
    parent.children.push(child_b);
    parent.children.push(child_c);

    let gparent_style = ComputedStyle {
        perspective: Some(800.0),
        ..Default::default()
    };
    let mut gparent = make_block(0.0, 0.0, 400.0, 400.0, gparent_style);
    gparent.children.push(parent);

    paint(&gparent, &mut backend, test_vp(), &HashMap::new()).unwrap();

    let fills: Vec<Color> = backend
        .calls
        .iter()
        .filter_map(|c| match c {
            DrawCall::FillRect { color, .. } => Some(*color),
            DrawCall::FillPolygon { color, .. } => Some(*color),
            _ => None,
        })
        .collect();

    let blue_idx = fills
        .iter()
        .position(|c| *c == Color::rgb(0, 0, 255))
        .expect("blue (z-index:5) should paint");
    let red_idx = fills
        .iter()
        .position(|c| *c == Color::rgb(255, 0, 0))
        .expect("red (back) should paint");
    let green_idx = fills
        .iter()
        .position(|c| *c == Color::rgb(0, 255, 0))
        .expect("green (front) should paint");

    assert!(
        red_idx < green_idx,
        "back child (red, translateZ(-100)) must paint before \
         front child (green, translateZ(+100)): red={red_idx}, green={green_idx}",
    );
    assert!(
        blue_idx > green_idx,
        "explicit z-index child (blue, z-index:5) must paint after \
         Z-sorted children: blue={blue_idx}, green={green_idx}",
    );
}

// -------------------------------------------------------------------
// Divergences the record path used to have from the old immediate
// painter (found by re-blessing the goldens through record + replay).
// -------------------------------------------------------------------

fn make_text(x: f32, y: f32, text: &str, style: ComputedStyle) -> LayoutBox {
    let mut lb = LayoutBox::new(BoxType::Inline, style, Some(1));
    lb.text = Some(text.to_string());
    lb.dimensions.content = Rect {
        x,
        y,
        width: 6.0 * text.len() as f32,
        height: 10.0,
    };
    lb
}

#[test]
fn newline_only_text_run_is_not_drawn() {
    let mut backend = MockBackend::new();
    let mut root = make_block(0.0, 0.0, 200.0, 40.0, ComputedStyle::default());
    root.children
        .push(make_text(0.0, 0.0, "\n", ComputedStyle::default()));
    root.children
        .push(make_text(0.0, 12.0, "hi", ComputedStyle::default()));
    paint(&root, &mut backend, test_vp(), &HashMap::new()).unwrap();
    assert!(backend.has_text("hi"));
    assert!(
        !backend.has_text("\n"),
        "a bare newline run must not reach the backend (draws as tofu)"
    );
}

#[test]
fn translucent_inline_background_painted_once() {
    let mut backend = MockBackend::new();
    let bg = Color::rgba(255, 0, 0, 128);
    let style = ComputedStyle {
        background_color: bg,
        ..Default::default()
    };
    let mut root = make_block(0.0, 0.0, 200.0, 40.0, ComputedStyle::default());
    root.children.push(make_text(10.0, 10.0, "mark", style));
    paint(&root, &mut backend, test_vp(), &HashMap::new()).unwrap();
    let n = backend
        .calls
        .iter()
        .filter(|c| matches!(c, DrawCall::FillRect { color, .. } if *color == bg))
        .count();
    assert_eq!(n, 1, "inline background must not be double-blended");
}

#[test]
fn dotted_underline_keeps_its_style() {
    use crate::css::values::types::{TextDecoration, TextDecorationLine, TextDecorationStyle};
    let mut backend = MockBackend::new();
    let style = ComputedStyle {
        text_decoration: TextDecoration {
            line: TextDecorationLine::UNDERLINE,
            style: TextDecorationStyle::Dotted,
            color: Some(Color::rgb(0, 0, 255)),
        },
        ..Default::default()
    };
    let mut root = make_block(0.0, 0.0, 200.0, 40.0, ComputedStyle::default());
    root.children.push(make_text(10.0, 10.0, "abcdef", style));
    paint(&root, &mut backend, test_vp(), &HashMap::new()).unwrap();
    let dots: Vec<u32> = backend
        .calls
        .iter()
        .filter_map(|c| match c {
            DrawCall::FillRect { w, color, .. } if *color == Color::rgb(0, 0, 255) => Some(*w),
            _ => None,
        })
        .collect();
    assert!(
        dots.len() > 1,
        "dotted underline must be dots, got {dots:?}"
    );
    assert!(dots.iter().all(|w| *w == 1), "dots are 1 px wide: {dots:?}");
}

#[test]
fn translate_moves_the_elements_own_background() {
    // `transform: translate()` applies to the element itself, not just
    // its descendants (the `translate(-50%, -50%)` modal-centering
    // idiom depends on it).
    let mut backend = MockBackend::new();
    let style = ComputedStyle {
        background_color: Color::rgb(1, 2, 3),
        transforms: vec![TransformFunction::Translate(30.0, 20.0)],
        ..Default::default()
    };
    let lb = make_block(10.0, 10.0, 50.0, 40.0, style);
    paint(&lb, &mut backend, test_vp(), &HashMap::new()).unwrap();
    let rect = backend
        .calls
        .iter()
        .find_map(|c| match c {
            DrawCall::FillRect { x, y, color, .. } if *color == Color::rgb(1, 2, 3) => {
                Some((*x, *y))
            },
            _ => None,
        })
        .expect("background painted");
    assert_eq!(rect, (40, 30));
}

#[test]
fn rotate_applies_to_the_elements_own_background() {
    let mut backend = MockBackend::new();
    let style = ComputedStyle {
        background_color: Color::rgb(9, 9, 9),
        transforms: vec![TransformFunction::Rotate(45.0)],
        ..Default::default()
    };
    let lb = make_block(100.0, 50.0, 80.0, 40.0, style);
    paint(&lb, &mut backend, test_vp(), &HashMap::new()).unwrap();
    let quad = backend
        .polygon_calls()
        .into_iter()
        .find_map(|c| match c {
            DrawCall::FillPolygon { points, color } if *color == Color::rgb(9, 9, 9) => {
                Some(points.clone())
            },
            _ => None,
        })
        .expect("rotated element paints its own background as a quad");
    let cx = quad.iter().map(|p| p.0).sum::<i32>() as f32 / 4.0;
    let cy = quad.iter().map(|p| p.1).sum::<i32>() as f32 / 4.0;
    assert!(
        (cx - 140.0).abs() < 2.0 && (cy - 70.0).abs() < 2.0,
        "centroid ({cx}, {cy})"
    );
}

// -------------------------------------------------------------------
// SVG / canvas are display items, painted in paint order
// -------------------------------------------------------------------

const SVG_RED: Color = Color::rgb(200, 0, 0);

/// A replaced `<svg>` box at `(x, y)` whose single rect fills it in red.
fn make_svg(x: f32, y: f32, w: f32, h: f32) -> LayoutBox {
    use crate::svg::{SvgElement, SvgPaint, SvgShape};
    let element = SvgElement {
        width: w,
        height: h,
        viewbox: None,
        shapes: vec![SvgShape::Rect {
            x: 0.0,
            y: 0.0,
            width: w,
            height: h,
            fill: SvgPaint::Color(SVG_RED),
            stroke: SvgPaint::None,
            stroke_width: 0.0,
            rx: 0.0,
            opacity: 1.0,
        }],
        defs: Default::default(),
    };
    let replaced = ReplacedContent::Svg {
        element: std::rc::Rc::new(element),
    };
    let mut lb = LayoutBox::new(
        BoxType::Replaced(replaced),
        ComputedStyle::default(),
        Some(7),
    );
    lb.dimensions.content = Rect {
        x,
        y,
        width: w,
        height: h,
    };
    lb
}

fn first_fill_index(backend: &MockBackend, color: Color) -> Option<usize> {
    backend
        .calls
        .iter()
        .position(|c| matches!(c, DrawCall::FillRect { color: c2, .. } if *c2 == color))
}

#[test]
fn svg_paints_beneath_a_later_positioned_overlay() {
    // A modal / dropdown overlay (positioned, z-index 1) painted after
    // an inline SVG icon must cover it. The old post-replay pass drew
    // every SVG on top of everything.
    let overlay_blue = Color::rgb(0, 0, 200);
    let mut root = make_block(0.0, 0.0, 200.0, 200.0, ComputedStyle::default());
    root.children.push(make_svg(10.0, 10.0, 40.0, 40.0));
    let overlay = ComputedStyle {
        background_color: overlay_blue,
        position: Position::Absolute,
        z_index: 1,
        z_index_auto: false,
        ..Default::default()
    };
    root.children
        .push(make_block(0.0, 0.0, 200.0, 200.0, overlay));

    let mut backend = MockBackend::new();
    paint(&root, &mut backend, test_vp(), &HashMap::new()).unwrap();
    let svg_at = first_fill_index(&backend, SVG_RED).expect("svg painted");
    let overlay_at = first_fill_index(&backend, overlay_blue).expect("overlay painted");
    assert!(
        svg_at < overlay_at,
        "svg (call {svg_at}) must paint before the overlay (call {overlay_at})"
    );
}

#[test]
fn svg_follows_nested_scroll_container_offset() {
    // An SVG inside a scrolled `overflow: auto` box draws at its
    // scrolled position, not its unscrolled layout position.
    let scroller_style = ComputedStyle {
        overflow: crate::css::values::Overflow::Auto,
        ..Default::default()
    };
    let mut scroller = make_block(0.0, 0.0, 100.0, 100.0, scroller_style);
    scroller.node = Some(5);
    scroller.children.push(make_svg(0.0, 50.0, 20.0, 20.0));

    let mut dl = display_list::DisplayList::new();
    let nested: HashMap<NodeId, (f32, f32)> = [(5, (0.0, 30.0))].into_iter().collect();
    build_display_list(&scroller, test_vp(), &HashMap::new(), &mut dl, &nested);
    let mut backend = MockBackend::new();
    dl.replay(&mut backend, 0, 0, Some((0, 0, 480, 272)))
        .unwrap();

    let y = backend
        .calls
        .iter()
        .find_map(|c| match c {
            DrawCall::FillRect { y, color, .. } if *color == SVG_RED => Some(*y),
            _ => None,
        })
        .expect("svg painted");
    assert_eq!(
        y, 20,
        "svg must be shifted up by the container's 30 px scroll"
    );
}

/// Regression: `repeating-linear-gradient(red 0%, blue 1e-9%)` asked
/// for ~4e9 repetitions and `box-shadow: inset 0 0 2e9px` for ~2e9
/// rings; both loops spun for minutes. They now record in bounded time.
#[test]
fn degenerate_gradient_and_inset_shadow_record_in_bounded_time() {
    use crate::css::values::types::{BoxShadow, GradientDirection, GradientStop, LinearGradient};
    let style = ComputedStyle {
        background_image: crate::css::values::BackgroundImage::Gradient(LinearGradient {
            direction: GradientDirection::ToBottom,
            repeating: true,
            stops: vec![
                GradientStop {
                    color: Color::rgb(255, 0, 0),
                    position: 0.0,
                },
                GradientStop {
                    color: Color::rgb(0, 0, 255),
                    position: 1e-11,
                },
            ],
        }),
        box_shadow: vec![BoxShadow {
            offset_x: 0.0,
            offset_y: 0.0,
            blur: 2e9,
            spread: 0.0,
            color: Color::rgb(0, 0, 0),
            inset: true,
        }],
        ..Default::default()
    };
    let root = make_block(0.0, 0.0, 100.0, 100.0, style);
    let start = std::time::Instant::now();
    let mut dl = display_list::DisplayList::new();
    build_display_list(&root, test_vp(), &HashMap::new(), &mut dl, &HashMap::new());
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
    assert!(dl.len() < 10_000, "{} items", dl.len());
}

/// Regression: children of a scrolled `overflow: auto` box were culled
/// against the container's clip in unscrolled layout coordinates, so
/// content scrolled into view (layout y 150, container 100 px tall,
/// scrolled by 120) was never painted.
#[test]
fn content_scrolled_into_a_nested_container_is_painted() {
    let green = Color::rgb(0, 200, 0);
    let scroller_style = ComputedStyle {
        overflow: crate::css::values::Overflow::Auto,
        ..Default::default()
    };
    let mut scroller = make_block(0.0, 0.0, 100.0, 100.0, scroller_style);
    scroller.node = Some(5);
    let child_style = ComputedStyle {
        background_color: green,
        ..Default::default()
    };
    scroller
        .children
        .push(make_block(0.0, 150.0, 100.0, 40.0, child_style));

    let mut dl = display_list::DisplayList::new();
    let nested: HashMap<NodeId, (f32, f32)> = [(5, (0.0, 120.0))].into_iter().collect();
    build_display_list(&scroller, test_vp(), &HashMap::new(), &mut dl, &nested);
    let mut backend = MockBackend::new();
    dl.replay(&mut backend, 0, 0, None).unwrap();

    let y = backend.calls.iter().find_map(|c| match c {
        DrawCall::FillRect { y, color, .. } if *color == green => Some(*y),
        _ => None,
    });
    assert_eq!(y, Some(30), "child drawn at its scrolled position");
}

#[test]
fn hidden_svg_is_not_painted() {
    let mut svg = make_svg(10.0, 10.0, 40.0, 40.0);
    svg.style.visibility = crate::css::values::Visibility::Hidden;
    let mut backend = MockBackend::new();
    paint(&svg, &mut backend, test_vp(), &HashMap::new()).unwrap();
    assert_eq!(first_fill_index(&backend, SVG_RED), None);
}

#[test]
fn canvas_is_recorded_in_paint_order_and_replays_live_state() {
    let state = std::rc::Rc::new(std::cell::RefCell::new(crate::canvas::CanvasState::new(
        10, 10,
    )));
    let replaced = ReplacedContent::Canvas {
        state: std::rc::Rc::clone(&state),
    };
    let mut canvas = LayoutBox::new(BoxType::Replaced(replaced), ComputedStyle::default(), None);
    canvas.dimensions.content = Rect {
        x: 0.0,
        y: 0.0,
        width: 10.0,
        height: 10.0,
    };
    let mut dl = display_list::DisplayList::new();
    build_display_list(
        &canvas,
        test_vp(),
        &HashMap::new(),
        &mut dl,
        &HashMap::new(),
    );

    // Draw into the canvas after recording: the cached display list
    // shares the state, so replay shows the new command.
    state
        .borrow_mut()
        .commands
        .push(crate::canvas::CanvasCommand::FillRect {
            x: 0.0,
            y: 0.0,
            w: 5.0,
            h: 5.0,
            color: SVG_RED,
        });
    let mut backend = MockBackend::new();
    dl.replay(&mut backend, 0, 0, None).unwrap();
    assert!(first_fill_index(&backend, SVG_RED).is_some());
}

#[test]
fn compositing_layer_bounds_are_screen_space_under_scroll() {
    // The layer bounds must subtract the scroll like every other item;
    // they used to be layout-space, so on a scrolled page the render
    // target sat `scroll_y` px below its contents.
    let style = ComputedStyle {
        isolation: crate::css::values::types::Isolation::Isolate,
        background_color: Color::rgb(1, 1, 1),
        ..Default::default()
    };
    let lb = make_block(20.0, 500.0, 100.0, 40.0, style);
    let vp = PaintViewport {
        scroll_y: 400.0,
        ..test_vp()
    };
    let mut dl = display_list::DisplayList::new();
    build_display_list(&lb, vp, &HashMap::new(), &mut dl, &HashMap::new());
    let bounds = dl
        .items()
        .iter()
        .find_map(|i| match i {
            display_list::DisplayItem::PushCompositingLayer { bounds, .. } => Some(*bounds),
            _ => None,
        })
        .expect("isolation opens a compositing layer");
    assert_eq!((bounds.x, bounds.y), (20.0, 100.0));
}

#[test]
fn sticky_top_pins_to_the_viewport_not_the_screen() {
    // The content viewport starts below the browser chrome (y = 28).
    // A `top: 0` sticky header scrolled past must pin at the viewport
    // top (28), not at screen y 0 under the chrome — both when recorded
    // and when a cached list is replayed for a further scroll.
    let bg = Color::rgb(7, 7, 7);
    let style = ComputedStyle {
        position: Position::Sticky,
        top: crate::css::values::Dimension::Px(0.0),
        background_color: bg,
        ..Default::default()
    };
    let sticky = make_block(0.0, 100.0, 200.0, 20.0, style);
    let mut root = make_block(0.0, 0.0, 200.0, 2000.0, ComputedStyle::default());
    root.children.push(sticky);
    let vp = PaintViewport {
        y: 28,
        scroll_y: 150.0,
        ..test_vp()
    };
    let fill_y = |backend: &MockBackend| {
        backend.calls.iter().find_map(|c| match c {
            DrawCall::FillRect { y, color, .. } if *color == bg => Some(*y),
            _ => None,
        })
    };

    let mut dl = display_list::DisplayList::new();
    build_display_list(&root, vp, &HashMap::new(), &mut dl, &HashMap::new());
    let mut backend = MockBackend::new();
    dl.replay(&mut backend, 0, 0, None).unwrap();
    assert_eq!(fill_y(&backend), Some(28), "recorded position");

    let mut backend = MockBackend::new();
    dl.replay(&mut backend, 0, -40, None).unwrap();
    assert_eq!(
        fill_y(&backend),
        Some(28),
        "replayed after 40 px more scroll"
    );
}

/// A red block with `filter: invert(1)`, recorded and replayed into
/// `backend`: the colors of every `FillRect` the replay issued.
fn filtered_block_fill_colors(backend: &mut oasis_test_backend::RecordingBackend) -> Vec<Color> {
    let style = ComputedStyle {
        background_color: Color::rgb(255, 0, 0),
        filters: vec![crate::css::values::FilterFunction::Invert(1.0)],
        ..Default::default()
    };
    let lb = make_block(10.0, 20.0, 100.0, 50.0, style);
    paint(&lb, backend, test_vp(), &HashMap::new()).unwrap();
    backend.fill_colors()
}

/// Regression: box-level `filter` used to be baked into the recorded
/// colors *and* run per pixel on the layer readback, so `invert(1)`
/// cancelled itself out on render-target backends. With readback the
/// drawn color stays raw (the per-pixel chain does the filtering).
#[test]
fn box_filter_not_baked_into_colors_when_layer_readback_runs() {
    let mut backend = oasis_test_backend::RecordingBackend::new(480, 272);
    let colors = filtered_block_fill_colors(&mut backend);
    assert!(
        backend
            .commands()
            .iter()
            .any(|c| matches!(c, oasis_test_backend::DrawCommand::BindRenderTarget { .. })),
        "filtered box must draw into a render target"
    );
    assert!(
        colors.contains(&Color::rgb(255, 0, 0)),
        "raw color: {colors:?}"
    );
    assert!(
        !colors.contains(&Color::rgb(0, 255, 255)),
        "double filter: {colors:?}"
    );
}

/// Without render targets the layer falls back to opacity stacking and
/// the filter degrades to the per-color approximation, applied once.
#[test]
fn box_filter_approximated_per_color_without_render_targets() {
    let mut backend = oasis_test_backend::RecordingBackend::new(480, 272);
    backend.disable_render_targets();
    let colors = filtered_block_fill_colors(&mut backend);
    assert!(
        colors.contains(&Color::rgb(0, 255, 255)),
        "inverted: {colors:?}"
    );
    assert!(
        !colors.contains(&Color::rgb(255, 0, 0)),
        "unfiltered: {colors:?}"
    );
}

/// The dirty-rect replay never uses render targets, so it applies the
/// per-color approximation to everything inside the filtered layer
/// (descendants included), innermost layer first.
#[test]
fn dirty_replay_approximates_nested_layer_filters() {
    use crate::css::values::FilterFunction;
    use crate::paint::display_list::{DisplayItem, DisplayList};
    let bounds = Rect {
        x: 0.0,
        y: 0.0,
        width: 100.0,
        height: 100.0,
    };
    let layer = |filters| DisplayItem::PushCompositingLayer {
        bounds,
        opacity: 1.0,
        blend: crate::css::values::types::BlendMode::Normal,
        filters,
        mask: None,
    };
    let mut dl = DisplayList::new();
    // Outer: grayscale; inner: invert. Red -> cyan (invert) -> gray.
    dl.push(layer(vec![FilterFunction::Grayscale(1.0)]));
    dl.push(layer(vec![FilterFunction::Invert(1.0)]));
    dl.push(DisplayItem::FillRect {
        x: 1,
        y: 1,
        w: 10,
        h: 10,
        color: Color::rgb(255, 0, 0),
        node_id: None,
    });
    dl.push(DisplayItem::PopCompositingLayer);
    dl.push(DisplayItem::PopCompositingLayer);
    let mut backend = oasis_test_backend::RecordingBackend::new(480, 272);
    dl.replay_dirty(&mut backend, &bounds, 0, 0, None).unwrap();
    let expected = filters::apply_filters(
        filters::apply_filters(Color::rgb(255, 0, 0), &[FilterFunction::Invert(1.0)]),
        &[FilterFunction::Grayscale(1.0)],
    );
    assert_eq!(backend.fill_colors(), vec![expected]);
}

/// Regression: the recorder leaves `opacity` to the layer, but the
/// replay `Gradient` arm ignored it, so a translucent element's linear
/// gradient painted fully opaque.
#[test]
fn gradient_honours_layer_opacity_on_both_replay_paths() {
    use crate::paint::display_list::{DisplayItem, DisplayList};
    use oasis_types::backend::GradientStyle;
    let mut dl = DisplayList::new();
    dl.push(DisplayItem::PushLayer { opacity: 0.5 });
    dl.push(DisplayItem::Gradient {
        x: 0,
        y: 0,
        w: 4,
        h: 4,
        style: GradientStyle::Vertical {
            top: Color::rgb(255, 0, 0),
            bottom: Color::rgb(0, 0, 255),
        },
    });
    dl.push(DisplayItem::PopLayer);
    let bounds = Rect {
        x: 0.0,
        y: 0.0,
        width: 4.0,
        height: 4.0,
    };
    let mut full = oasis_test_backend::RecordingBackend::new(480, 272);
    dl.replay(&mut full, 0, 0, None).unwrap();
    let mut dirty = oasis_test_backend::RecordingBackend::new(480, 272);
    dl.replay_dirty(&mut dirty, &bounds, 0, 0, None).unwrap();
    for backend in [&full, &dirty] {
        let colors = backend.fill_colors();
        assert!(!colors.is_empty(), "gradient drew nothing");
        assert!(colors.iter().all(|c| c.a == 128), "alpha: {colors:?}");
    }
}
