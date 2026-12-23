//! The bars around the page: editing the URL, finding text, bookmarks and
//! the buttons.

use super::*;
use crate::forms::TextEdit;
use crate::forms::edit::Edited;
use crate::layout::box_model::Rect;

/// The find bar.
#[derive(Debug, Clone, Default)]
pub(crate) struct FindBar {
    pub edit: TextEdit,
    /// Where the text is on the page: a rectangle for each line of it.
    pub matches: Vec<Vec<Rect>>,
    pub current: usize,
}

/// Most matches found.
const MAX_MATCHES: usize = 1000;

impl BrowserWidget {
    /// Put keyboard focus in the URL bar with the whole URL selected, as
    /// a click on it does.
    pub fn focus_url_bar(&mut self) {
        self.set_focus(None);
        self.close_popup();
        self.focus = Focus::UrlBar;
        self.url_edit = TextEdit::all_selected(self.nav.current_url().unwrap_or("about:blank"));
    }

    /// Whether the URL bar has keyboard focus.
    pub fn url_bar_focused(&self) -> bool {
        self.focus == Focus::UrlBar
    }

    /// Go back to the page from a bar.
    pub(super) fn leave_url_bar(&mut self) {
        self.focus = Focus::Content;
        self.url_edit = TextEdit::default();
    }

    /// A click in the row of buttons and the URL, `x` from its start.
    pub(super) fn click_chrome(&mut self, x: i32, double: bool, vfs: &dyn Vfs) {
        let button = self.config.button_width as i32;
        let right = self.window_w as i32;
        let in_url_bar = x >= 2 * button && x < right - 2 * button - crate::STAR_WIDTH;
        if in_url_bar {
            let at = self.url_index_at(x - 2 * button - 4);
            if self.focus != Focus::UrlBar {
                self.focus_url_bar();
            } else if double {
                self.url_edit.select_word(at);
            } else {
                self.url_edit.move_to(at, false);
            }
            return;
        }
        self.leave_url_bar();
        if x < button {
            self.go_back(vfs);
        } else if x < 2 * button {
            self.go_forward(vfs);
        } else if x >= right - button {
            self.go_home(vfs);
        } else if x >= right - 2 * button {
            self.navigate_to("vfs://bookmarks", vfs);
        } else {
            self.toggle_bookmark();
        }
    }

    /// Bookmark the page, or remove its bookmark.
    pub fn toggle_bookmark(&mut self) {
        let Some(url) = self.nav.current_url().map(str::to_string) else {
            return;
        };
        let added = !self.nav.is_bookmarked();
        if added {
            self.nav.add_bookmark();
        } else {
            self.nav.remove_bookmark(&url);
        }
        let done = if added {
            "Bookmark added"
        } else {
            "Bookmark removed"
        };
        self.show_notice(None, done.to_string());
    }

    /// Input for the bar with the focus; `None` if it is for the page.
    pub(super) fn bar_input(&mut self, event: &InputEvent, vfs: &dyn Vfs) -> Option<bool> {
        const NONE: Modifiers = Modifiers::NONE;
        let in_url = self.focus == Focus::UrlBar;
        match event {
            InputEvent::TextInput(ch) if !ch.is_control() => {
                let mut utf8 = [0; 4];
                self.bar_edit().insert(ch.encode_utf8(&mut utf8));
                self.bar_changed();
            },
            InputEvent::Backspace => return Some(self.bar_key(Key::Backspace, NONE)),
            InputEvent::ButtonPress(Button::Left) => return Some(self.bar_key(Key::Left, NONE)),
            InputEvent::ButtonPress(Button::Right) => return Some(self.bar_key(Key::Right, NONE)),
            InputEvent::ButtonPress(Button::Confirm) if in_url => {
                let typed = self.url_edit.text().to_string();
                self.leave_url_bar();
                self.go_to_typed(&typed, vfs);
            },
            InputEvent::ButtonPress(Button::Confirm | Button::Down) if !in_url => {
                self.find_next(true);
            },
            InputEvent::ButtonPress(Button::Up) if !in_url => self.find_next(false),
            InputEvent::ButtonPress(Button::Cancel) => {
                self.leave_url_bar();
                self.close_find();
            },
            InputEvent::Tab | InputEvent::ShiftTab => {
                self.leave_url_bar();
                self.close_find();
                self.step_focus(*event == InputEvent::Tab, false);
            },
            InputEvent::MouseWheel { .. } => return None,
            _ => return Some(false),
        }
        Some(true)
    }

    fn bar_edit(&mut self) -> &mut TextEdit {
        match (self.focus, &mut self.find) {
            (Focus::Find, Some(find)) => &mut find.edit,
            _ => &mut self.url_edit,
        }
    }

    /// An editing key for the bar with the focus.
    pub(super) fn bar_key(&mut self, key: Key, mods: Modifiers) -> bool {
        // (Shift+Enter finds the previous match.)
        if self.focus == Focus::Find && key == Key::Enter && mods.only(Modifiers::SHIFT) {
            self.find_next(false);
            return true;
        }
        let edit = self.bar_edit();
        let line = (0, edit.text().len());
        match edit.key(key, mods, line) {
            Edited::No => return false,
            Edited::Moved => {},
            Edited::Changed => self.bar_changed(),
        }
        true
    }

    /// The text in the bar with the focus was edited.
    pub(super) fn bar_changed(&mut self) {
        if self.focus == Focus::Find {
            self.search_page();
            let top = self.scroll.scroll_y as f32;
            if let Some(find) = &mut self.find {
                // From what is on the screen.
                let below = |m: &Vec<Rect>| m.first().is_some_and(|r| r.y >= top);
                find.current = find.matches.iter().position(below).unwrap_or(0);
            }
            self.show_match();
        }
    }

