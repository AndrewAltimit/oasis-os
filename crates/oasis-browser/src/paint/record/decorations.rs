//! Box decorations: backgrounds, borders, outlines and
//! box shadows.

use super::*;
use crate::css::values::types::BackgroundBox;
use crate::css::values::{BackgroundImage, BackgroundSize, ComputedStyle};
use crate::paint::background::{BgTile, MAX_BG_TILES, tiles_over};

/// Whether the element has a background to give to the canvas.
fn has_background(style: &ComputedStyle) -> bool {
    style.background_color.a > 0 || !matches!(style.background_image, BackgroundImage::None)
}

/// Paint the background of the canvas (CSS Backgrounds 3, 2.11.2): the one
/// of `<html>`, or of `<body>` when that has none, over all of `area` (in
/// screen coordinates). Returns whether it was the body's, which is then
/// not painted again on the body.
pub(super) fn record_canvas_background(
    body: &LayoutBox,
    dl: &mut DisplayList,
    offset: (i32, i32),
    area: (i32, i32, u32, u32),
    ctx: &RecordContext,
) -> bool {
    let Some(html) = body.html.as_deref() else {
        return false;
    };
    let from_body = !has_background(&html.style);
    let source = if from_body { body } else { html };
    let style = &source.style;
    if !has_background(style) {
        return false;
    }
    if style.background_color.a > 0 {
        dl.push(DisplayItem::FillRect {
            x: area.0,
            y: area.1,
            w: area.2,
            h: area.3,
            color: style.background_color,
        });
    }

    // An image is placed by the box of `<html>`, whichever it is from, and
    // repeats from there.
    let content = &html.dimensions.content;
    let placed_by = (
        (content.x - ctx.scroll_x).floor() as i32 + offset.0,
        (content.y - ctx.scroll_y).floor() as i32 + offset.1,
        content.width as u32,
        content.height as u32,
    );
    record_background_image(source, dl, placed_by, area, 1.0);
    from_body
}

pub(super) fn record_background(
    layout_box: &LayoutBox,
    dl: &mut DisplayList,
    offset_x: i32,
    offset_y: i32,
    ctx: &RecordContext,
    effective_opacity: f32,
) {
    let style = &layout_box.style;
    if !has_background(style) {
        return;
    }
    let d = &layout_box.dimensions;
    let on_screen = |r: Rect| {
        (
            (r.x - ctx.scroll_x + offset_x as f32).floor() as i32,
            (r.y - ctx.scroll_y + offset_y as f32).floor() as i32,
            r.width as u32,
            r.height as u32,
        )
    };
    let area = on_screen(match style.background_clip {
        BackgroundBox::ContentBox => d.content,
        BackgroundBox::PaddingBox => d.padding_box(),
        // (What an opaque border covers need not be painted.)
        _ if borders_cover(layout_box) => d.padding_box(),
        // `text` is not implemented.
        BackgroundBox::BorderBox | BackgroundBox::Text => d.border_box(),
    });

    // Box-level `filter` is not baked in here: the element's
    // compositing layer applies it at replay (per-pixel on readback, or
    // the per-color approximation where the backend has no readback).
    let bg = apply_opacity(style.background_color, effective_opacity);
    if bg.a > 0 {
        let (x, y, w, h) = area;
        if !style.border_radius.is_zero() {
            dl.push(DisplayItem::FillRoundedRect {
                x,
                y,
                w,
                h,
                radius: style.border_radius.max_radius() as u16,
                color: bg,
            });
        } else {
            dl.push(DisplayItem::FillRect {
                x,
                y,
                w,
                h,
                color: bg,
            });
        }
    }

    let placed_by = on_screen(match style.background_origin {
        BackgroundBox::ContentBox => d.content,
        BackgroundBox::BorderBox => d.border_box(),
        BackgroundBox::PaddingBox | BackgroundBox::Text => d.padding_box(),
    });
    record_background_image(layout_box, dl, placed_by, area, effective_opacity);
}

/// Whether nothing under the borders of `b` can show.
fn borders_cover(b: &LayoutBox) -> bool {
    let (d, s) = (&b.dimensions.border, &b.style);
    [
        (d.top, s.border_top_style, s.border_top_color),
        (d.right, s.border_right_style, s.border_right_color),
        (d.bottom, s.border_bottom_style, s.border_bottom_color),
        (d.left, s.border_left_style, s.border_left_color),
    ]
    .iter()
    .all(|(width, style, color)| *width <= 0.0 || (*style == BorderStyle::Solid && color.a == 255))
}

/// Most tiles of a gradient: each is several items.
const MAX_GRADIENT_TILES: u64 = 512;

/// About how many items all tiles of a gradient may take.
const MAX_GRADIENT_ITEMS: usize = 1 << 16;

