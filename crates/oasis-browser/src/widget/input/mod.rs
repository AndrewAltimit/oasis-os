//! Input handling methods for [`BrowserWidget`].

use oasis_types::input::{Button, InputEvent, Key, Modifiers, Trigger};
use oasis_vfs::Vfs;
use rustc_hash::FxHashMap;

use crate::css;
use crate::css::transition::TransitionEngine;
use crate::css::values::types::Transition;
use crate::css::values::{ComputedStyle, SharedStyle};
use crate::html;
use crate::html::dom::NodeId;
use crate::layout::box_model::LayoutBox;
use crate::loader::Url;
use crate::{BrowserWidget, Focus};

/// Compare two computed styles for geometry-affecting properties only.
///
/// Returns `true` if only visual properties (color, background-color,
/// opacity, text-decoration, outline, box-shadow, text-shadow) differ.
/// When this returns `true`, a relayout can be skipped -- only a
/// repaint is needed.
pub(crate) fn styles_geometry_equal(a: &ComputedStyle, b: &ComputedStyle) -> bool {
    // Display / positioning
    a.display == b.display
        && a.position == b.position
        && a.float == b.float
        // Box model
        && (a.margin_top - b.margin_top).abs() < f32::EPSILON
        && (a.margin_right - b.margin_right).abs() < f32::EPSILON
        && (a.margin_bottom - b.margin_bottom).abs() < f32::EPSILON
        && (a.margin_left - b.margin_left).abs() < f32::EPSILON
        && (a.padding_top - b.padding_top).abs() < f32::EPSILON
        && (a.padding_right - b.padding_right).abs() < f32::EPSILON
        && (a.padding_bottom - b.padding_bottom).abs() < f32::EPSILON
        && (a.padding_left - b.padding_left).abs() < f32::EPSILON
        && (a.border_top_width - b.border_top_width).abs() < f32::EPSILON
        && (a.border_right_width - b.border_right_width).abs() < f32::EPSILON
        && (a.border_bottom_width - b.border_bottom_width).abs() < f32::EPSILON
        && (a.border_left_width - b.border_left_width).abs() < f32::EPSILON
        // Dimensions
        && a.width == b.width
        && a.height == b.height
        && a.max_width == b.max_width
        && a.min_width == b.min_width
        && a.max_height == b.max_height
        && a.min_height == b.min_height
        // Font (affects text measurement, thus geometry)
        && (a.font_size - b.font_size).abs() < f32::EPSILON
        && a.font_weight == b.font_weight
        && a.font_style == b.font_style
        && a.font_family == b.font_family
        && (a.line_height - b.line_height).abs() < f32::EPSILON
        && (a.letter_spacing - b.letter_spacing).abs() < f32::EPSILON
        && (a.word_spacing - b.word_spacing).abs() < f32::EPSILON
        && a.white_space == b.white_space
        && a.word_break == b.word_break
        && a.overflow_wrap == b.overflow_wrap
        // Flex
        && a.flex_direction == b.flex_direction
        && a.flex_wrap == b.flex_wrap
        && a.justify_content == b.justify_content
        && a.align_items == b.align_items
        && a.align_content == b.align_content
        && a.align_self == b.align_self
        && a.justify_items == b.justify_items
        && a.justify_self == b.justify_self
        && a.order == b.order
        && (a.flex_grow - b.flex_grow).abs() < f32::EPSILON
        && (a.flex_shrink - b.flex_shrink).abs() < f32::EPSILON
        && a.flex_basis == b.flex_basis
        && (a.gap - b.gap).abs() < f32::EPSILON
        // Grid
        && a.grid_template_columns == b.grid_template_columns
        && a.grid_template_rows == b.grid_template_rows
        && a.grid_column_start == b.grid_column_start
        && a.grid_column_end == b.grid_column_end
        && a.grid_row_start == b.grid_row_start
        && a.grid_row_end == b.grid_row_end
        && (a.column_gap - b.column_gap).abs() < f32::EPSILON
        && (a.row_gap - b.row_gap).abs() < f32::EPSILON
        // Margin auto flags
        && a.margin_left_auto == b.margin_left_auto
        && a.margin_right_auto == b.margin_right_auto
        && a.margin_top_auto == b.margin_top_auto
        && a.margin_bottom_auto == b.margin_bottom_auto
        // Box sizing
        && a.box_sizing == b.box_sizing
        // Visibility (can affect layout in some cases)
        && a.visibility == b.visibility
        // Text indent, text-align, overflow
        && (a.text_indent - b.text_indent).abs() < f32::EPSILON
        && a.text_align == b.text_align
        && a.overflow == b.overflow
        // Clear
        && a.clear == b.clear
        // Percentage padding/margin
        && a.padding_top_pct == b.padding_top_pct
        && a.padding_right_pct == b.padding_right_pct
        && a.padding_bottom_pct == b.padding_bottom_pct
        && a.padding_left_pct == b.padding_left_pct
        && a.margin_top_pct == b.margin_top_pct
        && a.margin_right_pct == b.margin_right_pct
        && a.margin_bottom_pct == b.margin_bottom_pct
        && a.margin_left_pct == b.margin_left_pct
        // Positioning offsets
        && a.top == b.top
        && a.right == b.right
        && a.bottom == b.bottom
        && a.left == b.left
        // Vertical alignment (affects inline/table-cell layout)
        && a.vertical_align == b.vertical_align
        // Table layout
        && a.border_collapse == b.border_collapse
        && (a.border_spacing - b.border_spacing).abs() < f32::EPSILON
        && a.table_layout_fixed == b.table_layout_fixed
        // List markers (affect layout)
        && a.list_style_type == b.list_style_type
        && a.list_style_position == b.list_style_position
        // Text transform (can change measured text width)
        && a.text_transform == b.text_transform
        // Generated content (affects layout when present)
        && a.content == b.content
        && a.before_content == b.before_content
        && a.after_content == b.after_content
        // Multi-column
        && a.column_count == b.column_count
        && (a.column_width - b.column_width).abs() < f32::EPSILON
        // Tab size (affects preformatted text width)
        && a.tab_size == b.tab_size
        // Replaced element sizing
        && a.object_fit == b.object_fit
        // Grid extensions
        && a.grid_auto_flow_column == b.grid_auto_flow_column
        && a.grid_auto_flow_dense == b.grid_auto_flow_dense
        && a.grid_template_areas == b.grid_template_areas
        && a.grid_auto_rows == b.grid_auto_rows
        && a.grid_auto_columns == b.grid_auto_columns
}

