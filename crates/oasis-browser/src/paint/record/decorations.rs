//! Box decorations: backgrounds, borders, outlines and
//! box shadows.

use super::*;
use crate::css::values::types::BackgroundBox;
use crate::css::values::{BackgroundImage, BackgroundLayer, BackgroundSize, ComputedStyle};
use crate::layout::box_model::MAX_LAYOUT_PX;
use crate::paint::background::{BgTile, MAX_BG_TILES, Sampler, over, tiles_over};
use crate::paint::display_list::darken_color;
use crate::paint::region::Corners;

/// Whether the element has a background to give to the canvas.
fn has_background(style: &ComputedStyle) -> bool {
    style.background_color.a > 0 || style.has_background_image()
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
    for (i, layer) in style.background_layers().enumerate().rev() {
        record_background_image(source, i, layer, dl, placed_by, area, 1.0);
    }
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
    let border_box = d.border_box();
    let on_screen = |r: Rect| on_screen(r, offset_x, offset_y, ctx);
    let corners = corners_of(layout_box);
    let covered = borders_cover(layout_box);
    // Where a layer is painted, and how round that is.
    let painted = |clip: BackgroundBox| {
        let inside =
            |[t, r, b, l]: [f32; 4]| corners.map(|c| region::inner_corners(&c, [t, r, b, l]));
        let border = [d.border.top, d.border.right, d.border.bottom, d.border.left];
        match clip {
            BackgroundBox::ContentBox => {
                let pad = [
                    d.padding.top,
                    d.padding.right,
                    d.padding.bottom,
                    d.padding.left,
                ];
                let to_content = std::array::from_fn(|i| border[i] + pad[i]);
                (on_screen(d.content), inside(to_content))
            },
            BackgroundBox::PaddingBox => (on_screen(d.padding_box()), inside(border)),
            // (What an opaque border covers need not be painted. Around
            // corners a pixel could show between the two.)
            _ if covered && corners.is_none() => (on_screen(d.padding_box()), None),
            _ => (on_screen(border_box), corners),
        }
    };

    // Box-level `filter` is not baked in here: the element's
    // compositing layer applies it at replay (per-pixel on readback, or
    // the per-color approximation where the backend has no readback).
    let bg = apply_opacity(style.background_color, effective_opacity);
    let bottom_clip = match style.more_backgrounds {
        Some(_) => style.background_layers().next_back().map(|l| l.clip),
        None => Some(style.background_clip),
    };
    let bottom_clip = bottom_clip.unwrap_or(BackgroundBox::BorderBox);
    // (`text` is painted with the text.)
    if bg.a > 0 && bottom_clip != BackgroundBox::Text {
        let (area, corners) = painted(bottom_clip);
        fill_rounded(dl, area, corners.as_ref(), bg);
    }
    if !style.has_background_image() {
        return;
    }

    for (i, layer) in style.background_layers().enumerate().rev() {
        if matches!(layer.image, BackgroundImage::None) || layer.clip == BackgroundBox::Text {
            continue;
        }
        let (area, corners) = painted(layer.clip);
        let placed_by = on_screen(origin_box(layout_box, layer.origin));
        let shape = corners.map(|c| region::rounded(area, &c));
        let start = dl.len();
        if let Some(shape) = shape.filter(|s| s.len() > 1) {
            dl.push(DisplayItem::PushClipRegion {
                rects: shape.into(),
            });
        }
        let clipped = dl.len();
        record_background_image(layout_box, i, layer, dl, placed_by, area, effective_opacity);
        if clipped > start {
            dl.push(DisplayItem::PopClip);
        }
    }
}

/// A box of the layout on the screen, in whole pixels.
fn on_screen(r: Rect, offset_x: i32, offset_y: i32, ctx: &RecordContext) -> ClipBox {
    (
        region::pixel((r.x - ctx.scroll_x + offset_x as f32).floor()),
        region::pixel((r.y - ctx.scroll_y + offset_y as f32).floor()),
        r.width as u32,
        r.height as u32,
    )
}