/// Paint the `background-image` of `source`, sized and placed by
/// `placed_by`, over `area` (both `(x, y, w, h)` on the screen).
fn record_background_image(
    source: &LayoutBox,
    dl: &mut DisplayList,
    placed_by: (i32, i32, u32, u32),
    area: (i32, i32, u32, u32),
    opacity: f32,
) {
    let style = &source.style;
    let whole = (placed_by.2, placed_by.3);
    let gradient = matches!(
        style.background_image,
        BackgroundImage::Gradient(_) | BackgroundImage::RadialGradient(_)
    );
    let (image, size, limit) = if gradient {
        // It has no size of its own: `auto` is all there is.
        let size = match style.background_size {
            BackgroundSize::Explicit(w, h) => {
                BackgroundSize::Explicit(w.or(Some(whole.0 as f32)), h.or(Some(whole.1 as f32)))
            },
            _ => BackgroundSize::Auto,
        };
        (whole, size, MAX_GRADIENT_TILES)
    } else if source.background_texture.is_some() {
        let size = source.background_texture_size.unwrap_or(whole);
        (size, style.background_size, MAX_BG_TILES)
    } else {
        return;
    };
    let tiles = tiles_over(
        placed_by,
        area,
        image,
        &size,
        &style.background_position,
        style.background_repeat,
        limit,
    );
    let inside = |t: &BgTile| {
        t.x >= area.0
            && t.y >= area.1
            && t.x + t.w as i32 <= area.0 + area.2 as i32
            && t.y + t.h as i32 <= area.1 + area.3 as i32
    };
    let clipped = !tiles.iter().all(inside);
    if clipped {
        let (x, y, w, h) = area;
        dl.push(DisplayItem::PushClip { x, y, w, h });
    }
    let budget = MAX_GRADIENT_ITEMS / tiles.len().max(1);
    for t in tiles {
        match (&style.background_image, source.background_texture) {
            (BackgroundImage::Gradient(grad), _) => {
                record_linear_gradient(dl, (t.x, t.y, t.w, t.h), grad, opacity, budget);
            },
            (BackgroundImage::RadialGradient(grad), _) => {
                record_radial_gradient(dl, (t.x, t.y, t.w, t.h), grad, opacity, budget);
            },
            (_, Some(texture)) => dl.push(DisplayItem::Blit {
                texture,
                x: t.x,
                y: t.y,
                w: t.w,
                h: t.h,
                texture_size: image,
            }),
            _ => {},
        }
    }
    if clipped {
        dl.push(DisplayItem::PopClip);
    }
}

pub(super) fn record_borders(
    layout_box: &LayoutBox,
    dl: &mut DisplayList,
    offset_x: i32,
    offset_y: i32,
    ctx: &RecordContext,
) {
    let d = &layout_box.dimensions;
    let style = &layout_box.style;
    let border = d.border_box();
    let bx = (border.x - ctx.scroll_x + offset_x as f32).floor() as i32;
    let by = (border.y - ctx.scroll_y + offset_y as f32).floor() as i32;
    let bw = border.width as u32;
    let bh = border.height as u32;

    if d.border.top > 0.0 && style.border_top_style != BorderStyle::None {
        dl.push(DisplayItem::BorderEdge {
            x: bx,
            y: by,
            w: bw,
            h: d.border.top as u32,
            color: style.border_top_color,
            style: style.border_top_style,
            horizontal: true,
        });
    }
    if d.border.right > 0.0 && style.border_right_style != BorderStyle::None {
        dl.push(DisplayItem::BorderEdge {
            x: bx + bw as i32 - d.border.right as i32,
            y: by,
            w: d.border.right as u32,
            h: bh,
            color: style.border_right_color,
            style: style.border_right_style,
            horizontal: false,
        });
    }
    if d.border.bottom > 0.0 && style.border_bottom_style != BorderStyle::None {
        dl.push(DisplayItem::BorderEdge {
            x: bx,
            y: by + bh as i32 - d.border.bottom as i32,
            w: bw,
            h: d.border.bottom as u32,
            color: style.border_bottom_color,
            style: style.border_bottom_style,
            horizontal: true,
        });
    }
    if d.border.left > 0.0 && style.border_left_style != BorderStyle::None {
        dl.push(DisplayItem::BorderEdge {
            x: bx,
            y: by,
            w: d.border.left as u32,
            h: bh,
            color: style.border_left_color,
            style: style.border_left_style,
            horizontal: false,
        });
    }
}

