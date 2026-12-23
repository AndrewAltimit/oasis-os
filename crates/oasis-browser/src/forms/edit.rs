//! Editing a piece of text: the model behind text controls, the URL bar
//! and the find bar, and where its characters are shown.

use oasis_types::backend::bitmap_measure_text;
use oasis_types::bitmap_font::glyph_advance_scaled;
use oasis_types::input::{Key, Modifiers};

use crate::css::values::ComputedStyle;

/// A text being edited, with its caret and selection (byte offsets, on
/// character boundaries).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TextEdit {
    text: String,
    caret: usize,
    /// The other end of the selection; at the caret without one.
    anchor: usize,
}

/// What a key did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Edited {
    /// The key is not for editing.
    No,
    Moved,
    Changed,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl TextEdit {
    /// `text` with the caret at its end.
    pub fn new(text: &str) -> Self {
        Self {
            text: text.to_string(),
            caret: text.len(),
            anchor: text.len(),
        }
    }

    /// `text`, all selected: typing replaces it.
    pub fn all_selected(text: &str) -> Self {
        Self {
            anchor: 0,
            ..Self::new(text)
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn caret(&self) -> usize {
        self.caret
    }

    pub fn anchor(&self) -> usize {
        self.anchor
    }

    /// The selected range, unless empty.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let (lo, hi) = (self.caret.min(self.anchor), self.caret.max(self.anchor));
        (lo < hi).then_some((lo, hi))
    }

    pub fn selected(&self) -> &str {
        self.selection().map_or("", |(lo, hi)| &self.text[lo..hi])
    }

    pub fn select_all(&mut self) {
        (self.anchor, self.caret) = (0, self.text.len());
    }

    /// Select from `anchor` to `caret`, as far as there is text.
    #[cfg(any(feature = "javascript", test))]
    pub fn select(&mut self, anchor: usize, caret: usize) {
        self.anchor = self.text.floor_char_boundary(anchor);
        self.caret = self.text.floor_char_boundary(caret);
    }

    /// Select the word (or the run of other characters) at `at`.
    pub fn select_word(&mut self, at: usize) {
        let at = self.text.floor_char_boundary(at);
        let Some(kind) = self.text[at..]
            .chars()
            .next()
            .or_else(|| self.text[..at].chars().next_back())
            .map(is_word)
        else {
            return;
        };
        let same = |c: &char| is_word(*c) == kind;
        let len = |c: char| c.len_utf8();
        let before: usize = self.text[..at]
            .chars()
            .rev()
            .take_while(same)
            .map(len)
            .sum();
        let after: usize = self.text[at..].chars().take_while(same).map(len).sum();
        (self.anchor, self.caret) = (at - before, at + after);
    }

    /// Move the caret; `extend` keeps the other end of the selection.
    pub fn move_to(&mut self, to: usize, extend: bool) {
        self.caret = self.text.floor_char_boundary(to);
        if !extend {
            self.anchor = self.caret;
        }
    }

    /// Put `text` in place of the selection.
    pub fn insert(&mut self, text: &str) {
        let (lo, hi) = self.selection().unwrap_or((self.caret, self.caret));
        self.text.replace_range(lo..hi, text);
        self.move_to(lo + text.len(), false);
    }

    fn before(&self) -> usize {
        let c = self.text[..self.caret].chars().next_back();
        self.caret - c.map_or(0, char::len_utf8)
    }

    fn after(&self) -> usize {
        let c = self.text[self.caret..].chars().next();
        self.caret + c.map_or(0, char::len_utf8)
    }

    fn word_before(&self) -> usize {
        let text = self.text[..self.caret].trim_end_matches(|c| !is_word(c));
        text.trim_end_matches(is_word).len()
    }

    fn word_after(&self) -> usize {
        let rest = self.text[self.caret..].trim_start_matches(|c| !is_word(c));
        self.text.len() - rest.trim_start_matches(is_word).len()
    }

    /// Remove the selection, or else what is between the caret and `to`.
    fn remove(&mut self, to: usize) -> Edited {
        if self.selection().is_none() {
            self.anchor = to;
        }
        if self.selection().is_none() {
            return Edited::Moved;
        }
        self.insert("");
        Edited::Changed
    }

    /// Handle an editing key. `line` is the line shown around the caret,
    /// for Home and End.
    pub fn key(&mut self, key: Key, mods: Modifiers, line: (usize, usize)) -> Edited {
        let word = mods.intersects(Modifiers::CTRL);
        let extend = mods.shift();
        if mods.intersects(Modifiers::ALT) {
            return Edited::No;
        }
        let to = match key {
            Key::Char('a') if word => {
                self.select_all();
                return Edited::Moved;
            },
            Key::Backspace if word => return self.remove(self.word_before()),
            Key::Backspace => return self.remove(self.before()),
            Key::Delete if word => return self.remove(self.word_after()),
            Key::Delete => return self.remove(self.after()),
            // Without Shift the caret goes to the end of the selection.
            Key::Left | Key::Right if !extend && !word && self.selection().is_some() => {
                let ends = self.selection().unwrap_or_default();
                if key == Key::Left { ends.0 } else { ends.1 }
            },
            Key::Left if word => self.word_before(),
            Key::Right if word => self.word_after(),
            Key::Left => self.before(),
            Key::Right => self.after(),
            Key::Home if word => 0,
            Key::End if word => self.text.len(),
            Key::Home => line.0,
            Key::End => line.1,
            _ => return Edited::No,
        };
        self.move_to(to, extend);
        Edited::Moved
    }
}

/// How the text of a control or bar is shown.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TextShape {
    pub font_size: u16,
    /// A password: a dot for each character.
    pub masked: bool,
}