impl BrowserWidget {
    /// Whether keyboard typing currently goes into a text field (the URL
    /// bar, the find bar or a focused form control). Hosts use this to stop
    /// printable keys from also firing their gamepad-style shortcuts (Space
    /// -> reader mode, Q/E -> page scroll) while the user is typing.
    pub fn accepts_text(&self) -> bool {
        self.focus != Focus::Content || self.edit.is_some()
    }

    /// Handle a raw key (hosts deliver [`InputEvent::Key`] here before its
    /// gamepad-style twin). Returns `true` if the key has been handled; the
    /// host must then drop the twin.
    ///
    /// | Key | Action |
    /// |---|---|
    /// | F5, Ctrl+R | Reload |
    /// | Alt+Left / Alt+Right | Back / forward |
    /// | Ctrl+L, F6 | Focus the URL bar (whole URL selected) |
    /// | Ctrl+F, F3 / Shift+F3 | Find in the page, next / previous |
    /// | Ctrl+D | Add or remove a bookmark |
    /// | Ctrl+B, Ctrl+H | Show the bookmarks, the history |
    /// | Ctrl+Plus / Ctrl+Minus / Ctrl+0 | Zoom |
    /// | Page Up / Page Down, Home / End | Scroll |
    ///
    /// Text being edited takes the usual editing keys: arrows, Home and End
    /// (with Shift to select, with Ctrl by words), Delete, Ctrl+A. The host
    /// owns the clipboard: see [`Self::paste`] and [`Self::copy`].
    pub fn handle_key(&mut self, key: Key, mods: Modifiers, vfs: &dyn Vfs) -> bool {
        self.clear_notice();
        if self.shortcut(key, mods, vfs) {
            return true;
        }
        if self.focus != Focus::Content {
            return self.bar_key(key, mods);
        }
        // (Characters are told to the page when they are typed.)
        if !key.produces_text(mods) && self.fire_key(key, mods) {
            return true;
        }
        if self.control_key(key, mods, vfs) {
            return true;
        }
        if !mods.is_empty() || self.accepts_text() {
            return false;
        }
        match key {
            Key::PageUp => self.scroll.page_up(),
            Key::PageDown => self.scroll.page_down(),
            Key::Home => self.scroll.scroll_to_top(),
            Key::End => self.scroll.scroll_to_bottom(),
            _ => return false,
        }
        true
    }

