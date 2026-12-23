//! Expansion of a simple command into words, on [`CommandRegistry`].
//!
//! Order, per simple command:
//!
//! 1. history (`!!`, `!n`; whole line, at the top of `execute`),
//! 2. alias substitution of the unquoted first word (raw text, one level),
//! 3. one left-to-right pass of [`split_words`] doing quote removal and
//!    `$VAR` / `${VAR}` / `$?` / `$#` / `$(...)` substitution. A value is
//!    inserted *as word text*: unquoted it is split into fields on
//!    whitespace, quoted it is kept whole, and in neither case is it
//!    parsed again (quotes, `$`, `\` and `;` in a value are plain
//!    characters; `$(echo '$HOME')` yields `$HOME`, not the variable),
//! 4. brace expansion of plain unquoted words, then pathname (glob)
//!    expansion of words holding an unquoted `*` / `?` / `[` (see
//!    [`expand_words`]).

use std::collections::HashMap;

use oasis_types::error::{OasisError, Result};

use crate::arith;
use crate::cmd_helpers::error_text;
use crate::expander::{GlobPattern, Word, case_glob, expand_braces, expand_words, split_words};
use crate::heredoc::{EXPAND_MARK, quoted_word_end};
use crate::nesting::Nesting;
use crate::pipeline::capture_text;
use crate::registry::CommandRegistry;
use crate::types::{CommandOutput, Environment, MAX_EXPANDED_LEN};

/// The error for an expansion over [`MAX_EXPANDED_LEN`].
pub(crate) fn expansion_too_long() -> OasisError {
    OasisError::Command(format!("expansion too long (over {MAX_EXPANDED_LEN} bytes)").into())
}

/// Index just past the construct `nesting` starts inside of, when its text
/// starts at `chars[start]`; `None` when it is unclosed.
fn closing_index(mut nesting: Nesting, chars: &[char], start: usize) -> Option<usize> {
    (start..chars.len()).find_map(|j| {
        nesting.feed(chars[j], chars.get(j + 1).copied());
        nesting.at_top().then_some(j + 1)
    })
}

/// Which expansion starts at some index, and where it ends.
enum Dollar {
    /// `$NAME`, `${NAME}`, `$?`, `$#`, `$@`, `$*`, `$$`, `$0`..`$9`.
    Var(String),
    /// Any `${...}` form beyond the plain `${NAME}`.
    Param(ParamExpr),
    /// `$(...)` or `` `...` ``: the inner command text.
    Subst(String),
    /// `$((...))`: the inner expression.
    Arith(String),
}

/// A `${NAME<op>...}`. `quoted`: the expansion is inside double quotes, so
/// its words are double-quoted text (`"${X:-it's}"`).
struct ParamExpr {
    name: String,
    op: ParamOp,
    quoted: bool,
}

/// The operator of a [`ParamExpr`]. `colon`: an empty value counts as unset.
enum ParamOp {
    /// `${NAME:-WORD}` / `${NAME-WORD}`.
    Default { word: String, colon: bool },
    /// `${NAME:=WORD}` / `${NAME=WORD}`: like `Default`, and assigns.
    Assign { word: String, colon: bool },
    /// `${NAME:+WORD}` / `${NAME+WORD}`: `WORD` when set.
    Alternate { word: String, colon: bool },
    /// `${NAME:?WORD}` / `${NAME?WORD}`: an error saying `WORD` when unset.
    Require { word: String, colon: bool },
    /// `${#NAME}`: the length of the value in characters.
    Length,
    /// `${NAME#PAT}` / `${NAME##PAT}`, or `%` / `%%` for `suffix`.
    Strip {
        pattern: String,
        suffix: bool,
        longest: bool,
    },
    /// `${NAME/PAT/WITH}` (`//`: every match, `/#` / `/%`: at an end).
    Replace {
        pattern: String,
        with: String,
        place: ReplacePlace,
    },
    /// `${NAME:OFFSET[:LENGTH]}` (arithmetic expressions).
    Substring {
        offset: String,
        length: Option<String>,
    },
    /// `${NAME^}` / `${NAME^^}`, or `,` / `,,` for lower case.
    Case { upper: bool, all: bool },
    /// Anything else: a "bad substitution" error (the whole body).
    Bad(String),
}

/// What blanks do in [`CommandRegistry::expand_words_with`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fields {
    /// Those in the text and in unquoted expansions separate words.
    Split,
    /// Those in the text do; an expansion stays whole.
    Whole,
    /// None do: the text is the pattern or word of a `${...}`
    /// (`${X%% *}`, `${X//,/ }`).
    Text,
}

/// Which matches a `${NAME/PAT/WITH}` replaces.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ReplacePlace {
    First,
    All,
    Start,
    End,
}

