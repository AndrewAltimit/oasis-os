//! Using form controls: typing, the clipboard, keys, sliders and the
//! lists of `<select>`s.

use super::*;
use crate::forms::TextEdit;
use crate::forms::controls::{self, Kind};
use crate::forms::edit::{self, Edited, TextShape};
use crate::html::dom::Document;
use crate::layout::box_model::Rect;

/// The text control with the focus.
#[derive(Debug, Clone)]
pub(crate) struct ControlEdit {
    pub node: NodeId,
    pub edit: TextEdit,
    /// How far the text is scrolled: to the left in one line, up in many.
    pub scroll: i32,
    /// The value when it got the focus or last reported a `change`.
    committed: String,
}

impl ControlEdit {
    pub fn new(doc: &Document, node: NodeId) -> Self {
        let value = controls::value(doc, node);
        Self {
            node,
            edit: TextEdit::new(&value),
            scroll: 0,
            committed: value,
        }
    }
}

/// The open list of the `<select>` with the focus.
#[derive(Debug, Clone)]
pub(crate) struct Popup {
    pub select: NodeId,
    pub options: Vec<NodeId>,
    /// The option Enter chooses.
    pub current: usize,
    /// The first one shown.
    pub first: usize,
}

/// Height of the font and of a row in the list of a `<select>`.
pub(crate) const POPUP_FONT: u16 = 12;
pub(crate) const POPUP_ROW: i32 = 18;

/// A message about the page: below a control, or in the status bar.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Notice {
    pub node: Option<NodeId>,
    pub text: String,
}

/// Size of a text control, how its text is laid out, and where in it.
pub(super) type PlacedText = ((i32, i32), TextShape, (i32, i32, i32, i32));

impl BrowserWidget {
    // ---------------------------------------------------------------
    // The document
    // ---------------------------------------------------------------

    /// Change the document, also the scripts' copy of it.
    pub(crate) fn edit_document(&mut self, change: impl Fn(&mut Document)) {
        if let Some(doc) = self.document.as_mut() {
            change(doc);
        }
        #[cfg(feature = "javascript")]
        if let Some(js_doc) = &self.js_doc
            && let Ok(mut doc) = js_doc.try_borrow_mut()
        {
            change(&mut doc);
        }
        self.layout_dirty = true;
    }

    /// What control `node` is, if one the user can use now.
    pub(super) fn usable(&self, node: NodeId) -> Option<Kind> {
        let doc = self.document.as_ref()?;
        controls::kind(doc, node).filter(|_| !controls::is_disabled(doc, node))
    }

    /// The control with the focus.
    pub(super) fn focused_control(&self) -> Option<(NodeId, Kind)> {
        let node = self.focused_node?;
        Some((node, self.usable(node)?))
    }

    // ---------------------------------------------------------------
    // Text
    // ---------------------------------------------------------------

    /// The size of a control's border box and how its text is shown.
    pub(super) fn text_shape(&self, node: NodeId) -> Option<PlacedText> {
        use crate::layout::box_model::{BoxType, ReplacedContent};
        fn find(b: &LayoutBox, node: NodeId) -> Option<&LayoutBox> {
            if b.node == Some(node) {
                return Some(b);
            }
            b.children.iter().find_map(|c| find(c, node))
        }
        let b = find(self.layout_root.as_ref()?, node)?;
        let masked = matches!(
            &b.box_type,
            BoxType::Replaced(ReplacedContent::TextInput {
                is_password: true,
                ..
            })
        );
        let shape = TextShape {
            font_size: b.style.font_size as u16,
            masked,
        };
        let content = &b.dimensions.content;
        let size = (content.width as i32, content.height as i32);
        Some((size, shape, edit::text_area(&b.style, size.0, size.1)))
    }

    /// Scroll the text of the edited control so that the caret shows. Call
    /// when it was laid out.
    pub(crate) fn follow_caret(&mut self) {
        let Some(node) = self.edit.as_ref().map(|e| e.node) else {
            return;
        };
        let Some((_, shape, (_, _, w, h))) = self.text_shape(node) else {
            return;
        };
        let multiline = self.usable(node) == Some(Kind::TextArea);
        let Some(e) = &mut self.edit else { return };
        let (text, caret) = (e.edit.text(), e.edit.caret());
        e.scroll = if multiline {
            let pitch = edit::line_height(shape.font_size);
            let lines = shape.wrap(text, w);
            let line = edit::line_of(&lines, caret) as i32;
            let last = (lines.len() as i32 * pitch - h).max(0);
            edit::scroll_to_show(e.scroll, line * pitch, pitch, h).min(last.max(line * pitch))
        } else {
            let most = (shape.width(text) + 1 - w).max(0);
            edit::scroll_to_show(e.scroll.min(most), shape.width(&text[..caret]), 1, w)
        };
    }

