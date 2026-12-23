//! Desktop taskbar -- shows a button for each open window.
//!
//! Renders inline within the bottom bar, to the right of the start button.
//! Each button represents an open window; clicking focuses, minimizes, or
//! restores the window. Buttons resize dynamically to fit all open windows.
//!
//! Windows that do not fit are behind a "+N" button at the end
//! ([`Taskbar::overflow_hit`]; the active window always keeps its own
//! button). A button whose title is cut shows it in full while the pointer
//! rests on it.
//!
//! Also displays a virtual desktop indicator (e.g. "< 1/4 >") in the
//! right portion of the bottom bar when more than one desktop exists.

use oasis_types::bitmap_font::glyph_advance_scaled;

use crate::active_theme::ActiveTheme;
use crate::sdi::SdiRegistry;
use crate::sdi::helpers::{ensure_rounded_fill, ensure_text, hide_objects};

/// Measure the pixel width of a text string using proportional glyph metrics.
fn text_px(s: &str, font_size: u16) -> i32 {
    s.chars()
        .map(|c| glyph_advance_scaled(c, font_size) as i32)
        .sum()
}

/// Frames the pointer rests on a button before its full title shows.
const TIP_DELAY_FRAMES: u32 = 24;

/// SDI objects of the "+N" button and the title tip.
const EXTRA_OBJECTS: [&str; 4] = [
    "taskbar_more",
    "taskbar_more_text",
    "taskbar_tip",
    "taskbar_tip_text",
];

/// Truncate `title` so its rendered width fits within `max_px`, appending "..."
/// if truncated. Borrows the title when it already fits (the common case,
/// checked every frame per taskbar button) so no allocation happens.
fn truncate_title(title: &str, font_size: u16, max_px: i32) -> std::borrow::Cow<'_, str> {
    let full_w = text_px(title, font_size);
    if full_w <= max_px {
        return std::borrow::Cow::Borrowed(title);
    }
    let ellipsis_w = text_px("...", font_size);
    let target = max_px - ellipsis_w;
    if target <= 0 {
        return std::borrow::Cow::Borrowed("...");
    }
    let mut w = 0i32;
    let mut end = 0;
    for (i, c) in title.char_indices() {
        let cw = glyph_advance_scaled(c, font_size) as i32;
        if w + cw > target {
            break;
        }
        w += cw;
        end = i + c.len_utf8();
    }
    std::borrow::Cow::Owned(format!("{}...", &title[..end]))
}

/// Maximum number of taskbar buttons we create SDI objects for.
const MAX_BUTTONS: usize = 16;

/// Preferred button width in pixels (at the 8 px bar font).
const PREFERRED_WIDTH: i32 = 120;

/// Minimum button width in pixels (at the 8 px bar font).
const MIN_WIDTH: i32 = 40;

/// Horizontal padding inside each button (text inset from button edge).
const BUTTON_PAD: i32 = 4;

/// Gap between buttons.
const BUTTON_GAP: i32 = 1;

/// Active indicator underline height.
const INDICATOR_H: u32 = 2;

/// Width of the desktop prev/next arrow buttons.
const DESKTOP_ARROW_W: i32 = 14;

/// Horizontal gap between the desktop indicator and the right edge.
const DESKTOP_RIGHT_MARGIN: i32 = 4;

/// Result of a desktop indicator hit test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopHit {
    /// The "previous desktop" arrow was clicked.
    Prev,
    /// The "next desktop" arrow was clicked.
    Next,
}

/// A cached taskbar button for hit testing.
#[derive(Debug, Clone)]
struct TaskbarButton {
    window_id: String,
    x: i32,
    width: u32,
    /// The title did not fit.
    cut: bool,
}

/// Pre-computed SDI object names for one taskbar button slot
/// (avoids per-frame `format!` allocations in `update_sdi`).
#[derive(Debug, Clone)]
struct ButtonNames {
    bg: String,
    text: String,
    ind: String,
}

impl ButtonNames {
    fn new(i: usize) -> Self {
        Self {
            bg: format!("taskbar_btn_{i}"),
            text: format!("taskbar_btn_{i}_text"),
            ind: format!("taskbar_btn_{i}_ind"),
        }
    }
}

