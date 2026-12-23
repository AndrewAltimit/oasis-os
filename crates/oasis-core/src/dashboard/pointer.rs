//! Pointer presses on the icon grid: launch, select, drag and drop.
//!
//! Every host with a pointer drives its icons through this one state
//! machine ([`DashboardState::press_icon`] / [`DashboardState::drag_icon_to`]
//! / [`DashboardState::release_icon`]), so what a click hits is always what
//! [`DashboardState::icon_rect`] draws, whichever layout the skin uses.
//!
//! - Grid layouts launch on the press.
//! - Free layouts arm a drag on the press. Once the pointer has moved
//!   [`DRAG_THRESHOLD_PX`] the icon follows it, and the release drops it
//!   (snapped and clamped); a release before that is a click. How long the
//!   button was held does not matter: a slow click is still a click.
//! - A press beside the icons that moves [`SWIPE_THRESHOLD_PX`] sideways
//!   turns the page (a finger has no wheel, and page dots are small).

use super::DashboardState;

/// Pointer movement (pixels) that turns a press into a drag.
pub const DRAG_THRESHOLD_PX: i32 = 4;

/// Sideways movement (pixels) that turns a press on the bare desktop into a
/// page swipe.
pub const SWIPE_THRESHOLD_PX: i32 = 40;

/// A pressed (armed) or dragged icon in a free layout.
#[derive(Debug, Clone, Copy)]
pub struct IconDrag {
    /// Page index of the pressed icon.
    index: usize,
    /// Pointer offset from the icon's cell origin at press time.
    grab: (i32, i32),
    /// Press position (for the movement threshold).
    start: (i32, i32),
    /// Whether the icon was already selected before this press.
    was_selected: bool,
    /// True once the threshold was crossed and the icon follows the pointer.
    moved: bool,
}

/// What releasing the pointer over the icons came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IconRelease {
    /// Nothing to do (no icon was pressed, or the click only selected it).
    None,
    /// A click: launch the app at this page index.
    Launch(usize),
    /// A swipe across the bare desktop turned the page.
    PageChanged,
    /// A drop: the app at `path` now sits at `pos` (persist it if the host
    /// keeps icon positions).
    Moved {
        /// App path, the key into [`DashboardState::positions`].
        path: String,
        /// The committed cell origin.
        pos: (i32, i32),
    },
}

impl DashboardState {
    /// A pointer press at `(x, y)`. Selects the icon there, if any.
    ///
    /// Returns the page index of an icon to launch right away (grid
    /// layouts); a free layout arms a drag instead and answers on
    /// [`Self::release_icon`].
    pub fn press_icon(&mut self, x: i32, y: i32) -> Option<usize> {
        self.swipe_from = None;
        let Some(index) = self.icon_at(x, y) else {
            self.swipe_from = Some((x, y));
            return None;
        };
        let was_selected = self.selected == index;
        self.selected = index;
        if !self.config.free_layout {
            return Some(index);
        }
        let (ox, oy, _, _) = self.icon_rect(index)?;
        self.icon_drag = Some(IconDrag {
            index,
            grab: (x - ox, y - oy),
            start: (x, y),
            was_selected,
            moved: false,
        });
        None
    }

    /// Whether the pointer went down on the dashboard and has not come up:
    /// the release belongs to [`Self::release_icon`].
    pub fn pointer_down(&self) -> bool {
        self.icon_drag.is_some() || self.swipe_from.is_some()
    }

    /// Whether an icon is pressed or being dragged.
    pub fn icon_drag_active(&self) -> bool {
        self.icon_drag.is_some()
    }

    /// Pointer motion while an icon is pressed: past the threshold the icon
    /// follows the pointer (unsnapped; snapping happens on the drop).
    pub fn drag_icon_to(&mut self, x: i32, y: i32) {
        let Some(mut drag) = self.icon_drag else {
            return;
        };
        if !drag.moved {
            let dist = (x - drag.start.0).abs().max((y - drag.start.1).abs());
            if dist < DRAG_THRESHOLD_PX {
                return;
            }
            drag.moved = true;
            self.drag_index = Some(drag.index);
            self.icon_drag = Some(drag);
        }
        let Some(path) = self.current_page_apps().get(drag.index) else {
            return;
        };
        let path = path.path.clone();
        let pos = self.clamp_free_position(x - drag.grab.0, y - drag.grab.1);
        self.positions.insert(path, pos);
    }

