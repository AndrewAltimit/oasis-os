//! Shapes to clip to, cut into rectangles.
//!
//! The one clip every backend has is a rectangle, so a shape (a rounded
//! box, a `clip-path`) is a list of them: bands of whole pixel rows, each
//! of one or more rectangles. Replay draws what reaches over the edge of
//! the shape once for each rectangle it touches.

use std::rc::Rc;

use oasis_types::rasterize::midpoint_row_extents;

use crate::css::values::{BorderRadius, ClipPath, ClipRadius};
use crate::layout::box_model::Rect;

/// `(x, y, w, h)` in whole pixels.
pub(crate) type ClipBox = (i32, i32, u32, u32);

/// The rectangles of a shape, from the top down. Those side by side have
/// the same height.
pub(crate) type Region = Rc<[ClipBox]>;

/// Most rows a shape is cut into; a larger one gets thicker rows.
const MAX_ROWS: i32 = 2048;
/// The same for a polygon, whose rows look at every corner of it.
const MAX_POLYGON_ROWS: i32 = 1024;

/// The horizontal and vertical radius of each corner, clockwise from the
/// top left one.
pub(crate) type Corners = [(f32, f32); 4];

/// Collects rows, joining equal ones.
#[derive(Default)]
struct Rows {
    out: Vec<ClipBox>,
    /// Where the last band starts in `out`.
    last: usize,
}

impl Rows {
    /// Add `h` rows from `y` on, covered from `x0` up to `x1` of each span.
    fn add(&mut self, y: i32, h: i32, spans: &[(i32, i32)]) {
        let spans = spans.iter().filter(|s| s.1 > s.0);
        let band = &mut self.out[self.last..];
        let same = !band.is_empty()
            && band.iter().all(|r| r.1 + r.3 as i32 == y)
            && band
                .iter()
                .map(|r| (r.0, r.0 + r.2 as i32))
                .eq(spans.clone().copied());
        if same {
            band.iter_mut().for_each(|r| r.3 += h as u32);
            return;
        }
        self.last = self.out.len();
        self.out
            .extend(spans.map(|s| (s.0, y, (s.1 - s.0) as u32, h as u32)));
    }
}

/// How many whole pixels a corner leaves out in each row, from the end of
/// the box on. (On a circular corner, what the backends' own rounded
/// rectangles do.)
struct Insets {
    rx: f32,
    ry: i32,
    rows: Vec<i32>,
}

impl Insets {
    fn new((rx, ry): (f32, f32)) -> Self {
        let r = ry as i32;
        let mut rows = Vec::new();
        if rx as i32 == r && (1..=MAX_ROWS).contains(&r) {
            rows.resize(r as usize + 1, 0);
            midpoint_row_extents(r, |from_middle, extent| {
                rows[(r - from_middle) as usize] = r - extent;
            });
        }
        Self { rx, ry: r, rows }
    }

    fn at(&self, from_edge: i32) -> i32 {
        if from_edge >= self.ry || self.rx < 1.0 {
            return 0;
        }
        if let Some(inset) = self.rows.get(from_edge as usize) {
            return *inset;
        }
        let up = (self.ry - from_edge) as f32 / self.ry as f32;
        (self.rx.floor() * (1.0 - (1.0 - up * up).max(0.0).sqrt())) as i32
    }
}

/// How far row `dy` of a box is in from its left and right side.
fn row_insets([tl, tr, br, bl]: &[Insets; 4], h: i32, dy: i32) -> (i32, i32) {
    let up = h - 1 - dy;
    (tl.at(dy).max(bl.at(up)), tr.at(dy).max(br.at(up)))
}

/// Call `row(dy, height)` for the rows of a box of height `h`: single ones
/// for the first `top` and the last `bottom`, one tall one between them.
fn each_row(h: i32, top: i32, bottom: i32, mut row: impl FnMut(i32, i32)) {
    let top = top.clamp(0, h);
    let bottom = bottom.clamp(0, h - top);
    let step = (top + bottom + MAX_ROWS - 1) / MAX_ROWS;
    let mut single = |from: i32, to: i32| {
        let mut dy = from;
        while dy < to {
            let height = step.min(to - dy);
            row(dy, height);
            dy += height;
        }
    };
    single(0, top);
    single(h - bottom, h);
    if h - bottom > top {
        row(top, h - bottom - top);
    }
}

