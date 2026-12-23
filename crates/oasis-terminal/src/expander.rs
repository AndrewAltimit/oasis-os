//! Word splitting and expansion: quote removal, brace expansion, glob
//! expansion and path resolution.
//!
//! [`split_words`] is the one quote-aware word scanner. The registry's
//! expander (`CommandRegistry::expand_words_of`) drives it with a `$`
//! callback that substitutes variables and `$(...)` output *as words*: an
//! expansion's value is never parsed as shell syntax again, it is only
//! split into fields on whitespace when unquoted.

use std::borrow::Cow;

use oasis_types::error::{OasisError, Result};
use oasis_vfs::{EntryKind, Vfs};

use crate::nesting::{Class, Nesting};

/// Tokenize a command line respecting quotes and backslash escapes.
///
/// - Single-quoted strings preserve all characters literally.
/// - Inside double quotes a backslash escapes `"`, `\` and `$`.
/// - Backslash escapes the next character outside of quotes.
/// - A quoted empty string (`""`, `''`) is an (empty) word.
/// - `$` is a plain character (no expansion happens here).
#[cfg(test)]
pub fn tokenize(input: &str) -> Result<Vec<String>> {
    Ok(tokenize_words(input)?.into_iter().map(|w| w.text).collect())
}

/// One word of a command line after quote removal and expansion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Word {
    /// The text with quotes and escapes removed.
    pub(crate) text: String,
    /// The word is not plain unquoted source text: some part of it was
    /// quoted, escaped or came from a `$VAR` / `$(...)` expansion.
    pub(crate) quoted: bool,
    /// Pathname-expansion pattern, present when the word holds a glob
    /// metacharacter (`*`, `?`, `[`) from an unquoted source (literal text
    /// or an unquoted expansion). Metacharacters and backslashes from
    /// quoted parts are backslash-escaped in it, so `"*"*.txt` only
    /// matches names that start with a star.
    pub(crate) glob: Option<String>,
}

/// Characters that make a word a pathname pattern.
fn is_glob_meta(c: char) -> bool {
    matches!(c, '*' | '?' | '[')
}

/// Incrementally builds [`Word`]s for [`split_words`] and its `$`
/// callbacks.
#[derive(Default)]
pub(crate) struct WordBuilder {
    words: Vec<Word>,
    text: String,
    /// Glob pattern for the current word (see [`Word::glob`]).
    pattern: String,
    /// The current word has begun (it may be empty: `""`).
    started: bool,
    quoted: bool,
    /// The current word holds an active glob metacharacter.
    globbing: bool,
    /// The current word holds a `"$@"` that stood for no parameter: if
    /// that is all there is, it is no word.
    no_fields: bool,
    /// Bytes of word text produced so far (all words).
    len: usize,
}

impl WordBuilder {
    /// Append one character. `quoted`: it came from a quoted or escaped
    /// source, so it is literal for pathname expansion.
    pub(crate) fn push_char(&mut self, c: char, quoted: bool) {
        self.started = true;
        self.text.push(c);
        self.len += c.len_utf8();
        if c == '\\' || quoted && is_glob_meta(c) {
            self.pattern.push('\\');
        } else if is_glob_meta(c) {
            self.globbing = true;
        }
        self.pattern.push(c);
    }

    /// Mark the current word as quoted (`""` starts an empty word).
    fn mark_quoted(&mut self) {
        self.started = true;
        self.quoted = true;
    }

    /// Append the value of an expansion. Inside double quotes it joins the
    /// current word verbatim; unquoted it is split into fields on
    /// whitespace. That is the only re-interpretation a value gets:
    /// quotes, `$`, `;`, `|` and the like in it are plain characters.
    pub(crate) fn push_expansion(&mut self, value: &str, in_double: bool) {
        if in_double {
            self.mark_quoted();
            for c in value.chars() {
                self.push_char(c, true);
            }
            return;
        }
        for c in value.chars() {
            if c.is_whitespace() {
                self.finish_word();
            } else {
                self.push_char(c, false);
                self.quoted = true;
            }
        }
    }