    /// The pointer came up at `(x, y)`: drop a dragged icon, or resolve the
    /// click. A click launches when `launch_on_single_click` is set or the
    /// icon was already selected (the second click of two).
    pub fn release_icon(&mut self, x: i32, y: i32, launch_on_single_click: bool) -> IconRelease {
        // The last motion event may be older than the release (or missing,
        // as for touch): a far release is a drop, not a click.
        self.drag_icon_to(x, y);
        if let Some(from) = self.swipe_from.take() {
            return self.swipe(from, (x, y));
        }
        let Some(drag) = self.icon_drag.take() else {
            return IconRelease::None;
        };
        self.drag_index = None;
        if drag.moved {
            return self.drop_icon(drag, x, y);
        }
        if launch_on_single_click || drag.was_selected {
            IconRelease::Launch(drag.index)
        } else {
            IconRelease::None
        }
    }

    /// End a press or drag without a release (the mode changed under it): a
    /// moved icon is dropped where it is, a press that never moved is
    /// forgotten. Never answers [`IconRelease::Launch`].
    pub fn end_icon_drag(&mut self) -> IconRelease {
        self.swipe_from = None;
        let Some(drag) = self.icon_drag.take() else {
            return IconRelease::None;
        };
        self.drag_index = None;
        match self.icon_rect(drag.index) {
            Some((ox, oy, _, _)) if drag.moved => {
                self.drop_icon(drag, ox + drag.grab.0, oy + drag.grab.1)
            },
            _ => IconRelease::None,
        }
    }

    fn swipe(&mut self, from: (i32, i32), to: (i32, i32)) -> IconRelease {
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        if dx.abs() < SWIPE_THRESHOLD_PX || dx.abs() < 2 * dy.abs() {
            return IconRelease::None;
        }
        let changed = if dx < 0 {
            self.go_to_page(self.page + 1)
        } else {
            self.page > 0 && self.go_to_page(self.page - 1)
        };
        if changed {
            IconRelease::PageChanged
        } else {
            IconRelease::None
        }
    }

    fn drop_icon(&mut self, drag: IconDrag, x: i32, y: i32) -> IconRelease {
        let pos = self.set_icon_position(drag.index, x - drag.grab.0, y - drag.grab.1);
        let path = self
            .current_page_apps()
            .get(drag.index)
            .map(|app| app.path.clone());
        match (path, pos) {
            (Some(path), Some(pos)) => IconRelease::Moved { path, pos },
            _ => IconRelease::None,
        }
    }