/// A box with rounded corners.
pub(crate) fn rounded((x, y, w, h): ClipBox, corners: &Corners) -> Vec<ClipBox> {
    let (w, h) = (w as i32, h as i32);
    let [tl, tr, br, bl] = *corners;
    let mut rows = Vec::new();
    each_row(h, tl.1.max(tr.1) as i32, bl.1.max(br.1) as i32, |dy, n| {
        rows.push((dy, n));
    });
    rows.sort_unstable();
    let insets = corners.map(Insets::new);
    let mut out = Rows::default();
    for (dy, n) in rows {
        let (left, right) = row_insets(&insets, h, dy);
        out.add(y + dy, n, &[(x + left.min(w), x + w - right.min(w))]);
    }
    out.out
}

/// The corners inside a border of the given widths (top, right, bottom,
/// left).
pub(crate) fn inner_corners(corners: &Corners, [t, r, b, l]: [f32; 4]) -> Corners {
    let inset = |(rx, ry): (f32, f32), dx: f32, dy: f32| {
        let inner = ((rx - dx).max(0.0), (ry - dy).max(0.0));
        // (Square as soon as one side is.)
        if inner.0 == 0.0 || inner.1 == 0.0 {
            (0.0, 0.0)
        } else {
            inner
        }
    };
    let [tl, tr, br, bl] = *corners;
    [
        inset(tl, l, t),
        inset(tr, r, t),
        inset(br, r, b),
        inset(bl, l, b),
    ]
}

/// The border of a rounded box, of the given widths (top, right, bottom,
/// left): what is on each side, in the same order. Sides meet along the
/// lines from the outer corners to the inner ones.
pub(crate) fn border_sides(
    (x, y, w, h): ClipBox,
    corners: &Corners,
    widths: [i32; 4],
) -> [Vec<ClipBox>; 4] {
    let (w, h) = (w as i32, h as i32);
    let [t, r, b, l] = widths;
    let inner = inner_corners(corners, widths.map(|w| w as f32));
    let inner_h = h - t - b;
    let [tl, tr, br, bl] = *corners;
    let top = (tl.1.max(tr.1) as i32).max(t);
    let bottom = (bl.1.max(br.1) as i32).max(b);
    let mut rows = Vec::new();
    each_row(h, top, bottom, |dy, n| rows.push((dy, n)));
    rows.sort_unstable();

    let (outside, inner) = (corners.map(Insets::new), inner.map(Insets::new));
    let mut sides: [Rows; 4] = Default::default();
    for (dy, n) in rows {
        let (left, right) = row_insets(&outside, h, dy);
        let outer = (left, w - right);
        let inside = dy - t;
        let spans = if (0..inner_h).contains(&inside) {
            let (left, right) = row_insets(&inner, inner_h, inside);
            let (from, to) = (l + left, w - r - right);
            [(outer.0, from.min(outer.1)), (to.max(from), outer.1)]
        } else {
            [outer, (0, 0)]
        };
        // From where to where in this row the top or bottom side is.
        let is_top = dy < h - dy;
        let (depth, across) = if is_top { (dy, t) } else { (h - dy - n, b) };
        let depth = depth as f32 + n as f32 / 2.0;
        let reach = |side: i32| match (side, across) {
            (0, _) => 0,
            (_, 0) => w,
            _ => (depth * side as f32 / across as f32).round().min(w as f32) as i32,
        };
        let (from, to) = (reach(l), w - reach(r));
        let (from, to) = if from > to {
            let middle = (from + to) / 2;
            (middle, middle)
        } else {
            (from, to)
        };
        for (side, (lo, hi)) in [
            (3, (0, from)),
            (if is_top { 0 } else { 2 }, (from, to)),
            (1, (to, w)),
        ] {
            let part = spans.map(|s| (x + s.0.max(lo), x + s.1.min(hi)));
            sides[side].add(y + dy, n, &part);
        }
    }
    sides.map(|rows| rows.out)
}

/// Whether `(x, y)`, in the box `area`, is not cut off by its corners.
pub(crate) fn inside_corners(area: &Rect, radius: &BorderRadius, x: f32, y: f32) -> bool {
    if radius.is_zero() {
        return true;
    }
    let [tl, tr, br, bl] = radius.corners(area.width, area.height);
    let (left, top) = (x - area.x, y - area.y);
    let (right, bottom) = (area.width - left, area.height - top);
    [
        (tl, left, top),
        (tr, right, top),
        (br, right, bottom),
        (bl, left, bottom),
    ]
    .into_iter()
    .all(|((rx, ry), dx, dy)| {
        dx >= rx || dy >= ry || (1.0 - dx / rx).powi(2) + (1.0 - dy / ry).powi(2) <= 1.0
    })
}

