//! Background geometry helpers shared by the recorder (`record/`)
//! and the mask rasterizer (`display_list/mask.rs`): background-image
//! tiling, the geometry of gradients and gradient-stop sampling.

use crate::css::values::{
    BackgroundImage, BackgroundPosition, BackgroundRepeat, BackgroundSize, GradientDirection,
    GradientStop, RadialGradient, RadialSize,
};
use oasis_types::backend::Color;

fn apply_opacity(color: Color, opacity: f32) -> Color {
    color.apply_opacity(opacity)
}

/// Most tiles one background (or mask) image emits for one box.
pub(crate) const MAX_BG_TILES: u64 = 4096;
/// Longest tile side, in px (the layout coordinate cap, well inside
/// `i32`).
const MAX_TILE_SIDE: u32 = 1 << 25;

/// A single tile blit position computed by [`background_image_tiles`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct BgTile {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

/// Compute the list of background-image tiles to blit.
///
/// Used by the mask rasterizer.
/// Returns an empty Vec when the image would be invisible (zero size).
#[allow(clippy::too_many_arguments)]
pub(crate) fn background_image_tiles(
    container_x: i32,
    container_y: i32,
    container_w: u32,
    container_h: u32,
    intrinsic_size: (u32, u32),
    size: &BackgroundSize,
    position: &BackgroundPosition,
    repeat: BackgroundRepeat,
) -> Vec<BgTile> {
    let container = (container_x, container_y, container_w, container_h);
    tiles_over(
        container,
        container,
        intrinsic_size,
        size,
        position,
        repeat,
        MAX_BG_TILES,
    )
}

/// [`background_image_tiles`] for a background sized and placed by
/// `container` that repeats over `area` (both `(x, y, w, h)`), in about
/// `limit` tiles at most. Tiles may reach out of the area.
pub(crate) fn tiles_over(
    (container_x, container_y, container_w, container_h): (i32, i32, u32, u32),
    area: (i32, i32, u32, u32),
    intrinsic_size: (u32, u32),
    size: &BackgroundSize,
    position: &BackgroundPosition,
    repeat: BackgroundRepeat,
    limit: u64,
) -> Vec<BgTile> {
    let (tex_w, tex_h) = intrinsic_size;
    if tex_w == 0 || tex_h == 0 {
        return Vec::new();
    }

    // (Rounded: truncating left a gap of a pixel beside `cover` images.)
    let scaled = |scale: f32| {
        let side = |length: u32| (length as f32 * scale).round() as u32;
        (side(tex_w), side(tex_h))
    };
    // Compute the rendered image dimensions based on background-size.
    let (img_w, img_h) = match size {
        BackgroundSize::Auto => (tex_w, tex_h),
        BackgroundSize::Cover => {
            let scale_x = container_w as f32 / tex_w as f32;
            let scale_y = container_h as f32 / tex_h as f32;
            let scale = scale_x.max(scale_y);
            scaled(scale)
        },
        BackgroundSize::Contain => {
            let scale_x = container_w as f32 / tex_w as f32;
            let scale_y = container_h as f32 / tex_h as f32;
            let scale = scale_x.min(scale_y);
            scaled(scale)
        },
        BackgroundSize::Explicit(w, h) => {
            let iw = match w {
                Some(v) if v.is_sign_negative() => (container_w as f32 * (-*v / 100.0)) as u32,
                Some(v) => *v as u32,
                None => {
                    if let Some(hv) = h {
                        let hpx = if hv.is_sign_negative() {
                            container_h as f32 * (-*hv / 100.0)
                        } else {
                            *hv
                        };
                        (tex_w as f32 * hpx / tex_h as f32) as u32
                    } else {
                        tex_w
                    }
                },
            };
            let ih = match h {
                Some(v) if v.is_sign_negative() => (container_h as f32 * (-*v / 100.0)) as u32,
                Some(v) => *v as u32,
                None => (tex_h as f32 * iw as f32 / tex_w as f32) as u32,
            };
            if iw == 0 || ih == 0 {
                return Vec::new();
            }
            (iw, ih)
        },
    };

    if img_w == 0 || img_h == 0 {
        return Vec::new();
    }
    // Keep tile sides positive as `i32`: `background-size: 3e9px` cast
    // to a negative step and the tiling loop below never ended.
    let (img_w, img_h) = (img_w.min(MAX_TILE_SIDE), img_h.min(MAX_TILE_SIDE));

    let pos_x = if position.x_is_px {
        position.x as i32
    } else {
        ((container_w as f32 - img_w as f32) * position.x + position.offset.0) as i32
    };
    let pos_y = if position.y_is_px {
        position.y as i32
    } else {
        ((container_h as f32 - img_h as f32) * position.y + position.offset.1) as i32
    };

    let far = MAX_TILE_SIDE as i32;
    let (pos_x, pos_y) = (pos_x.clamp(-far, far), pos_y.clamp(-far, far));

    let repeat_x = matches!(repeat, BackgroundRepeat::Repeat | BackgroundRepeat::RepeatX);
    let repeat_y = matches!(repeat, BackgroundRepeat::Repeat | BackgroundRepeat::RepeatY);

    let mut tiles = Vec::new();

    if !repeat_x && !repeat_y {
        tiles.push(BgTile {
            x: container_x + pos_x,
            y: container_y + pos_y,
            w: img_w,
            h: img_h,
        });
        return tiles;
    }

    // A tiny tile over a big box would emit millions of blits
    // (`background-size: 1px` on 5000 x 5000 is 25M). Past
    // `limit`, grow the tile by a common factor instead: the box
    // stays covered and the item count stays bounded.
    // Upper bound on the tiles a `k`-times-larger tile emits per axis.
    let span = |length: u32, side: u32, repeat: bool, k: u64| {
        if repeat {
            u64::from(length) / (u64::from(side) * k) + 2
        } else {
            1
        }
    };
    let count = |k: u64| span(area.2, img_w, repeat_x, k) * span(area.3, img_h, repeat_y, k);
    let (img_w, img_h) = if count(1) > limit {
        let mut k = (count(1) as f64 / limit as f64).sqrt().ceil() as u64;
        while count(k) > limit {
            k += 1;
        }
        let k = u32::try_from(k).unwrap_or(u32::MAX);
        (img_w.saturating_mul(k), img_h.saturating_mul(k))
    } else {
        (img_w, img_h)
    };
    let (img_w, img_h) = (img_w.min(MAX_TILE_SIDE), img_h.min(MAX_TILE_SIDE));

    // From the last tile that starts at or before the area.
    let first = |pos: i32, from: i32, side: u32, repeat: bool| {
        if repeat {
            from + (pos - from).rem_euclid(side as i32) - side as i32
        } else {
            pos
        }
    };
    let start_x = first(container_x + pos_x, area.0, img_w, repeat_x);
    let start_y = first(container_y + pos_y, area.1, img_h, repeat_y);

    let mut y = start_y;
    while y < area.1 + area.3 as i32 {
        let mut x = start_x;
        while x < area.0 + area.2 as i32 {
            tiles.push(BgTile {
                x,
                y,
                w: img_w,
                h: img_h,
            });
            if !repeat_x {
                break;
            }
            x += img_w as i32;
        }
        if !repeat_y {
            break;
        }
        y += img_h as i32;
    }

    tiles
}