    /// The caret and selection for painting.
    pub(crate) fn editing(&self) -> Option<crate::paint::Editing> {
        self.edit.as_ref().map(|e| crate::paint::Editing {
            node: e.node,
            caret: e.edit.caret(),
            anchor: e.edit.anchor(),
            scroll: e.scroll,
        })
    }

    /// Follow what a script did to the edited control.
    pub(super) fn sync_edit(&mut self) {
        let (Some(e), Some(doc)) = (&mut self.edit, &self.document) else {
            return;
        };
        let value = controls::value(doc, e.node);
        if value != e.edit.text() {
            e.edit = TextEdit::new(&value);
            e.committed = value;
        }
    }

    /// Change the text of the edited control with `change`, and tell the
    /// page. Returns whether there is such a control.
    fn type_with(&mut self, kind: &str, change: impl FnOnce(&mut TextEdit) -> bool) -> bool {
        let Some(node) = self.edit.as_ref().map(|e| e.node) else {
            return false;
        };
        let doc = self.document.as_ref();
        if !doc.is_some_and(|doc| controls::is_editable(doc, node)) {
            return true;
        }
        let Some(e) = &mut self.edit else { return true };
        if !change(&mut e.edit) {
            return true;
        }
        let value = e.edit.text().to_string();
        self.edit_document(|doc| controls::set_value(doc, node, &value));
        self.fire_input(node, kind);
        true
    }

    /// Put `text` at the caret, as far as the control takes it.
    pub(super) fn type_text(&mut self, text: &str, kind: &str) -> bool {
        let Some((node, control)) = self.focused_control() else {
            return false;
        };
        let attr = |name: &str| {
            let e = self.document.as_ref()?.element(node)?;
            Some(e.get_attribute(name)?.trim().to_ascii_lowercase())
        };
        let limit = attr("maxlength").and_then(|v| v.parse::<usize>().ok());
        let number = control == Kind::Text && attr("type").as_deref() == Some("number");
        let mut text: String = text
            .chars()
            .filter(|&c| match c {
                '\n' => control == Kind::TextArea,
                _ if number => c.is_ascii_digit() || "+-.eE".contains(c),
                _ => !c.is_control() || c == '\t',
            })
            .collect();
        self.type_with(kind, |edit| {
            if let Some(limit) = limit {
                let length = |s: &str| s.encode_utf16().count();
                let mut used = length(edit.text()) - length(edit.selected());
                let over = text.char_indices().find(|(_, c)| {
                    used += c.len_utf16();
                    used > limit
                });
                if let Some((end, _)) = over {
                    text.truncate(end);
                }
            }
            if text.is_empty() {
                return false;
            }
            edit.insert(&text);
            true
        })
    }

    /// Report a `change` of the edited control, if it changed.
    pub(super) fn commit_edit(&mut self) {
        if let Some(e) = &mut self.edit
            && e.edit.text() != e.committed
        {
            e.committed = e.edit.text().to_string();
            let node = e.node;
            self.fire(node, "change");
        }
    }