    /// Append `"$@"`: each field a separate quoted word, the first joining
    /// the current word and the last continuing into what follows. No
    /// fields (and no other text) produce no word at all.
    pub(crate) fn push_quoted_fields(&mut self, fields: &[String]) {
        self.no_fields |= fields.is_empty();
        for (i, field) in fields.iter().enumerate() {
            if i > 0 {
                self.finish_word();
            }
            self.mark_quoted();
            for c in field.chars() {
                self.push_char(c, true);
            }
        }
    }

    /// Append already expanded words: the first joins the current word and
    /// the last continues into what follows.
    pub(crate) fn push_words(&mut self, words: Vec<Word>) {
        for (i, word) in words.into_iter().enumerate() {
            if i > 0 {
                self.finish_word();
            }
            let globbing = self.globbing || word.glob.is_some();
            self.mark_quoted();
            for c in word.text.chars() {
                self.text.push(c);
                self.len += c.len_utf8();
                if word.glob.is_none() {
                    if c == '\\' || is_glob_meta(c) {
                        self.pattern.push('\\');
                    }
                    self.pattern.push(c);
                }
            }
            self.pattern.push_str(word.glob.as_deref().unwrap_or(""));
            self.globbing = globbing;
        }
    }

    /// End the current word (if one has begun).
    fn finish_word(&mut self) {
        if self.started && !(self.no_fields && self.text.is_empty()) {
            let glob = self.globbing.then(|| std::mem::take(&mut self.pattern));
            self.words.push(Word {
                text: std::mem::take(&mut self.text),
                quoted: self.quoted,
                glob,
            });
        }
        self.pattern.clear();
        self.started = false;
        self.no_fields = false;
        self.quoted = false;
        self.globbing = false;
    }

    /// Total bytes of word text produced so far.
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// Finish and return the words.
    fn finish(mut self) -> Vec<Word> {
        self.finish_word();
        self.words
    }
}

/// The `$` hook of [`split_words`]: called with the input, the index of an
/// unquoted-or-double-quoted `$` or backtick, whether it is inside double quotes, and
/// the builder. Returns the index just past the expansion it consumed, or
/// `None` to keep the `$` as a literal character.
pub(crate) type DollarHook<'a> =
    dyn FnMut(&[char], usize, bool, &mut WordBuilder) -> Result<Option<usize>> + 'a;

/// Split `input` into words: quote removal, backslash escapes, `$`
/// expansions through `on_dollar` (nothing inside `'...'` is expanded),
/// and tilde expansion: an unquoted `~` that starts a word and ends it or
/// precedes a `/` becomes `home` (when given). With `keep_blanks` the
/// input is one word whose unquoted blanks are plain characters.
pub(crate) fn split_words(
    input: &str,
    home: Option<&str>,
    keep_blanks: bool,
    on_dollar: &mut DollarHook<'_>,
) -> Result<Vec<Word>> {
    let chars: Vec<char> = input.chars().collect();
    let mut out = WordBuilder::default();
    let (mut in_single, mut in_double) = (false, false);
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        i += 1;
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                out.push_char(ch, true);
            }
            continue;
        }
        if (ch == '$' || ch == '`')
            && let Some(next) = on_dollar(&chars, i - 1, in_double, &mut out)?
        {
            i = next;
            continue;
        }
        if in_double {
            match ch {
                '"' => in_double = false,
                '\\' if matches!(chars.get(i), Some('"' | '\\' | '$' | '`')) => {
                    out.push_char(chars[i], true);
                    i += 1;
                },
                c => out.push_char(c, true),
            }
            continue;
        }
        match ch {
            '\'' => {
                in_single = true;
                out.mark_quoted();
            },
            '"' => {
                in_double = true;
                out.mark_quoted();
            },
            '\\' => {
                out.mark_quoted();
                if let Some(&next) = chars.get(i) {
                    out.push_char(next, true);
                    i += 1;
                }
            },
            c if c.is_whitespace() && !keep_blanks => out.finish_word(),
            '~' if !out.started
                && chars.get(i).is_none_or(|&n| n == '/' || n.is_whitespace())
                && let Some(home) = home =>
            {
                // The home directory is literal text (no globbing).
                out.mark_quoted();
                for c in home.chars() {
                    out.push_char(c, true);
                }
            },
            c => out.push_char(c, false),
        }
    }

    if in_single {
        return Err(OasisError::Command("unterminated single quote".into()));
    }
    if in_double {
        return Err(OasisError::Command("unterminated double quote".into()));
    }
    Ok(out.finish())
}