/// What a character of a password looks like.
pub(crate) const MASK: char = '\u{25CF}';

impl TextShape {
    pub fn plain(font_size: u16) -> Self {
        Self {
            font_size,
            masked: false,
        }
    }

    fn advance(&self, c: char) -> i32 {
        glyph_advance_scaled(if self.masked { MASK } else { c }, self.font_size) as i32
    }

    pub fn width(&self, text: &str) -> i32 {
        if self.masked {
            text.chars().count() as i32 * self.advance(MASK)
        } else {
            bitmap_measure_text(text, self.font_size) as i32
        }
    }

    /// The offset in `text` closest to `x` pixels from its start.
    pub fn at(&self, text: &str, x: i32) -> usize {
        let mut left = 0;
        for (i, c) in text.char_indices() {
            let w = self.advance(c);
            if x < left + (w + 1) / 2 {
                return i;
            }
            left += w;
        }
        text.len()
    }

    /// The lines `text` takes when it is `width` wide, without their ends.
    /// Lines break after spaces, or else anywhere.
    pub fn wrap(&self, text: &str, width: i32) -> Vec<(usize, usize)> {
        let mut lines = Vec::new();
        let (mut start, mut used) = (0, 0);
        // After the last space, and the width up to there.
        let mut space = None;
        for (i, c) in text.char_indices() {
            if c == '\n' {
                lines.push((start, i));
                (start, used, space) = (i + 1, 0, None);
                continue;
            }
            let w = self.advance(c);
            // (Spaces at the end of a line hang over.)
            if used + w > width && i > start && c != ' ' {
                let (at, before) = space.take().unwrap_or((i, used));
                lines.push((start, at));
                (start, used) = (at, used - before);
            }
            used += w;
            if c == ' ' {
                space = Some((i + 1, used));
            }
        }
        lines.push((start, text.len()));
        lines
    }
}

/// The line the caret is on.
pub(crate) fn line_of(lines: &[(usize, usize)], caret: usize) -> usize {
    lines.partition_point(|l| l.0 <= caret).saturating_sub(1)
}

/// Height of a line of a `<textarea>`.
pub(crate) fn line_height(font_size: u16) -> i32 {
    i32::from(font_size) + 2
}

/// Where a control of the given size (border box) has its text: `x`, `y`,
/// width and height inside of it.
pub(crate) fn text_area(style: &ComputedStyle, w: i32, h: i32) -> (i32, i32, i32, i32) {
    use crate::css::values::BorderStyle;
    use crate::layout::box_model::MAX_LAYOUT_PX;
    let edge = |pad: f32, border: f32, kind: BorderStyle| {
        let border = if kind == BorderStyle::None {
            0.0
        } else {
            border
        };
        (pad + border).min(MAX_LAYOUT_PX) as i32
    };
    let s = style;
    let left = edge(s.padding_left, s.border_left_width, s.border_left_style).max(3);
    let right = edge(s.padding_right, s.border_right_width, s.border_right_style).max(3);
    let top = edge(s.padding_top, s.border_top_width, s.border_top_style).max(2);
    let bottom = edge(
        s.padding_bottom,
        s.border_bottom_width,
        s.border_bottom_style,
    )
    .max(1);
    (
        left,
        top,
        (w - left - right).max(0),
        (h - top - bottom).max(0),
    )
}