/// Runtime state for the desktop taskbar.
#[derive(Debug)]
pub struct Taskbar {
    /// Cached button rects from last `update_sdi` call (for hit testing).
    buttons: Vec<TaskbarButton>,
    /// Index of the currently hovered button (for visual feedback).
    hover_index: Option<usize>,
    /// Frames the pointer has rested on the hovered button.
    hover_frames: u32,
    /// `(x, width)` of the "+N" button while windows are hidden behind it.
    overflow: Option<(i32, i32)>,
    /// Number of SDI button objects created (for cleanup).
    sdi_count: usize,
    /// Cached bar Y position for hit testing.
    bar_y: i32,
    /// Cached bar height for hit testing.
    bar_h: u32,
    /// Cached start X for hit testing.
    start_x: i32,
    /// Stable ordering of window IDs (insertion order, not z-order).
    /// Windows are appended when first seen and removed when closed.
    order: Vec<String>,
    /// Cached X position of the "prev desktop" arrow for hit testing.
    desktop_prev_x: i32,
    /// Cached X position of the "next desktop" arrow for hit testing.
    desktop_next_x: i32,
    /// Whether the desktop indicator is currently visible (>1 desktop).
    desktop_indicator_visible: bool,
    /// Cached SDI names for the `MAX_BUTTONS` button slots.
    button_names: Vec<ButtonNames>,
}

impl Taskbar {
    /// Create a new empty taskbar.
    pub fn new() -> Self {
        Self {
            buttons: Vec::new(),
            hover_index: None,
            hover_frames: 0,
            overflow: None,
            sdi_count: 0,
            bar_y: 0,
            bar_h: 0,
            start_x: 0,
            order: Vec::new(),
            desktop_prev_x: 0,
            desktop_next_x: 0,
            desktop_indicator_visible: false,
            button_names: (0..MAX_BUTTONS).map(ButtonNames::new).collect(),
        }
    }

    /// Compute the starting X offset for taskbar buttons (after the start
    /// button, or 0 when start menu is disabled).
    pub fn taskbar_start_x(at: &ActiveTheme, has_start_menu: bool) -> i32 {
        if has_start_menu {
            at.menu.button_x + at.menu.button_width as i32 + 4
        } else {
            4
        }
    }

    /// The window whose button comes after (`forward`) or before that of
    /// `current`, wrapping around: for hosts that step through the open
    /// windows. Without a current window, the first or last one. Follows the
    /// window list of the last `update_sdi`; `None` when it was empty.
    pub fn neighbor(&self, current: Option<&str>, forward: bool) -> Option<&str> {
        let len = self.order.len();
        let pos = current.and_then(|id| self.order.iter().position(|o| o == id));
        let next = match (pos, forward) {
            _ if len == 0 => return None,
            (Some(pos), true) => (pos + 1) % len,
            (Some(pos), false) => (pos + len - 1) % len,
            (None, true) => 0,
            (None, false) => len - 1,
        };
        self.order.get(next).map(String::as_str)
    }

    /// Synchronize SDI objects to reflect the current window list.
    ///
    /// `windows` should be the WM's window list in z-order. `active_id` is
    /// the currently focused window id (if any). `has_start_menu` controls
    /// whether buttons start after the start button; they end at two
    /// thirds of the screen width. Hosts that lay out a [`BottomBar`]
    /// should prefer [`Self::update_sdi_in`] with its
    /// [`BottomBar::taskbar_span`], which also clears the bar's URL plate,
    /// USB label and media dock.
    ///
    /// [`BottomBar`]: crate::bottombar::BottomBar
    /// [`BottomBar::taskbar_span`]: crate::bottombar::BottomBar::taskbar_span
    pub fn update_sdi(
        &mut self,
        sdi: &mut SdiRegistry,
        at: &ActiveTheme,
        windows: &[crate::wm::window::Window],
        active_id: Option<&str>,
        has_start_menu: bool,
    ) {
        let span = (
            Self::taskbar_start_x(at, has_start_menu),
            at.screen_w as i32 * 2 / 3,
        );
        self.update_sdi_in(sdi, at, windows, active_id, span);
    }

