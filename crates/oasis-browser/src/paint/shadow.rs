//! `box-shadow`: a blurred box as a few rings of one opacity each.

use crate::css::values::BoxShadow;
use crate::paint::region::{self, ClipBox, Corners};

/// Most rings a blurred edge is made of.
const RINGS: f32 = 12.0;
/// Larger blurs are cut down to this.
const MAX_BLUR: f32 = 256.0;

/// The pixels of `shadow`, thrown by a box with corners of `radius`, with
/// the part of the opacity they get; no pixel is in there twice. `area` is
/// the border box, or the padding box of an `inset` shadow. An outer shadow
/// is not drawn under the box, an inset one only inside.
pub(crate) fn rects(
    area: ClipBox,
    radius: f32,
    shadow: &BoxShadow,
    mut draw: impl FnMut(ClipBox, f32),
) {
    let limit = |v: f32| v.clamp(-1e6, 1e6);
    let spread = limit(shadow.spread) as i32 * if shadow.inset { -1 } else { 1 };
    let blur = shadow.blur.clamp(0.0, MAX_BLUR);
    let offset = (limit(shadow.offset_x) as i32, limit(shadow.offset_y) as i32);
    let edge = (
        area.0.saturating_add(offset.0),
        area.1.saturating_add(offset.1),
        area.2,
        area.3,
    );
    let edge = grown(edge, spread);
    let shape = region::rounded(area, &corners(area, radius));
    let radius = if radius > 0.0 {
        (radius + spread as f32).max(0.0)
    } else {
        0.0
    };

    let mut emit = |parts: &[ClipBox], opacity: f32| {
        if opacity < 1.0 / 512.0 {
            return;
        }
        for part in parts {
            if shadow.inset {
                region::within(&shape, part).for_each(|r| draw(r, opacity));
            } else {
                without(*part, &shape, &mut |r| draw(r, opacity));
            }
        }
    };

    // How much of the shadow there is `d` outside of its edge: a box
    // blurred by a Gaussian of half the radius, narrow ones less.
    let sigma = (blur / 2.0).max(1e-3);
    let below = |x: f32| 1.0 / (1.0 + (-1.702 * x / sigma).exp());
    let across = |side: u32| 2.0 * below(side as f32 / 2.0) - 1.0;
    let peak = across(edge.2) * across(edge.3);
    let opacity = |d: f32| {
        let lit = peak * below(-d);
        if shadow.inset { 1.0 - lit } else { lit }
    };

    let reach = blur.ceil() as i32;
    let step = ((2.0 * blur / RINGS).ceil() as i32).max(1);
    let round = radius.max(blur);
    let mut d = reach;
    let mut contour = grown(edge, d);
    if shadow.inset {
        // All around the outermost ring.
        let inner = region::rounded(contour, &corners(contour, round + d as f32));
        without(area, &inner, &mut |r| emit(&[r], 1.0));
    }
    while d > -reach && contour.2 > 0 && contour.3 > 0 {
        let corners = corners(contour, round + d as f32);
        let middle = d as f32 - step as f32 / 2.0;
        for side in region::border_sides(contour, &corners, [step; 4]) {
            emit(&side, opacity(middle));
        }
        d -= step;
        contour = grown(contour, -step);
    }
    let core = region::rounded(contour, &corners(contour, round + d as f32));
    emit(&core, opacity(f32::NEG_INFINITY));
}

/// Four corners of `radius`, as far as they fit.
fn corners(area: ClipBox, radius: f32) -> Corners {
    let r = radius.min(area.2.min(area.3) as f32 / 2.0).max(0.0);
    [(r, r); 4]
}

/// A box with `by` more on each side; nothing once there is none left.
fn grown((x, y, w, h): ClipBox, by: i32) -> ClipBox {
    let side = |v: u32| (i64::from(v) + 2 * i64::from(by)).clamp(0, i64::from(i32::MAX)) as u32;
    (x.saturating_sub(by), y.saturating_sub(by), side(w), side(h))
}

/// What is left of `part` outside of `shape` (rows from the top down, one
/// rectangle each).
fn without(part: ClipBox, shape: &[ClipBox], draw: &mut dyn FnMut(ClipBox)) {
    let (x0, x1) = (part.0, part.0.saturating_add_unsigned(part.2));
    let end = part.1.saturating_add_unsigned(part.3);
    let mut y = part.1;
    let mut put = |x0: i32, y0: i32, x1: i32, y1: i32| {
        if x1 > x0 && y1 > y0 {
            draw((x0, y0, (x1 - x0) as u32, (y1 - y0) as u32));
        }
    };
    let first = shape.partition_point(|r| r.1.saturating_add_unsigned(r.3) <= y);
    for r in &shape[first..] {
        if r.1 >= end || y >= end {
            break;
        }
        put(x0, y, x1, r.1);
        let top = y.max(r.1);
        let bottom = end.min(r.1.saturating_add_unsigned(r.3));
        put(x0, top, x1.min(r.0), bottom);
        put(x0.max(r.0.saturating_add_unsigned(r.2)), top, x1, bottom);
        y = bottom;
    }
    put(x0, y, x1, end);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn shadow(offset: (f32, f32), blur: f32, spread: f32, inset: bool) -> BoxShadow {
        BoxShadow {
            offset_x: offset.0,
            offset_y: offset.1,
            blur,
            spread,
            color: oasis_types::backend::Color::BLACK,
            inset,
        }
    }

    /// The opacity of each pixel; panics when one is drawn twice.
    fn pixels(radius: f32, shadow: &BoxShadow) -> HashMap<(i32, i32), f32> {
        let mut out = HashMap::new();
        rects((0, 0, 40, 40), radius, shadow, |r, opacity| {
            for y in r.1..r.1 + r.3 as i32 {
                for x in r.0..r.0 + r.2 as i32 {
                    assert!(out.insert((x, y), opacity).is_none(), "({x}, {y}) twice");
                }
            }
        });
        out
    }

    #[test]
    fn sharp_shadows() {
        let at = pixels(0.0, &shadow((5.0, 0.0), 0.0, 2.0, false));
        // 44 x 44 from (3, -2), without what is under the box.
        assert_eq!(at.len(), 44 * 44 - 37 * 40);
        assert!(at.values().all(|a| *a > 0.99));
        assert!(at.contains_key(&(46, -2)) && !at.contains_key(&(2, -1)));
        // An inset ring of two pixels.
        let at = pixels(0.0, &shadow((0.0, 0.0), 0.0, 2.0, true));
        assert_eq!(at.len(), 40 * 40 - 36 * 36);
        assert!(at.contains_key(&(1, 20)) && !at.contains_key(&(2, 20)));
    }

    #[test]
    fn blurred_shadows_fade_out() {
        for (radius, inset) in [(0.0, false), (10.0, false), (0.0, true), (10.0, true)] {
            let at = pixels(radius, &shadow((0.0, 0.0), 12.0, 0.0, inset));
            let out = |d: i32| at.get(&(if inset { d } else { -1 - d }, 20)).copied();
            // Half of it at the edge, and less with each step away from it.
            let edge = out(0).expect("a shadow at the edge");
            assert!((0.35..=0.55).contains(&edge), "{edge}");
            let row: Vec<f32> = (0..12).filter_map(out).collect();
            assert!(row.is_sorted_by(|a, b| a >= b), "{row:?}");
            assert!(row.last().is_some_and(|a| *a < 0.1), "{row:?}");
            let inside = |p: &(i32, i32)| (0..40).contains(&p.0) && (0..40).contains(&p.1);
            assert!(at.keys().all(|p| inside(p) == inset || radius > 0.0));
        }
    }
}
