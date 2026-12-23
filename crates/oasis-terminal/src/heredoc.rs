//! Here-documents (`<<EOF`, `<<-EOF`, `<<'EOF'`).
//!
//! A here-document's body follows the *line* its operator is on, which no
//! later stage of the shell could handle: statements, chains, pipes and
//! redirections are all split out of one flat string. [`inline_heredocs`]
//! therefore runs first and moves every body to its operator:
//!
//! - a quoted delimiter (or a body with nothing to expand) becomes the
//!   here-string `<<<'body'`,
//! - any other body becomes `<<` + [`EXPAND_MARK`] + `'body'`, which the
//!   redirect parser reads as "expand this text like a here-document"
//!   ([`CommandRegistry::expand_heredoc`]).
//!
//! Both are single-quoted words, so the body is opaque to every splitter
//! and survives function definitions, loops and background jobs. The text
//! keeps its number of newlines, so script line numbers stay right.
//!
//! Bodies carry no trailing newline, like every text stream of this shell.

use std::borrow::Cow;

use oasis_types::error::{OasisError, Result};

use crate::expansion::expansion_too_long;
use crate::nesting::{Nesting, closing_offset};
use crate::registry::CommandRegistry;
use crate::types::{Environment, MAX_EXPANDED_LEN};

/// Follows `<<` in rewritten text (never typed: input drops control
/// characters).
pub(crate) const EXPAND_MARK: char = '\u{1}';

/// Why a source text's here-documents could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HeredocError {
    /// The text ends before the line holding this delimiter.
    Unterminated(String),
    /// `<<` with no delimiter word after it.
    MissingDelimiter,
}

impl From<HeredocError> for OasisError {
    fn from(e: HeredocError) -> Self {
        OasisError::Command(
            match e {
                HeredocError::Unterminated(delim) => {
                    format!("syntax error: here-document has no closing '{delim}' line")
                },
                HeredocError::MissingDelimiter => {
                    "syntax error: missing here-document delimiter after <<".to_string()
                },
            }
            .into(),
        )
    }
}

/// One `<<` operator whose body has not been read yet.
struct Pending {
    delim: String,
    /// Some part of the delimiter was quoted: the body is literal.
    literal: bool,
    /// `<<-`: leading tabs are removed from the body and closing lines.
    strip_tabs: bool,
    /// Where its rewritten form goes in the output.
    at: usize,
}

/// Read the delimiter word at `src[i..]` (blanks before it are skipped).
/// Returns it, whether any of it was quoted, and the index after it.
fn read_delimiter(src: &str, mut i: usize) -> Option<(String, bool, usize)> {
    i += src[i..].len() - src[i..].trim_start_matches([' ', '\t']).len();
    let start = i;
    let (mut delim, mut quoted) = (String::new(), false);
    let mut quote: Option<char> = None;
    let mut chars = src[start..].char_indices().peekable();
    while let Some((off, c)) = chars.next() {
        i = start + off;
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), '\n') => return None,
            (Some(_), _) => delim.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                quoted = true;
            },
            (None, '\\') => {
                quoted = true;
                if let Some((_, next)) = chars.next() {
                    delim.push(next);
                }
            },
            (None, ';' | '&' | '|' | '<' | '>' | '(' | ')') => break,
            (None, _) if c.is_whitespace() => break,
            (None, _) => delim.push(c),
        }
        i = chars.peek().map_or(src.len(), |&(off, _)| start + off);
    }
    (quote.is_none() && (quoted || !delim.is_empty())).then_some((delim, quoted, i))
}

/// `text` as one single-quoted shell word.
fn single_quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The rewritten operator for a here-document with this body.
fn encode(body: &str, literal: bool) -> String {
    let word = single_quoted(body);
    if literal || !body.contains(['$', '\\', '`']) {
        format!("<<<{word}")
    } else {
        format!("<<{EXPAND_MARK}{word}")
    }
}