/// [`tokenize`], keeping the per-word quoting and glob information.
#[cfg(test)]
pub(crate) fn tokenize_words(input: &str) -> Result<Vec<Word>> {
    split_words(input, None, false, &mut |_, _, _, _| Ok(None))
}

/// Pathname-expand the words with an active glob pattern (see
/// [`Word::glob`]). Everything else passes through verbatim.
pub(crate) fn expand_words(words: Vec<Word>, vfs: &mut dyn Vfs, cwd: &str) -> Vec<String> {
    let mut out = Vec::with_capacity(words.len());
    for word in words {
        match &word.glob {
            Some(pattern) => out.extend(glob_or_literal(pattern, word.text, vfs, cwd)),
            None => out.push(word.text),
        }
    }
    out
}

/// The paths matching `pattern`, or `literal` alone when nothing matches.
fn glob_or_literal(pattern: &str, literal: String, vfs: &mut dyn Vfs, cwd: &str) -> Vec<String> {
    let matches = expand_one_glob(pattern, vfs, cwd);
    if matches.is_empty() {
        vec![literal]
    } else {
        matches
    }
}

/// Remove the backslash escapes of a glob pattern (for its directory part).
fn unescape_pattern(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.extend(chars.next()),
            c => out.push(c),
        }
    }
    out
}

/// Whether `pattern` holds an unescaped glob metacharacter.
fn has_active_meta(pattern: &str) -> bool {
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            },
            c if is_glob_meta(c) => return true,
            _ => {},
        }
    }
    false
}

/// Maximum nesting depth of brace expressions.
const MAX_BRACE_DEPTH: usize = 16;

/// Maximum words one word may brace-expand to. `{0,1,...,9}` repeated
/// eight times would otherwise produce 10^8 strings.
const MAX_BRACE_RESULTS: usize = 4096;

/// Brace-expand the words of a command's raw text, before any other
/// expansion (as bash does, so `{a,b}.$EXT` works): `x{a,b}` becomes
/// `xa xb`, `{1..3}` becomes `1 2 3`, `{a..e..2}` becomes `a c e`. Groups
/// nest; quoted braces and commas are literal. A word that would expand to
/// more than [`MAX_BRACE_RESULTS`] words, or whose braces hold neither a
/// comma nor a range, stays as it is.
pub(crate) fn expand_braces(input: &str) -> Cow<'_, str> {
    if !input.contains('{') || !(input.contains(',') || input.contains("..")) {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    let mut changed = false;
    // The current word with, for each byte, whether it is unquoted.
    let (mut word, mut plain) = (String::new(), Vec::new());
    let mut nesting = Nesting::of_words();
    let mut chars = input.chars().peekable();
    let mut finish = |word: &mut String, plain: &mut Vec<bool>| {
        match expand_brace_word(word, plain, 0) {
            Some(words) => {
                changed = true;
                out.push_str(&words.join(" "));
            },
            None => out.push_str(word),
        }
        word.clear();
        plain.clear();
        out.len()
    };
    let mut blanks = Vec::new();
    while let Some(c) = chars.next() {
        let top = nesting.feed(c, chars.peek().copied()) == Class::Top;
        if top && c.is_whitespace() {
            let at = finish(&mut word, &mut plain);
            blanks.push((at, c));
            continue;
        }
        word.push(c);
        plain.extend(std::iter::repeat_n(top, c.len_utf8()));
    }
    finish(&mut word, &mut plain);
    if !changed {
        return Cow::Borrowed(input);
    }
    for (at, c) in blanks.into_iter().rev() {
        out.insert(at, c);
    }
    Cow::Owned(out)
}