    /// Go to what was typed in the URL bar.
    fn go_to_typed(&mut self, typed: &str, vfs: &dyn Vfs) {
        let features = &self.config.features;
        let search = if features.sandbox_only {
            ""
        } else {
            features.search_url.as_str()
        };
        match crate::nav::typed_target(typed, search, self.tls.is_some()) {
            Some(url) => self.navigate_to(&url, vfs),
            None if typed.trim().is_empty() => {},
            None if crate::nav::is_foreign_path(typed) => {
                self.show_notice(None, "The browser has no access to this path".to_string());
            },
            // Relative to the page, like `#there` or `/other`.
            None => self.navigate_to(typed.trim(), vfs),
        }
    }

    // ---------------------------------------------------------------
    // Finding text
    // ---------------------------------------------------------------

    /// Show the find bar, with the last search selected.
    pub fn open_find(&mut self) {
        self.set_focus(None);
        self.close_popup();
        let mut find = self.find.take().unwrap_or_default();
        find.edit.select_all();
        self.find = Some(find);
        self.focus = Focus::Find;
        self.bar_changed();
        self.full_repaint_needed = true;
    }

    pub(super) fn close_find(&mut self) {
        if self.find.take().is_some() {
            self.full_repaint_needed = true;
        }
    }

    /// Go to the next or previous match.
    pub(super) fn find_next(&mut self, forward: bool) {
        let Some(find) = &mut self.find else {
            return self.open_find();
        };
        let n = find.matches.len();
        if n > 0 {
            find.current = (find.current + if forward { 1 } else { n - 1 }) % n;
        }
        self.show_match();
    }

    fn show_match(&mut self) {
        let rect = self
            .find
            .as_ref()
            .and_then(|f| f.matches.get(f.current)?.first().copied());
        if let Some(r) = rect {
            // (Not right at the edge.)
            self.scroll
                .scroll_to_visible(r.y as i32 - 20, r.height as i32 + 40);
        }
        self.full_repaint_needed = true;
    }

    /// Look for the text in the find bar on the page as it is laid out.
    pub(crate) fn search_page(&mut self) {
        let (Some(find), Some(root)) = (&mut self.find, &self.layout_root) else {
            return;
        };
        let wanted: Vec<char> = find
            .edit
            .text()
            .chars()
            .flat_map(char::to_lowercase)
            .collect();
        find.matches.clear();
        if !wanted.is_empty() {
            let mut page = PageText::default();
            page.collect(root);
            find.matches = page.find(&wanted);
        }
        find.current = find.current.min(find.matches.len().saturating_sub(1));
    }
}

/// The text of a page with where it is.
#[derive(Default)]
struct PageText<'a> {
    /// Each character in lower case, with its run and place in it.
    chars: Vec<(char, usize, usize)>,
    runs: Vec<(&'a str, Rect, u16)>,
    /// The line the last run is on.
    bottom: f32,
}

impl<'a> PageText<'a> {
    fn collect(&mut self, b: &'a LayoutBox) {
        use css::values::Visibility;
        if let Some(text) = b.text.as_deref()
            && b.style.visibility == Visibility::Visible
        {
            let run = self.runs.len();
            let r = b.dimensions.content;
            // (Between lines the space is not kept.)
            if r.y >= self.bottom {
                self.chars.push((' ', run, 0));
            }
            self.bottom = r.y + r.height.max(1.0);
            for (i, c) in text.char_indices() {
                let c = if c.is_whitespace() { ' ' } else { c };
                self.chars.extend(c.to_lowercase().map(|c| (c, run, i)));
            }
            self.runs.push((text, r, b.style.font_size as u16));
        }
        let starts_line =
            b.text.is_none() && !matches!(b.style.display, css::values::Display::Inline);
        if starts_line {
            self.chars.push(('\n', self.runs.len(), 0));
        }
        b.children.iter().for_each(|c| self.collect(c));
        if starts_line {
            self.chars.push(('\n', self.runs.len(), 0));
        }
    }

    fn find(&mut self, wanted: &[char]) -> Vec<Vec<Rect>> {
        // Several spaces are one.
        self.chars
            .dedup_by(|b, a| b.0 == ' ' && matches!(a.0, ' ' | '\n'));
        let mut out = Vec::new();
        let mut i = 0;
        while i + wanted.len() <= self.chars.len() && out.len() < MAX_MATCHES {
            let here = &self.chars[i..i + wanted.len()];
            if !here.iter().map(|c| c.0).eq(wanted.iter().copied()) {
                i += 1;
                continue;
            }
            i += wanted.len();
            let mut rects: Vec<Rect> = Vec::new();
            for part in here.chunk_by(|a, b| a.1 == b.1) {
                let Some(&(text, r, size)) = self.runs.get(part[0].1) else {
                    continue;
                };
                let last = part[part.len() - 1].2;
                let end = last + text[last..].chars().next().map_or(0, char::len_utf8);
                let width = |s: &str| oasis_types::backend::bitmap_measure_text(s, size) as f32;
                let from = r.x + width(&text[..part[0].2]);
                let to = r.x + width(&text[..end]);
                if to > from {
                    rects.push(Rect::new(from, r.y, to - from, r.height));
                }
            }
            if !rects.is_empty() {
                out.push(rects);
            }
        }
        out
    }
}