/// Whether `name` is a valid shell variable name (or a special parameter).
pub(crate) fn is_param_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some('?' | '#' | '@' | '*' | '$') => name.len() == 1,
        Some(c) if c.is_ascii_digit() => chars.all(|c| c.is_ascii_digit()),
        Some(c) if c.is_alphabetic() || c == '_' => chars.all(|c| c.is_alphanumeric() || c == '_'),
        _ => false,
    }
}

/// Split `text` at the first unquoted, unnested `sep`.
fn split_plain(text: &str, sep: char) -> (&str, Option<&str>) {
    // The pieces are inside `${...}`: only quoting and nesting matter.
    let mut nesting = Nesting::in_parameter(false);
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let plain = nesting.at_parameter_level();
        nesting.feed(c, chars.peek().map(|&(_, c)| c));
        if c == sep && plain {
            return (&text[..i], Some(&text[i + c.len_utf8()..]));
        }
    }
    (text, None)
}

/// Parse the body of a `${...}` (`quoted`: inside double quotes).
fn parse_braced(body: &str, quoted: bool) -> Dollar {
    if is_param_name(body) {
        return Dollar::Var(body.to_string());
    }
    let expr = |name: &str, op| {
        Dollar::Param(ParamExpr {
            name: name.to_string(),
            op,
            quoted,
        })
    };
    if let Some(name) = body.strip_prefix('#')
        && is_param_name(name)
    {
        return expr(name, ParamOp::Length);
    }
    let name_end = body
        .char_indices()
        .find(|&(_, c)| !(c.is_alphanumeric() || c == '_'))
        .map_or(body.len(), |(i, _)| i);
    // `${@:-x}` / `${*#x}`: the special parameters are one character.
    let name_end = if name_end == 0 && body.starts_with(['?', '@', '*']) {
        1
    } else {
        name_end
    };
    let (name, rest) = body.split_at(name_end);
    match is_param_name(name).then(|| parse_param_op(rest)).flatten() {
        Some(op) => expr(name, op),
        None => expr(name, ParamOp::Bad(body.to_string())),
    }
}

/// The operator `rest` (the text after the name) of a `${NAME...}`.
fn parse_param_op(rest: &str) -> Option<ParamOp> {
    let (colon, op_rest) = match rest.strip_prefix(':') {
        Some(r) => (true, r),
        None => (false, rest),
    };
    let mut it = op_rest.chars();
    let op = it.next()?;
    let word = it.as_str().to_string();
    match op {
        '-' => return Some(ParamOp::Default { word, colon }),
        '=' => return Some(ParamOp::Assign { word, colon }),
        '+' => return Some(ParamOp::Alternate { word, colon }),
        '?' => return Some(ParamOp::Require { word, colon }),
        _ if colon => {
            let (offset, length) = split_plain(op_rest, ':');
            return Some(ParamOp::Substring {
                offset: offset.to_string(),
                length: length.map(str::to_string),
            });
        },
        _ => {},
    }
    // A doubled operator character is its "longest" / "all" form.
    let doubled = word.strip_prefix(op).map(str::to_string);
    let twice = doubled.is_some();
    match op {
        '#' | '%' => Some(ParamOp::Strip {
            pattern: doubled.unwrap_or(word),
            suffix: op == '%',
            longest: twice,
        }),
        '^' | ',' if doubled.as_deref().unwrap_or(&word).is_empty() => Some(ParamOp::Case {
            upper: op == '^',
            all: twice,
        }),
        '/' => {
            let text = doubled.unwrap_or(word);
            let (place, text) = match text.chars().next() {
                _ if twice => (ReplacePlace::All, text.as_str()),
                Some('#') => (ReplacePlace::Start, &text[1..]),
                Some('%') => (ReplacePlace::End, &text[1..]),
                _ => (ReplacePlace::First, text.as_str()),
            };
            let (pattern, with) = split_plain(text, '/');
            Some(ParamOp::Replace {
                pattern: pattern.to_string(),
                with: with.unwrap_or("").to_string(),
                place,
            })
        },
        _ => None,
    }
}