/// The alternatives of the brace group whose text (between the braces) is
/// `body`: comma-separated parts, each expanded itself, or a range.
fn brace_alternatives(body: &str, plain: &[bool], depth: usize) -> Option<Vec<String>> {
    let b = body.as_bytes();
    let mut parts = Vec::new();
    let (mut level, mut start) = (0usize, 0usize);
    for i in 0..b.len() {
        match b[i] {
            _ if !plain[i] => {},
            b'{' => level += 1,
            b'}' => level = level.saturating_sub(1),
            b',' if level == 0 => {
                parts.push((start, i));
                start = i + 1;
            },
            _ => {},
        }
    }
    if parts.is_empty() {
        return brace_range(body);
    }
    parts.push((start, b.len()));
    let mut out = Vec::new();
    for (from, to) in parts {
        match expand_brace_word(&body[from..to], &plain[from..to], depth + 1) {
            Some(words) => out.extend(words),
            None => out.push(body[from..to].to_string()),
        }
        if out.len() > MAX_BRACE_RESULTS {
            return None;
        }
    }
    Some(out)
}

/// `1..5`, `05..10`, `a..e`, each with an optional `..STEP`.
fn brace_range(body: &str) -> Option<Vec<String>> {
    let mut parts = body.split("..");
    let (first, last) = (parts.next()?, parts.next()?);
    let step: i64 = match parts.next() {
        Some(s) => s.parse().ok()?,
        None => 1,
    };
    if parts.next().is_some() {
        return None;
    }
    let letter = |s: &str| {
        let mut chars = s.chars();
        chars
            .next()
            .filter(|c| c.is_ascii_alphabetic() && chars.next().is_none())
    };
    let step = i128::from(step.unsigned_abs().max(1));
    let walk = |from: i128, to: i128| {
        let count = (to - from).abs() / step + 1;
        let sign = if to < from { -1 } else { 1 };
        (count <= MAX_BRACE_RESULTS as i128)
            .then(|| (0..count).map(move |i| from + i * step * sign))
    };
    if let (Some(a), Some(z)) = (letter(first), letter(last)) {
        return Some(
            walk(i128::from(a as u32), i128::from(z as u32))?
                .filter_map(|n| u32::try_from(n).ok().and_then(char::from_u32))
                .map(|c| {
                    if c.is_ascii_alphabetic() {
                        c.to_string()
                    } else {
                        format!("\\{c}")
                    }
                })
                .collect(),
        );
    }
    let (a, z): (i64, i64) = (first.parse().ok()?, last.parse().ok()?);
    // `{01..10}`: pad every number to the wider end.
    let padded = |s: &str| {
        let digits = s.trim_start_matches(['-', '+']);
        digits.len() > 1 && digits.starts_with('0')
    };
    let width = if padded(first) || padded(last) {
        first.len().max(last.len())
    } else {
        0
    };
    Some(
        walk(i128::from(a), i128::from(z))?
            .map(|n| format!("{n:0width$}"))
            .collect(),
    )
}

/// Expand the brace groups of one word, or `None` when it has none (or
/// they are malformed or too many).
fn expand_brace_word(word: &str, plain: &[bool], depth: usize) -> Option<Vec<String>> {
    if depth >= MAX_BRACE_DEPTH {
        return None;
    }
    let b = word.as_bytes();
    let mut done = vec![String::new()];
    let mut expanded = false;
    // `word[copied..]` is not in `done` yet; groups are looked for from `i`.
    let (mut copied, mut i) = (0, 0);
    while i < b.len() {
        if b[i] != b'{' || !plain[i] {
            i += 1;
            continue;
        }
        let mut level = 0usize;
        let close = (i..b.len()).find(|&j| {
            match b[j] {
                b'{' if plain[j] => level += 1,
                b'}' if plain[j] => level -= 1,
                _ => {},
            }
            level == 0
        });
        // An unclosed group: nothing after it can be told apart.
        let Some(close) = close else { break };
        match brace_alternatives(&word[i + 1..close], &plain[i + 1..close], depth) {
            Some(alternatives) => {
                if done.len() * alternatives.len() > MAX_BRACE_RESULTS {
                    return None;
                }
                let before = &word[copied..i];
                done = done
                    .iter()
                    .flat_map(|d| alternatives.iter().map(move |a| format!("{d}{before}{a}")))
                    .collect();
                expanded = true;
                i = close + 1;
                copied = i;
            },
            None => i += 1,
        }
    }
    if !expanded {
        return None;
    }
    for d in &mut done {
        d.push_str(&word[copied..]);
    }
    Some(done)
}