    /// The browser's own shortcuts, which a page cannot take.
    fn shortcut(&mut self, key: Key, mods: Modifiers, vfs: &dyn Vfs) -> bool {
        let ctrl = mods.only(Modifiers::CTRL);
        match key {
            Key::F(5) if mods.is_empty() => self.reload(vfs),
            Key::Char('r') if ctrl => self.reload(vfs),
            Key::Left if mods.only(Modifiers::ALT) => {
                self.leave_url_bar();
                self.go_back(vfs);
            },
            Key::Right if mods.only(Modifiers::ALT) => {
                self.leave_url_bar();
                self.go_forward(vfs);
            },
            Key::F(6) if mods.is_empty() => self.focus_url_bar(),
            Key::Char('l') if ctrl => self.focus_url_bar(),
            Key::Char('f') if ctrl => self.open_find(),
            Key::F(3) if mods.is_empty() => self.find_next(true),
            Key::F(3) if mods.only(Modifiers::SHIFT) => self.find_next(false),
            Key::Char('d') if ctrl => self.toggle_bookmark(),
            Key::Char('b') if ctrl => self.navigate_to("vfs://bookmarks", vfs),
            Key::Char('h') if ctrl => self.navigate_to("vfs://history", vfs),
            // (The key of "+" is "=" where it needs Shift.)
            Key::Char('+' | '=') if mods.contains(Modifiers::CTRL) => self.zoom_in(),
            Key::Char('-') if ctrl => self.zoom_out(),
            Key::Char('0') if ctrl => self.reset_zoom(),
            _ => return false,
        }
        true
    }

    fn clear_notice(&mut self) {
        if self.notice.take().is_some() {
            self.full_repaint_needed = true;
        }
    }