/// Interpolate between two colors at a given factor `t` (0.0 = `a`, 1.0 = `b`).
pub(crate) fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    Color::rgba(
        (a.r as f32 * inv + b.r as f32 * t).round() as u8,
        (a.g as f32 * inv + b.g as f32 * t).round() as u8,
        (a.b as f32 * inv + b.b as f32 * t).round() as u8,
        (a.a as f32 * inv + b.a as f32 * t).round() as u8,
    )
}

/// `top` painted over `under`.
pub(crate) fn over(top: Color, under: Color) -> Color {
    let (a, b) = (f32::from(top.a) / 255.0, f32::from(under.a) / 255.0);
    let alpha = a + b * (1.0 - a);
    if a >= 1.0 || alpha <= 0.0 {
        return top;
    }
    let mix = |t: u8, u: u8| {
        let sum = f32::from(t) * a + f32::from(u) * b * (1.0 - a);
        (sum / alpha).round() as u8
    };
    Color::rgba(
        mix(top.r, under.r),
        mix(top.g, under.g),
        mix(top.b, under.b),
        (alpha * 255.0).round() as u8,
    )
}

/// The colours to blend between `a` and `b`. (`transparent` is the other
/// colour fading out, not black.)
pub(crate) fn blend_ends(a: Color, b: Color) -> (Color, Color) {
    match (a.a, b.a) {
        (0, _) => (Color::rgba(b.r, b.g, b.b, 0), b),
        (_, 0) => (a, Color::rgba(a.r, a.g, a.b, 0)),
        _ => (a, b),
    }
}