/// Expand a glob pattern (backslash escapes allowed, see [`glob_match`])
/// against the VFS. Any path component may hold metacharacters
/// (`src/*/*.rs`); a trailing `/` matches directories only. A relative
/// pattern gives relative paths. Returns no paths when nothing matches.
fn expand_one_glob(pattern: &str, vfs: &mut dyn Vfs, cwd: &str) -> Vec<String> {
    let mut found = vec![String::new()];
    let mut globbed = false;
    let last = pattern.matches('/').count();
    for (n, part) in pattern.split('/').enumerate() {
        let slash = if n < last { "/" } else { "" };
        if !has_active_meta(part) {
            let literal = unescape_pattern(part);
            for path in &mut found {
                path.push_str(&literal);
                path.push_str(slash);
            }
            // A literal part after a pattern must exist (`*/Cargo.toml`).
            if globbed && !literal.is_empty() {
                found.retain(|p| vfs.exists(&resolve_path(cwd, p)));
            }
            continue;
        }
        globbed = true;
        // A leading `.` must be matched explicitly (`*` skips dotfiles).
        let dot_ok = part.starts_with('.') || part.starts_with("\\.");
        let mut next = Vec::new();
        for prefix in &found {
            let Ok(entries) = vfs.readdir(&resolve_path(cwd, prefix)) else {
                continue;
            };
            for e in entries {
                if (dot_ok || !e.name.starts_with('.'))
                    && (slash.is_empty() || e.kind == EntryKind::Directory)
                    && glob_match(part, &e.name)
                {
                    next.push(format!("{prefix}{}{slash}", e.name));
                }
            }
        }
        found = next;
    }
    if !globbed {
        return Vec::new();
    }
    found.sort();
    found
}

/// Steps a [`GlobPattern`] search may take before it gives up.
const MAX_PATTERN_STEPS: usize = 20_000_000;

/// One element of a [`GlobPattern`].
#[derive(Debug, Clone)]
enum GlobItem {
    /// `*`.
    Star,
    /// `?`.
    Any,
    /// A literal character.
    Char(char),
    /// `[...]` (negated or not).
    Class(bool, Vec<char>),
}

impl GlobItem {
    fn accepts(&self, c: char) -> bool {
        match self {
            GlobItem::Star | GlobItem::Any => true,
            GlobItem::Char(p) => *p == c,
            GlobItem::Class(negate, chars) => chars.contains(&c) != *negate,
        }
    }
}

/// A glob pattern that is searched for inside a text (`${X#*/}`,
/// `${X//a*b/c}`), unlike [`glob_match`], which matches a whole one.
pub(crate) struct GlobPattern(Vec<GlobItem>);

impl GlobPattern {
    /// Compile `pattern` (syntax as for [`glob_match`]).
    pub(crate) fn new(pattern: &str) -> Self {
        let p: Vec<char> = pattern.chars().collect();
        let mut items = Vec::new();
        let mut i = 0;
        while i < p.len() {
            let class = if p[i] == '[' {
                parse_char_class(&p, i)
            } else {
                None
            };
            if let Some((negate, chars, end)) = class {
                items.push(GlobItem::Class(negate, chars));
                i = end;
                continue;
            }
            items.push(match p[i] {
                '*' => GlobItem::Star,
                '?' => GlobItem::Any,
                '\\' if i + 1 < p.len() => {
                    i += 1;
                    GlobItem::Char(p[i])
                },
                c => GlobItem::Char(c),
            });
            i += 1;
        }
        Self(items)
    }

