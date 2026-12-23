//! `SdiGradients` implementation for the WASM backend.

use web_sys::CanvasGradient;

use oasis_types::backend::{Color, GradientStyle, SdiCore, SdiGradients};
use oasis_types::color::lerp_color_ratio;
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

    /// Fill the device rectangle `rect` with a four-corner gradient, which
    /// the canvas does not have: bands of horizontal ones.
    fn fill_corner_bands(
        &mut self,
        rect: (f64, f64, f64, f64),
        gradient: &GradientStyle,
    ) -> Result<()> {
        for (y, h, left, right) in corner_bands(gradient, rect.3 as u32) {
            // Not from the cache, which every frame would fill with them.
            let g = self
                .ctx
                .create_linear_gradient(rect.0, 0.0, rect.0 + rect.2, 0.0);
            g.add_color_stop(0.0, self.css(left)).map_err(js_err)?;
            g.add_color_stop(1.0, self.css(right)).map_err(js_err)?;
            self.set_gradient_fill(&g);
            self.ctx
                .fill_rect(rect.0, rect.1 + f64::from(y), rect.2, f64::from(h));
        }
        Ok(())
    }

    fn set_gradient_fill(&mut self, gradient: &CanvasGradient) {
        self.ctx.set_fill_style_canvas_gradient(gradient);
        self.forget_fill();
    }
}

/// Most bands a four-corner gradient is drawn in.
const MAX_BANDS: u32 = 64;

/// A four-corner gradient `height` pixels high as bands from the top down:
/// `(y, height, left color, right color)`.
fn corner_bands(gradient: &GradientStyle, height: u32) -> Vec<(u32, u32, Color, Color)> {
    let GradientStyle::FourCorner {
        top_left,
        top_right,
        bottom_left,
        bottom_right,
    } = *gradient
    else {
        return Vec::new();
    };
    let bands = height.min(MAX_BANDS);
    let edge = |i: u32| (u64::from(height) * u64::from(i) / u64::from(bands.max(1))) as u32;
    (0..bands)
        .map(|i| {
            let left = lerp_color_ratio(top_left, bottom_left, i, bands - 1);
            let right = lerp_color_ratio(top_right, bottom_right, i, bands - 1);
            (edge(i), edge(i + 1) - edge(i), left, right)
        })
        .collect()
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
        } else {
            self.fill_corner_bands(rect, gradient)?;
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
        let rect = self.device_rect(x, y, w, h);
        let radius = self.scale.len(f64::from(radius));
        let Some((horizontal, a, b)) = two_stops(gradient) else {
            self.ctx.save();
            let filled = self.trace_rounded_rect(rect, radius).and_then(|()| {
                self.ctx.clip();
                self.fill_corner_bands(rect, gradient)
            });
            self.ctx.restore();
            self.forget_fill();
            return filled;
        };
        let g = self.gradient(rect, horizontal, a, b)?;
        self.trace_rounded_rect(rect, radius)?;
        self.set_gradient_fill(&g);
        self.ctx.fill();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_corner_bands_reach_every_corner_without_gaps() {
        let [a, b, c, d] = [10, 60, 110, 160].map(|v| Color::rgb(v, v, v));
        let gradient = GradientStyle::FourCorner {
            top_left: a,
            top_right: b,
            bottom_left: c,
            bottom_right: d,
        };
        for height in [2, 7, 64, 100, 271] {
            let bands = corner_bands(&gradient, height);
            assert_eq!((bands[0].2, bands[0].3), (a, b));
            let last = bands[bands.len() - 1];
            assert_eq!((last.2, last.3), (c, d), "the bottom corners");
            let mut y = 0;
            for band in &bands {
                assert_eq!(band.0, y);
                assert!(band.1 > 0);
                y += band.1;
            }
            assert_eq!(y, height);
        }
        assert!(corner_bands(&gradient, 0).is_empty());
    }
}