/// The box a background image is placed by.
fn origin_box(b: &LayoutBox, origin: BackgroundBox) -> Rect {
    match origin {
        BackgroundBox::ContentBox => b.dimensions.content,
        BackgroundBox::BorderBox => b.dimensions.border_box(),
        BackgroundBox::PaddingBox | BackgroundBox::Text => b.dimensions.padding_box(),
    }
}

/// The corners of the border box, unless they are square.
pub(super) fn corners_of(b: &LayoutBox) -> Option<Corners> {
    let radius = &b.style.border_radius;
    if radius.is_zero() {
        return None;
    }
    let border = b.dimensions.border_box();
    let mut corners = radius.corners(border.width.floor(), border.height.floor());
    // Top left, top right, bottom right, bottom left.
    for (corner, side) in corners.iter_mut().zip([0, 1, 1, 0]) {
        if b.cut[side] {
            *corner = (0.0, 0.0);
        }
    }
    Some(corners).filter(|corners| corners.iter().any(|c| c.0 >= 1.0 && c.1 >= 1.0))
}

/// The padding box of `b` on the screen as a shape, when it is rounded.
pub(super) fn rounded_padding_box(
    b: &LayoutBox,
    offset_x: i32,
    offset_y: i32,
    ctx: &RecordContext,
) -> Option<Vec<ClipBox>> {
    let border = &b.dimensions.border;
    let widths = [border.top, border.right, border.bottom, border.left];
    let corners = region::inner_corners(&corners_of(b)?, widths);
    let area = on_screen(b.dimensions.padding_box(), offset_x, offset_y, ctx);
    Some(region::rounded(area, &corners))
}

/// Fill a box with a colour.
pub(super) fn fill_rounded(
    dl: &mut DisplayList,
    area: ClipBox,
    corners: Option<&Corners>,
    color: Color,
) {
    let (x, y, w, h) = area;
    let Some(corners) = corners else {
        dl.push(DisplayItem::FillRect { x, y, w, h, color });
        return;
    };
    let (rx, ry) = corners[0];
    if corners.iter().all(|c| *c == corners[0]) && rx as i32 == ry as i32 {
        dl.push(DisplayItem::FillRoundedRect {
            x,
            y,
            w,
            h,
            radius: rx as u16,
            color,
        });
    } else {
        dl.push(DisplayItem::FillRegion {
            rects: region::rounded(area, corners).into(),
            color,
        });
    }
}

/// Record the `backdrop-filter` of a box: what is under it, filtered.
pub(super) fn record_backdrop(
    b: &LayoutBox,
    dl: &mut DisplayList,
    offset_x: i32,
    offset_y: i32,
    ctx: &RecordContext,
) {
    let style = &b.style;
    if style.backdrop_filters.is_empty() || style.opacity <= 0.0 {
        return;
    }
    let area = on_screen(b.dimensions.border_box(), offset_x, offset_y, ctx);
    let shape = corners_of(b).map(|c| region::rounded(area, &c));
    let shape = shape.filter(|s| s.len() > 1);
    let rounded = shape.is_some();
    if let Some(shape) = shape {
        dl.push(DisplayItem::PushClipRegion {
            rects: shape.into(),
        });
    }
    let (x, y, w, h) = area;
    dl.push(DisplayItem::Backdrop {
        x,
        y,
        w,
        h,
        filters: style.backdrop_filters.clone(),
        opacity: style.opacity,
    });
    if rounded {
        dl.push(DisplayItem::PopClip);
    }
}

/// Most pieces all the text painted with a background is cut into.
pub(super) const MAX_TEXT_CELLS: usize = 4096;

/// The background layers with `background-clip: text` of one box: what the
/// text in it is filled with.
#[derive(Debug)]
pub(super) struct TextPaint {
    /// The topmost first, each with the tiles it is painted in.
    layers: Vec<(Sampler, Vec<BgTile>)>,
    /// Under them.
    color: Color,
}