    /// Length in characters of the longest (or shortest) match at the start
    /// of `text`; `reversed`: the pattern is read backwards. All matches are
    /// tracked at once, so a text of n characters takes n steps per item.
    fn match_len(
        &self,
        text: impl Iterator<Item = char>,
        longest: bool,
        reversed: bool,
        steps: &mut usize,
    ) -> std::result::Result<Option<usize>, &'static str> {
        let n = self.0.len();
        let item = |i: usize| &self.0[if reversed { n - 1 - i } else { i }];
        // `active[i]`: the first `i` items match the text so far.
        let mut active = vec![false; n + 1];
        active[0] = true;
        let close = |active: &mut [bool]| {
            for i in 0..n {
                if active[i] && matches!(item(i), GlobItem::Star) {
                    active[i + 1] = true;
                }
            }
        };
        close(&mut active);
        let mut best = active[n].then_some(0);
        for (len, c) in text.enumerate() {
            if best.is_some() && !longest || !active.contains(&true) {
                break;
            }
            *steps += n + 1;
            if *steps > MAX_PATTERN_STEPS {
                return Err("pattern takes too long to match");
            }
            for i in (0..=n).rev() {
                let stays = i < n && active[i] && matches!(item(i), GlobItem::Star);
                let moves = i > 0
                    && active[i - 1]
                    && !matches!(item(i - 1), GlobItem::Star)
                    && item(i - 1).accepts(c);
                active[i] = stays || moves;
            }
            close(&mut active);
            if active[n] {
                best = Some(len + 1);
            }
        }
        Ok(best)
    }

    /// `text` without its shortest / longest matching prefix or suffix.
    pub(crate) fn strip(
        &self,
        text: &str,
        suffix: bool,
        longest: bool,
    ) -> std::result::Result<String, &'static str> {
        let mut steps = 0;
        let count = text.chars().count();
        Ok(if suffix {
            let len = self.match_len(text.chars().rev(), longest, true, &mut steps)?;
            text.chars().take(count - len.unwrap_or(0)).collect()
        } else {
            let len = self.match_len(text.chars(), longest, false, &mut steps)?;
            text.chars().skip(len.unwrap_or(0)).collect()
        })
    }

    /// `text` with the first (or every) longest match replaced by `with`.
    pub(crate) fn replace(
        &self,
        text: &str,
        with: &str,
        all: bool,
    ) -> std::result::Result<String, &'static str> {
        if self.0.is_empty() {
            return Ok(text.to_string());
        }
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::with_capacity(text.len());
        let (mut i, mut steps) = (0, 0);
        while i < chars.len() {
            match self.match_len(chars[i..].iter().copied(), true, false, &mut steps)? {
                Some(len) if len > 0 => {
                    out.push_str(with);
                    if out.len() > crate::types::MAX_EXPANDED_LEN {
                        return Err("result too long");
                    }
                    i += len;
                    if !all {
                        break;
                    }
                },
                _ => {
                    out.push(chars[i]);
                    i += 1;
                },
            }
        }
        out.extend(&chars[i..]);
        Ok(out)
    }

    /// `text` with a longest match at its start (or `suffix`: end) replaced.
    pub(crate) fn replace_end(
        &self,
        text: &str,
        with: &str,
        suffix: bool,
    ) -> std::result::Result<String, &'static str> {
        let mut steps = 0;
        let count = text.chars().count();
        Ok(if suffix {
            match self.match_len(text.chars().rev(), true, true, &mut steps)? {
                Some(len) => text.chars().take(count - len).chain(with.chars()).collect(),
                None => text.to_string(),
            }
        } else {
            match self.match_len(text.chars(), true, false, &mut steps)? {
                Some(len) => with.chars().chain(text.chars().skip(len)).collect(),
                None => text.to_string(),
            }
        })
    }
}

/// Glob matching: `*` matches any string, `?` matches one char,
/// `[abc]` matches one of the listed chars, `[a-z]` matches a range,
/// `[!abc]` or `[^abc]` matches any char NOT in the set, and `\c`
/// matches the character `c` literally.
pub(crate) fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();

    // Iterative wildcard matching with single-star backtracking: O(p * t)
    // worst case, no recursion (so no depth limit on long names and no
    // exponential blow-up on patterns like `*a*a*a*b`).
    let (mut pi, mut ti) = (0usize, 0usize);
    // Position after the most recent `*` and the text index it resumes at.
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        let step = match p.get(pi) {
            Some('*') => {
                star = Some((pi + 1, ti));
                pi += 1;
                continue;
            },
            Some('?') => Some(pi + 1),
            Some('\\') => match p.get(pi + 1) {
                Some(&c) => (c == t[ti]).then_some(pi + 2),
                // A trailing backslash is literal.
                None => (t[ti] == '\\').then_some(pi + 1),
            },
            Some('[') => match parse_char_class(&p, pi) {
                Some((negate, chars, end_pi)) => {
                    (chars.contains(&t[ti]) != negate).then_some(end_pi)
                },
                // Malformed bracket: treat '[' as a literal.
                None => (t[ti] == '[').then_some(pi + 1),
            },
            Some(&c) => (c == t[ti]).then_some(pi + 1),
            None => None,
        };
        match (step, star) {
            (Some(next), _) => {
                pi = next;
                ti += 1;
            },
            (None, Some((star_pi, star_ti))) => {
                // Let the last `*` absorb one more character and retry.
                pi = star_pi;
                ti = star_ti + 1;
                star = Some((star_pi, star_ti + 1));
            },
            (None, None) => return false,
        }
    }
    // Only trailing stars may remain.
    p[pi..].iter().all(|&c| c == '*')
}