pub(super) fn record_outline(
    layout_box: &LayoutBox,
    dl: &mut DisplayList,
    offset_x: i32,
    offset_y: i32,
    ctx: &RecordContext,
) {
    let style = &layout_box.style;
    if style.outline_width <= 0.0 || style.outline_style == BorderStyle::None {
        return;
    }

    let border = layout_box.dimensions.border_box();
    let ow = style.outline_width;
    let oo = style.outline_offset;
    let ox = (border.x - ctx.scroll_x + offset_x as f32 - oo - ow).floor() as i32;
    let oy = (border.y - ctx.scroll_y + offset_y as f32 - oo - ow).floor() as i32;
    let total_w = (border.width + 2.0 * (oo + ow)).max(0.0) as u32;
    let total_h = (border.height + 2.0 * (oo + ow)).max(0.0) as u32;
    let thickness = ow as u32;
    let color = style.outline_color;
    let outline_style = style.outline_style;

    // Top
    dl.push(DisplayItem::BorderEdge {
        x: ox,
        y: oy,
        w: total_w,
        h: thickness,
        color,
        style: outline_style,
        horizontal: true,
    });
    // Bottom
    dl.push(DisplayItem::BorderEdge {
        x: ox,
        y: oy + total_h as i32 - thickness as i32,
        w: total_w,
        h: thickness,
        color,
        style: outline_style,
        horizontal: true,
    });
    // Left
    dl.push(DisplayItem::BorderEdge {
        x: ox,
        y: oy,
        w: thickness,
        h: total_h,
        color,
        style: outline_style,
        horizontal: false,
    });
    // Right
    dl.push(DisplayItem::BorderEdge {
        x: ox + total_w as i32 - thickness as i32,
        y: oy,
        w: thickness,
        h: total_h,
        color,
        style: outline_style,
        horizontal: false,
    });
}

pub(super) fn record_box_shadow(
    layout_box: &LayoutBox,
    dl: &mut DisplayList,
    offset_x: i32,
    offset_y: i32,
    ctx: &RecordContext,
    _effective_opacity: f32,
) {
    if layout_box.style.box_shadow.is_empty() {
        return;
    }

    let border = layout_box.dimensions.border_box();
    let radius = layout_box.style.border_radius.max_radius();

    for shadow in layout_box.style.box_shadow.iter().rev() {
        if shadow.inset {
            let padding = layout_box.dimensions.padding_box();
            let px = (padding.x - ctx.scroll_x + offset_x as f32).floor() as i32;
            let py = (padding.y - ctx.scroll_y + offset_y as f32).floor() as i32;
            let pw = padding.width as u32;
            let ph = padding.height as u32;

            let steps = (shadow.blur as i32).max(1);
            // Rings shrunk past the box's half-size draw nothing; only
            // visit the ones that can (`inset 0 0 2e9px` is 2e9 steps).
            let live = steps.min((pw.min(ph) / 2).min(i32::MAX as u32 - 1) as i32 + 1);
            for i in (0..live).rev() {
                let t = i as f32 / steps as f32;
                let alpha = ((shadow.color.a as f32) * (1.0 - t) * 0.4) as u8;
                if alpha == 0 {
                    continue;
                }
                let shrink = i as u32;
                let color = Color::rgba(shadow.color.r, shadow.color.g, shadow.color.b, alpha);
                let sx = px + shadow.offset_x as i32 + shrink as i32;
                let sy = py + shadow.offset_y as i32 + shrink as i32;
                let sw = pw.saturating_sub(shrink * 2);
                let sh = ph.saturating_sub(shrink * 2);
                if sw == 0 || sh == 0 {
                    continue;
                }
                let thickness = (shadow.spread as u32 + 1).min(sh / 2).min(sw / 2);
                // Top strip
                dl.push(DisplayItem::FillRect {
                    x: sx,
                    y: sy,
                    w: sw,
                    h: thickness,
                    color,
                });
                // Bottom strip
                dl.push(DisplayItem::FillRect {
                    x: sx,
                    y: sy + sh as i32 - thickness as i32,
                    w: sw,
                    h: thickness,
                    color,
                });
                // Left strip
                dl.push(DisplayItem::FillRect {
                    x: sx,
                    y: sy + thickness as i32,
                    w: thickness,
                    h: sh.saturating_sub(thickness * 2),
                    color,
                });
                // Right strip
                dl.push(DisplayItem::FillRect {
                    x: sx + sw as i32 - thickness as i32,
                    y: sy + thickness as i32,
                    w: thickness,
                    h: sh.saturating_sub(thickness * 2),
                    color,
                });
            }
        } else {
            // Emit a single Shadow display item — GPU backends can render
            // this with a Gaussian blur shader during replay.
            let sx = (border.x - ctx.scroll_x + offset_x as f32).floor() as i32;
            let sy = (border.y - ctx.scroll_y + offset_y as f32).floor() as i32;
            let sw = border.width as u32;
            let sh = border.height as u32;
            dl.push(DisplayItem::Shadow {
                x: sx,
                y: sy,
                w: sw,
                h: sh,
                blur: shadow.blur,
                spread: shadow.spread,
                offset_x: shadow.offset_x,
                offset_y: shadow.offset_y,
                color: shadow.color,
                radius,
            });
        }
    }
}