    /// Handle an editing key in the edited control.
    fn edit_key(&mut self, kind: Kind, key: Key, mods: Modifiers) -> bool {
        let Some(e) = &self.edit else { return false };
        let (node, text, caret) = (e.node, e.edit.text().to_string(), e.edit.caret());
        let mut line = (0, text.len());
        if kind == Kind::TextArea
            && let Some((_, shape, (_, _, w, h))) = self.text_shape(node)
        {
            let lines = shape.wrap(&text, w);
            let at = edit::line_of(&lines, caret);
            line = lines[at];
            let page = (h / edit::line_height(shape.font_size)).max(1) as usize;
            let to = match key {
                Key::Up => at.checked_sub(1),
                Key::Down => Some(at + 1),
                Key::PageUp => Some(at.saturating_sub(page)),
                Key::PageDown => Some((at + page).min(lines.len() - 1)),
                _ => Some(at),
            };
            if matches!(key, Key::Up | Key::Down | Key::PageUp | Key::PageDown) {
                let x = shape.width(&text[line.0..caret]);
                let to = match to.map(|to| lines.get(to)) {
                    Some(Some(&(start, end))) => start + shape.at(&text[start..end], x),
                    Some(None) => text.len(),
                    None => 0,
                };
                return self.move_caret(to, mods.shift());
            }
        } else if matches!(key, Key::Up | Key::Down) {
            if self.step_number(node, key == Key::Up) {
                return true;
            }
            let to = if key == Key::Up { 0 } else { text.len() };
            return self.move_caret(to, mods.shift());
        }
        let mut done = Edited::No;
        let kind = if key == Key::Delete {
            "deleteContentForward"
        } else {
            "deleteContentBackward"
        };
        if matches!(key, Key::Backspace | Key::Delete) {
            self.type_with(kind, |edit| {
                done = edit.key(key, mods, line);
                done == Edited::Changed
            });
            self.full_repaint_needed = true;
            return true;
        }
        if let Some(e) = &mut self.edit {
            done = e.edit.key(key, mods, line);
        }
        self.full_repaint_needed |= done != Edited::No;
        done != Edited::No
    }

    fn move_caret(&mut self, to: usize, extend: bool) -> bool {
        if let Some(e) = &mut self.edit {
            e.edit.move_to(to, extend);
        }
        self.full_repaint_needed = true;
        true
    }

    /// Up and Down in a `type="number"`.
    fn step_number(&mut self, node: NodeId, up: bool) -> bool {
        let Some(e) = self.document.as_ref().and_then(|d| d.element(node)) else {
            return false;
        };
        let is_number = e
            .get_attribute("type")
            .is_some_and(|t| t.eq_ignore_ascii_case("number"));
        if !is_number {
            return false;
        }
        let attr = |name: &str| e.get_attribute(name)?.trim().parse::<f64>().ok();
        let step = attr("step").filter(|s| *s > 0.0).unwrap_or(1.0);
        let (min, max) = (attr("min"), attr("max"));
        self.type_with("insertReplacementText", |edit| {
            let now = edit.text().trim().parse::<f64>().unwrap_or(0.0);
            let mut to = if up { now + step } else { now - step };
            to = max.map_or(to, |m| to.min(m));
            to = min.map_or(to, |m| to.max(m));
            if !to.is_finite() {
                return false;
            }
            *edit = TextEdit::new(&controls::format_number(to));
            true
        })
    }

    /// Put the caret where a text control was clicked, or select the word
    /// there.
    pub(super) fn place_caret(&mut self, x: i32, y: i32, word: bool) {
        let Some(node) = self.edit.as_ref().map(|e| e.node) else {
            return;
        };
        let (Some((_, shape, (left, top, w, _))), Some(rect)) =
            (self.text_shape(node), self.shown_box(node))
        else {
            return;
        };
        let (x, y) = (x - rect.x as i32 - left, y - rect.y as i32 - top);
        let multiline = self.usable(node) == Some(Kind::TextArea);
        let Some(e) = &mut self.edit else { return };
        let text = e.edit.text();
        let at = if multiline {
            let lines = shape.wrap(text, w);
            let line = (y + e.scroll).max(0) / edit::line_height(shape.font_size);
            let (start, end) = lines[(line as usize).min(lines.len() - 1)];
            start + shape.at(&text[start..end], x)
        } else {
            shape.at(text, x + e.scroll)
        };
        if word {
            e.edit.select_word(at);
        } else {
            e.edit.move_to(at, false);
        }
        self.full_repaint_needed = true;
    }

    // ---------------------------------------------------------------
    // Clipboard
    // ---------------------------------------------------------------

    /// The text being edited: that of a control, the URL bar or the find
    /// bar.
    pub(super) fn text_with_focus(&mut self) -> Option<&mut TextEdit> {
        match self.focus {
            Focus::UrlBar => Some(&mut self.url_edit),
            Focus::Find => self.find.as_mut().map(|f| &mut f.edit),
            Focus::Content => self.edit.as_mut().map(|e| &mut e.edit),
        }
    }

    pub(super) fn replace_selection(&mut self, text: &str, kind: &str) {
        match self.focus {
            Focus::Content if text.is_empty() => {
                self.type_with(kind, |e| {
                    let any = e.selection().is_some();
                    e.insert("");
                    any
                });
            },
            Focus::Content => {
                self.type_text(text, kind);
            },
            _ => {
                let line: String = text.chars().filter(|c| !c.is_control()).collect();
                if let Some(e) = self.text_with_focus() {
                    e.insert(line.trim());
                }
                self.bar_changed();
            },
        }
    }