/// The stops of a gradient whose line is `length` px long, all at
/// fractions of it. One that is before another ahead of it in the list
/// moves up to that (CSS Images 3, section 3.4.3).
pub(crate) fn resolve_stops(
    stops: &[crate::css::values::GradientStop],
    length: f32,
) -> Vec<crate::css::values::GradientStop> {
    let mut last = f32::NEG_INFINITY;
    let resolve = |stop: &crate::css::values::GradientStop| {
        let position = stop.position + stop.px / length.max(1.0);
        last = last.max(position.clamp(-1e6, 1e6));
        crate::css::values::GradientStop::new(stop.color, last)
    };
    stops.iter().map(resolve).collect()
}

/// Sample the gradient color at a normalized position `t` (0.0..=1.0).
pub(crate) fn sample_gradient(
    stops: &[crate::css::values::GradientStop],
    t: f32,
    opacity: f32,
) -> Color {
    if stops.is_empty() {
        return Color::rgba(0, 0, 0, 0);
    }
    if t <= stops[0].position {
        return apply_opacity(stops[0].color, opacity);
    }
    let last = stops.len() - 1;
    if t >= stops[last].position {
        return apply_opacity(stops[last].color, opacity);
    }
    for i in 0..last {
        if t >= stops[i].position && t <= stops[i + 1].position {
            let range = stops[i + 1].position - stops[i].position;
            let local_t = if range > 0.0 {
                (t - stops[i].position) / range
            } else {
                0.0
            };
            let (from, to) = blend_ends(stops[i].color, stops[i + 1].color);
            let c = lerp_color(from, to, local_t);
            return apply_opacity(c, opacity);
        }
    }
    apply_opacity(stops[last].color, opacity)
}

/// The angle of a linear gradient over a box of `w` x `h`, in degrees
/// clockwise from `to top`.
pub(crate) fn linear_angle(direction: GradientDirection, w: f32, h: f32) -> f32 {
    match direction {
        GradientDirection::ToTop => 0.0,
        GradientDirection::ToRight => 90.0,
        GradientDirection::ToBottom => 180.0,
        GradientDirection::ToLeft => 270.0,
        // Across the diagonal through the two other corners.
        GradientDirection::ToCorner { right, bottom } => {
            let sign = |positive: bool| if positive { 1.0 } else { -1.0 };
            (h * sign(right)).atan2(-w * sign(bottom)).to_degrees()
        },
        GradientDirection::Angle(degrees) => degrees,
    }
    .rem_euclid(360.0)
}

/// Where the colours of a gradient are.
#[derive(Debug, Clone, Copy)]
enum Line {
    /// Along `(dx, dy)`, a fraction per px, from the middle of the box.
    Linear {
        middle: (f32, f32),
        dx: f32,
        dy: f32,
    },
    /// Out from a point.
    Radial {
        center: (f32, f32),
        radii: (f32, f32),
    },
    /// Around a point, from an angle in degrees.
    Conic { center: (f32, f32), from: f32 },
}

/// A gradient over a box: the colour at each point of it.
#[derive(Debug)]
pub(crate) struct Sampler {
    line: Line,
    /// With all positions as fractions.
    pub stops: Vec<GradientStop>,
    /// First position and length of what repeats; no length when that is
    /// too short to see.
    repeat: Option<(f32, f32)>,
}

impl Sampler {
    /// `None` when `image` is not a gradient.
    pub(crate) fn new(image: &BackgroundImage, w: f32, h: f32) -> Option<Self> {
        let (line, stops, length, repeating) = match image {
            BackgroundImage::None | BackgroundImage::Url(_) => return None,
            BackgroundImage::Gradient(g) => {
                let (sin, cos) = linear_angle(g.direction, w, h).to_radians().sin_cos();
                let length = ((w * sin).abs() + (h * cos).abs()).max(1.0);
                let line = Line::Linear {
                    middle: (w / 2.0, h / 2.0),
                    dx: sin / length,
                    dy: -cos / length,
                };
                (line, &g.stops, length, g.repeating)
            },
            BackgroundImage::RadialGradient(g) => {
                let center = (g.center.0.resolve(w), g.center.1.resolve(h));
                let radii = radii(g, center, w, h);
                (
                    Line::Radial { center, radii },
                    &g.stops,
                    radii.0,
                    g.repeating,
                )
            },
            BackgroundImage::ConicGradient(g) => {
                let center = (g.center.0.resolve(w), g.center.1.resolve(h));
                let line = Line::Conic {
                    center,
                    from: g.from,
                };
                // (In px around the middle of the box, to tell what is too
                // short to see.)
                (line, &g.stops, w.min(h) * 1.5, g.repeating)
            },
        };
        let stops = resolve_stops(stops, length);
        let (first, last) = (stops.first()?.position, stops.last()?.position);
        let repeat = repeating.then(|| {
            let period = last - first;
            // (`max` for a period that is not a number.)
            let visible = (period * length).max(0.0) >= 1.0;
            (first, if visible { period } else { 0.0 })
        });
        Some(Self {
            line,
            stops,
            repeat,
        })
    }