/// What fills the text in `b`, if its background does.
pub(super) fn text_paint(
    b: &LayoutBox,
    offset_x: i32,
    offset_y: i32,
    ctx: &RecordContext,
) -> Option<TextPaint> {
    let style = &b.style;
    let fills = |l: &BackgroundLayer| l.clip == BackgroundBox::Text;
    if style.background_clip != BackgroundBox::Text && style.more_backgrounds.is_none() {
        return None;
    }
    if !has_background(style) || !style.background_layers().any(|l| fills(&l)) {
        return None;
    }
    let area = on_screen(b.dimensions.border_box(), offset_x, offset_y, ctx);
    let layers = style.background_layers().filter(fills).filter_map(|layer| {
        let placed_by = on_screen(origin_box(b, layer.origin), offset_x, offset_y, ctx);
        let tiles = gradient_tiles(&layer, placed_by, area);
        let first = tiles.first()?;
        let sampler = Sampler::new(layer.image, first.w as f32, first.h as f32)?;
        Some((sampler, tiles))
    });
    let has_color = style
        .background_layers()
        .next_back()
        .is_some_and(|l| fills(&l));
    Some(TextPaint {
        layers: layers.collect(),
        color: if has_color {
            style.background_color
        } else {
            Color::rgba(0, 0, 0, 0)
        },
    })
}

impl TextPaint {
    fn at(&self, x: f32, y: f32) -> Color {
        self.layers
            .iter()
            .rev()
            .fold(self.color, |under, (sampler, tiles)| {
                let inside = |t: &&BgTile| {
                    let (x, y) = (x - t.x as f32, y - t.y as f32);
                    x >= 0.0 && y >= 0.0 && x < t.w as f32 && y < t.h as f32
                };
                match tiles.iter().find(inside) {
                    Some(t) => over(sampler.at(x - t.x as f32, y - t.y as f32), under),
                    None => under,
                }
            })
    }

    /// `area` in pieces of one colour, taken off what is `left`.
    pub(super) fn cells(&self, area: ClipBox, left: &mut usize) -> Vec<(ClipBox, Color)> {
        let (x, y, w, h) = area;
        let (cols, rows) = ((w / 4).clamp(1, 48), (h / 4).clamp(1, 8));
        let (cols, rows) = if self.layers.is_empty() || (cols * rows) as usize > *left {
            (1, 1)
        } else {
            (cols, rows)
        };
        let edge = |i: u32, n: u32, len: u32| len * i / n;
        let mut out: Vec<(ClipBox, Color)> = Vec::new();
        let mut above = 0;
        for row in 0..rows {
            let (top, bottom) = (edge(row, rows, h), edge(row + 1, rows, h));
            let start = out.len();
            for col in 0..cols {
                let (from, to) = (edge(col, cols, w), edge(col + 1, cols, w));
                let color = self.at(
                    x as f32 + (from + to) as f32 / 2.0,
                    y as f32 + (top + bottom) as f32 / 2.0,
                );
                match out[start..].last_mut() {
                    Some((cell, c)) if *c == color => cell.2 += to - from,
                    _ => out.push((
                        (x + from as i32, y + top as i32, to - from, bottom - top),
                        color,
                    )),
                }
            }
            // The same row again makes the one above taller.
            let key = |(cell, c): &(ClipBox, Color)| (cell.0, cell.2, *c);
            if row > 0
                && out[above..start]
                    .iter()
                    .map(key)
                    .eq(out[start..].iter().map(key))
            {
                out[above..start]
                    .iter_mut()
                    .for_each(|(cell, _)| cell.3 += bottom - top);
                out.truncate(start);
            } else {
                above = start;
            }
        }
        out.retain(|(_, color)| color.a > 0);
        // (Text can be a little wider and taller than it was measured.)
        for (cell, _) in &mut out {
            let pad = h as i32 / 2;
            if cell.0 == x {
                cell.0 -= pad;
                cell.2 += pad as u32;
            }
            if cell.0 + cell.2 as i32 == x + w as i32 {
                cell.2 += pad as u32 + w / 4;
            }
            if cell.1 + cell.3 as i32 == y + h as i32 {
                cell.3 += pad as u32;
            }
        }
        *left = left.saturating_sub(out.len());
        out
    }
}

