//! Virtual pixels to backing-store (device) pixels.
//!
//! Everything above the backend works in *virtual* pixels, the skin's
//! resolution. The canvas behind it holds [`DeviceScale`] times as many
//! pixels, so shapes, curves and text are drawn at the resolution they are
//! shown at instead of being enlarged by the browser. The context keeps an
//! identity transform: every coordinate is converted here, which lets
//! rectangle edges land on whole device pixels at any scale. (A
//! `ctx.scale(1.4, 1.4)` would antialias every edge, leaving a visible seam
//! between two rectangles that share one.)

/// Backing-store pixels per virtual pixel (at least 1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct DeviceScale(f64);

/// The largest backing store, in pixels (4K). A bigger screen shows it
/// enlarged by the browser.
const MAX_BACKING_PIXELS: f64 = 3840.0 * 2160.0;

impl DeviceScale {
    pub(crate) const ONE: Self = Self(1.0);

    /// `requested` device pixels per virtual pixel for a `w` x `h` screen,
    /// limited to 1.. and to [`MAX_BACKING_PIXELS`]. A nonsensical request
    /// (NaN, infinite) is 1.
    pub(crate) fn for_screen(requested: f64, w: u32, h: u32) -> Self {
        let area = f64::from(w.max(1)) * f64::from(h.max(1));
        let most = (MAX_BACKING_PIXELS / area).sqrt().max(1.0);
        if requested.is_finite() {
            Self(requested.clamp(1.0, most))
        } else {
            Self::ONE
        }
    }

    pub(crate) fn get(self) -> f64 {
        self.0
    }

    /// Whether one virtual pixel is exactly one device pixel.
    pub(crate) fn is_one(self) -> bool {
        self.0 == 1.0
    }

    /// Unrounded device position / length (curves, diagonals).
    pub(crate) fn len(self, v: f64) -> f64 {
        v * self.0
    }

    /// The device pixel edge nearest to the virtual coordinate `v`.
    pub(crate) fn edge(self, v: f64) -> f64 {
        (v * self.0).round()
    }

    /// Backing-store size of a `w` x `h` surface.
    pub(crate) fn surface(self, w: u32, h: u32) -> (u32, u32) {
        let px = |v: u32| (f64::from(v) * self.0).round().max(1.0) as u32;
        (px(w), px(h))
    }

    /// Line thickness: whole device pixels, so equal strokes look equal
    /// wherever they fall.
    pub(crate) fn stroke(self, width: f64) -> f64 {
        (width * self.0).round().max(1.0)
    }

    /// Device rectangle of a virtual one, `(x, y, w, h)`. Edges are rounded
    /// (not sizes), so rectangles that touch still touch.
    pub(crate) fn rect(self, x: f64, y: f64, w: f64, h: f64) -> (f64, f64, f64, f64) {
        let (x0, y0) = (self.edge(x), self.edge(y));
        let (x1, y1) = (self.edge(x + w), self.edge(y + h));
        (x0, y0, x1 - x0, y1 - y0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touching_rects_touch_and_cover_every_device_pixel_at_any_scale() {
        for s in [1.0, 1.066, 1.337, 1.5, 1.711, 2.0, 2.78, 3.0] {
            let d = DeviceScale::for_screen(s, 480, 272);
            let mut next = 0.0;
            for x in 0..480 {
                let (dx, _, dw, _) = d.rect(f64::from(x), 0.0, 1.0, 1.0);
                assert_eq!(dx, next, "gap or overlap at {x} for scale {s}");
                assert!(dw >= 1.0, "column {x} vanished at scale {s}");
                next = dx + dw;
            }
            assert_eq!(next, f64::from(d.surface(480, 272).0));
        }
    }

    #[test]
    fn scale_is_limited() {
        assert_eq!(DeviceScale::for_screen(0.4, 480, 272).get(), 1.0);
        assert_eq!(DeviceScale::for_screen(f64::NAN, 480, 272).get(), 1.0);
        assert_eq!(DeviceScale::for_screen(1.5, 480, 272).get(), 1.5);
        let huge = DeviceScale::for_screen(50.0, 1024, 768);
        let (w, h) = huge.surface(1024, 768);
        assert!(f64::from(w) * f64::from(h) <= MAX_BACKING_PIXELS * 1.001);
        assert!(huge.get() > 3.0);
    }

    #[test]
    fn strokes_are_whole_and_never_vanish() {
        let d = DeviceScale::for_screen(1.4, 480, 272);
        assert_eq!(d.stroke(1.0), 1.0);
        assert_eq!(d.stroke(2.0), 3.0);
        assert_eq!(DeviceScale::ONE.stroke(0.1), 1.0);
    }
}
