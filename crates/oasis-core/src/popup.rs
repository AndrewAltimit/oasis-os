//! Pop-up lists drawn over the desktop: the window switcher, the taskbar's
//! list of windows, and the menus of windows and desktop icons.
//!
//! One [`PopupList`] is open at a time and takes the pointer and the d-pad
//! (the host routes input to it first). Picking a row answers with the
//! [`PopupChoice`] attached to it, which the host carries out.

use crate::active_theme::ActiveTheme;
use crate::backend::Color;
use crate::input::{Button, InputEvent};
use crate::sdi::SdiRegistry;
use crate::sdi::helpers::{ensure_rounded_fill, ensure_text, hide_objects};
use crate::text_fit::{ellipsize, text_width};
use oasis_types::color::with_alpha;

/// Z-order of the list: above the start menu and toasts (950..), below the
/// software cursor.
const Z_POPUP: i32 = 980;

/// Rows on screen at once (SDI object slots); longer lists scroll.
const MAX_ROWS: usize = 16;

/// SDI objects that are not per-row.
const FRAME_OBJECTS: [&str; 4] = ["popup_bg", "popup_title", "popup_highlight", "popup_scroll"];

const ROW_NAMES: [&str; MAX_ROWS] = [
    "popup_row_0",
    "popup_row_1",
    "popup_row_2",
    "popup_row_3",
    "popup_row_4",
    "popup_row_5",
    "popup_row_6",
    "popup_row_7",
    "popup_row_8",
    "popup_row_9",
    "popup_row_10",
    "popup_row_11",
    "popup_row_12",
    "popup_row_13",
    "popup_row_14",
    "popup_row_15",
];

/// What a window menu entry does to its window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowAction {
    /// Back to the floating size, or on screen again.
    Restore,
    /// Hide to the taskbar.
    Minimize,
    /// Fill the work area.
    Maximize,
    /// Fill the left half.
    SnapLeft,
    /// Fill the right half.
    SnapRight,
    /// Close (the host asks the app first).
    Close,
}

/// The effect of picking a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PopupChoice {
    /// Bring this window to the front, restoring it if minimized.
    RaiseWindow(String),
    /// Apply an action to this window.
    Window(String, WindowAction),
    /// Launch the icon at this index of the current dashboard page.
    LaunchIcon(usize),
    /// Launch an app by title.
    LaunchApp(String),
    /// Forget where desktop icons were dragged to.
    ArrangeIcons,
}

/// One row of a [`PopupList`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopupItem {
    /// Text shown.
    pub label: String,
    /// Drawn dimmed (a minimized window).
    pub dim: bool,
    /// What picking it does.
    pub choice: PopupChoice,
}

impl PopupItem {
    /// A normal row.
    pub fn new(label: impl Into<String>, choice: PopupChoice) -> Self {
        Self {
            label: label.into(),
            dim: false,
            choice,
        }
    }
}

/// Where the list opens. It is always moved to lie on the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupAnchor {
    /// Centered on the screen.
    Center,
    /// Top-left corner at this point (a right click).
    At(i32, i32),
    /// Standing on the bottom bar, starting at this x.
    OnBottomBar(i32),
}

/// Outcome of feeding input to a [`PopupList`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PopupEvent {
    /// Still open.
    Open,
    /// Dismissed without a choice.
    Dismissed,
    /// A row was picked; the list is done.
    Picked(PopupChoice),
}

/// A pop-up list (see the module docs).
#[derive(Debug, Clone)]
pub struct PopupList {
    title: String,
    items: Vec<PopupItem>,
    selected: usize,
    scroll: usize,
    // Geometry, fixed when the list opens.
    x: i32,
    y: i32,
    w: u32,
    title_h: i32,
    row_h: i32,
    pad: i32,
    rows: usize,
}