    /// [`Self::update_sdi`] with the buttons laid out in the horizontal
    /// span `(start_x, end_x)` of the bottom bar.
    pub fn update_sdi_in(
        &mut self,
        sdi: &mut SdiRegistry,
        at: &ActiveTheme,
        windows: &[crate::wm::window::Window],
        active_id: Option<&str>,
        (start_x, max_x): (i32, i32),
    ) {
        if windows.is_empty() {
            self.hide_sdi(sdi);
            self.order.clear();
            return;
        }

        // Maintain stable insertion order: add new windows, remove closed
        // ones. Scans directly over `windows` (a handful of entries) so no
        // id list is allocated per frame.
        self.order.retain(|id| windows.iter().any(|w| &w.id == id));
        for w in windows {
            if !self.order.iter().any(|o| o == &w.id) {
                self.order.push(w.id.to_string());
            }
        }

        // Render inline within the bottom bar.
        let bar_y = crate::bottombar::bottom_bar_y(at);
        let bar_h = at.bottombar_height;
        let font = at.font_small;
        let text_y = bar_y + (bar_h as i32 - font as i32) / 2;

        // Cache for hit testing.
        self.bar_y = bar_y;
        self.bar_h = bar_h;
        self.start_x = start_x;

        // Compute button layout within available region.
        // Widths grow with the bar font so a larger font keeps the titles.
        let font_scaled = |px: i32| px * i32::from(font.max(8)) / 8;
        let (min_w, preferred_w) = (font_scaled(MIN_WIDTH), font_scaled(PREFERRED_WIDTH));
        let total = self.order.len();
        let available = (max_x - start_x).max(min_w);
        let fitting = |width: i32| (((width + BUTTON_GAP) / (min_w + BUTTON_GAP)).max(1)) as usize;
        let mut count = total.min(MAX_BUTTONS).min(fitting(available));
        // Too many windows for even minimum-width buttons (they used to run
        // on over the clock): the rest go behind a "+N" button.
        let more_w = text_px("+99", font) + BUTTON_PAD * 2;
        let available = if count < total {
            let rest = available - more_w - BUTTON_GAP;
            count = count.min(fitting(rest));
            rest.max(min_w)
        } else {
            available
        };
        // The active window keeps a button: it takes the last one.
        let active_pos = active_id
            .and_then(|id| self.order.iter().position(|o| o == id))
            .filter(|&pos| pos >= count);
        let total_gaps = if count > 1 {
            (count as i32 - 1) * BUTTON_GAP
        } else {
            0
        };
        let per_button = if count > 0 {
            ((available - total_gaps) / count as i32).clamp(min_w, preferred_w)
        } else {
            preferred_w
        };

        // Build button list and create SDI objects (stable order). The hit
        // test entries are overwritten in place so their id Strings reuse
        // capacity frame-over-frame.
        let mut button_count = 0usize;
        let mut cx = start_x;
        for i in 0..count {
            let pos = active_pos.filter(|_| i + 1 == count).unwrap_or(i);
            let win_id = &self.order[pos];
            let win = match windows.iter().find(|w| w.id == *win_id) {
                Some(w) => w,
                None => continue,
            };
            // All buttons same width; capped at PREFERRED_WIDTH.
            let btn_w = per_button;

            let is_active = active_id == Some(win.id.as_str());
            let is_minimized = win.state == crate::wm::window::WindowState::Minimized;
            let is_hovered = self.hover_index == Some(i);

            let btn_color = if is_hovered {
                at.taskbar_btn_hover
            } else if is_active {
                at.taskbar_btn_active
            } else if is_minimized {
                at.taskbar_btn_minimized
            } else {
                at.taskbar_btn_inactive
            };

            // Button background (rendered on top of bottom bar).
            let names = &self.button_names[i];
            ensure_rounded_fill(
                sdi,
                &names.bg,
                cx,
                bar_y + 2,
                btn_w as u32,
                bar_h.saturating_sub(4),
                btn_color,
                2,
            );
            if let Ok(obj) = sdi.get_mut(&names.bg) {
                obj.z = 901;
                obj.overlay = true;
            }

            // Button text: built-in app titles in the active locale,
            // truncated to fit.
            let max_text_w = btn_w - BUTTON_PAD * 2;
            let title = oasis_i18n::translate_window_title(&win.title);
            let label = truncate_title(&title, font, max_text_w);
            let cut = matches!(label, std::borrow::Cow::Owned(_)) || label != title;
            ensure_text(
                sdi,
                &names.text,
                cx + BUTTON_PAD,
                text_y,
                font,
                at.taskbar_text_color,
            );
            if let Ok(obj) = sdi.get_mut(&names.text) {
                obj.set_text(&label);
                obj.z = 902;
                obj.overlay = true;
            }

            // Active indicator underline.
            if is_active {
                ensure_rounded_fill(
                    sdi,
                    &names.ind,
                    cx + 2,
                    bar_y + bar_h as i32 - INDICATOR_H as i32 - 1,
                    (btn_w - 4).max(0) as u32,
                    INDICATOR_H,
                    at.taskbar_indicator,
                    1,
                );
                if let Ok(obj) = sdi.get_mut(&names.ind) {
                    obj.z = 902;
                    obj.overlay = true;
                }
            } else if let Ok(obj) = sdi.get_mut(&names.ind) {
                obj.visible = false;
            }

            if let Some(btn) = self.buttons.get_mut(button_count) {
                btn.window_id.clear();
                btn.window_id.push_str(&win.id);
                btn.x = cx;
                btn.width = btn_w as u32;
                btn.cut = cut;
            } else {
                self.buttons.push(TaskbarButton {
                    window_id: win.id.to_string(),
                    x: cx,
                    width: btn_w as u32,
                    cut,
                });
            }
            button_count += 1;

            cx += btn_w + BUTTON_GAP;
        }
        self.buttons.truncate(button_count);
        self.update_overflow(sdi, at, total - count, (cx, more_w));
        self.update_tip(sdi, at, windows);

        // Hide any leftover buttons from a previous frame with more windows.
        for i in count..self.sdi_count.min(MAX_BUTTONS) {
            let names = &self.button_names[i];
            for name in [&names.bg, &names.text, &names.ind] {
                if let Ok(obj) = sdi.get_mut(name) {
                    obj.visible = false;
                }
            }
        }
        self.sdi_count = count;
    }

