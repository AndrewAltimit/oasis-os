//! Bitmap-font text at the backing store's resolution.
//!
//! [`glyph_rects`] turns a glyph into rectangles of device pixels, and
//! [`GlyphAtlas`] keeps every glyph drawn so far on one offscreen canvas,
//! so a line of text is one call into JS copying regions of a single
//! source image. (It used to be one `drawImage` call per character, each
//! from a `<canvas>` element of its own.)

use std::collections::HashMap;

use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement};

use oasis_rasterize::GlyphCacheKey;
use oasis_types::backend::Color;
use oasis_types::bitmap_font;
use oasis_types::error::Result;

use crate::device::DeviceScale;
use crate::renderer::{js_err, make_canvas};

/// A half-open device-pixel rectangle `(x0, y0, x1, y1)` within a glyph
/// cell.
pub(crate) type InkRect = (i32, i32, i32, i32);

/// Rasterize `ch` for `scale`: the cell size in device pixels and the
/// rectangles of ink (which may overlap).
///
/// At scale 1 this is exactly `oasis_rasterize::glyph_mask`, the pixels the
/// SDL and software backends draw. At any other scale each of the 8x8 source
/// bits becomes a block of the *same* whole number of device pixels, at the
/// nearest device position: strokes keep one thickness where enlarging the
/// finished text by, say, 1.4 made some of them twice as wide as others.
/// Neighbouring bits are joined, so no stroke breaks apart.
pub(crate) fn glyph_rects(
    ch: char,
    font_size: u16,
    scale: DeviceScale,
    bold: bool,
    italic: bool,
    out: &mut Vec<InkRect>,
) -> (u32, u32) {
    out.clear();
    if scale.is_one() || bitmap_font::is_smooth_triangle(ch) {
        let px = scale.edge(f64::from(font_size)).clamp(1.0, 4096.0) as u16;
        let mut mask = Vec::new();
        let size = oasis_rasterize::glyph_mask(ch, px, bold, italic, &mut mask);
        oasis_rasterize::mask_runs(&mask, size.0, |y, x0, x1| out.push((x0, y, x1, y + 1)));
        return size;
    }

    let em = scale.len(f64::from(font_size.max(1)));
    let bit = em / 8.0;
    let stem = (bit.round() as i32).max(1);
    let at = |i: i32| (f64::from(i) * bit).floor() as i32;
    let bits = bitmap_font::glyph(ch);
    let left_pad = i32::from(bitmap_font::glyph_metrics(ch).0);
    let ink = |row: i32, col: i32| {
        (0..8).contains(&row) && (0..8).contains(&col) && bits[row as usize] & (0x80 >> col) != 0
    };
    // Faux bold is the bitmap font's one-pixel double strike.
    let strike = if bold { scale.stroke(1.0) as i32 } else { 0 };
    let height = em.ceil() as i32;
    let (mut width, mut left) = (1, 0);
    for row in 0..8 {
        let shear = if italic {
            (f64::from(7 - row) * em / 32.0) as i32
        } else {
            0
        };
        let y0 = at(row);
        for col in 0..8 {
            if !ink(row, col) {
                continue;
            }
            let x0 = at(col - left_pad);
            // Reach the next bit's block when that bit is set too.
            let reach = |joined: bool, from: i32, next: i32| {
                if joined { stem.max(next - from) } else { stem }
            };
            let x1 = x0 + reach(ink(row, col + 1), x0, at(col - left_pad + 1));
            // A diagonal neighbour counts: the corner must stay closed.
            let below = (-1..=1).any(|d| ink(row + 1, col + d));
            let y1 = (y0 + reach(below, y0, at(row + 1))).min(height);
            let rect = (x0 + shear, y0, x1 + shear + strike, y1);
            width = width.max(rect.2);
            left = left.min(rect.0);
            out.push(rect);
        }
    }
    // No glyph has ink left of its padding; this only guards the atlas.
    debug_assert!(left >= 0, "{ch:?} has ink left of its cell");
    (width as u32, height as u32)
}

/// Where a glyph sits on the atlas canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Slot {
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) w: u32,
    pub(crate) h: u32,
}

/// Packs glyph cells into rows ("shelves") of a square, left to right and
/// top to bottom, one empty pixel apart.
#[derive(Debug)]
struct Shelves {
    side: u32,
    x: u32,
    y: u32,
    row_h: u32,
}

impl Shelves {
    fn new(side: u32) -> Self {
        Self {
            side,
            x: 0,
            y: 0,
            row_h: 0,
        }
    }

    /// Room for a `w` x `h` cell, or `None` when the square is full.
    fn place(&mut self, w: u32, h: u32) -> Option<Slot> {
        if w > self.side {
            return None;
        }
        if self.x + w > self.side {
            (self.x, self.y, self.row_h) = (0, self.y + self.row_h, 0);
        }
        if self.y + h > self.side {
            return None;
        }
        let slot = Slot {
            x: self.x,
            y: self.y,
            w,
            h,
        };
        self.x += w + 1;
        self.row_h = self.row_h.max(h + 1);
        Some(slot)
    }
}