/// Parse the expansion starting at the `$` or backtick at `chars[i]`
/// (`in_double`: inside double quotes). Returns it and the index just past
/// it, or `None` for a literal character.
fn parse_dollar(chars: &[char], i: usize, in_double: bool) -> Option<(Dollar, usize)> {
    if chars[i] == '`' {
        return parse_backticks(chars, i);
    }
    match *chars.get(i + 1)? {
        c @ ('?' | '#' | '@' | '*' | '$') => Some((Dollar::Var(c.to_string()), i + 2)),
        // `$1x` is `${1}x`: positional names are one digit.
        c if c.is_ascii_digit() => Some((Dollar::Var(c.to_string()), i + 2)),
        '{' => {
            let end = closing_index(Nesting::in_parameter(in_double), chars, i + 2)?;
            let body: String = chars[i + 2..end - 1].iter().collect();
            Some((parse_braced(&body, in_double), end))
        },
        '(' => {
            let arith = chars.get(i + 2) == Some(&'(');
            let end = closing_index(Nesting::in_substitution(arith), chars, i + 2)?;
            // `$((...))` only when the second `(` closes just before the
            // last `)`; `$((a); b)` runs a subshell.
            if arith && closing_index(Nesting::in_substitution(true), chars, i + 3) == Some(end - 1)
            {
                let inner = chars[i + 3..end - 2].iter().collect();
                return Some((Dollar::Arith(inner), end));
            }
            let inner = chars[i + 2..end - 1].iter().collect();
            Some((Dollar::Subst(inner), end))
        },
        c if c.is_alphabetic() || c == '_' => {
            let end = chars[i + 1..]
                .iter()
                .position(|&c| !(c.is_alphanumeric() || c == '_'))
                .map_or(chars.len(), |n| i + 1 + n);
            Some((Dollar::Var(chars[i + 1..end].iter().collect()), end))
        },
        _ => None,
    }
}

/// `` `...` `` at `chars[i]`: like `$(...)`, with `` \` ``, `\\` and `\$`
/// unescaped first.
fn parse_backticks(chars: &[char], i: usize) -> Option<(Dollar, usize)> {
    let mut inner = String::new();
    let mut j = i + 1;
    loop {
        match *chars.get(j)? {
            '`' => return Some((Dollar::Subst(inner), j + 1)),
            '\\' if matches!(chars.get(j + 1), Some('`' | '\\' | '$')) => {
                inner.push(chars[j + 1]);
                j += 2;
            },
            c => {
                inner.push(c);
                j += 1;
            },
        }
    }
}

/// Index just past the expansion starting at the `$` or backtick at
/// `chars[i]`, as inside double quotes, or `None` for a literal character.
pub(crate) fn dollar_end(chars: &[char], i: usize) -> Option<usize> {
    parse_dollar(chars, i, true).map(|(_, end)| end)
}

/// The plain parameter (`$NAME` / `${NAME}`) at the `$` at `chars[i]` and
/// the index past it; `None` for operator forms, `$(...)` and a literal
/// `$`.
pub(crate) fn plain_parameter(chars: &[char], i: usize) -> Option<(String, usize)> {
    match parse_dollar(chars, i, true)? {
        (Dollar::Var(name), end) => Some((name, end)),
        _ => None,
    }
}

/// The shell's variables as [`arith::eval`] sees them.
struct ArithVars<'a>(&'a CommandRegistry, &'a str);

impl arith::Variables for ArithVars<'_> {
    fn get(&self, name: &str) -> Option<String> {
        Some(self.0.var_value(name, self.1))
    }

    fn set(&mut self, name: &str, value: i64) -> std::result::Result<(), String> {
        self.0
            .assign_variable(name, &value.to_string())
            .map_err(|e| e.to_string())
    }
}

impl CommandRegistry {
    /// Expand `input` (one simple command, or a `for` / `case` word list)
    /// into words: quote removal plus variable and `$(...)` substitution in
    /// one pass. No alias, brace or glob expansion (see
    /// [`expand_args`](Self::expand_args)). Fails when the words would
    /// exceed 256 KiB.
    #[inline(never)]
    pub(crate) fn expand_words_of(
        &self,
        input: &str,
        env: &mut Environment<'_>,
    ) -> Result<Vec<Word>> {
        self.expand_words_with(input, env, Fields::Split)
    }

    /// The `case` word: expanded like [`expand_words_of`](Self::expand_words_of)
    /// but with no field splitting (`X='a  b'; case $X` sees `a  b`) and
    /// no globbing; its words are joined with a space.
    pub(crate) fn expand_case_word(
        &self,
        input: &str,
        env: &mut Environment<'_>,
    ) -> Result<String> {
        let words = self.expand_words_with(input, env, Fields::Whole)?;
        Ok(words
            .into_iter()
            .map(|w| w.text)
            .collect::<Vec<_>>()
            .join(" "))
    }

    /// The words of `input`, expanded but neither split nor globbed.
    pub(crate) fn expand_unsplit(
        &self,
        input: &str,
        env: &mut Environment<'_>,
    ) -> Result<Vec<Word>> {
        self.expand_words_with(input, env, Fields::Whole)
    }