impl PopupList {
    /// A list of `items` under an optional `title` (empty: none), laid out
    /// for the current screen, with row `selected` highlighted.
    pub fn new(
        title: impl Into<String>,
        items: Vec<PopupItem>,
        selected: usize,
        anchor: PopupAnchor,
        at: &ActiveTheme,
    ) -> Self {
        let title = title.into();
        let font = at.font_small;
        let row_h = i32::from(font) * 2;
        let pad = i32::from(font) / 2;
        let title_h = if title.is_empty() { 0 } else { row_h };

        let screen_w = at.screen_w as i32;
        let bar_y = crate::bottombar::bottom_bar_y(at);
        let widest = items
            .iter()
            .map(|item| text_width(&item.label, font))
            .chain([text_width(&title, font)])
            .max()
            .unwrap_or(0) as i32;
        let w = (widest + 4 * pad + 4)
            .max(i32::from(font) * 14)
            .min(screen_w * 2 / 3)
            .max(1);
        let fit = ((bar_y - title_h - 2 * pad) / row_h.max(1)).max(1) as usize;
        let rows = items.len().min(fit).min(MAX_ROWS);
        let h = title_h + rows as i32 * row_h + 2 * pad;

        let (x, y) = match anchor {
            PopupAnchor::Center => ((screen_w - w) / 2, (at.screen_h as i32 - h) / 2),
            PopupAnchor::At(x, y) => (x, y),
            PopupAnchor::OnBottomBar(x) => (x, bar_y - h - 2),
        };
        let mut list = Self {
            title,
            selected: selected.min(items.len().saturating_sub(1)),
            items,
            scroll: 0,
            x: x.min(screen_w - w).max(0),
            y: y.min(bar_y - h).max(0),
            w: w as u32,
            title_h,
            row_h,
            pad,
            rows,
        };
        list.scroll_to_selected();
        list
    }

    /// The rows.
    pub fn items(&self) -> &[PopupItem] {
        &self.items
    }

    /// Index of the highlighted row.
    pub fn selected(&self) -> usize {
        self.selected
    }

    /// Screen rect `(x, y, w, h)` of the list.
    pub fn rect(&self) -> (i32, i32, u32, u32) {
        let h = self.title_h + self.rows as i32 * self.row_h + 2 * self.pad;
        (self.x, self.y, self.w, h as u32)
    }

    fn scroll_to_selected(&mut self) {
        let min = (self.selected + 1).saturating_sub(self.rows);
        self.scroll = self.scroll.clamp(min, self.selected.max(min));
    }

    /// Index of the row at `(x, y)`.
    pub fn row_at(&self, x: i32, y: i32) -> Option<usize> {
        let top = self.y + self.pad + self.title_h;
        if x < self.x || x >= self.x + self.w as i32 || y < top {
            return None;
        }
        let row = ((y - top) / self.row_h.max(1)) as usize;
        (row < self.rows).then_some(self.scroll + row)
    }

    /// Pointer motion: the row under the pointer is highlighted.
    pub fn hover(&mut self, x: i32, y: i32) {
        if let Some(row) = self.row_at(x, y) {
            self.selected = row;
        }
    }

    /// A click: picks the row there, or dismisses the list when outside it.
    pub fn click(&self, x: i32, y: i32) -> PopupEvent {
        if let Some(item) = self.row_at(x, y).and_then(|row| self.items.get(row)) {
            return PopupEvent::Picked(item.choice.clone());
        }
        let (px, py, w, h) = self.rect();
        if x >= px && x < px + w as i32 && y >= py && y < py + h as i32 {
            PopupEvent::Open
        } else {
            PopupEvent::Dismissed
        }
    }

    /// The wheel scrolls a list longer than the screen.
    pub fn wheel(&mut self, delta: i32) {
        let max = self.items.len().saturating_sub(self.rows);
        self.scroll = self
            .scroll
            .saturating_add_signed(delta.signum() as isize)
            .min(max);
        let last = (self.scroll + self.rows).saturating_sub(1);
        self.selected = self.selected.clamp(self.scroll, last.max(self.scroll));
    }