/// Side of a fresh atlas, and what it may double up to.
const ATLAS_SIDE: u32 = 1024;
const ATLAS_MAX_SIDE: u32 = 4096;

/// Every glyph drawn so far, on one canvas.
pub(crate) struct GlyphAtlas {
    pub(crate) canvas: HtmlCanvasElement,
    ctx: CanvasRenderingContext2d,
    slots: HashMap<GlyphCacheKey, Slot>,
    shelves: Shelves,
    /// The scale the glyphs were drawn for.
    scale: DeviceScale,
    rects: Vec<InkRect>,
}

/// Outcome of [`GlyphAtlas::slot`].
pub(crate) enum Lookup {
    /// The glyph is on the canvas.
    At(Slot),
    /// No room is left: draw what was collected, then [`GlyphAtlas::reset`]
    /// and look the glyph up again.
    Full,
}

impl GlyphAtlas {
    pub(crate) fn new(scale: DeviceScale) -> Result<Self> {
        let (canvas, ctx) = make_canvas(ATLAS_SIDE, ATLAS_SIDE)?;
        Ok(Self {
            canvas,
            ctx,
            slots: HashMap::new(),
            shelves: Shelves::new(ATLAS_SIDE),
            scale,
            rects: Vec::new(),
        })
    }

    pub(crate) fn scale(&self) -> DeviceScale {
        self.scale
    }

    /// Forget every glyph, on a canvas twice the size if that is allowed.
    pub(crate) fn reset(&mut self) {
        let side = (self.shelves.side * 2).min(ATLAS_MAX_SIDE);
        // Setting the size clears the canvas, also to the same size.
        self.canvas.set_width(side);
        self.canvas.set_height(side);
        self.slots.clear();
        self.shelves = Shelves::new(side);
    }

    /// Find `ch` on the canvas, drawing it there on first use.
    ///
    /// `color` must be opaque: translucent text is drawn with
    /// `globalAlpha`, so a fade does not fill the atlas with copies.
    pub(crate) fn slot(
        &mut self,
        ch: char,
        font_size: u16,
        color: Color,
        bold: bool,
        italic: bool,
        css: &str,
    ) -> Lookup {
        let key = GlyphCacheKey::new(ch, font_size, color, bold, italic);
        if let Some(slot) = self.slots.get(&key) {
            return Lookup::At(*slot);
        }
        let (w, h) = glyph_rects(ch, font_size, self.scale, bold, italic, &mut self.rects);
        // A glyph larger than the largest atlas is cut off, not looped on.
        let (w, h) = (w.min(ATLAS_MAX_SIDE), h.min(ATLAS_MAX_SIDE));
        let Some(slot) = self.shelves.place(w, h) else {
            return Lookup::Full;
        };
        self.ctx.set_fill_style_str(css);
        for &(x0, y0, x1, y1) in &self.rects {
            self.ctx.fill_rect(
                f64::from(slot.x) + f64::from(x0),
                f64::from(slot.y) + f64::from(y0),
                f64::from(x1 - x0),
                f64::from(y1 - y0),
            );
        }
        self.slots.insert(key, slot);
        Lookup::At(slot)
    }
}

/// `drawImage` arguments for a run of glyphs: six floats per glyph,
/// `[source x, source y, w, h, x, y]`.
#[derive(Default)]
pub(crate) struct GlyphRun(pub(crate) Vec<f32>);

impl GlyphRun {
    pub(crate) fn push(&mut self, slot: Slot, x: f64, y: f64) {
        self.0.extend_from_slice(&[
            slot.x as f32,
            slot.y as f32,
            slot.w as f32,
            slot.h as f32,
            x as f32,
            y as f32,
        ]);
    }

