//! Window content at the shell chrome's scale.
//!
//! On a screen several times larger than the skin was authored for, the
//! shell chrome is drawn at a whole multiple ([`ActiveTheme::ui_scale`]) and
//! windows follow it. Their content is laid out in *logical* pixels, the
//! window's content size divided by that factor, and drawn through a
//! [`ScaledBackend`], so an app that hard-codes 8 px text and 12 px rows
//! shows as much as at the skin's native size, larger and still crisp. A
//! pointer position inside the content is divided by the same factor.
//!
//! [`AppRunner`](super::AppRunner) does this for apps. Hosts use these
//! functions for content that is not an app (the browser).
//!
//! [`ActiveTheme::ui_scale`]: crate::active_theme::ActiveTheme::ui_scale

use crate::backend::{ScaledBackend, SdiBackend};
use crate::error::Result;

/// Logical size of a `w` x `h` content area at `scale`. Rounded up: when the
/// area is not a whole number of logical pixels the last one is cut by the
/// window's clip instead of leaving a bare strip.
pub fn content_size(w: u32, h: u32, scale: u32) -> (u32, u32) {
    let k = scale.max(1);
    (w.div_ceil(k), h.div_ceil(k))
}

/// The logical pixel under the content-local point `(x, y)` at `scale`.
pub fn content_point(x: i32, y: i32, scale: u32) -> (i32, i32) {
    let k = i32::try_from(scale.max(1)).unwrap_or(i32::MAX);
    (x.div_euclid(k), y.div_euclid(k))
}

/// Call `draw(backend, x, y, w, h)` for the content area `rect` with the
/// logical rectangle to draw into. At scale 1 that is `rect` itself on
/// `backend` itself.
pub fn draw_scaled(
    backend: &mut dyn SdiBackend,
    rect: (i32, i32, u32, u32),
    scale: u32,
    draw: impl FnOnce(&mut dyn SdiBackend, i32, i32, u32, u32) -> Result<()>,
) -> Result<()> {
    let (x, y, w, h) = rect;
    if scale <= 1 {
        return draw(backend, x, y, w, h);
    }
    let (lw, lh) = content_size(w, h, scale);
    draw(&mut ScaledBackend::new(backend, x, y, scale), 0, 0, lw, lh)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{Color, SdiCore};
    use oasis_test_backend::RecordingBackend;

    #[test]
    fn logical_size_covers_the_content_and_points_stay_inside_it() {
        assert_eq!(content_size(760, 440, 2), (380, 220));
        assert_eq!(content_size(761, 440, 3), (254, 147));
        assert_eq!(content_size(300, 200, 1), (300, 200));
        assert_eq!(content_point(759, 439, 2), (379, 219));
        assert_eq!(content_point(760, 0, 3), (253, 0));
        assert_eq!(content_point(-1, 5, 2), (-1, 2), "left of the content");
        assert_eq!(content_point(17, 9, 1), (17, 9));
    }

    #[test]
    fn scale_one_draws_straight_onto_the_backend() {
        let draw = |be: &mut dyn SdiBackend, x: i32, y: i32, w: u32, h: u32| {
            be.fill_rect(x, y, w, h, Color::WHITE)?;
            be.draw_text("a", x + 4, y + 2, 8, Color::BLACK)
        };
        let mut direct = RecordingBackend::default();
        draw(&mut direct, 11, 7, 100, 50).unwrap();
        let mut one = RecordingBackend::default();
        draw_scaled(&mut one, (11, 7, 100, 50), 1, draw).unwrap();
        assert_eq!(one.commands(), direct.commands());

        // At 2x the same drawing covers the same area with 16 px text.
        let mut two = RecordingBackend::default();
        draw_scaled(&mut two, (11, 7, 100, 50), 2, draw).unwrap();
        let mut want = RecordingBackend::default();
        want.fill_rect(11, 7, 100, 50, Color::WHITE).unwrap();
        want.draw_text("a", 19, 11, 16, Color::BLACK).unwrap();
        assert_eq!(two.commands(), want.commands());
    }
}