/// Move the body of every here-document in `src` to its operator (see the
/// module docs). Text without one is returned as is, and so is text that
/// was already rewritten. A `<<` inside quotes or a comment is not an
/// operator.
pub(crate) fn inline_heredocs(src: &str) -> std::result::Result<Cow<'_, str>, HeredocError> {
    if !src.contains("<<") {
        return Ok(Cow::Borrowed(src));
    }
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut pending: Vec<Pending> = Vec::new();
    // `src[copied..i]` is still to be appended to `out`.
    let (mut i, mut copied) = (0, 0);
    let mut rewritten = false;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            q @ (b'\'' | b'"') => {
                i += 1;
                while i < b.len() && b[i] != q {
                    i += if q == b'"' && b[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            },
            b'#' if i == 0 || b[i - 1].is_ascii_whitespace() || b[i - 1] == b';' => {
                i += src[i..].find('\n').unwrap_or(src.len() - i);
            },
            // `<<` in arithmetic is a shift.
            b'(' if src[i..].starts_with("((") => {
                i += 1;
                i += closing_offset(Nesting::in_substitution(true), &src[i..])
                    .unwrap_or(src.len() - i);
            },
            b'<' if src[i..].starts_with("<<<") => i += 3,
            b'<' if src[i..].starts_with("<<") && b.get(i + 2) != Some(&(EXPAND_MARK as u8)) => {
                let strip_tabs = b.get(i + 2) == Some(&b'-');
                let (delim, literal, end) = read_delimiter(src, i + 2 + usize::from(strip_tabs))
                    .ok_or(HeredocError::MissingDelimiter)?;
                out.push_str(&src[copied..i]);
                pending.push(Pending {
                    delim,
                    literal,
                    strip_tabs,
                    at: out.len(),
                });
                (i, copied) = (end, end);
                rewritten = true;
            },
            b'\n' if !pending.is_empty() => {
                out.push_str(&src[copied..i]);
                i = read_bodies(src, i + 1, &mut pending, &mut out)?;
                copied = i;
            },
            _ => i += 1,
        }
    }
    if let Some(doc) = pending.first() {
        return Err(HeredocError::Unterminated(doc.delim.clone()));
    }
    if !rewritten {
        return Ok(Cow::Borrowed(src));
    }
    out.push_str(&src[copied.min(src.len())..]);
    Ok(Cow::Owned(out))
}

/// Read the bodies of `pending` (in order) from `src[pos..]`, insert them
/// into `out` at their operators and end the command line, padded with the
/// newlines the rewriting removed. Returns the position after the last
/// closing line.
fn read_bodies(
    src: &str,
    mut pos: usize,
    pending: &mut Vec<Pending>,
    out: &mut String,
) -> std::result::Result<usize, HeredocError> {
    let mut encoded: Vec<(usize, String)> = Vec::new();
    // Newlines consumed, starting with the one ending the command line.
    let mut newlines = 1;
    for doc in pending.drain(..) {
        let mut body: Vec<&str> = Vec::new();
        loop {
            if pos >= src.len() {
                return Err(HeredocError::Unterminated(doc.delim));
            }
            let end = src[pos..].find('\n').map_or(src.len(), |n| pos + n);
            let mut line = &src[pos..end];
            line = line.strip_suffix('\r').unwrap_or(line);
            if doc.strip_tabs {
                line = line.trim_start_matches('\t');
            }
            newlines += usize::from(end < src.len());
            pos = (end + 1).min(src.len());
            if line == doc.delim {
                break;
            }
            body.push(line);
        }
        newlines -= body.len().saturating_sub(1);
        encoded.push((doc.at, encode(&body.join("\n"), doc.literal)));
    }
    for (at, text) in encoded.into_iter().rev() {
        out.insert_str(at, &text);
    }
    out.extend(std::iter::repeat_n('\n', newlines));
    Ok(pos)
}

/// Index past the [`single_quoted`] word starting at `chars[start]`.
pub(crate) fn quoted_word_end(chars: &[char], start: usize) -> usize {
    let mut i = start + 1;
    while i < chars.len() {
        if chars[i] != '\'' {
            i += 1;
        } else if chars[i..].starts_with(&['\'', '\\', '\'', '\'']) {
            i += 4;
        } else {
            return i + 1;
        }
    }
    chars.len()
}

/// Undo [`single_quoted`].
pub(crate) fn unquote(word: &str) -> String {
    let inner = word.strip_prefix('\'').unwrap_or(word);
    let inner = inner.strip_suffix('\'').unwrap_or(inner);
    inner.replace("'\\''", "'")
}

/// `value` as literal text of a here-document body that is expanded later
/// (a background job's frozen parameters).
fn escape_body(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('$', "\\$")
        .replace('`', "\\`")
}

