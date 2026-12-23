//! `SdiGradients` implementation for the WASM backend.

use web_sys::CanvasGradient;

use oasis_types::backend::{Color, GradientStyle, SdiCore, SdiGradients, SdiShapes};
use oasis_types::error::Result;

use crate::renderer::{WasmBackend, js_err};

// ---------------------------------------------------------------------------
// Gradient cache key
// ---------------------------------------------------------------------------

/// A two-stop gradient along one axis, in device pixels.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct GradientCacheKey {
    pub(crate) horizontal: bool,
    /// Where it starts along its axis, and how long it is.
    pub(crate) start: i32,
    pub(crate) extent: u32,
    pub(crate) color_a: u32,
    pub(crate) color_b: u32,
}

impl GradientCacheKey {
    pub(crate) fn pack_color(c: Color) -> u32 {
        (c.r as u32) << 24 | (c.g as u32) << 16 | (c.b as u32) << 8 | c.a as u32
    }
}

/// Maximum number of cached canvas gradients before the cache is cleared.
const MAX_GRADIENT_CACHE_SIZE: usize = 256;

impl WasmBackend {
    /// The gradient from `a` to `b` across the device rectangle `rect`.
    /// Kept from frame to frame: most of them never move.
    fn gradient(
        &mut self,
        rect: (f64, f64, f64, f64),
        horizontal: bool,
        a: Color,
        b: Color,
    ) -> Result<CanvasGradient> {
        let (start, extent) = if horizontal {
            (rect.0, rect.2)
        } else {
            (rect.1, rect.3)
        };
        let key = GradientCacheKey {
            horizontal,
            start: start as i32,
            extent: extent as u32,
            color_a: GradientCacheKey::pack_color(a),
            color_b: GradientCacheKey::pack_color(b),
        };
        if let Some(g) = self.gradient_cache.get(&key) {
            return Ok(g.clone());
        }
        let g = if horizontal {
            self.ctx
                .create_linear_gradient(start, 0.0, start + extent, 0.0)
        } else {
            self.ctx
                .create_linear_gradient(0.0, start, 0.0, start + extent)
        };
        g.add_color_stop(0.0, self.css(a)).map_err(js_err)?;
        g.add_color_stop(1.0, self.css(b)).map_err(js_err)?;
        if self.gradient_cache.len() >= MAX_GRADIENT_CACHE_SIZE {
            self.gradient_cache.clear();
        }
        self.gradient_cache.insert(key, g.clone());
        Ok(g)
    }

    fn set_gradient_fill(&mut self, gradient: &CanvasGradient) {
        self.ctx.set_fill_style_canvas_gradient(gradient);
        self.forget_fill();
    }
}

/// The axis and colors of a two-color gradient (`None`: four corners).
fn two_stops(gradient: &GradientStyle) -> Option<(bool, Color, Color)> {
    match *gradient {
        GradientStyle::Vertical { top, bottom } => Some((false, top, bottom)),
        GradientStyle::Horizontal { left, right } => Some((true, left, right)),
        GradientStyle::FourCorner { .. } => None,
    }
}

// ---------------------------------------------------------------------------
// SdiGradients
// ---------------------------------------------------------------------------

impl SdiGradients for WasmBackend {
    fn fill_rect_gradient(
        &mut self,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        gradient: &GradientStyle,
    ) -> Result<()> {
        if w == 0 || h == 0 {
            return Ok(());
        }
        let rect = self.device_rect(x, y, w, h);
        if let Some((horizontal, a, b)) = two_stops(gradient) {
            if a == b {
                return self.fill_rect(x, y, w, h, a);
            }
            let g = self.gradient(rect, horizontal, a, b)?;
            self.set_gradient_fill(&g);
            self.ctx.fill_rect(rect.0, rect.1, rect.2, rect.3);
        } else if let GradientStyle::FourCorner {
            top_left,
            top_right,
            bottom_left,
            ..
        } = *gradient
        {
            // Approximate it with a vertical gradient down the left edge and
            // a half-transparent horizontal one along the top. (True
            // bilinear interpolation would need per-pixel blending.)
            let down = self.gradient(rect, false, top_left, bottom_left)?;
            self.set_gradient_fill(&down);
            self.ctx.fill_rect(rect.0, rect.1, rect.2, rect.3);
            let across = self.gradient(rect, true, top_left, top_right)?;
            self.ctx.set_global_alpha(0.5);
            self.set_gradient_fill(&across);
            self.ctx.fill_rect(rect.0, rect.1, rect.2, rect.3);
            self.ctx.set_global_alpha(1.0);
        }
        Ok(())
    }

    fn fill_rounded_rect_gradient(
        &mut self,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        radius: u16,
        gradient: &GradientStyle,
    ) -> Result<()> {
        if w == 0 || h == 0 {
            return Ok(());
        }
        let Some((horizontal, a, b)) = two_stops(gradient) else {
            // Four corners: fall back to the primary color.
            return self.fill_rounded_rect(x, y, w, h, radius, gradient.primary_color());
        };
        let rect = self.device_rect(x, y, w, h);
        let g = self.gradient(rect, horizontal, a, b)?;
        self.trace_rounded_rect(rect, self.scale.len(f64::from(radius)))?;
        self.set_gradient_fill(&g);
        self.ctx.fill();
        Ok(())
    }
}