/// Whether a shape covers the point.
pub(crate) fn contains(region: &[ClipBox], x: f32, y: f32) -> bool {
    let within = |at: f32, from: i32, len: u32| at >= from as f32 && at < from as f32 + len as f32;
    region
        .iter()
        .any(|r| within(x, r.0, r.2) && within(y, r.1, r.3))
}

/// The shape of a `clip-path` on an element with the given border box.
pub(crate) fn clip_path(shape: &ClipPath, border_box: &Rect) -> Vec<ClipBox> {
    let Rect {
        x: bx,
        y: by,
        width: bw,
        height: bh,
    } = *border_box;
    let whole = |x: f32, y: f32, w: f32, h: f32| {
        let side = |v: f32| v.clamp(0.0, 1e6) as u32;
        (pixel(x.floor()), pixel(y.floor()), side(w), side(h))
    };
    match shape {
        ClipPath::Inset {
            top,
            right,
            bottom,
            left,
            radius,
        } => {
            let (t, l) = (top.resolve(bh), left.resolve(bw));
            let w = bw - l - right.resolve(bw);
            let h = bh - t - bottom.resolve(bh);
            if w <= 0.0 || h <= 0.0 {
                return Vec::new();
            }
            // (Percentages are of the border box.)
            let percent = |r: f32| if r < 0.0 { bw.min(bh) * -r / 100.0 } else { r };
            let radius = BorderRadius {
                top_left: percent(radius.top_left),
                top_right: percent(radius.top_right),
                bottom_right: percent(radius.bottom_right),
                bottom_left: percent(radius.bottom_left),
            };
            rounded(whole(bx + l, by + t, w, h), &radius.corners(w, h))
        },
        ClipPath::Rect {
            top,
            right,
            bottom,
            left,
        } => {
            let (t, l) = (top.unwrap_or(0.0), left.unwrap_or(0.0));
            let (w, h) = (right.unwrap_or(bw) - l, bottom.unwrap_or(bh) - t);
            rounded(whole(bx + l, by + t, w, h), &[(0.0, 0.0); 4])
        },
        ClipPath::Circle { cx, cy, r } => {
            let (cx, cy) = (cx.resolve(bw), cy.resolve(bh));
            let sides = [cx.abs(), (bw - cx).abs(), cy.abs(), (bh - cy).abs()];
            let r = match r {
                // Percentages are of the diagonal over the root of two.
                ClipRadius::Length(r) => r.resolve(bw.hypot(bh) / std::f32::consts::SQRT_2),
                ClipRadius::ClosestSide => sides.into_iter().fold(f32::INFINITY, f32::min),
                ClipRadius::FarthestSide => sides.into_iter().fold(0.0, f32::max),
            };
            ellipse((bx + cx, by + cy), (r, r))
        },
        ClipPath::Ellipse { cx, cy, rx, ry } => {
            let (cx, cy) = (cx.resolve(bw), cy.resolve(bh));
            let radius = |r: &ClipRadius, at: f32, side: f32| match r {
                ClipRadius::Length(r) => r.resolve(side),
                ClipRadius::ClosestSide => at.abs().min((side - at).abs()),
                ClipRadius::FarthestSide => at.abs().max((side - at).abs()),
            };
            ellipse((bx + cx, by + cy), (radius(rx, cx, bw), radius(ry, cy, bh)))
        },
        ClipPath::Polygon { points, even_odd } => {
            let points: Vec<_> = points
                .iter()
                .map(|p| (bx + p.0.resolve(bw), by + p.1.resolve(bh)))
                .collect();
            polygon(&points, *even_odd)
        },
    }
}

/// `v` in whole pixels, with room to add to it.
pub(crate) fn pixel(v: f32) -> i32 {
    v.clamp(-5e8, 5e8).round() as i32
}

/// Rows from `top` to `bottom`, and the middle of each.
fn sampled_rows(top: f32, bottom: f32, most: i32) -> impl Iterator<Item = (i32, i32, f32)> {
    let far = 1e6;
    let from = top.clamp(-far, far).floor() as i32;
    let to = bottom.clamp(-far, far).ceil() as i32;
    let step = ((to - from) / most + 1).max(1);
    (from..to).step_by(step as usize).map(move |y| {
        (
            y,
            step.min(to - y),
            y as f32 + step.min(to - y) as f32 / 2.0,
        )
    })
}

