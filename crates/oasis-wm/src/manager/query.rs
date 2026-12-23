//! Query and lookup methods for the window manager.

use super::{CASCADE_OFFSET, WindowManager};
use crate::hit_test::point_in_rect;
use crate::window::{Window, WmTheme};

impl WindowManager {
    /// Get the number of open windows.
    pub fn window_count(&self) -> usize {
        self.windows.len()
    }

    /// Iterate over all windows in z-order (last = topmost).
    pub fn windows(&self) -> &[Window] {
        &self.windows
    }

    /// Returns `true` if any open window has `modal == true`.
    pub fn has_modal(&self) -> bool {
        self.windows.iter().any(|w| w.modal)
    }

    /// Returns the id of the topmost modal window, if any.
    pub fn topmost_modal(&self) -> Option<&str> {
        self.windows
            .iter()
            .rev()
            .find(|w| w.modal)
            .map(|w| w.id.as_str())
    }

    /// Get the active (focused) window id.
    pub fn active_window(&self) -> Option<&str> {
        self.active_window.as_deref()
    }

    /// Get a reference to a window by id.
    pub fn get_window(&self, id: &str) -> Option<&Window> {
        self.windows.iter().find(|w| w.id == id)
    }

    /// Whether a window drag or resize is in progress (hosts keep
    /// redrawing while the user manipulates a window).
    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Returns `true` if any window is currently in fullscreen kiosk mode.
    pub fn has_fullscreen_kiosk(&self) -> bool {
        self.windows.iter().any(|w| w.fullscreen_kiosk)
    }

    /// Find the topmost window whose outer rect contains `(px, py)`.
    ///
    /// Iterates in reverse z-order so the topmost window wins.
    pub fn window_at(&self, px: i32, py: i32) -> Option<&str> {
        self.windows
            .iter()
            .rev()
            .filter(|w| w.state != crate::window::WindowState::Minimized)
            .find(|w| point_in_rect(px, py, w.x, w.y, w.outer_w, w.outer_h))
            .map(|w| w.id.as_str())
    }

    /// Id of the window whose titlebar close button is under `(px, py)`.
    /// Only the topmost window there counts, not a kiosk-fullscreen one,
    /// and only while no other window is modal (clicks outside a modal are
    /// ignored). Hosts check this before [`Self::handle_input`], which would
    /// drop the window without asking its app.
    pub fn close_button_at(&self, px: i32, py: i32) -> Option<&str> {
        let id = self.window_at(px, py)?;
        if self.topmost_modal().is_some_and(|m| m != id) {
            return None;
        }
        let win = self.get_window(id).filter(|w| !w.fullscreen_kiosk)?;
        let (x, y, w, h) = win.close_btn_rect(self.theme())?;
        point_in_rect(px, py, x, y, w, h).then_some(id)
    }

    /// Return the topmost non-minimized window id.
    pub fn topmost_visible(&self) -> Option<&str> {
        self.windows
            .iter()
            .rev()
            .find(|w| w.state != crate::window::WindowState::Minimized)
            .map(|w| w.id.as_str())
    }

    /// Get a reference to the current theme.
    pub fn theme(&self) -> &WmTheme {
        &self.theme
    }

    /// Replace the visual theme at runtime.
    ///
    /// When the new theme has another [`WmTheme::scale`], floating windows
    /// (and the geometries windows are restored to) are resized so their
    /// content area keeps its size in unscaled pixels, i.e. goes on showing
    /// as much as before. As with any theme change the caller then runs
    /// [`WindowManager::restyle_windows`] and, since windows may have grown
    /// past the screen, [`WindowManager::fit_to_screen`].
    pub fn set_theme(&mut self, theme: WmTheme) {
        if theme.scale != self.theme.scale {
            for window in &mut self.windows {
                window.rescale(&self.theme, &theme);
            }
            // Sizes remembered at the other scale no longer fit.
            self.opened_at.clear();
            self.remembered.clear();
        }
        self.theme = theme;
    }

    /// Reserve `top` / `bottom` rows of the screen for the host's chrome
    /// (status bar plus tab row, bottom bar). Windows the WM places itself
    /// (cascaded, no explicit position) open between them, so a new
    /// window never covers a skin's top tab row. Explicitly positioned
    /// windows, maximize and snapping are unaffected.
    pub fn set_placement_insets(&mut self, top: u32, bottom: u32) {
        self.placement_insets = (top, bottom);
    }

    /// The `(top, bottom)` rows cascaded windows keep clear (see
    /// [`Self::set_placement_insets`]).
    pub fn placement_insets(&self) -> (u32, u32) {
        self.placement_insets
    }

    /// Update the screen dimensions (e.g. after a live resolution change).
    ///
    /// Existing windows keep their geometry until the caller runs
    /// [`WindowManager::fit_to_screen`], which refits maximized, snapped,
    /// tiled and fullscreen windows and pulls off-screen ones back. Cascade
    /// position is reset so new windows open near the new viewport origin.
    pub fn set_screen_size(&mut self, screen_w: u32, screen_h: u32) {
        self.screen_w = screen_w;
        self.screen_h = screen_h;
        self.next_cascade_x = CASCADE_OFFSET;
        self.next_cascade_y = CASCADE_OFFSET;
    }
}