    /// The "+N" button at `x` for the `hidden` windows without a button.
    fn update_overflow(
        &mut self,
        sdi: &mut SdiRegistry,
        at: &ActiveTheme,
        hidden: usize,
        (x, w): (i32, i32),
    ) {
        if hidden == 0 {
            self.overflow = None;
            hide_objects(sdi, &EXTRA_OBJECTS[..2]);
            return;
        }
        self.overflow = Some((x, w));
        ensure_rounded_fill(
            sdi,
            "taskbar_more",
            x,
            self.bar_y + 2,
            w as u32,
            self.bar_h.saturating_sub(4),
            at.taskbar_btn_inactive,
            2,
        );
        let font = at.font_small;
        let label = format!("+{hidden}");
        ensure_text(
            sdi,
            "taskbar_more_text",
            x + (w - text_px(&label, font)) / 2,
            self.bar_y + (self.bar_h as i32 - i32::from(font)) / 2,
            font,
            at.taskbar_text_color,
        );
        if let Ok(obj) = sdi.get_mut("taskbar_more_text") {
            obj.set_text(&label);
        }
    }

    /// The full title of the button the pointer rests on, above the bar,
    /// when the button had no room for it.
    fn update_tip(
        &mut self,
        sdi: &mut SdiRegistry,
        at: &ActiveTheme,
        windows: &[crate::wm::window::Window],
    ) {
        let hovered = self.hover_index.and_then(|i| self.buttons.get(i));
        let tip = hovered.filter(|btn| btn.cut).and_then(|btn| {
            let win = windows.iter().find(|w| w.id == btn.window_id)?;
            Some((btn.x, oasis_i18n::translate_window_title(&win.title)))
        });
        let Some((x, title)) = tip else {
            hide_objects(sdi, &EXTRA_OBJECTS[2..]);
            return;
        };
        self.hover_frames = self.hover_frames.saturating_add(1);
        if self.hover_frames < TIP_DELAY_FRAMES {
            hide_objects(sdi, &EXTRA_OBJECTS[2..]);
            return;
        }
        let font = at.font_small;
        let pad = i32::from(font) / 2;
        let screen_w = at.screen_w as i32;
        let room = (screen_w - 2 * pad - 4).max(0) as u32;
        let text = crate::text_fit::ellipsize(&title, room, font);
        let w = text_px(&text, font) + 2 * pad;
        let h = i32::from(font) + 2 * pad;
        let x = x.min(screen_w - w - 2).max(0);
        let y = self.bar_y - h - 3;
        let bg = oasis_types::color::with_alpha(at.menu.panel_bg, 255);
        ensure_rounded_fill(sdi, "taskbar_tip", x, y, w as u32, h as u32, bg, 2);
        if let Ok(obj) = sdi.get_mut("taskbar_tip") {
            obj.stroke_width = Some(1);
            obj.stroke_color = Some(at.menu.panel_border);
            obj.z = 960;
        }
        let color = at.menu.item_text;
        ensure_text(sdi, "taskbar_tip_text", x + pad, y + pad, font, color);
        if let Ok(obj) = sdi.get_mut("taskbar_tip_text") {
            obj.set_text(&text);
            obj.z = 961;
        }
    }

    /// Whether `(x, y)` is on the "+N" button (hosts open
    /// [`crate::window_switcher::window_list`]), and its left edge.
    pub fn overflow_hit(&self, x: i32, y: i32) -> Option<i32> {
        let (left, w) = self.overflow?;
        let on_bar = y >= self.bar_y && y < self.bar_y + self.bar_h as i32;
        (on_bar && x >= left && x < left + w).then_some(left)
    }

    /// Hide all taskbar SDI objects.
    pub fn hide_sdi(&mut self, sdi: &mut SdiRegistry) {
        self.overflow = None;
        self.hover_index = None;
        hide_objects(sdi, &EXTRA_OBJECTS);
        // Legacy cleanup: hide old separate-bar objects if they exist.
        hide_objects(sdi, &["taskbar_bg", "taskbar_sep"]);
        for i in 0..self.sdi_count.min(MAX_BUTTONS) {
            let names = &self.button_names[i];
            for name in [&names.bg, &names.text, &names.ind] {
                if let Ok(obj) = sdi.get_mut(name) {
                    obj.visible = false;
                }
            }
        }
        self.buttons.clear();
        self.order.clear();
        self.hide_desktop_indicator(sdi);
    }