    /// [`expand_words_of`](Self::expand_words_of), with a choice of what
    /// blanks do.
    fn expand_words_with(
        &self,
        input: &str,
        env: &mut Environment<'_>,
        fields: Fields,
    ) -> Result<Vec<Word>> {
        let home = self.get_variable("HOME").filter(|h| !h.is_empty());
        let keep_blanks = fields == Fields::Text;
        split_words(
            input,
            home.as_deref(),
            keep_blanks,
            &mut |chars, i, in_double, out| {
                let Some((dollar, end)) = parse_dollar(chars, i, in_double) else {
                    return Ok(None);
                };
                let whole = in_double || fields != Fields::Split;
                match dollar {
                    // `"$@"`: one word per positional parameter.
                    Dollar::Var(name) if name == "@" && in_double => {
                        out.push_quoted_fields(&self.positional_params());
                    },
                    Dollar::Var(name) if name == "RANDOM" => {
                        out.push_expansion(&self.random_value(env), whole);
                    },
                    Dollar::Var(name) => {
                        out.push_expansion(&self.var_value(&name, &env.cwd), whole)
                    },
                    Dollar::Arith(expr) => {
                        let value = self.arithmetic(&expr, env)?;
                        out.push_expansion(&value.to_string(), whole);
                    },
                    Dollar::Param(expr) if !whole && self.takes_word(&expr) => {
                        // `${X:-"a b" c}`: the quoting in the word counts.
                        let (ParamOp::Default { word, .. } | ParamOp::Alternate { word, .. }) =
                            expr.op
                        else {
                            return Ok(Some(end));
                        };
                        out.push_words(self.expand_words_of(&word, env)?);
                    },
                    Dollar::Param(expr) => {
                        let value = self.param_value(expr, env)?;
                        out.push_expansion(&value, whole);
                    },
                    Dollar::Subst(inner) => {
                        let text = self.substitute(&inner, env);
                        out.push_expansion(text.trim_end_matches('\n'), whole);
                    },
                }
                if out.len() > MAX_EXPANDED_LEN {
                    return Err(expansion_too_long());
                }
                Ok(Some(end))
            },
        )
    }

    /// Fully expand a simple command's text into argument strings: the
    /// alias of the first word, [`expand_words_of`](Self::expand_words_of),
    /// then braces and globs.
    pub(crate) fn expand_args(
        &self,
        input: &str,
        env: &mut Environment<'_>,
    ) -> Result<Vec<String>> {
        let aliased = self.apply_alias(input);
        let braced = expand_braces(aliased.as_deref().unwrap_or(input));
        let words = self.expand_words_of(&braced, env)?;
        Ok(expand_words(words, env.vfs, &env.cwd))
    }

    /// Run the body of a `$(...)` in a subshell and return what it printed
    /// (not its errors, which are shown). The pipeline's stdin is not
    /// visible to the inner command.
    fn substitute(&self, inner: &str, env: &mut Environment<'_>) -> String {
        let stdin = env.stdin.take();
        let (result, mut errors) =
            self.with_error_sink(|| self.in_subshell(env, |env| self.execute(inner, env)));
        let text = match result {
            Ok(out) => capture_text(&out),
            Err(e) => {
                errors = crate::redirect::join_lines(errors, &format!("error: {}", error_text(&e)));
                String::new()
            },
        };
        if !errors.is_empty()
            && let Some(CommandOutput::Text(errors)) = self.emit_error(errors)
        {
            let mut pending = self.pending_errors.borrow_mut();
            *pending = crate::redirect::join_lines(std::mem::take(&mut pending), &errors);
        }
        env.stdin = stdin;
        text
    }

    /// `$1`..`$n` (`n` = `$#`).
    pub(crate) fn positional_params(&self) -> Vec<String> {
        let vars = self.variables.borrow();
        positional(&vars)
    }

    /// Whether parameter `name` is unset (`colon`: or empty).
    fn param_missing(&self, name: &str, colon: bool) -> bool {
        match name {
            "?" | "#" | "$" | "CWD" => false,
            "@" | "*" => self.positional_params().is_empty(),
            _ => {
                let vars = self.variables.borrow();
                vars.get(name).is_none_or(|v| colon && v.is_empty())
            },
        }
    }

    /// Whether `expr` stands for its word: `${NAME:-WORD}` with `NAME`
    /// unset, `${NAME:+WORD}` with it set.
    fn takes_word(&self, expr: &ParamExpr) -> bool {
        match expr.op {
            ParamOp::Default { colon, .. } => self.param_missing(&expr.name, colon),
            ParamOp::Alternate { colon, .. } => !self.param_missing(&expr.name, colon),
            _ => false,
        }
    }

