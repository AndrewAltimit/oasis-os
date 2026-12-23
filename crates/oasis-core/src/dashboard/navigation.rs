//! Dashboard input: d-pad cursor movement, page switching, pointer hover.

use super::DashboardState;
use super::animation::PageSlideAnim;
use crate::input::Button;

/// How long a page has to have been up before the wheel turns to another.
const PAGE_SETTLE_MS: u32 = 250;

impl DashboardState {
    /// Handle a button press for cursor navigation.
    pub fn handle_input(&mut self, button: &Button) {
        let cols = self.config.grid_cols as usize;
        let page_apps = self.current_page_apps().len();
        if page_apps == 0 {
            return;
        }
        if self.config.free_layout {
            self.move_selection_free(button);
            return;
        }

        match button {
            Button::Right => {
                self.selected = (self.selected + 1) % page_apps;
            },
            Button::Left => {
                if self.selected == 0 {
                    self.selected = page_apps - 1;
                } else {
                    self.selected -= 1;
                }
            },
            Button::Down => {
                let next = self.selected + cols;
                if next < page_apps {
                    self.selected = next;
                }
            },
            Button::Up if self.selected >= cols => {
                self.selected -= cols;
            },
            _ => {},
        }
    }

    /// D-pad in a free layout: icons stand in columns or wherever they were
    /// dragged, so the selection moves to the nearest icon in that direction
    /// on the screen. Past the bottom (or top) icon it goes on to the next
    /// (or previous) page.
    fn move_selection_free(&mut self, button: &Button) {
        let origins = self.page_cell_origins();
        self.selected = self.selected.min(origins.len().saturating_sub(1));
        let Some(&(sx, sy)) = origins.get(self.selected) else {
            return;
        };
        let nearest = origins
            .iter()
            .enumerate()
            .filter_map(|(i, &(x, y))| {
                let (dx, dy) = (i64::from(x - sx), i64::from(y - sy));
                let (along, across) = match button {
                    Button::Up => (-dy, dx.abs()),
                    Button::Down => (dy, dx.abs()),
                    Button::Left => (-dx, dy.abs()),
                    Button::Right => (dx, dy.abs()),
                    _ => return None,
                };
                // Within 45 degrees of the direction pressed, straight
                // ahead before off to the side.
                (along > 0 && across <= along).then_some((along + 2 * across, i))
            })
            .min();
        match (nearest, button) {
            (Some((_, i)), _) => self.selected = i,
            (None, Button::Down) if self.page + 1 < self.page_count() => {
                self.next_page();
                self.selected = 0;
            },
            (None, Button::Up) if self.page > 0 => {
                self.prev_page();
                self.selected = self.current_page_apps().len().saturating_sub(1);
            },
            _ => {},
        }
    }

    /// Put every icon back in its default place (free layouts). Returns
    /// whether any had been moved.
    pub fn arrange_icons(&mut self) -> bool {
        let moved = !self.positions.is_empty();
        self.positions.clear();
        moved
    }

    /// Update the pointer-hover icon (`None` = pointer over no icon).
    /// Indices past the current page's apps are treated as `None`.
    /// Returns whether the hover target changed.
    pub fn set_hover(&mut self, index: Option<usize>) -> bool {
        let index = index.filter(|&i| i < self.current_page_apps().len());
        let changed = self.hover_index != index;
        self.hover_index = index;
        changed
    }

    /// Switch to the next page (wraps around) with slide animation.
    pub fn next_page(&mut self) {
        let count = self.page_count();
        self.page = (self.page + 1) % count;
        self.enter_page(-1); // slide left (next)
    }

    /// Switch to the previous page (wraps around) with slide animation.
    pub fn prev_page(&mut self) {
        let count = self.page_count();
        self.page = self.page.checked_sub(1).unwrap_or(count - 1);
        self.enter_page(1); // slide right (prev)
    }

    /// Switch to `page` (a click on its dot). Returns whether it changed.
    pub fn go_to_page(&mut self, page: usize) -> bool {
        if page == self.page || page >= self.page_count() {
            return false;
        }
        let direction = if page > self.page { -1 } else { 1 };
        self.page = page;
        self.enter_page(direction);
        true
    }

    /// A mouse wheel notch over the icons: down shows the next page, up the
    /// previous one, stopping at the ends. Notches that arrive while a page
    /// is still coming in are dropped, so one swipe on a trackpad is one
    /// page. Returns whether the page changed.
    pub fn wheel_page(&mut self, delta: i32) -> bool {
        let arriving = self.page_anim.is_some()
            || self
                .entrance_elapsed_ms
                .is_some_and(|ms| ms < PAGE_SETTLE_MS);
        if arriving || delta == 0 {
            return false;
        }
        if delta > 0 {
            self.go_to_page(self.page + 1)
        } else {
            self.page > 0 && self.go_to_page(self.page - 1)
        }
    }

    /// Shared page-change bookkeeping after `page` moved: clamp the
    /// selection to the new page, start the slide (unless the skin fades
    /// pages) and the entrance animation, and drop stale hover state.
    fn enter_page(&mut self, direction: i32) {
        let page_apps = self.current_page_apps().len();
        if self.selected >= page_apps && page_apps > 0 {
            self.selected = page_apps - 1;
        }
        self.page_anim = (self.config.page_style != "fade").then_some(PageSlideAnim {
            frame: 0,
            duration: self.config.page_slide_duration,
            direction,
        });
        self.entrance_elapsed_ms = Some(0);
        self.reset_hover();
        // Icon indices are per page: a pressed icon does not carry over.
        self.icon_drag = None;
        self.drag_index = None;
        self.swipe_from = None;
    }
}