    /// Update the virtual desktop indicator SDI objects.
    ///
    /// Shows "< N/M >" in the right side of the bottom bar when more
    /// than one desktop exists. `active` is the 0-based current desktop
    /// index and `count` is the total number of desktops.
    pub fn update_desktop_indicator(
        &mut self,
        sdi: &mut SdiRegistry,
        at: &ActiveTheme,
        active: usize,
        count: usize,
    ) {
        if count <= 1 {
            self.hide_desktop_indicator(sdi);
            return;
        }

        self.desktop_indicator_visible = true;

        let bar_y = crate::bottombar::bottom_bar_y(at);
        let bar_h = at.bottombar_height;

        // Ensure hit test geometry is set even without window buttons.
        self.bar_y = bar_y;
        self.bar_h = bar_h;
        let font = at.font_small;

        let label = format!("{}/{count}", active + 1);
        let label_w = text_px(&label, font);

        // Total width: [<] [label] [>] with small gaps.
        let total_w = DESKTOP_ARROW_W + 2 + label_w + 2 + DESKTOP_ARROW_W;
        let right_edge = at.screen_w as i32 - DESKTOP_RIGHT_MARGIN;
        let base_x = right_edge - total_w;

        let text_y = bar_y + (bar_h as i32 - font as i32) / 2;

        // Prev arrow button "<".
        let prev_x = base_x;
        self.desktop_prev_x = prev_x;
        ensure_rounded_fill(
            sdi,
            "desktop_ind_prev",
            prev_x,
            bar_y + 2,
            DESKTOP_ARROW_W as u32,
            bar_h.saturating_sub(4),
            at.taskbar_btn_inactive,
            2,
        );
        if let Ok(obj) = sdi.get_mut("desktop_ind_prev") {
            obj.z = 901;
            obj.overlay = true;
        }
        ensure_text(
            sdi,
            "desktop_ind_prev_text",
            prev_x + 3,
            text_y,
            font,
            at.taskbar_text_color,
        );
        if let Ok(obj) = sdi.get_mut("desktop_ind_prev_text") {
            obj.text = Some("<".to_string());
            obj.z = 902;
            obj.overlay = true;
        }

        // Label "N/M".
        let label_x = prev_x + DESKTOP_ARROW_W + 2;
        ensure_text(
            sdi,
            "desktop_ind_label",
            label_x,
            text_y,
            font,
            at.taskbar_text_color,
        );
        if let Ok(obj) = sdi.get_mut("desktop_ind_label") {
            obj.text = Some(label);
            obj.z = 902;
            obj.overlay = true;
        }

        // Next arrow button ">".
        let next_x = label_x + label_w + 2;
        self.desktop_next_x = next_x;
        ensure_rounded_fill(
            sdi,
            "desktop_ind_next",
            next_x,
            bar_y + 2,
            DESKTOP_ARROW_W as u32,
            bar_h.saturating_sub(4),
            at.taskbar_btn_inactive,
            2,
        );
        if let Ok(obj) = sdi.get_mut("desktop_ind_next") {
            obj.z = 901;
            obj.overlay = true;
        }
        ensure_text(
            sdi,
            "desktop_ind_next_text",
            next_x + 3,
            text_y,
            font,
            at.taskbar_text_color,
        );
        if let Ok(obj) = sdi.get_mut("desktop_ind_next_text") {
            obj.text = Some(">".to_string());
            obj.z = 902;
            obj.overlay = true;
        }
    }

    /// Hide the desktop indicator SDI objects.
    fn hide_desktop_indicator(&mut self, sdi: &mut SdiRegistry) {
        self.desktop_indicator_visible = false;
        hide_objects(
            sdi,
            &[
                "desktop_ind_prev",
                "desktop_ind_prev_text",
                "desktop_ind_label",
                "desktop_ind_next",
                "desktop_ind_next_text",
            ],
        );
    }

    /// Hit test the desktop indicator arrows.
    ///
    /// Returns `Some(DesktopHit::Prev)` or `Some(DesktopHit::Next)` if a
    /// desktop arrow was clicked, `None` otherwise.
    pub fn desktop_hit_test(&self, x: i32, y: i32) -> Option<DesktopHit> {
        if !self.desktop_indicator_visible {
            return None;
        }
        if y < self.bar_y || y >= self.bar_y + self.bar_h as i32 {
            return None;
        }
        if x >= self.desktop_prev_x && x < self.desktop_prev_x + DESKTOP_ARROW_W {
            return Some(DesktopHit::Prev);
        }
        if x >= self.desktop_next_x && x < self.desktop_next_x + DESKTOP_ARROW_W {
            return Some(DesktopHit::Next);
        }
        None
    }