    // ---------------------------------------------------------------
    // Keys
    // ---------------------------------------------------------------

    /// Handle a key for the focused control, before it scrolls the page or
    /// goes to another link.
    pub(super) fn control_key(&mut self, key: Key, mods: Modifiers, vfs: &dyn Vfs) -> bool {
        if self.popup.is_some() {
            return self.popup_key(key);
        }
        let Some((node, kind)) = self.focused_control() else {
            return false;
        };
        let step = match key {
            Key::Up | Key::Left => -1,
            Key::Down | Key::Right => 1,
            Key::Home => -9999,
            Key::End => 9999,
            _ => 0,
        };
        let plain = mods.is_empty();
        match kind {
            Kind::Text | Kind::TextArea => self.edit_key(kind, key, mods),
            Kind::Select if matches!(key, Key::Space) || mods.only(Modifiers::ALT) && step == 1 => {
                self.open_popup(node);
                true
            },
            Kind::Select if plain && step != 0 && !matches!(key, Key::Left | Key::Right) => {
                self.step_select(node, step);
                true
            },
            Kind::Range if plain && step != 0 => {
                // (Up is more.)
                let up = matches!(key, Key::Up | Key::Down);
                self.step_range(node, if up { -step } else { step });
                true
            },
            Kind::Radio if plain && step.abs() == 1 => {
                self.step_radio(node, step, vfs);
                true
            },
            Kind::Checkbox | Kind::Radio | Kind::Submit | Kind::Reset | Kind::Button
                if plain && key == Key::Space =>
            {
                self.click_node(node, None, vfs);
                true
            },
            _ => false,
        }
    }

    fn step_select(&mut self, select: NodeId, step: i32) {
        let Some(doc) = &self.document else { return };
        let options = controls::options(doc, select);
        let now = controls::selected(doc, select, &options).first().copied();
        let now = now.map_or(-1, |i| i as i32);
        let usable = |i: &i32| !controls::is_option_disabled(doc, options[*i as usize]);
        let last = options.len() as i32 - 1;
        let to = match step {
            1 => (now + 1..=last).find(usable),
            -1 => (0..now.max(0)).rev().find(usable),
            s if s < 0 => (0..=last).find(usable),
            _ => (0..=last).rev().find(usable),
        };
        if let Some(to) = to.filter(|to| *to != now) {
            self.choose(select, to as usize);
        }
    }

    /// Select an option on the user's behalf.
    fn choose(&mut self, select: NodeId, index: usize) {
        let Some(doc) = &self.document else { return };
        if controls::is_multiple(doc, select) {
            let Some(&option) = controls::options(doc, select).get(index) else {
                return;
            };
            let on = !controls::is_checked(doc, option);
            self.edit_document(|doc| controls::set_checked(doc, option, on));
        } else {
            self.edit_document(|doc| controls::select_option(doc, select, Some(index)));
        }
        self.restyle_all();
        self.fire_input(select, "");
        self.fire(select, "change");
    }

    fn step_radio(&mut self, node: NodeId, step: i32, vfs: &dyn Vfs) {
        let Some(doc) = &self.document else { return };
        let mut group = controls::radio_group(doc, node);
        group.retain(|&n| !controls::is_disabled(doc, n));
        let Some(at) = group.iter().position(|&n| n == node) else {
            return;
        };
        let to = group[(at as i32 + step).rem_euclid(group.len() as i32) as usize];
        if to != node {
            self.set_focus(Some(to));
            self.click_node(to, None, vfs);
        }
    }

    fn step_range(&mut self, node: NodeId, steps: i32) {
        let Some(doc) = &self.document else { return };
        let Some(e) = doc.element(node) else { return };
        let range = controls::range(e);
        let now: f64 = controls::value(doc, node).parse().unwrap_or(range.min);
        self.set_range(node, range.nearest(now + range.step * f64::from(steps)));
    }

    fn set_range(&mut self, node: NodeId, to: f64) {
        let Some(doc) = &self.document else { return };
        let to = controls::format_number(to);
        if controls::value(doc, node) == to {
            return;
        }
        self.edit_document(|doc| controls::set_value(doc, node, &to));
        self.fire_input(node, "");
        self.fire(node, "change");
    }