/// Whether nothing under the borders of `b` can show.
fn borders_cover(b: &LayoutBox) -> bool {
    let d = &b.dimensions.border;
    [d.top, d.right, d.bottom, d.left]
        .iter()
        .zip(b.border_edges())
        .all(|(w, e)| *w <= 0.0 || (e.style == BorderStyle::Solid && e.color.a == 255))
}

/// Most tiles of a gradient: each is several items.
const MAX_GRADIENT_TILES: u64 = 512;

/// About how many items all tiles of a gradient may take.
const MAX_GRADIENT_ITEMS: usize = 1 << 16;

/// The tiles of a gradient: it has no size of its own.
fn gradient_tiles(layer: &BackgroundLayer, placed_by: ClipBox, area: ClipBox) -> Vec<BgTile> {
    let whole = (placed_by.2, placed_by.3);
    // `auto` is all there is.
    let size = match layer.size {
        BackgroundSize::Explicit(w, h) => {
            BackgroundSize::Explicit(w.or(Some(whole.0 as f32)), h.or(Some(whole.1 as f32)))
        },
        _ => BackgroundSize::Auto,
    };
    tiles_over(
        placed_by,
        area,
        whole,
        &size,
        &layer.position,
        layer.repeat,
        MAX_GRADIENT_TILES,
    )
}

/// Paint the image of layer `index` of the background of `source`, sized
/// and placed by `placed_by`, over `area` (both on the screen).
fn record_background_image(
    source: &LayoutBox,
    index: usize,
    layer: BackgroundLayer,
    dl: &mut DisplayList,
    placed_by: ClipBox,
    area: ClipBox,
    opacity: f32,
) {
    let texture = source.background_textures.get(index).copied().flatten();
    let (tiles, texture) = match (layer.image, texture) {
        (BackgroundImage::Url(_), Some((texture, size))) => {
            let tiles = tiles_over(
                placed_by,
                area,
                size,
                &layer.size,
                &layer.position,
                layer.repeat,
                MAX_BG_TILES,
            );
            (tiles, Some((texture, size)))
        },
        (image, _) if image.is_gradient() => (gradient_tiles(&layer, placed_by, area), None),
        _ => return,
    };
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
        match texture {
            None => record_gradient(dl, (t.x, t.y, t.w, t.h), layer.image, opacity, budget),
            Some((texture, texture_size)) => dl.push(DisplayItem::Blit {
                texture,
                x: t.x,
                y: t.y,
                w: t.w,
                h: t.h,
                texture_size,
            }),
        }
    }
    if clipped {
        dl.push(DisplayItem::PopClip);
    }
}