    /// Hit test: returns the window id if a taskbar button was clicked.
    pub fn hit_test(&self, x: i32, y: i32) -> Option<&str> {
        if self.buttons.is_empty() {
            return None;
        }
        if y < self.bar_y || y >= self.bar_y + self.bar_h as i32 {
            return None;
        }
        // Only hit taskbar buttons in their X range.
        if x < self.start_x {
            return None;
        }
        for btn in &self.buttons {
            if x >= btn.x && x < btn.x + btn.width as i32 {
                return Some(&btn.window_id);
            }
        }
        None
    }

    /// Update hover state based on cursor position.
    pub fn set_hover(&mut self, x: i32, y: i32) {
        if self.buttons.is_empty()
            || y < self.bar_y
            || y >= self.bar_y + self.bar_h as i32
            || x < self.start_x
        {
            self.hover_index = None;
            self.hover_frames = 0;
            return;
        }
        let hovered = self
            .buttons
            .iter()
            .position(|btn| x >= btn.x && x < btn.x + btn.width as i32);
        if self.hover_index != hovered {
            self.hover_frames = 0;
        }
        self.hover_index = hovered;
    }
}

impl Default for Taskbar {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::active_theme::ActiveTheme;
    use crate::sdi::SdiRegistry;
    use crate::wm::window::{Window, WindowConfig, WindowState, WindowType, WmTheme};

    fn make_window(id: &str, title: &str, state: WindowState) -> Window {
        let config = WindowConfig {
            id: id.to_string(),
            title: title.to_string(),
            x: None,
            y: None,
            width: 200,
            height: 150,
            window_type: WindowType::AppWindow,
            always_on_top: false,
            modal: false,
        };
        let mut win = Window::new(&config, 10, 10, &WmTheme::default());
        win.state = state;
        win
    }

    #[test]
    fn empty_windows_hides_taskbar() {
        let mut taskbar = Taskbar::new();
        let mut sdi = SdiRegistry::new();
        let at = ActiveTheme::default();
        taskbar.update_sdi(&mut sdi, &at, &[], None, false);
        assert!(taskbar.buttons.is_empty());
    }

    #[test]
    fn neighbor_steps_through_the_buttons_and_wraps() {
        let mut taskbar = Taskbar::new();
        assert_eq!(taskbar.neighbor(None, true), None);
        let mut sdi = SdiRegistry::new();
        let at = ActiveTheme::default();
        let window = |id| make_window(id, id, WindowState::Normal);
        let opened = [window("a"), window("b"), window("c")];
        taskbar.update_sdi(&mut sdi, &at, &opened, Some("c"), false);
        // Focusing a window moves it to the end of the list (z-order), but
        // its button, and so the stepping order, stays.
        let refocused = [window("b"), window("c"), window("a")];
        taskbar.update_sdi(&mut sdi, &at, &refocused, Some("a"), false);

        assert_eq!(taskbar.neighbor(Some("a"), true), Some("b"));
        assert_eq!(taskbar.neighbor(Some("c"), true), Some("a"));
        assert_eq!(taskbar.neighbor(Some("a"), false), Some("c"));
        assert_eq!(taskbar.neighbor(None, true), Some("a"));
        assert_eq!(taskbar.neighbor(None, false), Some("c"));
        assert_eq!(taskbar.neighbor(Some("closed"), true), Some("a"));
    }

    #[test]
    fn single_window_creates_button() {
        let mut taskbar = Taskbar::new();
        let mut sdi = SdiRegistry::new();
        let at = ActiveTheme::default();
        let windows = vec![make_window("app1", "File Manager", WindowState::Normal)];
        taskbar.update_sdi(&mut sdi, &at, &windows, Some("app1"), false);

        assert_eq!(taskbar.buttons.len(), 1);
        assert_eq!(taskbar.buttons[0].window_id, "app1");
        // No separate background bar -- buttons render inline.
        assert!(sdi.contains("taskbar_btn_0"));
        assert!(sdi.contains("taskbar_btn_0_text"));
    }

    #[test]
    fn multiple_windows_resize_buttons() {
        let mut taskbar = Taskbar::new();
        let mut sdi = SdiRegistry::new();
        let at = ActiveTheme::default();
        let windows: Vec<Window> = (0..5)
            .map(|i| make_window(&format!("app{i}"), &format!("App {i}"), WindowState::Normal))
            .collect();
        taskbar.update_sdi(&mut sdi, &at, &windows, Some("app0"), false);

        assert_eq!(taskbar.buttons.len(), 5);
        // All buttons should fit within the available region.
        let last = &taskbar.buttons[4];
        assert!(last.x + last.width as i32 <= at.screen_w as i32);
    }