    /// The value of a `${...}` operator form.
    #[inline(never)]
    fn param_value(&self, expr: ParamExpr, env: &mut Environment<'_>) -> Result<String> {
        let ParamExpr { name, op, quoted } = expr;
        let missing = |colon: bool| self.param_missing(&name, colon);
        let value = |env: &Environment<'_>| self.var_value(&name, &env.cwd);
        match op {
            ParamOp::Length => {
                if matches!(name.as_str(), "@" | "*") {
                    return Ok(self.positional_params().len().to_string());
                }
                Ok(value(env).chars().count().to_string())
            },
            ParamOp::Default { word, colon } if missing(colon) => {
                self.expand_param_word(&word, quoted, env)
            },
            ParamOp::Alternate { word, colon } if !missing(colon) => {
                self.expand_param_word(&word, quoted, env)
            },
            ParamOp::Alternate { .. } => Ok(String::new()),
            ParamOp::Assign { word, colon } if missing(colon) => {
                if !name.starts_with(|c: char| c.is_alphabetic() || c == '_') {
                    return Err(OasisError::Command(
                        format!("${{{name}}}: cannot assign in this way").into(),
                    ));
                }
                let value = self.expand_param_word(&word, quoted, env)?;
                self.assign_variable(&name, &value)?;
                Ok(value)
            },
            ParamOp::Require { word, colon } if missing(colon) => {
                let message = self.expand_param_word(&word, quoted, env)?;
                let message = if message.is_empty() {
                    "parameter not set"
                } else {
                    &message
                };
                Err(OasisError::Command(format!("{name}: {message}").into()))
            },
            ParamOp::Default { .. } | ParamOp::Assign { .. } | ParamOp::Require { .. } => {
                Ok(value(env))
            },
            ParamOp::Strip {
                pattern,
                suffix,
                longest,
            } => {
                let pattern = self.expand_pattern(&pattern, env)?;
                pattern
                    .strip(&value(env), suffix, longest)
                    .map_err(|e| OasisError::Command(format!("{name}: {e}").into()))
            },
            ParamOp::Replace {
                pattern,
                with,
                place,
            } => {
                let pattern = self.expand_pattern(&pattern, env)?;
                let with = self.expand_param_word(&with, quoted, env)?;
                let text = value(env);
                match place {
                    ReplacePlace::First => pattern.replace(&text, &with, false),
                    ReplacePlace::All => pattern.replace(&text, &with, true),
                    ReplacePlace::Start => pattern.replace_end(&text, &with, false),
                    ReplacePlace::End => pattern.replace_end(&text, &with, true),
                }
                .map_err(|e| OasisError::Command(format!("{name}: {e}").into()))
            },
            ParamOp::Substring { offset, length } => {
                let offset = self.arithmetic(&offset, env)?;
                let length = match length {
                    Some(l) => Some(self.arithmetic(&l, env)?),
                    None => None,
                };
                substring(&value(env), offset, length)
                    .map_err(|e| OasisError::Command(format!("{name}: {e}").into()))
            },
            ParamOp::Case { upper, all } => {
                let text = value(env);
                let split = if all {
                    text.len()
                } else {
                    text.chars().next().map_or(0, char::len_utf8)
                };
                let (head, tail) = text.split_at(split);
                let head = if upper {
                    head.to_uppercase()
                } else {
                    head.to_lowercase()
                };
                Ok(head + tail)
            },
            ParamOp::Bad(body) => Err(OasisError::Command(
                format!("${{{body}}}: bad substitution").into(),
            )),
        }
    }

    /// Evaluate the text of a `$((...))`: `$NAME` and `$(...)` in it are
    /// substituted first, then plain names are variables.
    #[inline(never)]
    pub(crate) fn arithmetic(&self, expr: &str, env: &mut Environment<'_>) -> Result<i64> {
        let text = if expr.contains(['$', '`', '"']) {
            std::borrow::Cow::Owned(self.expand_case_word(expr, env)?)
        } else {
            std::borrow::Cow::Borrowed(expr)
        };
        arith::eval(&text, &mut ArithVars(self, &env.cwd))
            .map_err(|e| OasisError::Command(format!("{}: {e}", text.trim()).into()))
    }

    /// The pattern word of `${NAME#PAT}` and friends: expanded like a
    /// `case` pattern, so its quoted parts are literal.
    fn expand_pattern(&self, word: &str, env: &mut Environment<'_>) -> Result<GlobPattern> {
        let words = self.expand_words_with(word, env, Fields::Text)?;
        Ok(GlobPattern::new(&case_glob(&words)))
    }

    /// `$RANDOM`: 0 to 32767, unless the user assigned it.
    fn random_value(&self, env: &Environment<'_>) -> String {
        if let Some(set) = self.get_variable("RANDOM") {
            return set;
        }
        let mut x = self.random.get();
        if x == 0 {
            x = crate::cmd_helpers::time_seed(env) | 1;
        }
        // xorshift64.
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.random.set(x);
        ((x >> 32) & 0x7fff).to_string()
    }

    /// Expand the `WORD` of `${NAME:-WORD}` into one string (`quoted`:
    /// the expansion is inside double quotes, and so is `WORD`).
    fn expand_param_word(
        &self,
        word: &str,
        quoted: bool,
        env: &mut Environment<'_>,
    ) -> Result<String> {
        let words = if quoted {
            self.expand_words_of(&format!("\"{word}\""), env)?
        } else {
            self.expand_words_with(word, env, Fields::Text)?
        };
        Ok(words
            .into_iter()
            .map(|w| w.text)
            .collect::<Vec<_>>()
            .join(" "))
    }

