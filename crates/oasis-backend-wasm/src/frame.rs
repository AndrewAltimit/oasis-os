//! Which frames get drawn, and at what density.
//!
//! `tick` runs on every animation frame, but redraws the canvas only when
//! something on it can have changed: an idle desktop costs next to nothing.
//! The rules are the desktop shell's (`Shell::needs_redraw`).

use oasis_core::sdi::SdiRegistry;
use oasis_core::vector_overlay::{self, LayerOpsCache};
use oasis_core::wm::window::WindowState;
use wasm_bindgen::prelude::*;

use crate::{Mode, OasisWasm};

/// After input, or anything else JS asks for, keep drawing for this many
/// seconds: hover states, key repeat and UI reacting a few frames late.
const GRACE_SECS: f64 = 0.25;
/// Draw at least this often (seconds), in case a change was missed.
const HEARTBEAT_SECS: f64 = 1.0;

/// Redraw bookkeeping and the caches that live from frame to frame.
#[derive(Default)]
pub(crate) struct FrameState {
    /// Seconds of `tick` time.
    now: f64,
    /// Keep drawing until this time.
    draw_until: f64,
    last_drawn: Option<f64>,
    last_scene: Option<u64>,
    /// Density the page asked for, applied by the next drawn frame.
    pub(crate) requested_scale: Option<f64>,
    pub(crate) background_cache: LayerOpsCache,
    pub(crate) chrome_cache: LayerOpsCache,
}

impl FrameState {
    pub(crate) fn advance(&mut self, delta_seconds: f32) {
        self.now += f64::from(delta_seconds.clamp(0.0, 1.0));
    }

    /// Seconds of `tick` time so far.
    pub(crate) fn now(&self) -> f64 {
        self.now
    }

    /// Something happened: draw the next frame and those shortly after.
    pub(crate) fn touch(&mut self) {
        self.draw_until = self.now + GRACE_SECS;
        // Also when `now` stands still (`tick(0.0)`).
        self.last_drawn = None;
    }

    /// Whether the scene graph differs from the one last seen. Call once
    /// per frame.
    fn scene_changed(&mut self, sdi: &mut SdiRegistry) -> bool {
        if !sdi.take_scene_dirty() {
            return false;
        }
        let scene = Some(sdi.scene_signature());
        std::mem::replace(&mut self.last_scene, scene) != scene
    }

    /// Whether a frame is due whatever is on screen.
    fn due(&self) -> bool {
        self.now <= self.draw_until
            || self
                .last_drawn
                .is_none_or(|t| self.now - t >= HEARTBEAT_SECS)
    }

    pub(crate) fn mark_drawn(&mut self) {
        self.last_drawn = Some(self.now);
    }
}

impl OasisWasm {
    /// Whether anything on the canvas can have changed since the last drawn
    /// frame. When in doubt, yes: a wasted frame is cheap, a stale one is a
    /// bug.
    pub(crate) fn needs_redraw(&mut self) -> bool {
        // First, so it runs every frame.
        let scene_changed = self.frame.scene_changed(&mut self.sdi);
        let theme = &self.active_theme;
        let reduced = theme.background_reduced_motion;
        scene_changed
            || self.frame.due()
            || self.active_transition.is_some()
            || self.dashboard.has_active_animation(theme)
            || vector_overlay::layers_animated(&theme.background_layers, reduced)
            || vector_overlay::layers_animated(&theme.chrome_layers, reduced)
            || self.shader_due()
            || self.glitches()
            || self.video_player.is_active()
            || (self.mode == Mode::Desktop && self.windows_want_frame())
    }

    /// Whether the skin's glitch effect runs: a new one every frame.
    pub(crate) fn glitches(&self) -> bool {
        let modifiers = self.skin.corrupted_modifiers.as_ref();
        !self.active_theme.ui_theme.reduced_motion && modifiers.is_some_and(|m| m.is_active())
    }

    /// Whether the shader wallpaper has a new picture to show.
    fn shader_due(&self) -> bool {
        vector_overlay::get_shader_layer(&self.active_theme).is_some()
            && self.shader_bridge.would_shade(self.anim_secs)
    }

    /// Whether the content of a visible window, painted outside the scene
    /// graph, needs a frame.
    fn windows_want_frame(&self) -> bool {
        if self.wm.is_animating() || self.wm.is_dragging() {
            return true;
        }
        self.wm.windows().iter().any(|win| {
            if win.state == WindowState::Minimized {
                return false;
            }
            if win.id == "browser" {
                // A live web page draws itself, in the iframe; only the bars
                // around it are ours, and they change on input.
                return self.browser.as_ref().is_some_and(|b| {
                    let live = b
                        .current_url()
                        .is_some_and(|u| u.starts_with("http://") || u.starts_with("https://"));
                    !live && b.wants_frame()
                });
            }
            self.open_runners
                .iter()
                .find(|(id, _)| *id == win.id)
                .is_some_and(|(_, runner)| runner.wants_frame())
        })
    }

    /// Resize the canvas to the density the page last asked for.
    pub(crate) fn apply_display_scale(&mut self) {
        if let Some(scale) = self.frame.requested_scale.take()
            && self.backend.set_device_scale(scale)
        {
            // Baked for the old density.
            self.frame.background_cache.invalidate();
            self.frame.chrome_cache.invalidate();
        }
    }
}

#[wasm_bindgen]
impl OasisWasm {
    /// Draw with `scale` canvas pixels per screen pixel from the next frame
    /// on (1 to about 4K; the canvas element's `width` / `height` become the
    /// screen size times that). Everything else, pointer positions and
    /// `read_pixels` included, stays in screen pixels. Also call this after
    /// moving or resizing the element: it forces a redraw, which realigns
    /// the web-page overlay.
    pub fn set_display_scale(&mut self, scale: f64) {
        self.frame.requested_scale = Some(scale);
        self.frame.touch();
    }

    /// Stand-in for `tick` while the page is hidden and gets no animation
    /// frames: keeps the radio, the playlist and the TV Guide moving on to
    /// the next track or episode. Nothing is drawn and apps stand still.
    pub fn tick_hidden(&mut self) {
        self.frame_counter += 1;
        self.tick_services(0.0);
        self.frame.touch();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_due_after_input_and_once_a_second() {
        let mut f = FrameState::default();
        assert!(f.due(), "the first frame");
        f.advance(1.0);
        f.mark_drawn();
        assert!(!f.due());
        let mut drawn = 0;
        for _ in 0..300 {
            f.advance(1.0 / 60.0);
            if f.due() {
                f.mark_drawn();
                drawn += 1;
            }
        }
        assert!((4..=5).contains(&drawn), "{drawn} heartbeats in 5 s");
        f.touch();
        for _ in 0..10 {
            assert!(f.due(), "right after input");
            f.mark_drawn();
            f.advance(1.0 / 60.0);
        }
        for _ in 0..10 {
            f.advance(1.0 / 60.0);
        }
        assert!(!f.due(), "input wears off");
    }

    #[test]
    fn rewriting_the_same_scene_is_not_a_change() {
        let mut sdi = SdiRegistry::new();
        let mut f = FrameState::default();
        sdi.create("a").x = 5;
        assert!(f.scene_changed(&mut sdi));
        sdi.get_mut("a").unwrap().x = 5;
        assert!(!f.scene_changed(&mut sdi));
        sdi.get_mut("a").unwrap().x = 6;
        assert!(f.scene_changed(&mut sdi));
    }
}