    /// Pointer motion: hover feedback, and in free layouts the selection
    /// follows the pointer (grid layouts keep their click / d-pad
    /// selection). `reachable` is false where something
    /// covers the icons (a window, an open menu, a media page).
    pub fn hover_icons(&mut self, x: i32, y: i32, reachable: bool) {
        let target = (reachable && !self.icon_drag_active())
            .then(|| self.icon_at(x, y))
            .flatten();
        self.set_hover(target);
        if self.config.free_layout
            && let Some(index) = target
        {
            self.selected = index;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{test_apps, test_config};
    use super::super::{DashboardConfig, DashboardState};
    use super::*;

    fn free() -> DashboardState {
        let config = DashboardConfig {
            free_layout: true,
            free_cell_w: 80,
            free_cell_h: 80,
            snap_to_grid: true,
            grid_x: 16,
            grid_y: 48,
            grid_w: 400,
            grid_h: 240,
            ..test_config()
        };
        DashboardState::new(config, test_apps(6))
    }

    fn center(dash: &DashboardState, i: usize) -> (i32, i32) {
        let (x, y, w, h) = dash.icon_rect(i).unwrap();
        (x + w as i32 / 2, y + h as i32 / 2)
    }

    #[test]
    fn every_drawn_icon_is_the_one_clicked() {
        for mut dash in [free(), DashboardState::new(test_config(), test_apps(6))] {
            let grid = !dash.config.free_layout;
            for i in 0..dash.current_page_apps().len() {
                let (x, y) = center(&dash, i);
                let on_press = dash.press_icon(x, y);
                let on_release = dash.release_icon(x, y, true);
                if grid {
                    assert_eq!(on_press, Some(i));
                    assert_eq!(on_release, IconRelease::None);
                } else {
                    assert_eq!(on_press, None);
                    assert_eq!(on_release, IconRelease::Launch(i));
                }
            }
        }
    }

    #[test]
    fn a_click_with_a_little_jitter_still_launches() {
        let mut dash = free();
        let (x, y) = center(&dash, 1);
        dash.press_icon(x, y);
        for d in [1, -1, 3, -3] {
            dash.drag_icon_to(x + d, y - d);
        }
        assert_eq!(dash.release_icon(x + 2, y, true), IconRelease::Launch(1));
        assert!(dash.positions.is_empty(), "the icon did not move");
    }

    #[test]
    fn two_click_skins_select_first() {
        let mut dash = free();
        let (x, y) = center(&dash, 2);
        dash.press_icon(x, y);
        assert_eq!(dash.release_icon(x, y, false), IconRelease::None);
        assert_eq!(dash.selected, 2);
        dash.press_icon(x, y);
        assert_eq!(dash.release_icon(x, y, false), IconRelease::Launch(2));
    }

    #[test]
    fn a_drag_drops_the_icon_and_does_not_launch() {
        let mut dash = free();
        let path = dash.apps[0].path.clone();
        let (x, y) = center(&dash, 0);
        dash.press_icon(x, y);
        // No motion event in between: the release itself is far away.
        let released = dash.release_icon(x + 160, y + 80, true);
        assert_eq!(
            released,
            IconRelease::Moved {
                path,
                pos: (16 + 160, 48 + 80)
            }
        );
        assert!(!dash.icon_drag_active() && dash.drag_index.is_none());
    }

    #[test]
    fn an_interrupted_press_never_launches() {
        let mut dash = free();
        let (x, y) = center(&dash, 0);
        dash.press_icon(x, y);
        assert_eq!(dash.end_icon_drag(), IconRelease::None);
        dash.press_icon(x, y);
        dash.drag_icon_to(x + 80, y);
        assert!(matches!(dash.end_icon_drag(), IconRelease::Moved { .. }));
        assert_eq!(dash.release_icon(x, y, true), IconRelease::None);
    }

    /// Three icons a page, as on psix-hifi: a pointer reaches every page.
    #[test]
    fn swipe_wheel_and_dots_turn_pages() {
        let mut dash = free();
        dash.config.icons_per_page = 3;
        assert_eq!(dash.page_count(), 2);
        let swipe = |dash: &mut DashboardState, dx: i32, dy: i32| {
            assert_eq!(dash.press_icon(300, 200), None);
            assert!(dash.pointer_down() && !dash.icon_drag_active());
            let r = dash.release_icon(300 + dx, 200 + dy, true);
            assert!(!dash.pointer_down());
            r
        };
        assert_eq!(swipe(&mut dash, -60, 5), IconRelease::PageChanged);
        assert_eq!(dash.page, 1);
        assert_eq!(swipe(&mut dash, -60, 5), IconRelease::None, "last page");
        for (dx, dy) in [(3, 0), (20, 0), (50, 50)] {
            assert_eq!(swipe(&mut dash, dx, dy), IconRelease::None);
        }
        assert_eq!(swipe(&mut dash, 60, -5), IconRelease::PageChanged);
        assert_eq!(dash.page, 0);

        // A burst of notches is one page.
        for _ in 0..60 {
            dash.tick_animation();
        }
        assert!(!dash.wheel_page(-1), "first page");
        assert!(dash.wheel_page(1));
        assert!(!dash.wheel_page(-1));
        assert_eq!(dash.page, 1);
        for _ in 0..60 {
            dash.tick_animation();
        }
        assert!(dash.wheel_page(-1));

        assert!(dash.go_to_page(1) && !dash.go_to_page(1) && !dash.go_to_page(2));
    }

    #[test]
    fn hover_needs_reachable_icons() {
        let mut dash = free();
        let (x, y) = center(&dash, 3);
        dash.hover_icons(x, y, true);
        assert_eq!(dash.hover_index, Some(3));
        dash.hover_icons(x, y, false);
        assert_eq!(dash.hover_index, None);
    }
}
