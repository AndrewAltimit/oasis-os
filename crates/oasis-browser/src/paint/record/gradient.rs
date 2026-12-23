//! Gradients, recorded as strips that each blend between two colours.

use super::*;
use crate::css::values::{GradientDirection, GradientStop, LinearGradient, RadialGradient};
use crate::paint::background::{blend_ends, lerp_color, resolve_stops, sample_gradient};
use oasis_types::backend::GradientStyle;

/// Most pieces of one gradient line; a pattern that repeats more often is
/// painted in its mean colour.
const MAX_PIECES: usize = 4096;

/// Part of a gradient line: from a position and colour to the next.
struct Piece {
    from: (f32, Color),
    to: (f32, Color),
}

/// The part of a gradient line between the positions `lo` and `hi`, in
/// pieces. `length` is that of the whole line in px.
fn pieces(stops: &[GradientStop], repeating: bool, length: f32, lo: f32, hi: f32) -> Vec<Piece> {
    let (Some(first), Some(last)) = (stops.first(), stops.last()) else {
        return Vec::new();
    };
    let period = last.position - first.position;
    let solid = |lo: f32, hi: f32, color: Color| Piece {
        from: (lo, color),
        to: (hi, color),
    };
    let mut out = Vec::with_capacity(stops.len() + 1);
    let mut add = |shift: f32| {
        for pair in stops.windows(2) {
            let (a, b) = (pair[0].position + shift, pair[1].position + shift);
            if b <= a || b <= lo || a >= hi {
                continue;
            }
            let (from, to) = blend_ends(pair[0].color, pair[1].color);
            let at = |p: f32| (p, lerp_color(from, to, (p - a) / (b - a)));
            out.push(Piece {
                from: if a < lo { at(lo) } else { (a, from) },
                to: if b > hi { at(hi) } else { (b, to) },
            });
        }
    };
    if !repeating {
        add(0.0);
        // The first and last colours go on.
        if first.position > lo {
            out.insert(0, solid(lo, first.position.min(hi), first.color));
        }
        if last.position < hi {
            out.push(solid(last.position.max(lo), hi, last.color));
        }
        return out;
    }
    let turns = (hi - lo) / period;
    // (`!(..)` so that no period at all, or NaN, counts as too narrow.)
    let wide_enough = period * length >= 1.0 && turns * (stops.len() as f32) < MAX_PIECES as f32;
    if !wide_enough {
        let mean = sample_gradient(stops, first.position + period / 2.0, 1.0);
        return vec![solid(lo, hi, mean)];
    }
    // The last turn to start at or before `lo`, and those after it.
    let start = lo - (lo - first.position).rem_euclid(period);
    for turn in 0..=turns.ceil() as u32 {
        add(start - first.position + turn as f32 * period);
    }
    out
}

/// Record `pieces` across a box, position `at.0` being at its left (top,
/// if `vertical`) edge and `at.1` at the other.
fn record_pieces(
    dl: &mut DisplayList,
    (x, y, w, h): (i32, i32, u32, u32),
    vertical: bool,
    at: (f32, f32),
    pieces: &[Piece],
    opacity: f32,
) {
    let len = if vertical { h } else { w } as f32;
    let px = |p: f32| ((p - at.0) / (at.1 - at.0) * len).round().clamp(0.0, len) as i32;
    for piece in pieces {
        let (mut start, mut end) = (piece.from, piece.to);
        if at.1 < at.0 {
            (start, end) = (end, start);
        }
        let (from, to) = (px(start.0), px(end.0));
        if to <= from || (start.1.a, end.1.a) == (0, 0) {
            continue;
        }
        let size = (to - from) as u32;
        let colors = (
            apply_opacity(start.1, opacity),
            apply_opacity(end.1, opacity),
        );
        dl.push(if vertical {
            DisplayItem::Gradient {
                x,
                y: y + from,
                w,
                h: size,
                style: GradientStyle::Vertical {
                    top: colors.0,
                    bottom: colors.1,
                },
            }
        } else {
            DisplayItem::Gradient {
                x: x + from,
                y,
                w: size,
                h,
                style: GradientStyle::Horizontal {
                    left: colors.0,
                    right: colors.1,
                },
            }
        });
    }
}

/// How many strips to cut a box of height `h` into. A hard edge between
/// two colours shows the steps, so it gets more. `pieces` in each and
/// `budget` for all bound the items recorded.
fn band_count(stops: &[GradientStop], length: f32, h: u32, pieces: usize, budget: usize) -> u32 {
    let hard = stops
        .windows(2)
        .any(|s| (s[1].position - s[0].position) * length < 2.0 && s[0].color != s[1].color);
    let most = if hard { 128 } else { 48 };
    h.min(most).min((budget / pieces.max(1)) as u32).max(1)
}