    /// The value of shell parameter `name` (empty when unset). `CWD` is the
    /// working directory; `?` the status of the previous command.
    pub(crate) fn var_value(&self, name: &str, cwd: &str) -> String {
        let vars = self.variables.borrow();
        resolve_var(name, &vars, cwd, self.last_exit_code.get())
    }

    /// If the first word of `cmd` is plain unquoted text naming an alias,
    /// the command with that word replaced by the alias text (expanded
    /// along with the rest of the line afterwards; one level only).
    pub(crate) fn apply_alias(&self, cmd: &str) -> Option<String> {
        self.alias_of(cmd).map(|(_, line)| line)
    }

    /// [`apply_alias`](Self::apply_alias) for an alias whose text holds
    /// shell operators (`alias ll='ls | sort'`): those must be parsed with
    /// the line, so the chain executor substitutes it before splitting
    /// pipes. Returns the alias name and the rewritten command.
    pub(crate) fn operator_alias(&self, cmd: &str) -> Option<(String, String)> {
        self.alias_of(cmd).filter(|(name, _)| {
            self.aliases
                .borrow()
                .get(name)
                .is_some_and(|text| text.contains(['|', ';', '&', '<', '>']))
        })
    }

    /// The alias naming the plain first word of `cmd` (not one being
    /// expanded right now) and `cmd` with that word replaced.
    fn alias_of(&self, cmd: &str) -> Option<(String, String)> {
        let cmd = cmd.trim_start();
        let end = cmd.find(char::is_whitespace).unwrap_or(cmd.len());
        let first = &cmd[..end];
        if first.is_empty() || first.contains(['\'', '"', '\\', '$']) {
            return None;
        }
        if self.alias_stack.borrow().iter().any(|a| a == first) {
            return None;
        }
        let aliases = self.aliases.borrow();
        let expansion = aliases.get(first)?;
        Some((first.to_string(), format!("{expansion}{}", &cmd[end..])))
    }