/// `inset` and `outset` are solid, with the light from the top left.
fn lit_side(side: usize, style: BorderStyle, color: Color) -> (BorderStyle, Color) {
    let top_left = matches!(side, 0 | 3);
    match style {
        BorderStyle::Inset if top_left => (BorderStyle::Solid, darken_color(color)),
        BorderStyle::Outset if !top_left => (BorderStyle::Solid, darken_color(color)),
        BorderStyle::Inset | BorderStyle::Outset => (BorderStyle::Solid, color),
        _ => (style, color),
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
    let b = &d.border;
    if b.top <= 0.0 && b.right <= 0.0 && b.bottom <= 0.0 && b.left <= 0.0 {
        return;
    }
    // Top, right, bottom, left.
    let widths = [b.top, b.right, b.bottom, b.left];
    let edges = layout_box.border_edges();
    let sides: [_; 4] = std::array::from_fn(|i| (widths[i], edges[i].style, edges[i].color));
    let mut corners = corners_of(layout_box);
    // Turned rows of one pixel would leave holes.
    if ctx.projection.is_some_and(|p| !p.is_upright()) {
        corners = None;
    }
    let area = on_screen(d.border_box(), offset_x, offset_y, ctx);
    record_sides(dl, area, sides, corners);
}

/// Record the sides of a border: top, right, bottom, left.
pub(super) fn record_sides(
    dl: &mut DisplayList,
    (bx, by, bw, bh): ClipBox,
    sides: [(f32, BorderStyle, Color); 4],
    corners: Option<Corners>,
) {
    let sides: [_; 4] = std::array::from_fn(|i| {
        let (style, color) = lit_side(i, sides[i].1, sides[i].2);
        (sides[i].0, style, color)
    });
    let shown = |i: usize| sides[i].0 > 0.0 && sides[i].1 != BorderStyle::None;
    if !(0..4).any(shown) {
        return;
    }
    if let Some(corners) = corners {
        if (0..4)
            .filter(|i| shown(*i))
            .all(|i| sides[i].1 == BorderStyle::Solid)
        {
            let widths = std::array::from_fn(|i| if shown(i) { sides[i].0 as i32 } else { 0 });
            let parts = region::border_sides((bx, by, bw, bh), &corners, widths);
            for (part, (_, _, color)) in parts.into_iter().zip(sides) {
                if !part.is_empty() && color.a > 0 {
                    dl.push(DisplayItem::FillRegion {
                        rects: part.into(),
                        color,
                    });
                }
            }
            return;
        }
        // Other styles are straight up to the outer edge.
        let rects = region::rounded((bx, by, bw, bh), &corners).into();
        dl.push(DisplayItem::PushClipRegion { rects });
    }

    for (i, (width, style, color)) in sides.into_iter().enumerate() {
        if !shown(i) {
            continue;
        }
        let side = width as u32;
        let (x, y, w, h) = match i {
            0 => (bx, by, bw, side),
            1 => (bx + bw as i32 - width as i32, by, side, bh),
            2 => (bx, by + bh as i32 - width as i32, bw, side),
            _ => (bx, by, side, bh),
        };
        dl.push(DisplayItem::BorderEdge {
            x,
            y,
            w,
            h,
            color,
            style,
            horizontal: i % 2 == 0,
        });
    }
    if corners.is_some() {
        dl.push(DisplayItem::PopClip);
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
    let ow = style.outline_width.min(MAX_LAYOUT_PX);
    let oo = style.outline_offset.clamp(-MAX_LAYOUT_PX, MAX_LAYOUT_PX);
    let ox = region::pixel((border.x - ctx.scroll_x + offset_x as f32 - oo - ow).floor());
    let oy = region::pixel((border.y - ctx.scroll_y + offset_y as f32 - oo - ow).floor());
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
    inset: bool,
    dl: &mut DisplayList,
    offset_x: i32,
    offset_y: i32,
    ctx: &RecordContext,
) {
    let shadows = &layout_box.style.box_shadow;
    if !shadows.iter().any(|s| s.inset == inset) {
        return;
    }

    let d = &layout_box.dimensions;
    let corner = |corners: &Corners| corners.iter().fold(0.0f32, |max, c| max.max(c.0.min(c.1)));
    let corners = corners_of(layout_box);

    // (The first is on top.)
    for shadow in shadows.iter().rev().filter(|s| s.inset == inset) {
        let (area, radius) = if shadow.inset {
            let widths = [d.border.top, d.border.right, d.border.bottom, d.border.left];
            let inner = corners.map(|c| region::inner_corners(&c, widths));
            (d.padding_box(), inner)
        } else {
            (d.border_box(), corners)
        };
        let area = on_screen(area, offset_x, offset_y, ctx);
        dl.push_shadow(area, radius.as_ref().map_or(0.0, corner), *shadow);
    }
}