    /// How far along the gradient `(x, y)` is, in the coordinates of the
    /// box.
    pub(crate) fn position(&self, x: f32, y: f32) -> f32 {
        match self.line {
            Line::Linear { middle, dx, dy } => (x - middle.0) * dx + (y - middle.1) * dy + 0.5,
            Line::Radial { center, radii } => {
                ((x - center.0) / radii.0).hypot((y - center.1) / radii.1)
            },
            Line::Conic { center, from } => {
                let angle = (x - center.0).atan2(center.1 - y).to_degrees();
                (angle - from).rem_euclid(360.0) / 360.0
            },
        }
    }

    /// The colour at a position.
    pub(crate) fn color(&self, position: f32) -> Color {
        let position = match self.repeat {
            None => position,
            // Too fine to see: the colours blur into one.
            Some((first, 0.0)) => return self.mean(first),
            Some((first, period)) => first + (position - first).rem_euclid(period),
        };
        sample_gradient(&self.stops, position, 1.0)
    }

    pub(crate) fn at(&self, x: f32, y: f32) -> Color {
        self.color(self.position(x, y))
    }

    fn mean(&self, first: f32) -> Color {
        let last = self.stops.last().map_or(first, |s| s.position);
        sample_gradient(&self.stops, (first + last) / 2.0, 1.0)
    }

    /// Whether two colours meet without a blend, where the line is
    /// `length` px long.
    pub(crate) fn has_hard_edge(&self, length: f32) -> bool {
        let steps = |s: &[GradientStop]| {
            (s[1].position - s[0].position) * length < 2.0 && s[0].color != s[1].color
        };
        let wraps = match (self.stops.first(), self.stops.last()) {
            (Some(first), Some(last)) => first.color != last.color,
            _ => false,
        };
        let closes = self.repeat.is_some() || matches!(self.line, Line::Conic { .. });
        (closes && wraps) || self.stops.windows(2).any(steps)
    }

    /// Where the row at `y` crosses from one stop to another, and where it
    /// should be cut besides, for a blend between the cuts to look right.
    /// `most` is about how many.
    pub(crate) fn cuts(&self, y: f32, w: f32, most: usize, out: &mut Vec<f32>) {
        match self.line {
            Line::Linear { .. } => {},
            Line::Radial { center, radii } => {
                let samples = (w / 8.0).clamp(2.0, 12.0).floor();
                let reach = center.0.abs().max((w - center.0).abs());
                out.extend((0..=samples as u32).flat_map(|i| {
                    let dx = reach * i as f32 / samples;
                    [center.0 - dx, center.0 + dx]
                }));
                let ny = (y - center.1) / radii.1;
                let far = (reach / radii.0).hypot(ny);
                self.for_each_stop(ny.abs(), far, most / 2, |position| {
                    let dx = radii.0 * (position * position - ny * ny).max(0.0).sqrt();
                    out.extend([center.0 - dx, center.0 + dx]);
                });
            },
            Line::Conic { center, from } => {
                // Rays from the centre, one of which is straight at the
                // row.
                let dy = y - center.1;
                let mut ray = |degrees: f32| {
                    let (sin, cos) = degrees.to_radians().sin_cos();
                    if -cos * dy > 1e-6 {
                        out.push(center.0 - dy * sin / cos);
                    }
                };
                (0..48).for_each(|i| ray(i as f32 * 7.5));
                ray(from);
                self.for_each_stop(0.0, 1.0, most, |position| ray(from + position * 360.0));
                out.push(center.0);
            },
        }
    }

    /// The positions of the stops from `lo` to `hi`, with those of the
    /// repeats, up to `most`.
    fn for_each_stop(&self, lo: f32, hi: f32, most: usize, mut f: impl FnMut(f32)) {
        let (first, period) = match self.repeat {
            Some((_, 0.0)) => return,
            Some(repeat) => repeat,
            None => (0.0, 0.0),
        };
        let mut shift = match self.repeat {
            Some(_) => ((lo - first) / period).floor() * period,
            None => 0.0,
        };
        let mut left = most;
        while left > 0 {
            for stop in &self.stops {
                let position = stop.position + shift;
                if position > lo && position < hi && left > 0 {
                    left -= 1;
                    f(position);
                }
            }
            shift += period;
            // (Not so either for a shift that is not a number.)
            let starts_inside = first + shift < hi;
            if period == 0.0 || !starts_inside {
                return;
            }
        }
    }
}