/// The scroll offset (from `now`) that shows `at..at + len` in `size`
/// pixels.
pub(crate) fn scroll_to_show(now: i32, at: i32, len: i32, size: i32) -> i32 {
    now.min(at).max(at + len - size).max(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Paddings past what an `i32` holds overflowed.
    #[test]
    fn huge_paddings_leave_no_room_for_text() {
        let mut style = ComputedStyle::default();
        (style.padding_left, style.padding_right) = (1e30, 1e30);
        (style.padding_top, style.padding_bottom) = (1e30, 1e30);
        let (.., w, h) = text_area(&style, 100, 20);
        assert_eq!((w, h), (0, 0));
    }

    const NONE: Modifiers = Modifiers::NONE;
    const SHIFT: Modifiers = Modifiers::SHIFT;
    const CTRL: Modifiers = Modifiers::CTRL;

    /// The text with `|` at the caret and `^` at the other end.
    fn show(e: &TextEdit) -> String {
        let mut s = e.text.clone();
        let (mut marks, one) = (vec![(e.caret, '|')], e.anchor == e.caret);
        if !one {
            marks.push((e.anchor, '^'));
        }
        marks.sort();
        for (at, c) in marks.into_iter().rev() {
            s.insert(at, c);
        }
        s
    }

    fn keys(text: &str, keys: &[(Key, Modifiers)]) -> String {
        let mut e = TextEdit::new(text);
        for (k, m) in keys {
            let line = (0, e.text.len());
            e.key(*k, *m, line);
        }
        show(&e)
    }

    #[test]
    fn caret_and_selection_move_over_whole_characters() {
        assert_eq!(
            keys("a\u{e9}\u{4e2d}", &[(Key::Left, NONE)]),
            "a\u{e9}|\u{4e2d}"
        );
        assert_eq!(
            keys("ab", &[(Key::Left, SHIFT), (Key::Left, SHIFT)]),
            "|ab^"
        );
        assert_eq!(keys("ab", &[(Key::Left, SHIFT), (Key::Left, NONE)]), "a|b");
        assert_eq!(keys("ab", &[(Key::Home, SHIFT), (Key::Right, NONE)]), "ab|");
        assert_eq!(keys("one two", &[(Key::Left, CTRL)]), "one |two");
        assert_eq!(
            keys("one two", &[(Key::Home, NONE), (Key::Right, CTRL)]),
            "one| two"
        );
        assert_eq!(keys("ab", &[(Key::Char('a'), CTRL)]), "^ab|");
    }

    #[test]
    fn deleting() {
        assert_eq!(keys("a\u{e9}", &[(Key::Backspace, NONE)]), "a|");
        assert_eq!(keys("ab", &[(Key::Home, NONE), (Key::Delete, NONE)]), "|b");
        assert_eq!(keys("one two", &[(Key::Backspace, CTRL)]), "one |");
        assert_eq!(keys("ab", &[(Key::Left, SHIFT), (Key::Delete, NONE)]), "a|");
        assert_eq!(keys("ab", &[(Key::Delete, NONE)]), "ab|");
        assert_eq!(keys("", &[(Key::Backspace, NONE), (Key::Left, CTRL)]), "|");
    }

    #[test]
    fn inserting_replaces_the_selection() {
        let mut e = TextEdit::all_selected("old");
        e.insert("n\u{e9}w");
        assert_eq!(show(&e), "n\u{e9}w|");
        e.select_word(0);
        assert_eq!(show(&e), "^n\u{e9}w|");
    }

    #[test]
    fn wrapping_covers_the_text() {
        let shape = TextShape::plain(8);
        let text = "some words to wrap\n\nand averyveryverylongword";
        let lines = shape.wrap(text, 60);
        assert!(lines.len() > 5, "{lines:?}");
        for w in lines.windows(2) {
            let between = &text[w[0].1..w[1].0];
            assert!(between.is_empty() || between == "\n", "{lines:?}");
        }
        assert!(
            lines
                .iter()
                .all(|l| shape.width(text[l.0..l.1].trim_end()) <= 60)
        );
        assert_eq!(shape.wrap("", 60), [(0, 0)]);
        assert_eq!(shape.wrap("a\n", 60), [(0, 1), (2, 2)]);
        // Narrower than a character: one on each line.
        assert_eq!(shape.wrap("ab", 0), [(0, 1), (1, 2)]);
    }

    #[test]
    fn points_map_to_the_closest_boundary() {
        let shape = TextShape::plain(16);
        for (i, _) in "Hello".char_indices() {
            assert_eq!(shape.at("Hello", shape.width(&"Hello"[..i])), i);
        }
        assert_eq!((shape.at("Hello", -5), shape.at("Hello", 999)), (0, 5));
    }
}