/// Record `grad` over a box, in about `budget` items at most.
pub(super) fn record_linear_gradient(
    dl: &mut DisplayList,
    area: (i32, i32, u32, u32),
    grad: &LinearGradient,
    opacity: f32,
    budget: usize,
) {
    let (x, y, w, h) = area;
    if grad.stops.len() < 2 || w == 0 || h == 0 {
        return;
    }
    let angle = match grad.direction {
        GradientDirection::ToTop => 0.0,
        GradientDirection::ToRight => 90.0,
        GradientDirection::ToBottom => 180.0,
        GradientDirection::ToLeft => 270.0,
        GradientDirection::Angle(deg) => deg.rem_euclid(360.0),
    };
    let axis = (angle / 90.0_f32).round() * 90.0;
    let (wf, hf) = (w as f32, h as f32);
    if (angle - axis).abs() < 0.5 {
        let vertical = axis % 180.0 == 0.0;
        let length = if vertical { hf } else { wf };
        let stops = resolve_stops(&grad.stops, length);
        let pieces = pieces(&stops, grad.repeating, length, 0.0, 1.0);
        let forward = axis == 90.0 || axis == 180.0;
        let at = if forward { (0.0, 1.0) } else { (1.0, 0.0) };
        record_pieces(dl, area, vertical, at, &pieces, opacity);
        return;
    }

    // Any other angle: strips, along which the gradient is a stretch of
    // the same line.
    let (sin, cos) = angle.to_radians().sin_cos();
    let (dx, dy) = (sin, -cos);
    let length = (wf * dx).abs() + (hf * dy).abs();
    let stops = resolve_stops(&grad.stops, length);
    let whole = pieces(&stops, grad.repeating, length, 0.0, 1.0).len();
    let bands = band_count(&stops, length, h, whole, budget);
    for band in 0..bands {
        let edge = |i: u32| (u64::from(h) * u64::from(i) / u64::from(bands)) as i32;
        let (top, bottom) = (edge(band), edge(band + 1));
        let from_middle = (top + bottom) as f32 / 2.0 - hf / 2.0;
        let at = |x: f32| ((x - wf / 2.0) * dx + from_middle * dy) / length + 0.5;
        let at = (at(0.0), at(wf));
        let pieces = pieces(
            &stops,
            grad.repeating,
            length,
            at.0.min(at.1),
            at.0.max(at.1),
        );
        let strip = (x, y + top, w, (bottom - top) as u32);
        record_pieces(dl, strip, false, at, &pieces, opacity);
    }
}

/// Record `grad` over a box, in about `budget` items at most: strips of
/// pieces short enough to look round. It reaches the farthest corner
/// (`paint::display_list::mask` has the same geometry).
pub(super) fn record_radial_gradient(
    dl: &mut DisplayList,
    (x, y, w, h): (i32, i32, u32, u32),
    grad: &RadialGradient,
    opacity: f32,
    budget: usize,
) {
    if grad.stops.len() < 2 || w == 0 || h == 0 {
        return;
    }
    let half = (w as f32 / 2.0, h as f32 / 2.0);
    let (rx, ry) = if grad.shape_circle {
        let r = half.0.hypot(half.1);
        (r, r)
    } else {
        let sqrt2 = std::f32::consts::SQRT_2;
        (half.0 * sqrt2, half.1 * sqrt2)
    };
    let stops = resolve_stops(&grad.stops, rx);
    let samples = (w / 8).clamp(2, 12);
    let bands = band_count(&stops, rx, h, 2 * (samples as usize + stops.len()), budget);
    let mut distances = Vec::new();
    let mut half_strip: Vec<Piece> = Vec::new();
    for band in 0..bands {
        let edge = |i: u32| (u64::from(h) * u64::from(i) / u64::from(bands)) as i32;
        let (top, bottom) = (edge(band), edge(band + 1));
        let ny = ((top + bottom) as f32 / 2.0 - half.1) / ry;
        let position = |dx: f32| (dx / rx).hypot(ny);

        // Distances from the middle: evenly spaced ones, and those where
        // the strip crosses a stop.
        distances.clear();
        distances.extend((0..=samples).map(|i| half.0 * i as f32 / samples as f32));
        for stop in &stops {
            if stop.position > ny.abs() {
                let dx = rx * (stop.position * stop.position - ny * ny).sqrt();
                if dx < half.0 {
                    distances.push(dx);
                }
            }
        }
        distances.sort_by(f32::total_cmp);

        half_strip.clear();
        for pair in distances.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            // (Just inside, where a stop is a hard edge.)
            let inside = (b - a) * 0.001;
            let color = |dx: f32| sample_gradient(&stops, position(dx), 1.0);
            let (from, to) = blend_ends(color(a + inside), color(b - inside));
            match half_strip.last_mut() {
                Some(last) if from == to && last.from.1 == from && last.to.1 == from => {
                    last.to.0 = b;
                },
                _ => half_strip.push(Piece {
                    from: (a, from),
                    to: (b, to),
                }),
            }
        }
        let strip = (x, y + top, w, (bottom - top) as u32);
        for at in [(half.0, -half.0), (-half.0, half.0)] {
            // A middle in one colour is not cut in two.
            let (middle, rest) = half_strip.split_at(usize::from(
                half_strip.first().is_some_and(|p| p.from.1 == p.to.1),
            ));
            if at.0 < 0.0 {
                let whole = middle.iter().map(|p| Piece {
                    from: (-p.to.0, p.from.1),
                    to: p.to,
                });
                record_pieces(dl, strip, false, at, &whole.collect::<Vec<_>>(), opacity);
            }
            record_pieces(dl, strip, false, at, rest, opacity);
        }
    }
}