impl CommandRegistry {
    /// Expand a here-document body: `$NAME`, `${...}` and `$(...)` are
    /// substituted, a backslash escapes `$`, `\` and a newline (which it
    /// removes), and everything else -- quotes, `*`, `;` -- is literal.
    pub(crate) fn expand_heredoc(&self, body: &str, env: &mut Environment<'_>) -> Result<String> {
        let mut out = String::with_capacity(body.len());
        let chars: Vec<char> = body.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if matches!(chars[i], '$' | '`')
                && let Some(end) = crate::expansion::dollar_end(&chars, i)
            {
                // One expansion, valued as inside double quotes.
                let expr: String = chars[i..end].iter().collect();
                out.push_str(&self.expand_case_word(&format!("\"{expr}\""), env)?);
                if out.len() > MAX_EXPANDED_LEN {
                    return Err(expansion_too_long());
                }
                i = end;
                continue;
            }
            match chars[i] {
                '\\' if matches!(chars.get(i + 1), Some('$' | '\\' | '`')) => {
                    out.push(chars[i + 1]);
                    i += 2;
                },
                '\\' if chars.get(i + 1) == Some(&'\n') => i += 2,
                c => {
                    out.push(c);
                    i += 1;
                },
            }
        }
        Ok(out)
    }

    /// [`freeze_parameters`](Self::freeze_parameters) for a here-document
    /// body: its plain `$NAME`s get their current values. Returns the
    /// rewritten quoted word.
    pub(crate) fn freeze_heredoc(&self, word: &str, cwd: &str) -> String {
        let body: Vec<char> = unquote(word).chars().collect();
        let mut out = String::with_capacity(word.len());
        let mut i = 0;
        while i < body.len() {
            if body[i] == '\\' {
                out.extend(&body[i..(i + 2).min(body.len())]);
                i += 2;
            } else if body[i] == '$'
                && let Some((name, end)) = crate::expansion::plain_parameter(&body, i)
            {
                out.push_str(&escape_body(&self.var_value(&name, cwd)));
                i = end;
            } else if matches!(body[i], '$' | '`')
                && let Some(end) = crate::expansion::dollar_end(&body, i)
            {
                // `$(...)` and `${...}` operator forms run with the job.
                out.extend(&body[i..end]);
                i = end;
            } else {
                out.push(body[i]);
                i += 1;
            }
        }
        single_quoted(&out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inline(src: &str) -> String {
        inline_heredocs(src).unwrap().into_owned()
    }

    #[test]
    fn bodies_move_to_their_operators() {
        assert_eq!(
            inline("cat <<EOF\na 'b'\nEOF"),
            "cat <<<'a '\\''b'\\'''\n\n"
        );
        assert_eq!(
            inline("cat << EOF | wc -l\n$X\nEOF\n"),
            "cat <<\u{1}'$X' | wc -l\n\n\n"
        );
        // A quoted delimiter keeps the body literal; `<<-` strips tabs.
        for q in ["'EOF'", "\"EOF\"", "\\EOF"] {
            assert_eq!(inline(&format!("cat <<{q}\n$X\nEOF")), "cat <<<'$X'\n\n");
        }
        assert_eq!(inline("cat <<-E\n\t\ta\n\tE"), "cat <<<'a'\n\n");
        // Two on one line are read in order.
        assert_eq!(
            inline("x <<A >f <<B\n1\nA\n2\nB"),
            "x <<<'1' >f <<<'2'\n\n\n\n"
        );
        assert_eq!(inline("cat <<E\nE\n"), "cat <<<''\n\n");
    }

    #[test]
    fn rewriting_keeps_line_numbers_and_is_idempotent() {
        for body in ["", "a\n", "a\n$b\nc\n"] {
            let src = format!("one\ncat <<E\n{body}E\nlast");
            let done = inline(&src);
            assert_eq!(
                done.matches('\n').count(),
                src.matches('\n').count(),
                "{done:?}"
            );
            assert_eq!(inline(&done), done);
        }
    }

    #[test]
    fn quoted_commented_and_here_string_operators_are_left_alone() {
        for src in ["echo '<<E'", "echo \"<<E\"", "echo a # <<E", "cat <<<x"] {
            assert_eq!(inline(src), src);
        }
    }

    #[test]
    fn missing_pieces_are_reported() {
        assert_eq!(
            inline_heredocs("cat <<EOF\na"),
            Err(HeredocError::Unterminated("EOF".into()))
        );
        assert_eq!(
            inline_heredocs("cat <<"),
            Err(HeredocError::MissingDelimiter)
        );
    }
}