    /// Move the thumb of a slider to where it was clicked.
    pub(super) fn click_range(&mut self, node: NodeId, x: i32) {
        let (Some(rect), Some(doc)) = (self.shown_box(node), &self.document) else {
            return;
        };
        let Some(e) = doc.element(node) else { return };
        let range = controls::range(e);
        let (track, thumb) =
            crate::paint::record::range_geometry(rect.width as i32, rect.height as i32);
        let at = f64::from(x - rect.x as i32 - thumb / 2) / f64::from(track.max(1));
        let to = range.min + (range.max - range.min) * at.clamp(0.0, 1.0);
        self.set_range(node, range.nearest(to));
    }

    // ---------------------------------------------------------------
    // The list of a <select>
    // ---------------------------------------------------------------

    pub(super) fn open_popup(&mut self, select: NodeId) {
        let Some(doc) = &self.document else { return };
        let options = controls::options(doc, select);
        if options.is_empty() {
            return;
        }
        let current = controls::selected(doc, select, &options).first().copied();
        self.popup = Some(Popup {
            select,
            options,
            current: current.unwrap_or(0),
            first: 0,
        });
        self.show_current_option();
        self.full_repaint_needed = true;
    }

    /// Where the open list is on the screen.
    pub(crate) fn popup_rect(&self) -> Option<(i32, i32, i32, i32)> {
        let popup = self.popup.as_ref()?;
        let control = self.shown_box(popup.select)?;
        let top = self.window_y + self.config.url_bar_height as i32;
        let bottom = top + self.config.content_height(self.window_h) as i32;
        let (above, below) = (control.y as i32, (control.y + control.height) as i32);
        let doc = self.document.as_ref()?;
        let widest = popup.options.iter().map(|&o| {
            let label = controls::option_label(doc, o);
            oasis_types::backend::bitmap_measure_text(&label, POPUP_FONT) as i32
        });
        let w = (widest.max().unwrap_or(0) + 14).max(control.width as i32);
        let w = w.min(self.window_w as i32);
        let all = popup.options.len() as i32 * POPUP_ROW + 2;
        let fits = |room: i32| (all.min(room) - 2) / POPUP_ROW * POPUP_ROW + 2;
        let (y, h) = if bottom - below >= all || bottom - below >= above - top {
            (below, fits(bottom - below))
        } else {
            let h = fits(above - top);
            (above - h, h)
        };
        let right = self.window_x + self.window_w as i32;
        let x = (control.x as i32).min(right - w).max(self.window_x);
        (h >= POPUP_ROW).then_some((x, y, w, h))
    }

    fn show_current_option(&mut self) {
        let rows = self.popup_rect().map_or(1, |r| (r.3 / POPUP_ROW).max(1)) as usize;
        if let Some(p) = &mut self.popup {
            p.first = p
                .first
                .min(p.current)
                .max((p.current + 1).saturating_sub(rows));
        }
    }

    pub(super) fn close_popup(&mut self) {
        if self.popup.take().is_some() {
            self.full_repaint_needed = true;
        }
    }

    /// The pointer goes over the open list.
    pub(super) fn hover_popup(&mut self, x: i32, y: i32) {
        let (Some((px, py, w, h)), Some(popup)) = (self.popup_rect(), &mut self.popup) else {
            return;
        };
        let row = popup.first + ((y - py - 1).max(0) / POPUP_ROW) as usize;
        let inside = x >= px && x < px + w && y > py && y < py + h - 1;
        if inside && row < popup.options.len() && row != popup.current {
            popup.current = row;
            self.full_repaint_needed = true;
        }
    }

    /// The wheel over the open list scrolls it.
    pub(super) fn scroll_popup(&mut self, rows: i32) -> bool {
        let shown = self.popup_rect().map_or(1, |r| (r.3 / POPUP_ROW).max(1)) as usize;
        let Some(p) = &mut self.popup else {
            return false;
        };
        let last = p.options.len().saturating_sub(shown);
        p.first = p.first.saturating_add_signed(rows as isize).min(last);
        self.full_repaint_needed = true;
        true
    }