/// Parse a character class starting at `p[pi]` which is `[`.
///
/// Returns `(negate, chars, end_index)` where `end_index` is the
/// position after the closing `]`. Returns `None` if malformed.
fn parse_char_class(p: &[char], pi: usize) -> Option<(bool, Vec<char>, usize)> {
    debug_assert!(p[pi] == '[');
    let mut i = pi + 1;
    if i >= p.len() {
        return None;
    }

    // Check for negation.
    let negate = p[i] == '!' || p[i] == '^';
    if negate {
        i += 1;
    }

    let mut chars = Vec::new();

    while i < p.len() && p[i] != ']' {
        if i + 2 < p.len() && p[i + 1] == '-' && p[i + 2] != ']' {
            // Range: a-z.
            let start = p[i];
            let end = p[i + 2];
            let (lo, hi) = if start <= end {
                (start, end)
            } else {
                (end, start)
            };
            // Cap range expansion to prevent huge allocations from
            // broad Unicode ranges (e.g. [\0-\u{10FFFF}]).
            let range_len = (hi as u32).saturating_sub(lo as u32) + 1;
            if range_len > 256 {
                return None;
            }
            for c in lo..=hi {
                chars.push(c);
            }
            i += 3;
        } else {
            chars.push(p[i]);
            i += 1;
        }
    }

    if i < p.len() && p[i] == ']' {
        Some((negate, chars, i + 1))
    } else {
        None // No closing bracket.
    }
}

// ---------------------------------------------------------------------------
// Case pattern matching
// ---------------------------------------------------------------------------

/// Split a `case` arm pattern on its top-level `|` (not inside quotes or
/// after a backslash): `a|"b|c"` is `a` and `"b|c"`. Each alternative is
/// returned trimmed and still quoted; the executor expands it.
pub(crate) fn split_case_alternatives(pattern: &str) -> Vec<&str> {
    let crate::pipeline::Scan { top, .. } = crate::pipeline::scan(pattern);
    let mut alts = Vec::new();
    let mut start = 0;
    for (i, b) in pattern.bytes().enumerate() {
        if b == b'|' && top[i] {
            alts.push(pattern[start..i].trim());
            start = i + 1;
        }
    }
    alts.push(pattern[start..].trim());
    alts
}

/// The glob pattern an expanded `case` alternative stands for: its glob
/// form when it holds an unquoted metacharacter, else its text with every
/// metacharacter escaped (matched literally).
pub(crate) fn case_glob(words: &[Word]) -> String {
    let mut pattern = String::new();
    for (i, word) in words.iter().enumerate() {
        if i > 0 {
            pattern.push(' ');
        }
        match &word.glob {
            Some(glob) => pattern.push_str(glob),
            None => {
                for c in word.text.chars() {
                    if c == '\\' || is_glob_meta(c) {
                        pattern.push('\\');
                    }
                    pattern.push(c);
                }
            },
        }
    }
    pattern
}

// ---------------------------------------------------------------------------
// Path resolution helper
// ---------------------------------------------------------------------------

/// Resolve a possibly-relative path against the current working directory.
pub fn resolve_path(cwd: &str, input: &str) -> String {
    let raw = if input.starts_with('/') {
        input.to_string()
    } else if cwd == "/" {
        format!("/{input}")
    } else {
        format!("{cwd}/{input}")
    };

    let mut parts: Vec<&str> = Vec::new();
    for component in raw.split('/') {
        match component {
            "" | "." => {},
            ".." => {
                parts.pop();
            },
            other => parts.push(other),
        }
    }

    if parts.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", parts.join("/"))
    }
}