    /// Handle an input event. Returns `true` if the event was
    /// consumed.
    pub fn handle_input(&mut self, event: &InputEvent, vfs: &dyn Vfs) -> bool {
        match event {
            InputEvent::CursorMove { x, y } => {
                self.last_cursor = Some((*x, *y));
                self.handle_cursor_move(*x, *y);
                return true;
            },
            InputEvent::PointerClick { x, y } => {
                self.clear_notice();
                self.handle_click(*x, *y, vfs);
                return true;
            },
            InputEvent::ButtonPress(_)
            | InputEvent::TextInput(_)
            | InputEvent::Backspace
            | InputEvent::MouseWheel { .. } => self.clear_notice(),
            _ => {},
        }
        // The URL bar and the find bar take most keys.
        if self.focus != Focus::Content
            && let Some(handled) = self.bar_input(event, vfs)
        {
            return handled;
        }

        const NONE: Modifiers = Modifiers::NONE;
        match event {
            InputEvent::ButtonPress(Button::Up) => {
                if !self.control_key(Key::Up, NONE, vfs) {
                    self.scroll.scroll_up();
                }
            },
            InputEvent::ButtonPress(Button::Down) => {
                if !self.control_key(Key::Down, NONE, vfs) {
                    self.scroll.scroll_down();
                }
            },
            InputEvent::ButtonPress(Button::Left) => {
                if !self.control_key(Key::Left, NONE, vfs) {
                    self.select_prev_link();
                }
            },
            InputEvent::ButtonPress(Button::Right) => {
                if !self.control_key(Key::Right, NONE, vfs) {
                    self.select_next_link();
                }
            },
            InputEvent::ButtonPress(Button::Confirm) => self.confirm(vfs),
            InputEvent::ButtonPress(Button::Cancel) => {
                // Out of a list or text field; stop loading; else back.
                if self.popup.is_some() {
                    self.close_popup();
                } else if self.stop_loading() {
                } else if self.edit.is_some() {
                    self.set_focus(None);
                } else {
                    self.go_back(vfs);
                }
            },
            InputEvent::ButtonPress(Button::Triangle) => self.toggle_reader_mode(),
            InputEvent::ButtonPress(Button::Square) => self.go_home(vfs),
            InputEvent::TriggerPress(Trigger::Left) => self.scroll.page_up(),
            InputEvent::TriggerPress(Trigger::Right) => self.scroll.page_down(),
            InputEvent::MouseWheel { delta } => self.wheel(*delta),
            InputEvent::Tab => {
                self.close_popup();
                self.step_focus(true, false);
            },
            InputEvent::ShiftTab => {
                self.close_popup();
                self.step_focus(false, false);
            },
            InputEvent::Backspace => {
                if self.edit.is_none() {
                    return false;
                }
                self.control_key(Key::Backspace, NONE, vfs);
            },
            InputEvent::TextInput(ch) => {
                let ch = *ch;
                self.fire_char(ch, |browser| browser.char_typed(ch));
            },
            _ => return false,
        }
        true
    }

    /// A character that the page left to the browser.
    fn char_typed(&mut self, ch: char) {
        let mut utf8 = [0; 4];
        if self.type_text(ch.encode_utf8(&mut utf8), "insertText") || self.popup_char(ch) {
            return;
        }
        match ch {
            '+' | '=' => self.zoom_in(),
            '-' => self.zoom_out(),
            '0' => self.reset_zoom(),
            _ => {},
        }
    }

    /// Enter or the confirm button: use what has the focus.
    fn confirm(&mut self, vfs: &dyn Vfs) {
        use crate::forms::Kind;
        if self.popup.is_some() {
            self.control_key(Key::Enter, Modifiers::NONE, vfs);
            return;
        }
        match self.focused_control() {
            Some((_, Kind::TextArea)) => {
                self.type_text("\n", "insertLineBreak");
            },
            Some((node, Kind::Text | Kind::Range)) => self.submit_from_field(node, vfs),
            Some((node, _)) => self.click_node(node, None, vfs),
            None => self.activate_selected_link(vfs),
        }
    }

    /// Scroll the container under the cursor, or else the page.
    fn wheel(&mut self, delta: i32) {
        if self.scroll_popup(delta) {
            return;
        }
        if let Some(nid) = self.find_scroll_container_at_cursor() {
            let amount = delta as f32 * crate::scroll::SCROLL_WHEEL as f32;
            let entry = self.nested_scroll_offsets.entry(nid).or_insert((0.0, 0.0));
            let prev = entry.1;
            entry.1 += amount;
            // Clamp to content bounds (computed during layout).
            if let Some(layout) = &self.layout_root
                && let Some(bounds) = Self::find_scroll_bounds(layout, nid)
            {
                entry.1 = entry.1.clamp(0.0, bounds);
            }
            if (entry.1 - prev).abs() > f32::EPSILON {
                self.layout_dirty = true;
                return;
            }
            // At scroll limit — bubble to main page scroll.
        }
        self.scroll.wheel_scroll(delta);
    }
}

pub(crate) mod chrome;
mod click;
mod clipboard;
pub(crate) mod control;
mod focus;
mod forms;
mod history;
mod hover;
mod js_events;
mod scroll;

// Siblings reach each other's free helpers through this.
#[allow(unused_imports)]
use hover::*;
