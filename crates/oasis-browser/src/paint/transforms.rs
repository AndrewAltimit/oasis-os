//! CSS transform / 3D / perspective helpers used by the paint pass.
//!
//! Pure functions for resolving `transform-origin` and
//! `perspective-origin` against an element's box and for building the
//! matrix of a `transform:` list.

use crate::css::values::types::{PerspectiveOrigin, TransformOrigin};
use crate::layout::box_model::{BoxType, LayoutBox, Rect};
use crate::transform::Matrix3d;

/// Resolve a CSS `transform-origin` against an element's border box.
///
/// Returns absolute pixel offsets `(ox, oy, oz)` from the
/// box's top-left corner. When `origin` is `None`, defaults to the
/// spec's `50% 50% 0` (box center, Z = 0).
fn resolve_transform_origin(origin: Option<&TransformOrigin>, content: &Rect) -> (f32, f32, f32) {
    match origin {
        None => (content.width / 2.0, content.height / 2.0, 0.0),
        Some(o) => {
            let ox = o.x_pct.map(|p| content.width * p).unwrap_or(o.x);
            let oy = o.y_pct.map(|p| content.height * p).unwrap_or(o.y);
            (ox, oy, o.z)
        },
    }
}

/// Resolve a CSS `perspective-origin` against an element's border box.
///
/// Defaults to the spec's `50% 50%` when `origin` is `None`.
pub(crate) fn resolve_perspective_origin(
    origin: Option<&PerspectiveOrigin>,
    container: &Rect,
) -> (f32, f32) {
    match origin {
        None => (container.width / 2.0, container.height / 2.0),
        Some(o) => {
            let ox = o.x_pct.map(|p| container.width * p).unwrap_or(o.x);
            let oy = o.y_pct.map(|p| container.height * p).unwrap_or(o.y);
            (ox, oy)
        },
    }
}

/// The matrix of an element's own `transform`, pivoting on its
/// `transform-origin`, for a border box shown at `border`. `None`
/// without one, and for inline boxes: a transform does not apply to them
/// (and their text carries a copy of its parent's style).
pub(crate) fn element_matrix(b: &LayoutBox, border: &Rect) -> Option<Matrix3d> {
    if b.style.transforms.is_empty() || matches!(b.box_type, BoxType::Inline) {
        return None;
    }
    let (ox, oy, oz) = resolve_transform_origin(b.style.transform_origin.as_ref(), border);
    Some(Matrix3d::from_css_transforms_3d(
        &b.style.transforms,
        border.x + ox,
        border.y + oy,
        oz,
        (border.width, border.height),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::values::TransformFunction;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect {
            x,
            y,
            width: w,
            height: h,
        }
    }

    #[test]
    fn transform_origin_defaults_to_box_center() {
        let (ox, oy, oz) = resolve_transform_origin(None, &rect(0.0, 0.0, 100.0, 60.0));
        assert_eq!(ox, 50.0);
        assert_eq!(oy, 30.0);
        assert_eq!(oz, 0.0);
    }

    #[test]
    fn perspective_origin_defaults_to_box_center() {
        let (ox, oy) = resolve_perspective_origin(None, &rect(0.0, 0.0, 200.0, 80.0));
        assert_eq!(ox, 100.0);
        assert_eq!(oy, 40.0);
    }

    #[test]
    fn only_boxes_have_a_matrix() {
        let style = crate::css::values::ComputedStyle {
            transforms: vec![TransformFunction::Translate(10.0, 20.0)],
            ..Default::default()
        };
        let content = rect(5.0, 5.0, 100.0, 100.0);
        let block = LayoutBox::new(BoxType::Block, style.clone(), None);
        let m = element_matrix(&block, &content).expect("transformed");
        assert_eq!(m.apply_point_3d(1.0, 2.0, 0.0), (11.0, 22.0, 0.0));
        let text = LayoutBox::new(BoxType::Inline, style, None);
        assert!(element_matrix(&text, &content).is_none());
    }
}
