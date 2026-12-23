//! Statement splitting: [`split_statements`] and the keyword / word
//! scanners the parser shares.

use crate::nesting::{Class, Nesting};

/// One logical statement produced by [`split_statements`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stmt {
    /// Statement text (trimmed, without the separator).
    pub(crate) text: String,
    /// 1-based source line the statement starts on.
    pub(crate) line: usize,
}

/// Split shell source into logical statements.
///
/// Separators are newlines and unquoted `;`. A `;;` (case-arm terminator)
/// is emitted as its own `";;"` statement. Separators inside quotes,
/// `{ ... }` / `( ... )` groups and `$( ... )` substitutions (see
/// [`Nesting`]) are kept verbatim. A `#` at the start of a word begins a
/// comment that runs to end of line, and a backslash-newline joins two
/// physical lines, as does a newline after `&&`, `||` or `|`.
pub(crate) fn split_statements(src: &str) -> Vec<Stmt> {
    fn flush(cur: &mut String, out: &mut Vec<Stmt>, line: usize) {
        let t = cur.trim();
        if !t.is_empty() {
            out.push(Stmt {
                text: t.to_string(),
                line,
            });
        }
        cur.clear();
    }

    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut line, mut start_line) = (1usize, 1usize);
    let mut nesting = Nesting::new();
    let mut chars = src.chars().peekable();

    while let Some(c) = chars.next() {
        if nesting.at_plain_top() && c == '\\' && chars.peek() == Some(&'\n') {
            // Line continuation.
            chars.next();
            line += 1;
            continue;
        }
        let class = nesting.feed(c, chars.peek().copied());
        if cur.is_empty() {
            if matches!(c, ' ' | '\t' | '\r') {
                continue;
            }
            start_line = line;
        }
        line += usize::from(c == '\n');
        match (class, c) {
            (Class::Comment, _) => {},
            (Class::Top, '\n') if ends_with_operator(&cur) => {
                // The right-hand side follows on a later line.
                cur.push(' ');
            },
            (Class::Top, '\n') => flush(&mut cur, &mut out, start_line),
            // A lone `&` ends a statement (keeping the `&`, which the
            // chain executor turns into a background job): `do cmd & done`.
            (Class::Top, '&')
                if chars.peek().is_none_or(|&n| n != '&' && n != '>')
                    && !cur.ends_with(['&', '>', '<']) =>
            {
                cur.push(c);
                flush(&mut cur, &mut out, start_line);
            },
            (Class::Top, ';') => {
                flush(&mut cur, &mut out, start_line);
                if chars.peek() == Some(&';') {
                    chars.next();
                    out.push(Stmt {
                        text: ";;".to_string(),
                        line,
                    });
                }
            },
            _ => cur.push(c),
        }
    }
    flush(&mut cur, &mut out, start_line);
    out
}

/// Whether `text` (outside quotes) ends with an unescaped `&&`, `||` or `|`.
fn ends_with_operator(text: &str) -> bool {
    let text = text.trim_end();
    let Some(before) = text.strip_suffix("&&").or_else(|| text.strip_suffix('|')) else {
        return false;
    };
    let backslashes = before.len() - before.trim_end_matches('\\').len();
    backslashes % 2 == 0
}

/// First word of `s`: up to a blank or an operator (`done|sort`, `fi>x`).
/// Empty for blank input.
pub(super) fn first_word(s: &str) -> &str {
    let word = s.split_whitespace().next().unwrap_or("");
    let end = word
        .char_indices()
        .skip(1)
        .find(|(_, c)| matches!(c, '|' | '&' | '<' | '>'))
        .map_or(word.len(), |(i, _)| i);
    &word[..end]
}

/// Keywords that open a compound command.
pub(super) const COMPOUND_KEYWORDS: [&str; 5] = ["if", "while", "until", "for", "case"];

/// Whether `line` contains a compound command (`if`, `while`, `until`,
/// `for`, `case`, `{ ... }`, `( ... )`) and must go through the script
/// engine rather than the plain chain executor.
pub(crate) fn is_compound(line: &str) -> bool {
    // Cheap pre-filter: every compound keyword appears as a substring.
    if !line.contains(['{', '(']) && !COMPOUND_KEYWORDS.iter().any(|kw| line.contains(kw)) {
        return false;
    }
    split_statements(line)
        .iter()
        .any(|s| super::parse::holds_compound(&s.text))
}

/// Find a whitespace-delimited keyword in a string, ignoring quoted and
/// bracketed text. Returns the byte offset of the keyword.
pub(crate) fn find_keyword(input: &str, keyword: &str) -> Option<usize> {
    let top = crate::pipeline::scan(input).top;
    let b = input.as_bytes();
    let blank = |i: usize| b.get(i).is_none_or(u8::is_ascii_whitespace);
    // A keyword is a whole word: whitespace (or the edge) on both sides
    // (`case foo.in in` matches the second).
    input
        .match_indices(keyword)
        .map(|(i, _)| i)
        .find(|&i| top[i] && (i == 0 || blank(i - 1)) && blank(i + keyword.len()))
}

/// Byte offset of the first `)` outside quotes (case-arm pattern end).
pub(super) fn find_pattern_end(s: &str) -> Option<usize> {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if !in_single => escaped = true,
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            ')' if !in_single && !in_double => return Some(i),
            _ => {},
        }
    }
    None
}
