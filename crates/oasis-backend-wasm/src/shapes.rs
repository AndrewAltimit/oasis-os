//! `SdiShapes` implementation for the WASM backend.
//!
//! Shapes cover the area `oasis_types::rasterize` defines for every backend
//! (a circle of radius `r` is `2 * r + 1` pixels wide around the middle of
//! its centre pixel, a line covers both its end pixels), drawn with native
//! Canvas 2D paths at device resolution. Straight edges lie on whole device
//! pixels; only curves and diagonals are antialiased.

use oasis_types::backend::{Color, SdiCore, SdiShapes, SdiVector};
use oasis_types::error::Result;

use crate::renderer::{WasmBackend, brush_nudge, js_err};

impl WasmBackend {
    /// Trace a rounded rectangle given in device pixels.
    pub(crate) fn trace_rounded_rect(
        &self,
        (x, y, w, h): (f64, f64, f64, f64),
        radius: f64,
    ) -> Result<()> {
        let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
        let ctx = &self.ctx;
        ctx.begin_path();
        ctx.move_to(x + r, y);
        for (corner, to) in [
            ((x + w, y), (x + w, y + r)),
            ((x + w, y + h), (x + w - r, y + h)),
            ((x, y + h), (x, y + h - r)),
            ((x, y), (x + r, y)),
        ] {
            // (`arcTo` draws the straight side up to the corner itself.)
            ctx.arc_to(corner.0, corner.1, to.0, to.1, r)
                .map_err(js_err)?;
        }
        ctx.close_path();
        Ok(())
    }

    /// Trace a circle of `radius` virtual pixels around the middle of pixel
    /// `(cx, cy)`.
    fn trace_circle(&self, cx: i32, cy: i32, radius: f64) -> Result<()> {
        let (x, y) = self.device_point(cx, cy, 0.5);
        self.ctx.begin_path();
        self.ctx
            .arc(x, y, self.scale.len(radius), 0.0, std::f64::consts::TAU)
            .map_err(js_err)
    }

    /// Stroke the line from the middle of the brush at `a` to that at `b`.
    /// `cap` is the Canvas `lineCap` to end it with.
    pub(crate) fn stroke_segment(
        &mut self,
        a: (i32, i32),
        b: (i32, i32),
        width: u16,
        color: Color,
        cap: &str,
    ) {
        let nudge = brush_nudge(width);
        // An axis-aligned line gets the rounding a filled rectangle gets,
        // so it stays sharp and is as thick as the next one.
        let thick = if a.0 == b.0 || a.1 == b.1 {
            self.scale.stroke(f64::from(width.max(1)))
        } else {
            self.scale.len(f64::from(width.max(1)))
        };
        let (mut p, mut q) = (
            self.device_point(a.0, a.1, nudge),
            self.device_point(b.0, b.1, nudge),
        );
        let on_pixels = |v: f64| (v - thick / 2.0).round() + thick / 2.0;
        if a.1 == b.1 {
            p.1 = on_pixels(p.1);
            q.1 = p.1;
        }
        if a.0 == b.0 {
            p.0 = on_pixels(p.0);
            q.0 = p.0;
        }
        self.ctx.begin_path();
        self.ctx.move_to(p.0, p.1);
        self.ctx.line_to(q.0, q.1);
        self.ctx.set_line_cap(cap);
        self.set_stroke(color, thick);
        self.ctx.stroke();
    }
}

impl SdiShapes for WasmBackend {
    fn fill_rounded_rect(
        &mut self,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        radius: u16,
        color: Color,
    ) -> Result<()> {
        if radius == 0 {
            return self.fill_rect(x, y, w, h, color);
        }
        if w == 0 || h == 0 || color.a == 0 {
            return Ok(());
        }
        let rect = self.device_rect(x, y, w, h);
        self.trace_rounded_rect(rect, self.scale.len(f64::from(radius)))?;
        self.set_fill(color);
        self.ctx.fill();
        Ok(())
    }

    fn stroke_rect(
        &mut self,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        stroke_width: u16,
        color: Color,
    ) -> Result<()> {
        // A zero width draws nothing, as in the trait default (Canvas would
        // ignore `lineWidth = 0` and stroke with the previous width).
        if w == 0 || h == 0 || stroke_width == 0 || color.a == 0 {
            return Ok(());
        }
        let (dx, dy, dw, dh) = self.device_rect(x, y, w, h);
        let thick = self.scale.stroke(f64::from(stroke_width));
        self.set_fill(color);
        if thick * 2.0 >= dw.min(dh) {
            self.ctx.fill_rect(dx, dy, dw, dh);
            return Ok(());
        }
        let inner = dh - 2.0 * thick;
        self.ctx.fill_rect(dx, dy, dw, thick);
        self.ctx.fill_rect(dx, dy + dh - thick, dw, thick);
        self.ctx.fill_rect(dx, dy + thick, thick, inner);
        self.ctx
            .fill_rect(dx + dw - thick, dy + thick, thick, inner);
        Ok(())
    }

    fn stroke_rounded_rect(
        &mut self,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        radius: u16,
        stroke_width: u16,
        color: Color,
    ) -> Result<()> {
        if w == 0 || h == 0 || color.a == 0 {
            return Ok(());
        }
        // Zero counts as 1 (trait default).
        if radius == 0 {
            return self.stroke_rect(x, y, w, h, stroke_width.max(1), color);
        }
        let (dx, dy, dw, dh) = self.device_rect(x, y, w, h);
        // A stroke wider than the box fills it.
        let thick = self
            .scale
            .stroke(f64::from(stroke_width.max(1)))
            .min(dw.min(dh));
        // The path runs along the middle of the stroke, so its radius is
        // half a stroke less than that of the outer edge.
        let inset = thick / 2.0;
        self.trace_rounded_rect(
            (dx + inset, dy + inset, dw - thick, dh - thick),
            self.scale.len(f64::from(radius)) - inset,
        )?;
        self.set_stroke(color, thick);
        self.ctx.stroke();
        Ok(())
    }

    fn draw_line(
        &mut self,
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        width: u16,
        color: Color,
    ) -> Result<()> {
        if color.a == 0 {
            return Ok(());
        }
        // Square ends: both end pixels are covered. Widths <= 1 are the
        // 1-pixel line (trait default).
        self.stroke_segment((x1, y1), (x2, y2), width, color, "square");
        Ok(())
    }

    fn fill_circle(&mut self, cx: i32, cy: i32, radius: u16, color: Color) -> Result<()> {
        if radius == 0 || color.a == 0 {
            return Ok(());
        }
        self.trace_circle(cx, cy, f64::from(radius) + 0.5)?;
        self.set_fill(color);
        self.ctx.fill();
        Ok(())
    }

    fn stroke_circle(
        &mut self,
        cx: i32,
        cy: i32,
        radius: u16,
        stroke_width: u16,
        color: Color,
    ) -> Result<()> {
        if radius == 0 || color.a == 0 {
            return Ok(());
        }
        // The outer edge is that of the filled circle. A zero width counts
        // as 1 and one beyond the radius fills it (trait default).
        let outer = f64::from(radius) + 0.5;
        let width = f64::from(stroke_width.max(1)).min(outer);
        self.trace_circle(cx, cy, outer - width / 2.0)?;
        self.set_stroke(color, self.scale.len(width));
        self.ctx.stroke();
        Ok(())
    }

    fn fill_triangle(
        &mut self,
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        x3: i32,
        y3: i32,
        color: Color,
    ) -> Result<()> {
        self.fill_polygon(&[(x1, y1), (x2, y2), (x3, y3)], color)
    }
}
