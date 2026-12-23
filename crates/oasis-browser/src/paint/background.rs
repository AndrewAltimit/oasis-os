//! Background geometry helpers shared by the recorder (`record/`)
//! and the mask rasterizer (`display_list/mask.rs`): background-image
//! tiling and gradient-stop sampling.

use crate::css::values::{BackgroundPosition, BackgroundRepeat, BackgroundSize};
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
        crate::css::values::GradientStop {
            color: stop.color,
            position: last,
            px: 0.0,
        }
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