    #[test]
    fn hit_test_returns_correct_window() {
        let mut taskbar = Taskbar::new();
        let mut sdi = SdiRegistry::new();
        let at = ActiveTheme::default();
        let windows = vec![
            make_window("app1", "First", WindowState::Normal),
            make_window("app2", "Second", WindowState::Normal),
        ];
        taskbar.update_sdi(&mut sdi, &at, &windows, Some("app1"), false);

        let bar_y = taskbar.bar_y;
        // Click on first button.
        let btn1_x = taskbar.buttons[0].x + 2;
        assert_eq!(taskbar.hit_test(btn1_x, bar_y + 5), Some("app1"));
        // Click on second button.
        let btn2_x = taskbar.buttons[1].x + 5;
        assert_eq!(taskbar.hit_test(btn2_x, bar_y + 5), Some("app2"));
    }

    #[test]
    fn hit_test_outside_returns_none() {
        let mut taskbar = Taskbar::new();
        let mut sdi = SdiRegistry::new();
        let at = ActiveTheme::default();
        let windows = vec![make_window("app1", "First", WindowState::Normal)];
        taskbar.update_sdi(&mut sdi, &at, &windows, Some("app1"), false);

        // Click above taskbar.
        assert_eq!(taskbar.hit_test(5, 0), None);
        // Click below taskbar.
        assert_eq!(taskbar.hit_test(5, at.screen_h as i32), None);
    }

    #[test]
    fn hide_sdi_clears_buttons() {
        let mut taskbar = Taskbar::new();
        let mut sdi = SdiRegistry::new();
        let at = ActiveTheme::default();
        let windows = vec![make_window("app1", "First", WindowState::Normal)];
        taskbar.update_sdi(&mut sdi, &at, &windows, Some("app1"), false);
        assert!(!taskbar.buttons.is_empty());

        taskbar.hide_sdi(&mut sdi);
        assert!(taskbar.buttons.is_empty());
    }

    #[test]
    fn hover_state_updates() {
        let mut taskbar = Taskbar::new();
        let mut sdi = SdiRegistry::new();
        let at = ActiveTheme::default();
        let windows = vec![
            make_window("app1", "First", WindowState::Normal),
            make_window("app2", "Second", WindowState::Normal),
        ];
        taskbar.update_sdi(&mut sdi, &at, &windows, None, false);

        let bar_y = taskbar.bar_y;
        let btn1_x = taskbar.buttons[0].x + 2;
        taskbar.set_hover(btn1_x, bar_y + 5);
        assert_eq!(taskbar.hover_index, Some(0));

        let btn2_x = taskbar.buttons[1].x + 5;
        taskbar.set_hover(btn2_x, bar_y + 5);
        assert_eq!(taskbar.hover_index, Some(1));

        // Move outside.
        taskbar.set_hover(5, 0);
        assert_eq!(taskbar.hover_index, None);
    }

    #[test]
    fn truncate_title_short_unchanged() {
        let result = truncate_title("Hi", 8, 200);
        assert_eq!(result, "Hi");
    }

    #[test]
    fn truncate_title_long_gets_ellipsis() {
        let result = truncate_title("A Very Long Window Title That Won't Fit", 8, 50);
        assert!(result.ends_with("..."));
        assert!(text_px(&result, 8) <= 50);
    }

    #[test]
    fn leftover_buttons_hidden_on_window_close() {
        let mut taskbar = Taskbar::new();
        let mut sdi = SdiRegistry::new();
        let at = ActiveTheme::default();

        // Start with 3 windows.
        let windows: Vec<Window> = (0..3)
            .map(|i| make_window(&format!("app{i}"), &format!("App {i}"), WindowState::Normal))
            .collect();
        taskbar.update_sdi(&mut sdi, &at, &windows, Some("app0"), false);
        assert_eq!(taskbar.sdi_count, 3);

        // Close one window (now 2).
        let windows: Vec<Window> = (0..2)
            .map(|i| make_window(&format!("app{i}"), &format!("App {i}"), WindowState::Normal))
            .collect();
        taskbar.update_sdi(&mut sdi, &at, &windows, Some("app0"), false);
        assert_eq!(taskbar.sdi_count, 2);
        // The third button should be hidden.
        assert!(!sdi.get("taskbar_btn_2").unwrap().visible);
    }

    #[test]
    fn start_menu_offset() {
        let mut taskbar = Taskbar::new();
        let mut sdi = SdiRegistry::new();
        let at = ActiveTheme::default();
        let windows = vec![make_window("app1", "First", WindowState::Normal)];

        // Without start menu: buttons start at x=4.
        taskbar.update_sdi(&mut sdi, &at, &windows, Some("app1"), false);
        assert_eq!(taskbar.buttons[0].x, 4);

        // With start menu: buttons start after start button.
        taskbar.update_sdi(&mut sdi, &at, &windows, Some("app1"), true);
        let expected_x = at.menu.button_x + at.menu.button_width as i32 + 4;
        assert_eq!(taskbar.buttons[0].x, expected_x);
    }

    #[test]
    fn default_trait() {
        let taskbar = Taskbar::default();
        assert!(taskbar.buttons.is_empty());
        assert_eq!(taskbar.hover_index, None);
    }

