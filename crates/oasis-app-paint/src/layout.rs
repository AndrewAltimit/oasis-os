//! Content-area layout for Paint.
//!
//! [`PaintLayout::compute_panned`] is the single source of truth for where the
//! menu bar, info strip, canvas, palette strip and Open picker sit. Both
//! the renderer and the click hit-tester call it with the same content
//! size, so a click on a drawn canvas pixel always maps back to that pixel.

/// Menu bar height (matches the other apps' `MenuBar` strips).
pub(crate) const MENU_H: u32 = 18;
/// Info strip height (tool / size / layer / cursor / file).
pub(crate) const INFO_H: u32 = 14;
/// Palette strip height at the bottom.
pub(crate) const PALETTE_H: u32 = 14;
/// Padding around the canvas area.
const PAD: u32 = 4;
/// Row height of the Open picker list.
pub(crate) const PICKER_ROW_H: u32 = 12;
/// Size of the unsaved-changes prompt and height of its buttons.
const PROMPT_W: u32 = 316;
const PROMPT_H: u32 = 58;
const PROMPT_BUTTON_H: u32 = 18;
/// Number of palette swatches.
const SWATCHES: u32 = 16;

/// Axis-aligned rectangle in content-local coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub(crate) fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w as i32 && y < self.y + self.h as i32
    }
}

/// Resolved layout for one content rect + canvas size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PaintLayout {
    /// Menu bar strip.
    pub menu: Rect,
    /// Info text strip under the menu.
    pub info: Rect,
    /// On-screen canvas rectangle (canvas pixels * `scale`), shifted by
    /// the pan when the canvas is bigger than [`Self::view`].
    pub canvas: Rect,
    /// The part of the content area the canvas may draw into (clip to
    /// it: a panned canvas extends past it).
    pub view: Rect,
    /// Screen pixels per canvas pixel (>= 1).
    pub scale: u32,
    /// Palette strip at the bottom.
    pub palette: Rect,
    /// Width of one palette swatch.
    pub swatch_w: u32,
}

impl PaintLayout {
    /// Lay out a `cw` x `ch` content rect whose top-left is `(cx, cy)` for
    /// a `canvas_w` x `canvas_h` canvas, unpanned.
    #[cfg(test)]
    pub(crate) fn compute(
        cx: i32,
        cy: i32,
        cw: u32,
        ch: u32,
        canvas_w: u32,
        canvas_h: u32,
    ) -> Self {
        Self::compute_panned(cx, cy, cw, ch, canvas_w, canvas_h, (0, 0))
    }