fn ellipse((cx, cy): (f32, f32), (rx, ry): (f32, f32)) -> Vec<ClipBox> {
    let mut out = Rows::default();
    if rx > 0.0 && ry > 0.0 {
        for (y, h, middle) in sampled_rows(cy - ry, cy + ry, MAX_ROWS) {
            let up = (middle - cy) / ry;
            let half = rx * (1.0 - up * up).max(0.0).sqrt();
            let span = (pixel(cx - half), pixel(cx + half));
            out.add(y, h, &[span]);
        }
    }
    out.out
}

/// The shape inside a closed outline.
pub(crate) fn polygon(points: &[(f32, f32)], even_odd: bool) -> Vec<ClipBox> {
    let (mut top, mut bottom) = (f32::INFINITY, f32::NEG_INFINITY);
    for p in points {
        (top, bottom) = (top.min(p.1), bottom.max(p.1));
    }
    let mut out = Rows::default();
    if top >= bottom {
        return out.out;
    }
    // Where the edges cross the row, and whether they go down.
    let mut crossings: Vec<(f32, i32)> = Vec::new();
    let mut spans: Vec<(i32, i32)> = Vec::new();
    for (y, h, middle) in sampled_rows(top, bottom, MAX_POLYGON_ROWS) {
        crossings.clear();
        for (i, a) in points.iter().enumerate() {
            let b = points[(i + 1) % points.len()];
            if (a.1 <= middle) != (b.1 <= middle) {
                let x = a.0 + (b.0 - a.0) * (middle - a.1) / (b.1 - a.1);
                crossings.push((x, if b.1 > a.1 { 1 } else { -1 }));
            }
        }
        crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
        spans.clear();
        let mut winding = 0;
        for pair in crossings.windows(2) {
            winding += if even_odd { 1 } else { pair[0].1 };
            let inside = if even_odd {
                winding % 2 != 0
            } else {
                winding != 0
            };
            let (from, to) = (pixel(pair[0].0), pixel(pair[1].0));
            if !inside || to <= from {
                continue;
            }
            match spans.last_mut() {
                Some(last) if last.1 >= from => last.1 = to,
                _ => spans.push((from, to)),
            }
        }
        out.add(y, h, &spans);
    }
    out.out
}

/// The box around the rectangles; empty when there are none.
pub(crate) fn bounds(rects: &[ClipBox]) -> ClipBox {
    let Some(first) = rects.first() else {
        return (0, 0, 0, 0);
    };
    let mut b = (first.0, first.1, end(first.0, first.2), first.1);
    for r in rects {
        b.0 = b.0.min(r.0);
        b.2 = b.2.max(end(r.0, r.2));
        b.3 = b.3.max(end(r.1, r.3));
    }
    (b.0, b.1, (b.2 - b.0) as u32, (b.3 - b.1) as u32)
}

/// Intersect two axis-aligned rectangles, returning a (possibly empty)
/// rectangle clamped to the overlap region.
pub(crate) fn intersect_rects(a: Rect, b: Rect) -> Rect {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = (a.x + a.width).min(b.x + b.width);
    let bottom = (a.y + a.height).min(b.y + b.height);
    Rect {
        x,
        y,
        width: (right - x).max(0.0),
        height: (bottom - y).max(0.0),
    }
}

fn end(from: i32, len: u32) -> i32 {
    from.saturating_add_unsigned(len)
}

/// The common part of two rectangles, if there is any.
pub(crate) fn overlap(a: &ClipBox, b: &ClipBox) -> Option<ClipBox> {
    let (x, y) = (a.0.max(b.0), a.1.max(b.1));
    let right = end(a.0, a.2).min(end(b.0, b.2));
    let bottom = end(a.1, a.3).min(end(b.1, b.3));
    (right > x && bottom > y).then(|| (x, y, (right - x) as u32, (bottom - y) as u32))
}

/// The rectangles of a region that reach into the rows of `b`.
fn beside<'a>(region: &'a [ClipBox], b: &ClipBox) -> &'a [ClipBox] {
    let from = region.partition_point(|r| end(r.1, r.3) <= b.1);
    let to = region.partition_point(|r| r.1 < end(b.1, b.3));
    &region[from..to.max(from)]
}

/// The parts of `b` inside a region.
pub(crate) fn within<'a>(
    region: &'a [ClipBox],
    b: &'a ClipBox,
) -> impl Iterator<Item = ClipBox> + 'a {
    beside(region, b).iter().filter_map(|r| overlap(r, b))
}