    /// Draw the run from `atlas` onto `ctx` in one call and empty it.
    pub(crate) fn draw(
        &mut self,
        ctx: &CanvasRenderingContext2d,
        atlas: &GlyphAtlas,
    ) -> Result<()> {
        if self.0.is_empty() {
            return Ok(());
        }
        let r = crate::batch::draw_glyphs(ctx, &atlas.canvas, &self.0).map_err(js_err);
        self.0.clear();
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scale(s: f64) -> DeviceScale {
        DeviceScale::for_screen(s, 480, 272)
    }

    /// The glyph as a `w` x `h` coverage grid.
    fn grid(ch: char, fs: u16, s: f64, bold: bool, italic: bool) -> (usize, Vec<bool>) {
        let mut rects = Vec::new();
        let (w, h) = glyph_rects(ch, fs, scale(s), bold, italic, &mut rects);
        let mut g = vec![false; (w * h) as usize];
        for (x0, y0, x1, y1) in rects {
            assert!(x0 >= 0 && y0 >= 0 && x1 as u32 <= w && y1 as u32 <= h);
            for y in y0..y1 {
                for x in x0..x1 {
                    g[(y as u32 * w + x as u32) as usize] = true;
                }
            }
        }
        (w as usize, g)
    }

    #[test]
    fn scale_one_matches_the_shared_rasterizer() {
        for ch in ' '..='~' {
            for (bold, italic) in [(false, false), (true, false), (false, true)] {
                let mut mask = Vec::new();
                let (w, _) = oasis_rasterize::glyph_mask(ch, 10, bold, italic, &mut mask);
                let (gw, g) = grid(ch, 10, 1.0, bold, italic);
                assert_eq!((gw, g), (w as usize, mask), "{ch:?}");
            }
        }
    }

    /// Whole multiples of an 8 px font are the source bits, enlarged.
    #[test]
    fn whole_scales_of_eight_pixel_text_are_exact_blocks() {
        for ch in '!'..='~' {
            let (w1, g1) = grid(ch, 8, 1.0, false, false);
            let (w3, g3) = grid(ch, 8, 3.0, false, false);
            for (i, _) in g3.iter().enumerate().filter(|(_, on)| **on) {
                let (x, y) = (i % w3 / 3, i / w3 / 3);
                assert!(g1[y * w1 + x], "{ch:?} has stray ink");
            }
            let count = |g: &[bool]| g.iter().filter(|on| **on).count();
            assert_eq!(count(&g3), count(&g1) * 9, "{ch:?}");
        }
    }

    /// The defect this replaces: text enlarged by a fraction had strokes
    /// one and two pixels wide side by side.
    #[test]
    fn vertical_strokes_have_one_width_at_fractional_scales() {
        for s in [1.2, 1.337, 1.4, 1.5, 1.711, 2.25, 2.78] {
            for ch in ['l', 'i', 'H', 'N', 'u', '1', '|'] {
                let (w, g) = grid(ch, 8, s, false, false);
                let bits = bitmap_font::glyph(ch);
                let row = 3;
                let runs = |v: Vec<bool>| {
                    let mut out: Vec<usize> = Vec::new();
                    let mut prev = false;
                    for on in v {
                        if on && !prev {
                            out.push(0);
                        }
                        if on && let Some(l) = out.last_mut() {
                            *l += 1;
                        }
                        prev = on;
                    }
                    out
                };
                let src = runs((0..8).map(|c| bits[row] & (0x80 >> c) != 0).collect());
                // Its last device row: the first may still be the row above's.
                let y = ((row + 1) as f64 * s).floor() as usize - 1;
                let got = runs(g[y * w..(y + 1) * w].to_vec());
                assert_eq!(src.len(), got.len(), "{ch:?} at {s}: strokes merged");
                for (a, na) in src.iter().zip(&got) {
                    for (b, nb) in src.iter().zip(&got) {
                        assert!(
                            a != b || na.abs_diff(*nb) <= usize::from(*a > 1),
                            "{ch:?} {s}"
                        );
                    }
                }
            }
        }
    }

    /// No scale may tear a glyph: as many connected pieces as the source.
    #[test]
    fn strokes_stay_connected() {
        fn pieces(w: usize, g: &[bool]) -> usize {
            let mut seen = vec![false; g.len()];
            let mut n = 0;
            for start in 0..g.len() {
                if !g[start] || seen[start] {
                    continue;
                }
                n += 1;
                let mut todo = vec![start];
                seen[start] = true;
                while let Some(i) = todo.pop() {
                    let (x, y) = ((i % w) as i32, (i / w) as i32);
                    for (dx, dy) in (-1..=1).flat_map(|dx| (-1..=1).map(move |dy| (dx, dy))) {
                        let (nx, ny) = (x + dx, y + dy);
                        if nx < 0 || ny < 0 || nx >= w as i32 {
                            continue;
                        }
                        let j = ny as usize * w + nx as usize;
                        if j < g.len() && g[j] && !seen[j] {
                            seen[j] = true;
                            todo.push(j);
                        }
                    }
                }
            }
            n
        }
        for ch in '!'..='~' {
            let (w, g) = grid(ch, 8, 1.0, false, false);
            let want = pieces(w, &g);
            for s in [1.1, 1.25, 1.337, 1.4, 1.6, 1.711, 2.3, 2.78] {
                let (w, g) = grid(ch, 8, s, false, false);
                assert_eq!(pieces(w, &g), want, "{ch:?} at scale {s}");
            }
        }
    }

    #[test]
    fn shelves_never_overlap_and_report_full() {
        let mut shelves = Shelves::new(64);
        let mut placed: Vec<Slot> = Vec::new();
        let sizes = [(7, 10), (12, 20), (3, 8), (20, 12)];
        for (w, h) in sizes.iter().cycle() {
            let Some(s) = shelves.place(*w, *h) else {
                break;
            };
            assert!(s.x + s.w <= 64 && s.y + s.h <= 64);
            for o in &placed {
                let apart =
                    s.x >= o.x + o.w || o.x >= s.x + s.w || s.y >= o.y + o.h || o.y >= s.y + s.h;
                assert!(apart, "{s:?} overlaps {o:?}");
            }
            placed.push(s);
        }
        assert!(placed.len() >= 12, "only {} fit", placed.len());
        assert_eq!(shelves.place(65, 1), None);
    }
}