    /// D-pad: Up / Down move (wrapping around), Confirm picks, Cancel
    /// dismisses.
    pub fn button(&mut self, button: Button) -> PopupEvent {
        let len = self.items.len();
        match button {
            Button::Cancel => return PopupEvent::Dismissed,
            Button::Confirm => {
                return match self.items.get(self.selected) {
                    Some(item) => PopupEvent::Picked(item.choice.clone()),
                    None => PopupEvent::Dismissed,
                };
            },
            Button::Down if len > 0 => self.selected = (self.selected + 1) % len,
            Button::Up if len > 0 => self.selected = (self.selected + len - 1) % len,
            _ => {},
        }
        self.scroll_to_selected();
        PopupEvent::Open
    }

    /// Feed an input event to the open list. `None` when the event is not
    /// one a list takes (releases, raw keys, ...).
    pub fn handle_event(&mut self, event: &InputEvent) -> Option<PopupEvent> {
        match event {
            InputEvent::CursorMove { x, y } => self.hover(*x, *y),
            InputEvent::PointerClick { x, y } => return Some(self.click(*x, *y)),
            InputEvent::MouseWheel { delta } => self.wheel(*delta),
            InputEvent::ButtonPress(btn) => return Some(self.button(*btn)),
            // Not meant for the window behind the list.
            InputEvent::TextInput(_)
            | InputEvent::Backspace
            | InputEvent::Tab
            | InputEvent::ShiftTab
            | InputEvent::TriggerPress(_) => {},
            _ => return None,
        }
        Some(PopupEvent::Open)
    }

    /// Draw the list.
    pub fn update_sdi(&self, sdi: &mut SdiRegistry, at: &ActiveTheme) {
        let (x, y, w, h) = self.rect();
        let font = at.font_small;
        // Lists open over window content, where a translucent panel would
        // mix its rows with the text behind them.
        let opaque = |c: Color| with_alpha(c, 255);
        ensure_rounded_fill(
            sdi,
            "popup_bg",
            x,
            y,
            w,
            h,
            opaque(at.menu.panel_bg),
            at.menu.panel_border_radius,
        );
        if let Ok(obj) = sdi.get_mut("popup_bg") {
            obj.z = Z_POPUP;
            obj.gradient_top = at.menu.panel_gradient_top.map(opaque);
            obj.gradient_bottom = at.menu.panel_gradient_bottom.map(opaque);
            obj.stroke_width = Some(1);
            obj.stroke_color = Some(opaque(at.menu.panel_border));
            obj.shadow_level = Some(at.menu.panel_shadow_level.max(1));
        }

        let text_x = x + 2 * self.pad;
        let text_w = (w as i32 - 4 * self.pad).max(0) as u32;
        let text_dy = (self.row_h - i32::from(font)) / 2;
        let label = |sdi: &mut SdiRegistry, name: &str, y: i32, text: &str, color: Color| {
            ensure_text(sdi, name, text_x, y + text_dy, font, color);
            if let Ok(obj) = sdi.get_mut(name) {
                obj.set_text(&ellipsize(text, text_w, font));
                obj.z = Z_POPUP + 2;
            }
        };
        let dim = with_alpha(at.menu.item_text, 140);
        if self.title.is_empty() {
            hide_objects(sdi, &["popup_title"]);
        } else {
            label(sdi, "popup_title", y + self.pad, &self.title, dim);
        }

        let top = y + self.pad + self.title_h;
        for (slot, name) in ROW_NAMES.iter().enumerate() {
            let idx = self.scroll + slot;
            let Some(item) = self.items.get(idx).filter(|_| slot < self.rows) else {
                hide_objects(sdi, &[name]);
                continue;
            };
            let color = if idx == self.selected {
                at.menu.item_text_active
            } else if item.dim {
                dim
            } else {
                at.menu.item_text
            };
            let row_y = top + slot as i32 * self.row_h;
            label(sdi, name, row_y, &item.label, color);
        }

        let row = self.selected.saturating_sub(self.scroll) as i32;
        ensure_rounded_fill(
            sdi,
            "popup_highlight",
            x + self.pad / 2,
            top + row * self.row_h,
            (w as i32 - self.pad).max(0) as u32,
            self.row_h as u32,
            at.menu.highlight_color,
            at.menu.panel_border_radius.min(4),
        );
        if let Ok(obj) = sdi.get_mut("popup_highlight") {
            obj.z = Z_POPUP + 1;
            obj.visible = !self.items.is_empty();
        }

        if self.items.len() > self.rows {
            let track = self.rows as i32 * self.row_h;
            let len = self.items.len() as i32;
            ensure_rounded_fill(
                sdi,
                "popup_scroll",
                x + w as i32 - 4,
                top + track * self.scroll as i32 / len,
                3,
                (track * self.rows as i32 / len).max(4) as u32,
                dim,
                1,
            );
            if let Ok(obj) = sdi.get_mut("popup_scroll") {
                obj.z = Z_POPUP + 2;
            }
        } else {
            hide_objects(sdi, &["popup_scroll"]);
        }
    }