    /// Replace the parameter expansions (`$VAR`, `${VAR}`, `$?`, `$#`,
    /// `$1`...) in `text` with their current values, quoted so the result
    /// reads back as the same words. `$(...)` is left in place.
    ///
    /// A background job runs later, at top level; freezing its parameters
    /// when it is queued gives it the values of the moment it was started
    /// (`for i in 1 2; do echo $i & done` prints 1 and 2, not 2 twice).
    pub(crate) fn freeze_parameters(&self, text: &str, cwd: &str) -> String {
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::with_capacity(text.len());
        let (mut in_single, mut in_double) = (false, false);
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            // A here-document body is quoted text that is still expanded.
            if !in_double && !in_single && chars[i..].starts_with(&['<', '<', EXPAND_MARK]) {
                let end = quoted_word_end(&chars, i + 3);
                let word: String = chars[i + 3..end].iter().collect();
                out.extend(['<', '<', EXPAND_MARK]);
                out.push_str(&self.freeze_heredoc(&word, cwd));
                i = end;
                continue;
            }
            if in_single {
                in_single = c != '\'';
                out.push(c);
                i += 1;
                continue;
            }
            match c {
                '\'' if !in_double => in_single = true,
                '"' => in_double = !in_double,
                '\\' => {
                    out.push(c);
                    out.extend(chars.get(i + 1));
                    i += 2;
                    continue;
                },
                '$' | '`' => match parse_dollar(&chars, i, in_double) {
                    Some((Dollar::Var(name), end)) if name == "@" && in_double => {
                        // Still one word per parameter.
                        for (n, value) in self.positional_params().iter().enumerate() {
                            out.push_str(if n > 0 { "\" \"" } else { "" });
                            quote_into(&mut out, value, true);
                        }
                        i = end;
                        continue;
                    },
                    Some((Dollar::Var(name), end)) => {
                        let value = self.var_value(&name, cwd);
                        quote_into(&mut out, &value, in_double);
                        i = end;
                        continue;
                    },
                    Some((Dollar::Arith(expr), end)) => {
                        // Names in it need no `$`, so evaluate it now unless
                        // it holds something that must run with the job.
                        let frozen = self.freeze_parameters(&expr, cwd);
                        match arith::eval(&frozen, &mut ArithVars(self, cwd)) {
                            Ok(n) if !frozen.contains(['$', '`']) => out.push_str(&n.to_string()),
                            _ => out.extend(&chars[i..end]),
                        }
                        i = end;
                        continue;
                    },
                    // Operator forms and `$(...)` are left to run time.
                    Some((Dollar::Subst(_) | Dollar::Param(_), end)) => {
                        out.extend(&chars[i..end]);
                        i = end;
                        continue;
                    },
                    None => {},
                },
                _ => {},
            }
            out.push(c);
            i += 1;
        }
        out
    }

    // -- History expansion --

    /// History references: `!!` (the previous line), `!n`, `!-n` (counting
    /// back), `!text` (the last line starting with `text`) and `!$` (the
    /// last word of the previous line). They work anywhere at the start of
    /// a word, except inside single quotes and `[ ... ]` patterns.
    pub(crate) fn expand_history(&self, input: &str) -> Result<String> {
        // The lines of a pasted block or here-document are left alone.
        if !input.contains('!') || input.contains('\n') {
            return Ok(input.to_string());
        }
        let hist = self.history.borrow();
        let mut out = String::with_capacity(input.len());
        let mut in_single = false;
        let mut prev = ' ';
        let mut i = 0;
        while let Some(c) = input[i..].chars().next() {
            let rest = &input[i + c.len_utf8()..];
            if c == '\'' && prev != '\\' {
                in_single = !in_single;
            }
            let starts_word = prev.is_whitespace() || matches!(prev, ';' | '&' | '|' | '(' | '"');
            if c != '!' || in_single || !starts_word {
                out.push(c);
                prev = c;
                i += c.len_utf8();
                continue;
            }
            let word_len = rest
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, ';' | '&' | '|' | ')' | '"' | '\'')
                })
                .unwrap_or(rest.len());
            let (event, len) = if rest.starts_with('!') {
                (hist.last(), 1)
            } else if rest.starts_with('$') && word_len == 1 {
                let word = hist.last().and_then(|l| l.split_whitespace().next_back());
                let word =
                    word.ok_or_else(|| OasisError::Command("!$: no previous command".into()))?;
                out.push_str(word);
                prev = '$';
                i += 2;
                continue;
            } else {
                let word = &rest[..word_len];
                let digits = word.strip_prefix('-').unwrap_or(word);
                if word.is_empty() || word.starts_with(['=', '[']) {
                    // `! cmd`, `!=`, `[!a]`: not a history reference.
                    out.push(c);
                    prev = c;
                    i += 1;
                    continue;
                } else if let Ok(n) = digits.parse::<usize>() {
                    let index = if word.starts_with('-') {
                        hist.len().checked_sub(n)
                    } else {
                        n.checked_sub(1)
                    };
                    (index.and_then(|i| hist.get(i)), word_len)
                } else {
                    (hist.iter().rev().find(|l| l.starts_with(word)), word_len)
                }
            };
            let event = event.ok_or_else(|| {
                let name = &rest[..len.max(word_len)];
                OasisError::Command(match name {
                    "!" => "!!: no previous command".into(),
                    _ => format!("!{name}: event not found").into(),
                })
            })?;
            out.push_str(event);
            prev = '!';
            i += 1 + len;
        }
        Ok(out)
    }

    /// Test helper: expand `input` and join the words with spaces.
    #[cfg(test)]
    pub(crate) fn expand_joined(&self, input: &str, env: &mut Environment<'_>) -> Result<String> {
        let words = self.expand_words_of(input, env)?;
        Ok(words
            .into_iter()
            .map(|w| w.text)
            .collect::<Vec<_>>()
            .join(" "))
    }
}

fn resolve_var(name: &str, vars: &HashMap<String, String>, cwd: &str, last: i32) -> String {
    match name {
        "CWD" => cwd.to_string(),
        // The status of the previous command (the chain executor updates
        // `?` once a pipeline finishes).
        "?" => vars.get("?").cloned().unwrap_or_else(|| last.to_string()),
        "@" | "*" => positional(vars).join(" "),
        "#" => vars.get("#").cloned().unwrap_or_else(|| "0".to_string()),
        // There are no processes; a constant keeps `/tmp/x.$$` working.
        "$" => "1".to_string(),
        _ => vars.get(name).cloned().unwrap_or_default(),
    }
}

/// `length` characters of `text` from `offset` (negative: from the end; a
/// negative length counts from the end too).
fn substring(
    text: &str,
    offset: i64,
    length: Option<i64>,
) -> std::result::Result<String, &'static str> {
    let count = i64::try_from(text.chars().count()).unwrap_or(i64::MAX);
    let start = if offset < 0 {
        count.saturating_add(offset)
    } else {
        offset
    };
    if start < 0 || start > count {
        return Ok(String::new());
    }
    let end = match length {
        None => count,
        Some(n) if n < 0 => count.saturating_add(n),
        Some(n) => start.saturating_add(n).min(count),
    };
    if end < start {
        return Err("substring end before its start");
    }
    let (start, len) = (start as usize, (end - start) as usize);
    Ok(text.chars().skip(start).take(len).collect())
}

/// `$1`..`$n` from the variable table (`n` = `$#`).
fn positional(vars: &HashMap<String, String>) -> Vec<String> {
    let n: usize = vars.get("#").and_then(|n| n.parse().ok()).unwrap_or(0);
    (1..=n)
        .map(|i| vars.get(&i.to_string()).cloned().unwrap_or_default())
        .collect()
}