    /// The layout with the canvas scrolled by `pan` screen pixels
    /// (clamped to the canvas overhang; 0 on an axis where it fits).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn compute_panned(
        cx: i32,
        cy: i32,
        cw: u32,
        ch: u32,
        canvas_w: u32,
        canvas_h: u32,
        pan: (u32, u32),
    ) -> Self {
        let menu = Rect {
            x: cx,
            y: cy,
            w: cw,
            h: MENU_H,
        };
        let info = Rect {
            x: cx,
            y: cy + MENU_H as i32,
            w: cw,
            h: INFO_H,
        };
        let palette_y = cy + ch.saturating_sub(PALETTE_H) as i32;
        let swatch_w = (cw.saturating_sub(2 * PAD) / SWATCHES).clamp(1, 20);
        let palette = Rect {
            x: cx + PAD as i32,
            y: palette_y,
            w: swatch_w * SWATCHES,
            h: PALETTE_H,
        };

        let area_top = info.y + INFO_H as i32 + PAD as i32;
        let area_h = (palette_y - PAD as i32 - area_top).max(1) as u32;
        let area_w = cw.saturating_sub(2 * PAD).max(1);
        let scale = (area_w / canvas_w.max(1))
            .min(area_h / canvas_h.max(1))
            .max(1);
        let px_w = canvas_w * scale;
        let px_h = canvas_h * scale;
        let pan_x = pan.0.min(px_w.saturating_sub(area_w)) as i32;
        let pan_y = pan.1.min(px_h.saturating_sub(area_h)) as i32;
        let canvas = Rect {
            // Centred in the view, like `y` (centring in `cw` put a wider
            // canvas's first columns under the left padding, unreachable).
            x: cx + PAD as i32 + (area_w.saturating_sub(px_w) / 2) as i32 - pan_x,
            y: area_top + (area_h.saturating_sub(px_h) / 2) as i32 - pan_y,
            w: px_w,
            h: px_h,
        };
        let view = Rect {
            x: cx + PAD as i32,
            y: area_top,
            w: area_w,
            h: area_h,
        };
        Self {
            menu,
            info,
            canvas,
            view,
            scale,
            palette,
            swatch_w,
        }
    }

    /// Canvas pixel under `(x, y)`, if the point is on the canvas.
    pub(crate) fn canvas_pixel_at(&self, x: i32, y: i32) -> Option<(i32, i32)> {
        if !self.canvas.contains(x, y) || !self.view.contains(x, y) {
            return None;
        }
        let s = self.scale as i32;
        Some(((x - self.canvas.x) / s, (y - self.canvas.y) / s))
    }

    /// Canvas position under `(x, y)`; outside the canvas for a point off
    /// it (a pointer stroke leaving the picture).
    pub(crate) fn canvas_pos(&self, x: i32, y: i32) -> (i32, i32) {
        let s = self.scale as i32;
        (
            (x - self.canvas.x).div_euclid(s),
            (y - self.canvas.y).div_euclid(s),
        )
    }

    /// The visible canvas pixel closest to `(x, y)`.
    pub(crate) fn nearest_visible_pixel(&self, x: i32, y: i32) -> Option<(i32, i32)> {
        let (c, v) = (self.canvas, self.view);
        let axis = |p: i32, c0: i32, cs: u32, v0: i32, vs: u32| {
            let last = (c0 + cs as i32).min(v0 + vs as i32) - 1;
            p.min(last).max(c0.max(v0))
        };
        self.canvas_pixel_at(axis(x, c.x, c.w, v.x, v.w), axis(y, c.y, c.h, v.y, v.h))
    }

    /// The unsaved-changes prompt panel, over the middle of the canvas.
    pub(crate) fn prompt(&self) -> Rect {
        let w = self.menu.w.saturating_sub(2 * PAD).clamp(1, PROMPT_W);
        Rect {
            x: self.menu.x + (self.menu.w.saturating_sub(w) / 2) as i32,
            y: self.view.y + (self.view.h.saturating_sub(PROMPT_H) / 2) as i32,
            w,
            h: PROMPT_H,
        }
    }

    /// Button `i` (of 3) of the unsaved-changes prompt.
    pub(crate) fn prompt_button(&self, i: usize) -> Rect {
        let p = self.prompt();
        let step = p.w / 3;
        Rect {
            x: p.x + (i as u32 * step + PAD) as i32,
            y: p.y + (PROMPT_H - PROMPT_BUTTON_H - PAD) as i32,
            w: step.saturating_sub(2 * PAD).max(1),
            h: PROMPT_BUTTON_H,
        }
    }

    /// Prompt button under `(x, y)`.
    pub(crate) fn prompt_button_at(&self, x: i32, y: i32) -> Option<usize> {
        (0..3).find(|&i| self.prompt_button(i).contains(x, y))
    }

    /// The pan closest to `pan` that keeps canvas pixel `(px, py)` inside
    /// [`Self::view`] (scrolls only once the pixel would leave it, so a
    /// mouse stroke over visible pixels never moves the canvas).
    pub(crate) fn pan_to_show(&self, pan: (u32, u32), px: i32, py: i32) -> (u32, u32) {
        let s = self.scale;
        let axis = |pan: u32, p: i32, view: u32, size: u32| {
            let start = p.max(0) as u32 * s;
            let mut pan = pan;
            if start < pan {
                pan = start;
            } else if start + s > pan + view {
                pan = (start + s).saturating_sub(view);
            }
            pan.min(size.saturating_sub(view))
        };
        (
            axis(pan.0, px, self.view.w, self.canvas.w),
            axis(pan.1, py, self.view.h, self.canvas.h),
        )
    }

    /// Screen rectangle of canvas pixel `(px, py)`.
    pub(crate) fn pixel_rect(&self, px: i32, py: i32) -> Rect {
        Rect {
            x: self.canvas.x + px * self.scale as i32,
            y: self.canvas.y + py * self.scale as i32,
            w: self.scale,
            h: self.scale,
        }
    }

    /// Screen rectangle of palette swatch `i`.
    pub(crate) fn swatch_rect(&self, i: usize) -> Rect {
        Rect {
            x: self.palette.x + (i as u32 * self.swatch_w) as i32,
            y: self.palette.y + 1,
            w: self.swatch_w.saturating_sub(1).max(1),
            h: PALETTE_H - 2,
        }
    }

    /// Palette swatch index under `(x, y)`.
    pub(crate) fn swatch_at(&self, x: i32, y: i32) -> Option<usize> {
        if !self.palette.contains(x, y) {
            return None;
        }
        let i = ((x - self.palette.x) as u32 / self.swatch_w) as usize;
        (i < SWATCHES as usize).then_some(i)
    }

    /// The Open picker panel (overlays the canvas area).
    pub(crate) fn picker(&self) -> Rect {
        let top = self.info.y + INFO_H as i32 + PAD as i32;
        Rect {
            x: self.menu.x + 2 * PAD as i32,
            y: top,
            w: self.menu.w.saturating_sub(4 * PAD).max(40),
            h: (self.palette.y - PAD as i32 - top).max(PICKER_ROW_H as i32 * 2) as u32,
        }
    }

    /// Number of file rows the picker can show (below its header row).
    pub(crate) fn picker_rows(&self) -> usize {
        (self.picker().h / PICKER_ROW_H).saturating_sub(1).max(1) as usize
    }

    /// Picker list row (0-based, relative to the scroll offset) under
    /// `(x, y)`.
    pub(crate) fn picker_row_at(&self, x: i32, y: i32) -> Option<usize> {
        let p = self.picker();
        if !p.contains(x, y) {
            return None;
        }
        let rel = (y - p.y) as u32 / PICKER_ROW_H;
        (rel >= 1).then(|| (rel - 1) as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_fits_between_info_and_palette() {
        let l = PaintLayout::compute(0, 0, 400, 300, 64, 48);
        assert!(l.canvas.y >= l.info.y + INFO_H as i32);
        assert!(l.canvas.y + l.canvas.h as i32 <= l.palette.y);
        assert!(l.canvas.x >= 0 && l.canvas.x + l.canvas.w as i32 <= 400);
        assert_eq!(l.canvas.w, 64 * l.scale);
    }

    #[test]
    fn pixel_rect_round_trips() {
        let l = PaintLayout::compute(10, 20, 480, 272, 64, 48);
        for (px, py) in [(0, 0), (63, 47), (17, 9)] {
            let r = l.pixel_rect(px, py);
            assert_eq!(l.canvas_pixel_at(r.x, r.y), Some((px, py)));
            assert_eq!(
                l.canvas_pixel_at(r.x + r.w as i32 - 1, r.y + r.h as i32 - 1),
                Some((px, py))
            );
        }
        assert_eq!(l.canvas_pixel_at(l.canvas.x - 1, l.canvas.y), None);
    }

    #[test]
    fn swatches_hit_test() {
        let l = PaintLayout::compute(0, 0, 480, 272, 64, 48);
        for i in 0..16 {
            let r = l.swatch_rect(i);
            assert_eq!(l.swatch_at(r.x, r.y), Some(i));
        }
    }

    #[test]
    fn tiny_content_does_not_panic() {
        let l = PaintLayout::compute(0, 0, 10, 10, 256, 256);
        assert_eq!(l.scale, 1);
        let _ = l.picker_rows();
    }
}