/// The horizontal and vertical radius of a radial gradient around
/// `center` (CSS Images 3, section 3.2).
fn radii(g: &RadialGradient, (cx, cy): (f32, f32), w: f32, h: f32) -> (f32, f32) {
    let (left, right) = (cx.abs(), (w - cx).abs());
    let (top, bottom) = (cy.abs(), (h - cy).abs());
    let near = (left.min(right), top.min(bottom));
    let far = (left.max(right), top.max(bottom));
    let sqrt2 = std::f32::consts::SQRT_2;
    let (rx, ry) = match (g.size, g.shape_circle) {
        (RadialSize::ClosestSide, true) => (near.0.min(near.1), near.0.min(near.1)),
        (RadialSize::ClosestSide, false) => near,
        (RadialSize::FarthestSide, true) => (far.0.max(far.1), far.0.max(far.1)),
        (RadialSize::FarthestSide, false) => far,
        (RadialSize::ClosestCorner, true) => (near.0.hypot(near.1), near.0.hypot(near.1)),
        // As wide for its height as the one that reaches the sides.
        (RadialSize::ClosestCorner, false) => (near.0 * sqrt2, near.1 * sqrt2),
        (RadialSize::FarthestCorner, true) => (far.0.hypot(far.1), far.0.hypot(far.1)),
        (RadialSize::FarthestCorner, false) => (far.0 * sqrt2, far.1 * sqrt2),
        (RadialSize::Explicit(x, y), _) => (x.resolve(w), y.resolve(h)),
    };
    // (Without a size, everything is past the last colour.)
    (rx.max(0.01), ry.max(0.01))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn top_left() -> BackgroundPosition {
        BackgroundPosition {
            x: 0.0,
            y: 0.0,
            x_is_px: true,
            y_is_px: true,
            offset: (0.0, 0.0),
        }
    }

    /// Regression: `background-size: 1px 1px` on a 5000 x 5000 box
    /// produced 25 million tiles (blits). The count is now bounded and
    /// the box stays covered.
    #[test]
    fn tiny_repeating_tile_is_bounded() {
        let size = BackgroundSize::Explicit(Some(1.0), Some(1.0));
        let tiles = background_image_tiles(
            0,
            0,
            5000,
            5000,
            (8, 8),
            &size,
            &top_left(),
            BackgroundRepeat::Repeat,
        );
        assert!(tiles.len() as u64 <= MAX_BG_TILES, "{} tiles", tiles.len());
        let right = tiles.iter().map(|t| t.x + t.w as i32).max().unwrap();
        let bottom = tiles.iter().map(|t| t.y + t.h as i32).max().unwrap();
        assert!(right >= 5000 && bottom >= 5000, "box covered");
    }

    /// Regression: a tile side past `i32::MAX` (`background-size: 3e9px`)
    /// became a negative loop step and the tiling loop never ended.
    #[test]
    fn huge_tile_side_terminates() {
        let size = BackgroundSize::Explicit(Some(3e9), Some(3e9));
        let tiles = background_image_tiles(
            0,
            0,
            100,
            100,
            (8, 8),
            &size,
            &top_left(),
            BackgroundRepeat::Repeat,
        );
        assert!(!tiles.is_empty() && tiles.len() <= 4);
    }

    /// Tiles over a larger area stay in step with the box they are placed
    /// by.
    #[test]
    fn tiles_over_an_area_keep_the_phase_of_the_box() {
        let position = BackgroundPosition {
            x: 5.0,
            x_is_px: true,
            y: 0.0,
            y_is_px: true,
            offset: (0.0, 0.0),
        };
        let tiles = |repeat| {
            let (container, area) = ((8, -100, 50, 30), (0, 0, 90, 60));
            tiles_over(
                container,
                area,
                (20, 20),
                &BackgroundSize::Auto,
                &position,
                repeat,
                MAX_BG_TILES,
            )
        };
        let all = tiles(BackgroundRepeat::Repeat);
        assert!(all.iter().all(|t| (t.x - 13) % 20 == 0 && t.y % 20 == 0));
        let covers = |x: i32, y: i32| {
            let inside = |t: &BgTile| {
                (t.x..t.x + t.w as i32).contains(&x) && (t.y..t.y + t.h as i32).contains(&y)
            };
            all.iter().any(inside)
        };
        assert!(covers(0, 0) && covers(89, 0) && covers(0, 59) && covers(89, 59));
        assert!(all.len() <= 6 * 4, "{} tiles", all.len());
        let once = tiles(BackgroundRepeat::NoRepeat);
        assert_eq!((once.len(), once[0].x, once[0].y), (1, 13, -100));
    }
}