/// Append `value` to `out` so the tokenizer reads it back verbatim: inside
/// double quotes `"`, `\`, `$` and `` ` `` are escaped; unquoted, every
/// character that is not plainly literal is escaped, and whitespace becomes
/// a space: it splits fields, as the unquoted expansion would have, but a
/// line break would start a new command.
fn quote_into(out: &mut String, value: &str, in_double: bool) {
    for c in value.chars() {
        if !in_double && c.is_whitespace() {
            out.push(' ');
            continue;
        }
        let escape = if in_double {
            matches!(c, '"' | '\\' | '$' | '`')
        } else {
            !(c.is_alphanumeric()
                || matches!(c, '.' | '/' | '-' | '_' | ',' | ':' | '=' | '+' | '@' | '%'))
        };
        if escape {
            out.push('\\');
        }
        out.push(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::make_env;
    use oasis_vfs::MemoryVfs;

    #[test]
    fn parameter_operators() {
        let reg = CommandRegistry::new();
        reg.set_variable("F", "/a/b/file.tar.gz");
        reg.set_variable("E", "");
        let mut vfs = MemoryVfs::new();
        let mut env = make_env(&mut vfs);
        for (text, want) in [
            ("${F##*/}", "file.tar.gz"),
            ("${F#*/}", "a/b/file.tar.gz"),
            ("${F%.*}", "/a/b/file.tar"),
            ("${F%%.*}", "/a/b/file"),
            ("${F%/*}", "/a/b"),
            ("${F%nomatch}", "/a/b/file.tar.gz"),
            ("${F/file/dir}", "/a/b/dir.tar.gz"),
            ("${F//\\//:}", ":a:b:file.tar.gz"),
            ("${F//[a-c]}", "///file.tr.gz"),
            ("${F/#\\/a/X}", "X/b/file.tar.gz"),
            ("${F/%gz/xz}", "/a/b/file.tar.xz"),
            ("${F:1:3}", "a/b"),
            ("${F: -2}", "gz"),
            ("${F:0:-3}", "/a/b/file.tar"),
            ("${F:99}", ""),
            ("${F^^}", "/A/B/FILE.TAR.GZ"),
            ("${#F}", "16"),
            ("${E:-x}${E-y}", "x"),
            ("${F:+set}${E:+no}", "set"),
            ("$((1 + ${#F} * 2))", "33"),
            ("\"${F##*/}\"", "file.tar.gz"),
        ] {
            assert_eq!(reg.expand_joined(text, &mut env).unwrap(), want, "{text}");
        }
        for bad in ["${E:?is empty}", "${F!}", "${F:2:-99}", "$((1/0))", "${}"] {
            assert!(reg.expand_joined(bad, &mut env).is_err(), "{bad}");
        }
    }

    #[test]
    fn unquoted_value_is_field_split_quoted_is_not() {
        let reg = CommandRegistry::new();
        reg.set_variable("V", "a  b");
        let mut vfs = MemoryVfs::new();
        let mut env = make_env(&mut vfs);
        let words = reg.expand_words_of("x $V \"$V\"", &mut env).unwrap();
        let texts: Vec<_> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["x", "a", "b", "a  b"]);
    }

    #[test]
    fn values_are_not_reparsed() {
        let reg = CommandRegistry::new();
        reg.set_variable("Q", "'it''s' \"x\" \\n $HOME ;");
        let mut vfs = MemoryVfs::new();
        let mut env = make_env(&mut vfs);
        let words = reg.expand_words_of("$Q", &mut env).unwrap();
        let texts: Vec<_> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["'it''s'", "\"x\"", "\\n", "$HOME", ";"]);
    }

    #[test]
    fn empty_unquoted_expansion_vanishes_quoted_stays() {
        let reg = CommandRegistry::new();
        let mut vfs = MemoryVfs::new();
        let mut env = make_env(&mut vfs);
        assert!(reg.expand_words_of("$NOPE", &mut env).unwrap().is_empty());
        let words = reg.expand_words_of("\"$NOPE\"", &mut env).unwrap();
        assert_eq!(words.len(), 1);
        assert_eq!(words[0].text, "");
    }

    #[test]
    fn freeze_parameters_quotes_values() {
        let reg = CommandRegistry::new();
        reg.set_variable("X", "a b;c");
        let frozen = reg.freeze_parameters("echo $X \"$X\" '$X' $(echo $X)", "/");
        assert_eq!(frozen, "echo a b\\;c \"a b;c\" '$X' $(echo $X)");
    }

    #[test]
    fn alias_applies_to_plain_first_word_only() {
        let reg = CommandRegistry::new();
        reg.set_alias("ll", "ls -l");
        assert_eq!(reg.apply_alias("ll /tmp").as_deref(), Some("ls -l /tmp"));
        assert_eq!(reg.apply_alias("'ll' /tmp"), None);
        assert_eq!(reg.apply_alias("echo ll"), None);
    }
}