    /// Whether a click at a point was for the open list.
    pub(super) fn click_popup(&mut self, x: i32, y: i32) -> bool {
        let Some((px, py, w, h)) = self.popup_rect() else {
            return false;
        };
        let Some(popup) = &self.popup else {
            return false;
        };
        if x < px || x >= px + w || y < py || y >= py + h {
            // (A click on the control closes its list.)
            let on_select = self
                .shown_box(popup.select)
                .is_some_and(|r| contains(&r, x, y));
            self.close_popup();
            return on_select;
        }
        let row = popup.first + ((y - py - 1).max(0) / POPUP_ROW) as usize;
        self.choose_row(row.min(popup.options.len() - 1));
        true
    }

    fn choose_row(&mut self, row: usize) {
        let (Some(popup), Some(doc)) = (&mut self.popup, &self.document) else {
            return;
        };
        let select = popup.select;
        let Some(&option) = popup.options.get(row) else {
            return;
        };
        if controls::kind(doc, select) != Some(Kind::Select) || !doc.is_live(option) {
            return self.close_popup();
        }
        if controls::is_option_disabled(doc, option) {
            return;
        }
        popup.current = row;
        let multiple = controls::is_multiple(doc, select);
        let options = controls::options(doc, select);
        let Some(index) = options.iter().position(|&o| o == option) else {
            return self.close_popup();
        };
        let selected = controls::selected(doc, select, &options).contains(&index);
        if !multiple {
            self.close_popup();
        }
        if multiple || !selected {
            self.choose(select, index);
        }
        self.full_repaint_needed = true;
    }

    fn popup_key(&mut self, key: Key) -> bool {
        let Some(popup) = &mut self.popup else {
            return false;
        };
        let last = popup.options.len().saturating_sub(1);
        let now = popup.current;
        let usable = |i: &usize| {
            let disabled = |d| controls::is_option_disabled(d, popup.options[*i]);
            !self.document.as_ref().is_some_and(disabled)
        };
        popup.current = match key {
            Key::Up => (0..now).rev().find(usable).unwrap_or(now),
            Key::Down => (now + 1..=last).find(usable).unwrap_or(now),
            Key::PageUp => popup.current.saturating_sub(8),
            Key::PageDown => (popup.current + 8).min(last),
            Key::Home => 0,
            Key::End => last,
            Key::Enter | Key::Space => {
                let row = popup.current;
                self.choose_row(row);
                return true;
            },
            Key::Escape => {
                self.close_popup();
                return true;
            },
            Key::Tab => {
                self.close_popup();
                return false;
            },
            _ => return true,
        };
        self.show_current_option();
        self.full_repaint_needed = true;
        true
    }

    /// Go to the next option starting with a typed character.
    pub(super) fn popup_char(&mut self, c: char) -> bool {
        let Some((select, _)) = self.focused_control().filter(|c| c.1 == Kind::Select) else {
            return false;
        };
        if c == ' ' {
            // (The key did what it does.)
            return true;
        }
        let Some(doc) = &self.document else {
            return false;
        };
        let options = controls::options(doc, select);
        let now = match &self.popup {
            Some(p) => p.current,
            None => controls::selected(doc, select, &options)
                .first()
                .copied()
                .unwrap_or(0),
        };
        let wanted = c.to_lowercase().next();
        let starts = |i: &usize| {
            let label = controls::option_label(doc, options[*i]);
            let first = label.chars().next();
            first.and_then(|f| f.to_lowercase().next()) == wanted
                && !controls::is_option_disabled(doc, options[*i])
        };
        let n = options.len();
        let Some(to) = (1..=n).map(|d| (now + d) % n).find(starts) else {
            return true;
        };
        match &mut self.popup {
            Some(p) => {
                p.current = to;
                self.show_current_option();
                self.full_repaint_needed = true;
            },
            None if to != now => self.choose(select, to),
            None => {},
        }
        true
    }

    // ---------------------------------------------------------------
    // Places
    // ---------------------------------------------------------------

    /// Where the border box of `node` is shown on the screen.
    pub(crate) fn shown_box(&self, node: NodeId) -> Option<Rect> {
        let view = self.scroll_view();
        let r = crate::layout::sticky::shown_rect(self.layout_root.as_ref()?, node, &view)?;
        let top = self.window_y + self.config.url_bar_height as i32;
        Some(Rect::new(
            r.x + (self.window_x - self.scroll.scroll_x) as f32,
            r.y + (top - self.scroll.scroll_y) as f32,
            r.width,
            r.height,
        ))
    }
}

pub(super) fn contains(r: &Rect, x: i32, y: i32) -> bool {
    let (x, y) = (x as f32, y as f32);
    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
}