    /// Hide the list's objects (cheap when it is not showing).
    pub fn hide_sdi(sdi: &mut SdiRegistry) {
        if !sdi.get("popup_bg").is_ok_and(|bg| bg.visible) {
            return;
        }
        hide_objects(sdi, &FRAME_OBJECTS);
        hide_objects(sdi, &ROW_NAMES);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(n: usize, anchor: PopupAnchor) -> PopupList {
        let items = (0..n)
            .map(|i| PopupItem::new(format!("Row {i}"), PopupChoice::LaunchIcon(i)))
            .collect();
        PopupList::new("Title", items, 0, anchor, &ActiveTheme::default())
    }

    #[test]
    fn stays_on_screen_at_every_anchor() {
        let at = ActiveTheme::default();
        for n in [0, 1, 5, 40] {
            for anchor in [
                PopupAnchor::Center,
                PopupAnchor::At(9999, 9999),
                PopupAnchor::At(-50, -50),
                PopupAnchor::OnBottomBar(470),
            ] {
                let (x, y, w, h) = list(n, anchor).rect();
                assert!(x >= 0 && y >= 0, "{n} {anchor:?}: {x},{y}");
                assert!(x + w as i32 <= at.screen_w as i32, "{n} {anchor:?}");
                assert!(y + h as i32 <= at.screen_h as i32, "{n} {anchor:?}");
            }
        }
    }

    #[test]
    fn dpad_reaches_every_row_and_wraps() {
        let mut l = list(40, PopupAnchor::Center);
        for i in 0..40 {
            assert_eq!(
                l.clone().button(Button::Confirm),
                PopupEvent::Picked(PopupChoice::LaunchIcon(i))
            );
            // The selection is on screen: its row maps back to it.
            let top = l.y + l.pad + l.title_h;
            let y = top + (l.selected - l.scroll) as i32 * l.row_h;
            assert_eq!(l.row_at(l.x + 1, y), Some(i));
            l.button(Button::Down);
        }
        assert_eq!(l.selected(), 0);
        l.button(Button::Up);
        assert_eq!(l.selected(), 39);
    }

    #[test]
    fn clicks_pick_rows_and_dismiss_outside() {
        let l = list(3, PopupAnchor::At(20, 30));
        let y = l.y + l.pad + l.title_h + l.row_h + 1;
        assert_eq!(
            l.click(l.x + 5, y),
            PopupEvent::Picked(PopupChoice::LaunchIcon(1))
        );
        assert_eq!(l.click(l.x + 5, l.y + 1), PopupEvent::Open, "title");
        assert_eq!(l.click(0, 0), PopupEvent::Dismissed);
    }

    #[test]
    fn hide_hides_everything_drawn() {
        let mut sdi = SdiRegistry::new();
        list(40, PopupAnchor::Center).update_sdi(&mut sdi, &ActiveTheme::default());
        PopupList::hide_sdi(&mut sdi);
        let names: Vec<String> = sdi.names().map(str::to_string).collect();
        assert!(!names.is_empty());
        for name in names {
            assert!(!sdi.get(&name).unwrap().visible, "{name}");
        }
    }
}
