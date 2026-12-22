//! Wrapping terminal scrollback into display rows, shared by the
//! fullscreen terminal ([`crate::terminal_sdi`]) and the terminal window
//! ([`crate::apps::SimpleApp`]).
//!
//! Lines may hold SGR colour sequences ([`crate::ansi`]): they take no
//! width, and a colour still active at a wrap is repeated on the next row,
//! so every row can be drawn on its own.

use std::borrow::Cow;

use crate::ansi;

/// One display row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappedRow<'a> {
    /// Index of the line it belongs to.
    pub line: usize,
    /// Byte offset in that line where the row starts.
    pub start: usize,
    /// The row's text (may hold SGR sequences).
    pub text: Cow<'a, str>,
}

/// Split `text` into rows at most `width` pixels wide (`advance` = one
/// character's width). A row ends after the last blank in its second half
/// when there is one, else mid-word; no character is dropped. Every row
/// holds at least one character.
fn wrap_line<'a>(
    line: usize,
    text: &'a str,
    width: u32,
    advance: &dyn Fn(char) -> u32,
    out: &mut Vec<WrappedRow<'a>>,
) {
    /// A position a row can end at.
    #[derive(Clone, Copy, Default)]
    struct Pos {
        byte: usize,
        /// Width of the row up to here.
        x: u32,
        color: Option<u8>,
    }
    let row = |from: Pos, to: usize| WrappedRow {
        line,
        start: from.byte,
        text: match from.color {
            Some(slot) => Cow::Owned(format!("{}{}", ansi::sgr(slot), &text[from.byte..to])),
            None => Cow::Borrowed(&text[from.byte..to]),
        },
    };
    let mut start = Pos::default();
    let mut at = Pos::default();
    let mut blank: Option<Pos> = None;
    while let Some(c) = text[at.byte..].chars().next() {
        if c == '\u{1b}' {
            let (len, color) = ansi::skip_escape(&text[at.byte..], at.color);
            at.byte += len;
            at.color = color;
            continue;
        }
        let w = advance(c);
        if at.x + w > width && at.byte > start.byte && at.x > 0 {
            let end = blank.take().filter(|b| b.x * 2 >= width).unwrap_or(at);
            out.push(row(start, end.byte));
            start = Pos { x: 0, ..end };
            at.x -= end.x;
            continue;
        }
        at.byte += c.len_utf8();
        at.x += w;
        if c == ' ' {
            blank = Some(at);
        }
    }
    out.push(row(start, text.len()));
}

/// The rows a view `rows` tall and `width` wide shows of `lines`, scrolled
/// `offset` lines up from the bottom (0 = the end). The last row is the end
/// of the last line in view; when the lines above don't fill the view, the
/// ones below do.
pub fn visible_rows<'a, S: AsRef<str>>(
    lines: &'a [S],
    offset: usize,
    rows: usize,
    width: u32,
    advance: &dyn Fn(char) -> u32,
) -> Vec<WrappedRow<'a>> {
    let end = lines.len() - offset.min(lines.len().saturating_sub(1));
    let mut out: Vec<WrappedRow<'a>> = Vec::new();
    // Bottom up, each line's rows reversed; turned around below.
    let mut buf = Vec::new();
    for (i, line) in lines[..end].iter().enumerate().rev() {
        if out.len() >= rows {
            break;
        }
        wrap_line(i, line.as_ref(), width, advance, &mut buf);
        out.extend(buf.drain(..).rev());
    }
    out.truncate(rows);
    out.reverse();
    for (i, line) in lines.iter().enumerate().skip(end) {
        if out.len() >= rows {
            break;
        }
        wrap_line(i, line.as_ref(), width, advance, &mut out);
    }
    out.truncate(rows);
    out
}

/// The largest useful `offset` for [`visible_rows`]: the one that puts the
/// first line at the top of the view (0 when everything fits).
pub fn max_offset<S: AsRef<str>>(
    lines: &[S],
    rows: usize,
    width: u32,
    advance: &dyn Fn(char) -> u32,
) -> usize {
    let mut buf = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        wrap_line(i, line.as_ref(), width, advance, &mut buf);
        if buf.len() >= rows {
            // A line cut by the bottom edge must still be reachable.
            let shown = if buf.len() > rows { i } else { i + 1 };
            return lines.len() - shown.max(1);
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrap(text: &str, width: u32) -> Vec<String> {
        let mut out = Vec::new();
        wrap_line(0, text, width, &|_| 1, &mut out);
        out.into_iter().map(|r| r.text.into_owned()).collect()
    }

    #[test]
    fn wraps_at_blanks_or_mid_word_and_keeps_every_character() {
        assert_eq!(wrap("", 5), [""]);
        assert_eq!(wrap("abcde", 5), ["abcde"]);
        assert_eq!(wrap("abc defgh", 5), ["abc ", "defgh"]);
        // A blank in the first half would waste the row.
        assert_eq!(wrap("a bcdefgh", 5), ["a bcd", "efgh"]);
        assert_eq!(wrap("abc", 0), ["a", "b", "c"], "always progresses");
        for width in 1..12 {
            let text = "the quick brown fox  jumps over\u{e9}";
            assert_eq!(wrap(text, width).concat(), text);
            assert!(
                wrap(text, width)
                    .iter()
                    .all(|r| r.chars().count() <= width as usize)
            );
        }
    }

    #[test]
    fn colour_sequences_take_no_width_and_carry_over() {
        let rows = wrap("\u{1b}[31mabcdef\u{1b}[0mgh", 4);
        assert_eq!(rows, ["\u{1b}[31mabcd", "\u{1b}[31mef\u{1b}[0mgh"]);
        let rows = wrap("\u{1b}[94;24mab\u{1b}[39;24m", 2);
        assert_eq!(rows.len(), 1, "{rows:?}");
    }

    #[test]
    fn view_shows_the_end_and_max_offset_shows_the_start() {
        let lines = ["aaaaaa", "b", "cccccc", "d"];
        let view = |off| -> Vec<(usize, usize)> {
            visible_rows(&lines, off, 3, 4, &|_| 1)
                .iter()
                .map(|r| (r.line, r.start))
                .collect()
        };
        assert_eq!(view(0), [(2, 0), (2, 4), (3, 0)]);
        assert_eq!(view(1), [(1, 0), (2, 0), (2, 4)]);
        let top = max_offset(&lines, 3, 4, &|_| 1);
        assert_eq!(view(top), [(0, 0), (0, 4), (1, 0)]);
        // Scrolled too far: still a full view.
        assert_eq!(view(99), [(0, 0), (0, 4), (1, 0)]);
        assert_eq!(max_offset(&lines, 6, 4, &|_| 1), 0);
        let none: [&str; 0] = [];
        assert!(visible_rows(&none, 0, 3, 4, &|_| 1).is_empty());
        assert_eq!(max_offset(&none, 3, 4, &|_| 1), 0);
    }
}