/// Whether all of `b` is in one rectangle of a region.
pub(crate) fn holds(region: &[ClipBox], b: &ClipBox) -> bool {
    within(region, b).any(|part| part == *b)
}

/// The common part of two regions.
pub(crate) fn intersect(a: &[ClipBox], b: &[ClipBox]) -> Vec<ClipBox> {
    let mut out: Vec<_> = a.iter().flat_map(|r| within(b, r)).collect();
    out.sort_unstable_by_key(|r| (r.1, r.0));
    out
}

/// The same shape in bands at least `rows` high: turned rows that are only
/// a pixel high leave holes between them.
pub(crate) fn coarse(region: &[ClipBox], rows: u32) -> Vec<ClipBox> {
    let whole = bounds(region);
    let mut out = Rows::default();
    let mut y = whole.1;
    while y < end(whole.1, whole.3) {
        // A band that is high enough by itself stays as it is.
        let h = beside(region, &(whole.0, y, whole.2, 1))
            .first()
            .map(|r| end(r.1, r.3) - y)
            .filter(|h| *h >= rows as i32)
            .unwrap_or(rows as i32)
            .min(end(whole.1, whole.3) - y);
        let middle = (whole.0, y + h / 2, whole.2, 1);
        let spans: Vec<_> = within(region, &middle)
            .map(|r| (r.0, end(r.0, r.2)))
            .collect();
        out.add(y, h, &spans);
        y += h;
    }
    out.out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::values::{BorderRadius, ClipLength};

    const SQUARE: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 100.0,
        height: 100.0,
    };

    fn covers(region: &[ClipBox], x: i32, y: i32) -> bool {
        within(region, &(x, y, 1, 1)).next().is_some()
    }

    fn area(region: &[ClipBox]) -> u64 {
        region.iter().map(|r| u64::from(r.2) * u64::from(r.3)).sum()
    }

    /// Bands, from the top down, of rectangles that do not overlap.
    fn check(region: &[ClipBox]) {
        for pair in region.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let below = b.1 >= end(a.1, a.3);
            let beside = (a.1, a.3) == (b.1, b.3) && b.0 >= end(a.0, a.2);
            assert!(below || beside, "{a:?} {b:?}");
        }
    }

    #[test]
    fn rounded_box_is_what_backends_fill() {
        let r = BorderRadius::uniform(12.0).corners(60.0, 40.0);
        let shape = rounded((5, 7, 60, 40), &r);
        check(&shape);
        oasis_types::rasterize::rounded_rect_rows(60, 40, 12, |dy, x0, x1| {
            let (y, x0, x1) = (7 + dy, 5 + x0, 5 + x1);
            assert!(covers(&shape, x0, y) && covers(&shape, x1 - 1, y));
            assert!(!covers(&shape, x0 - 1, y) && !covers(&shape, x1, y));
        });
        assert!(shape.len() < 30, "{}", shape.len());
    }

    #[test]
    fn border_sides_make_a_ring() {
        let corners = BorderRadius::uniform(10.0).corners(50.0, 50.0);
        let outer = (0, 0, 50, 50);
        let sides = border_sides(outer, &corners, [4, 4, 4, 4]);
        sides.iter().for_each(|s| check(s));
        let inner = rounded(
            (4, 4, 42, 42),
            &inner_corners(&corners, [4.0, 4.0, 4.0, 4.0]),
        );
        let ring: u64 = sides.iter().map(|s| area(s)).sum();
        assert_eq!(ring, area(&rounded(outer, &corners)) - area(&inner));
        // Each in its own quarter.
        assert!(covers(&sides[0], 25, 1) && covers(&sides[2], 25, 48));
        assert!(covers(&sides[3], 1, 25) && covers(&sides[1], 48, 25));
        // One side alone runs out along the corners.
        let [top, right, bottom, left] = border_sides(outer, &corners, [0, 0, 0, 4]);
        assert!(covers(&left, 1, 25) && covers(&left, 4, 4) && !covers(&left, 12, 0));
        assert!(top.is_empty() && right.is_empty() && bottom.is_empty());
    }

    #[test]
    fn clip_path_shapes_have_their_area() {
        let near = |shape: &ClipPath, want: f64| {
            let region = clip_path(shape, &SQUARE);
            check(&region);
            let got = area(&region) as f64;
            assert!((got - want).abs() < want * 0.02 + 1.0, "{shape:?}: {got}");
        };
        let half = ClipLength::Frac(0.5);
        near(
            &ClipPath::Circle {
                cx: half,
                cy: half,
                r: ClipRadius::ClosestSide,
            },
            std::f64::consts::PI * 2500.0,
        );
        // 40% of the diagonal over the root of two is 40px on a square.
        near(
            &ClipPath::Circle {
                cx: half,
                cy: half,
                r: ClipRadius::Length(ClipLength::Frac(0.4)),
            },
            std::f64::consts::PI * 1600.0,
        );
        near(
            &ClipPath::Ellipse {
                cx: half,
                cy: half,
                rx: ClipRadius::Length(ClipLength::Px(40.0)),
                ry: ClipRadius::Length(ClipLength::Px(10.0)),
            },
            std::f64::consts::PI * 400.0,
        );
        let at = |points: &[(f32, f32)]| -> std::sync::Arc<[_]> {
            points
                .iter()
                .map(|p| (ClipLength::Frac(p.0), ClipLength::Frac(p.1)))
                .collect()
        };
        near(
            &ClipPath::Polygon {
                points: at(&[(0.5, 0.0), (1.0, 1.0), (0.0, 1.0)]),
                even_odd: false,
            },
            5000.0,
        );
        // A square inside another, wound the same way: a hole only by the
        // even-odd rule.
        let nested = at(&[
            (0.0, 0.0),
            (1.0, 0.0),
            (1.0, 1.0),
            (0.0, 1.0),
            (0.0, 0.0),
            (0.25, 0.25),
            (0.75, 0.25),
            (0.75, 0.75),
            (0.25, 0.75),
            (0.25, 0.25),
        ]);
        for (even_odd, want) in [(false, 10000.0), (true, 7500.0)] {
            let points = std::sync::Arc::clone(&nested);
            near(&ClipPath::Polygon { points, even_odd }, want);
        }
    }

    #[test]
    fn insets_that_meet_leave_nothing() {
        let all = ClipLength::Frac(0.5);
        let shape = ClipPath::Inset {
            top: all,
            right: all,
            bottom: all,
            left: all,
            radius: BorderRadius::ZERO,
        };
        assert!(clip_path(&shape, &SQUARE).is_empty());
    }

    #[test]
    fn huge_shapes_stay_small() {
        let huge = 3e7;
        let corners = BorderRadius::uniform(huge).corners(huge, huge);
        let shape = rounded((0, 0, huge as u32, huge as u32), &corners);
        assert!(shape.len() <= MAX_ROWS as usize + 2, "{}", shape.len());
        let far = Rect::new(0.0, 0.0, huge, huge);
        let points = [(0.0, 0.0), (1.0, 1.0), (0.0, 1.0)]
            .map(|p| (ClipLength::Frac(p.0), ClipLength::Frac(p.1)));
        let triangle = ClipPath::Polygon {
            points: points.into(),
            even_odd: false,
        };
        assert!(clip_path(&triangle, &far).len() <= MAX_POLYGON_ROWS as usize + 2);
    }

    #[test]
    fn regions_intersect_and_coarsen() {
        let circle = ellipse((50.0, 50.0), (50.0, 50.0));
        let left = intersect(&circle, &[(0, 0, 50, 100)]);
        check(&left);
        assert_eq!(area(&left) * 2, area(&circle));
        let both = intersect(&circle, &ellipse((80.0, 50.0), (50.0, 50.0)));
        check(&both);
        assert!(covers(&both, 60, 50) && !covers(&both, 20, 50));
        let bands = coarse(&circle, 3);
        check(&bands);
        assert!(bands.iter().all(|r| r.3 >= 3 || end(r.1, r.3) == 100));
        let (got, want) = (area(&bands) as f64, area(&circle) as f64);
        assert!((got - want).abs() < want * 0.02);
    }

    #[test]
    fn intersect_rects_overlap_returns_overlap_region() {
        let a = Rect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        };
        let b = Rect {
            x: 50.0,
            y: 50.0,
            width: 100.0,
            height: 100.0,
        };
        let r = intersect_rects(a, b);
        assert_eq!(r.x, 50.0);
        assert_eq!(r.y, 50.0);
        assert_eq!(r.width, 50.0);
        assert_eq!(r.height, 50.0);
    }

    #[test]
    fn intersect_rects_disjoint_returns_zero_size() {
        let a = Rect {
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 10.0,
        };
        let b = Rect {
            x: 100.0,
            y: 100.0,
            width: 10.0,
            height: 10.0,
        };
        let r = intersect_rects(a, b);
        assert_eq!(r.width, 0.0);
        assert_eq!(r.height, 0.0);
    }
}