    // ---------------------------------------------------------------
    // Desktop indicator
    // ---------------------------------------------------------------

    #[test]
    fn desktop_indicator_hidden_for_single_desktop() {
        let mut taskbar = Taskbar::new();
        let mut sdi = SdiRegistry::new();
        let at = ActiveTheme::default();
        taskbar.update_desktop_indicator(&mut sdi, &at, 0, 1);
        assert!(!taskbar.desktop_indicator_visible);
        assert!(!sdi.contains("desktop_ind_prev"));
    }

    #[test]
    fn desktop_indicator_shown_for_multiple_desktops() {
        let mut taskbar = Taskbar::new();
        let mut sdi = SdiRegistry::new();
        let at = ActiveTheme::default();
        taskbar.update_desktop_indicator(&mut sdi, &at, 0, 4);
        assert!(taskbar.desktop_indicator_visible);
        assert!(sdi.contains("desktop_ind_prev"));
        assert!(sdi.contains("desktop_ind_label"));
        assert!(sdi.contains("desktop_ind_next"));
        // Label should show "1/4" (active=0 → display 1).
        let label = sdi.get("desktop_ind_label").unwrap();
        assert_eq!(label.text.as_deref(), Some("1/4"));
    }

    #[test]
    fn desktop_indicator_label_updates() {
        let mut taskbar = Taskbar::new();
        let mut sdi = SdiRegistry::new();
        let at = ActiveTheme::default();
        taskbar.update_desktop_indicator(&mut sdi, &at, 2, 4);
        let label = sdi.get("desktop_ind_label").unwrap();
        assert_eq!(label.text.as_deref(), Some("3/4"));
    }

    #[test]
    fn desktop_indicator_hidden_on_hide_sdi() {
        let mut taskbar = Taskbar::new();
        let mut sdi = SdiRegistry::new();
        let at = ActiveTheme::default();
        let windows = vec![make_window("app1", "First", WindowState::Normal)];
        taskbar.update_sdi(&mut sdi, &at, &windows, Some("app1"), false);
        taskbar.update_desktop_indicator(&mut sdi, &at, 0, 4);
        assert!(taskbar.desktop_indicator_visible);

        taskbar.hide_sdi(&mut sdi);
        assert!(!taskbar.desktop_indicator_visible);
    }

    #[test]
    fn desktop_hit_test_prev() {
        let mut taskbar = Taskbar::new();
        let mut sdi = SdiRegistry::new();
        let at = ActiveTheme::default();
        taskbar.update_desktop_indicator(&mut sdi, &at, 1, 4);

        let bar_y = taskbar.bar_y;
        let prev_x = taskbar.desktop_prev_x;
        assert_eq!(
            taskbar.desktop_hit_test(prev_x + 2, bar_y + 5),
            Some(DesktopHit::Prev)
        );
    }

    #[test]
    fn desktop_hit_test_next() {
        let mut taskbar = Taskbar::new();
        let mut sdi = SdiRegistry::new();
        let at = ActiveTheme::default();
        taskbar.update_desktop_indicator(&mut sdi, &at, 1, 4);

        let bar_y = taskbar.bar_y;
        let next_x = taskbar.desktop_next_x;
        assert_eq!(
            taskbar.desktop_hit_test(next_x + 2, bar_y + 5),
            Some(DesktopHit::Next)
        );
    }

    #[test]
    fn desktop_hit_test_none_when_hidden() {
        let taskbar = Taskbar::new();
        assert_eq!(taskbar.desktop_hit_test(100, 260), None);
    }

    #[test]
    fn desktop_hit_test_miss_between_arrows() {
        let mut taskbar = Taskbar::new();
        let mut sdi = SdiRegistry::new();
        let at = ActiveTheme::default();
        taskbar.update_desktop_indicator(&mut sdi, &at, 0, 4);

        let bar_y = taskbar.bar_y;
        // Click between the two arrows (on the label).
        let mid_x = taskbar.desktop_prev_x + DESKTOP_ARROW_W + 5;
        assert_eq!(taskbar.desktop_hit_test(mid_x, bar_y + 5), None);
    }

    #[test]
    fn button_width_grows_with_the_bar_font() {
        let windows = [make_window("w", "File Manager", WindowState::Normal)];
        let width = |font_small: u16| {
            let mut at = ActiveTheme::default().with_screen_size(1280, 272);
            at.font_small = font_small;
            let mut sdi = SdiRegistry::new();
            Taskbar::new().update_sdi_in(&mut sdi, &at, &windows, None, (100, 1000));
            sdi.get("taskbar_btn_0").unwrap().w
        };
        assert_eq!(width(8), PREFERRED_WIDTH as u32);
        assert_eq!(width(16), 2 * PREFERRED_WIDTH as u32);
    }
}
