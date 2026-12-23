//! The shell's one lexical scanner: which characters of a text sit at the
//! top level (where `;`, `|`, `>`, a blank or a keyword means something)
//! and which are inside quotes, `$( ... )`, `( ... )`, `{ ... }`, `${ ... }`,
//! `` `...` `` or `[[ ... ]]`.
//!
//! Every splitter (statements, chains, pipes, redirections, assignments,
//! the ends of `$(` and `${`) feeds its characters through [`Nesting`], so
//! they cannot disagree about where a construct ends: `"$(echo "a;b")"` is
//! one word for all of them.

/// What a character is inside of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ctx {
    /// `'...'`.
    Single,
    /// `"..."`.
    Double,
    /// `( ... )` or `$( ... )` holding commands.
    Commands,
    /// `$(( ... ))` / `(( ... ))`, or a parenthesis inside one.
    Arith,
    /// `{ ... }`: a function body or command group.
    Body,
    /// `${ ... }`; `quoted`: inside double quotes, where `'` is literal.
    Param { quoted: bool },
    /// `` `...` ``.
    Backtick,
    /// `[[ ... ]]`.
    Cond,
    /// `case ... esac` directly inside `( ... )` or `$( ... )`, where the
    /// `)` of a pattern must not end those.
    Case,
}

/// Where one character sits (see [`Nesting::feed`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Class {
    /// Plain text at the top level.
    Top,
    /// Inside a construct, or part of the quoting / bracketing itself.
    Nested,
    /// Part of a top-level `#` comment.
    Comment,
}

/// Longest word [`Nesting`] needs to recognize (`function`), plus one.
const WORD_CAP: usize = 9;

/// The scanner state. Feed it a text character by character.
#[derive(Debug, Clone)]
pub(crate) struct Nesting {
    stack: Vec<Ctx>,
    escaped: bool,
    comment: bool,
    /// The previous character was an unescaped `$`.
    dollar: bool,
    /// The current word is where a command name goes.
    command: bool,
    /// The current word is the name after `function`.
    function: bool,
    /// A `{` here opens a function body even without a blank after it.
    body_next: bool,
    /// The start of the current word (capped at [`WORD_CAP`] characters).
    word: String,
}

impl Default for Nesting {
    fn default() -> Self {
        Self::new()
    }
}

impl Nesting {
    /// A scanner at the start of a command line.
    pub(crate) fn new() -> Self {
        Self {
            stack: Vec::new(),
            escaped: false,
            comment: false,
            dollar: false,
            command: true,
            function: false,
            body_next: false,
            word: String::new(),
        }
    }

    /// A scanner for a list of words, none of them a command name.
    pub(crate) fn of_words() -> Self {
        Self {
            command: false,
            ..Self::new()
        }
    }

    fn inside(ctx: Ctx) -> Self {
        let mut n = Self::new();
        n.stack.push(ctx);
        n
    }

    /// A scanner just past a `$(` (`arith`: past the first parenthesis of
    /// a `$((`).
    pub(crate) fn in_substitution(arith: bool) -> Self {
        Self::inside(if arith { Ctx::Arith } else { Ctx::Commands })
    }

    /// A scanner just past a `${` (`quoted`: inside double quotes).
    pub(crate) fn in_parameter(quoted: bool) -> Self {
        Self::inside(Ctx::Param { quoted })
    }

    /// A scanner just past the `(` of a subshell or the `{` of a group.
    pub(crate) fn in_group(subshell: bool) -> Self {
        Self::inside(if subshell { Ctx::Commands } else { Ctx::Body })
    }

    /// The next character is plain top-level text: not escaped, quoted or
    /// commented out.
    pub(crate) fn at_plain_top(&self) -> bool {
        self.at_top() && !self.escaped && !self.comment
    }

    /// No construct is open.
    pub(crate) fn at_top(&self) -> bool {
        self.stack.is_empty()
    }

    /// Directly inside the `${` this scanner started in.
    pub(crate) fn at_parameter_level(&self) -> bool {
        matches!(self.stack[..], [Ctx::Param { .. }]) && !self.escaped
    }

    /// A quote is open.
    pub(crate) fn in_quotes(&self) -> bool {
        self.stack
            .iter()
            .any(|c| matches!(c, Ctx::Single | Ctx::Double))
    }

    /// A `( ... )` or `{ ... }` holding commands is open (and no quote).
    pub(crate) fn in_commands(&self) -> bool {
        !self.in_quotes()
            && self
                .stack
                .iter()
                .any(|c| matches!(c, Ctx::Commands | Ctx::Body))
    }

    fn open(&mut self, ctx: Ctx) {
        self.stack.push(ctx);
        self.word.clear();
        self.command = matches!(ctx, Ctx::Commands | Ctx::Body | Ctx::Backtick);
        self.body_next = false;
    }

    fn close(&mut self) {
        self.stack.pop();
        // What was closed is part of a word that names no keyword.
        self.word.clear();
        self.word.push('$');
        self.command = false;
    }

    /// The word being scanned is an `esac` closing a `case`.
    fn at_esac(&self) -> bool {
        self.command && self.word == "esac"
    }

    fn push_word(&mut self, c: char) {
        if self.word.len() < WORD_CAP {
            self.word.push(c);
        }
    }

    /// A blank or operator ended the current word.
    fn end_word(&mut self) {
        if !self.word.is_empty() {
            self.body_next = std::mem::take(&mut self.function);
            self.function = self.command && self.word == "function";
            self.command = match self.word.as_str() {
                "if" | "then" | "else" | "elif" | "while" | "until" | "do" | "!" => self.command,
                _ => false,
            };
            self.word.clear();
        }
    }

    /// Scan `c` (`next` is the character after it).
    pub(crate) fn feed(&mut self, c: char, next: Option<char>) -> Class {
        if self.escaped {
            self.escaped = false;
            self.push_word(c);
            return Class::Nested;
        }
        if self.comment {
            if c != '\n' {
                return if self.at_top() {
                    Class::Comment
                } else {
                    Class::Nested
                };
            }
            self.comment = false;
        }
        let top = self.stack.last().copied();
        if top == Some(Ctx::Single) {
            if c == '\'' {
                self.stack.pop();
            }
            return Class::Nested;
        }
        if c == '\\' {
            self.escaped = true;
            self.dollar = false;
            self.push_word(c);
            return Class::Nested;
        }
        let after_dollar = std::mem::replace(&mut self.dollar, c == '$');
        // `$(`, `${` and backticks work inside double quotes too.
        if after_dollar && c == '(' {
            self.open(if next == Some('(') {
                Ctx::Arith
            } else {
                Ctx::Commands
            });
            return Class::Nested;
        }
        if after_dollar && c == '{' {
            let quoted = matches!(top, Some(Ctx::Double | Ctx::Param { quoted: true }));
            self.open(Ctx::Param { quoted });
            return Class::Nested;
        }
        if c == '`' {
            match self.stack.iter().rposition(|&c| c == Ctx::Backtick) {
                Some(i) => {
                    self.stack.truncate(i + 1);
                    self.close();
                },
                None => self.open(Ctx::Backtick),
            }
            return Class::Nested;
        }
        if top == Some(Ctx::Case) && c == ')' && self.at_esac() {
            self.close();
            return self.feed(c, next);
        }
        match (top, c) {
            (Some(Ctx::Double), '"') => {
                self.stack.pop();
                return Class::Nested;
            },
            (Some(Ctx::Double), _) => return Class::Nested,
            (Some(Ctx::Param { quoted: true }), '\'') => return Class::Nested,
            (_, '\'' | '"') => {
                self.push_word(c);
                self.stack
                    .push(if c == '"' { Ctx::Double } else { Ctx::Single });
                return Class::Nested;
            },
            (Some(Ctx::Param { quoted }), '{') => {
                self.open(Ctx::Param { quoted });
                return Class::Nested;
            },
            (Some(Ctx::Param { .. } | Ctx::Body), '}') => {
                self.close();
                return Class::Nested;
            },
            (Some(Ctx::Param { .. }), _) => return Class::Nested,
            (Some(Ctx::Arith), '(') => {
                self.open(Ctx::Arith);
                return Class::Nested;
            },
            (Some(Ctx::Arith | Ctx::Commands), ')') => {
                self.close();
                return Class::Nested;
            },
            (Some(Ctx::Arith), _) => return Class::Nested,
            _ => {},
        }
        self.feed_command_text(c, next, top)
    }

    /// `c` in text made of commands: the top level, `( ... )`, `{ ... }`,
    /// backticks or `[[ ... ]]`.
    fn feed_command_text(&mut self, c: char, next: Option<char>, top: Option<Ctx>) -> Class {
        let class = if self.at_top() {
            Class::Top
        } else {
            Class::Nested
        };
        if top == Some(Ctx::Cond) {
            if self.word == "]]" && (c.is_whitespace() || matches!(c, ';' | '&' | '|' | ')')) {
                self.close();
                return self.feed(c, next);
            }
            if c.is_whitespace() {
                self.word.clear();
            } else {
                self.push_word(c);
            }
            return class;
        }
        if top == Some(Ctx::Case)
            && (c.is_whitespace() || matches!(c, ';' | '&' | '|' | '<' | '>'))
            && self.at_esac()
        {
            self.close();
            return self.feed(c, next);
        }
        let word_start = self.word.is_empty();
        match c {
            '\n' | ';' | '&' | '|' => {
                self.word.clear();
                self.command = true;
                self.body_next = false;
            },

            c if c.is_whitespace() => {
                if self.command && self.word == "[[" {
                    self.open(Ctx::Cond);
                } else if self.command
                    && self.word == "case"
                    && matches!(top, Some(Ctx::Commands | Ctx::Case))
                {
                    self.open(Ctx::Case);
                } else {
                    self.end_word();
                }
            },
            '#' if word_start => {
                self.comment = true;
                return if class == Class::Top {
                    Class::Comment
                } else {
                    class
                };
            },
            '(' if matches!(top, Some(Ctx::Commands | Ctx::Case))
                || (self.command && word_start) =>
            {
                self.open(if next == Some('(') && self.command && word_start {
                    Ctx::Arith
                } else {
                    Ctx::Commands
                });
                return Class::Nested;
            },
            // A `case` pattern's end, or the `()` of a function: a command
            // (or the function's `{`) follows.
            ')' => {
                self.word.clear();
                self.command = true;
                self.body_next = true;
            },
            '{' if word_start
                && (self.body_next || self.command && next.is_none_or(char::is_whitespace))
                || self.stack.contains(&Ctx::Body) =>
            {
                self.open(Ctx::Body);
                return Class::Nested;
            },
            c => self.push_word(c),
        }
        class
    }
}

/// The byte offset in `text` where the construct `n` starts inside of
/// ends (just past its closing character), or `None` when it stays open.
pub(crate) fn closing_offset(mut n: Nesting, text: &str) -> Option<usize> {
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        n.feed(c, chars.peek().map(|&(_, c)| c));
        if n.at_top() {
            return Some(i + c.len_utf8());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text` with every character that is not top-level replaced by `.`
    /// (comments by `#`).
    fn map(text: &str) -> String {
        let mut n = Nesting::new();
        let mut chars = text.chars().peekable();
        let mut out = String::new();
        while let Some(c) = chars.next() {
            out.push(match n.feed(c, chars.peek().copied()) {
                Class::Top => c,
                Class::Nested => '.',
                Class::Comment => '#',
            });
        }
        out
    }

    #[test]
    fn quotes_and_substitutions_nest() {
        assert_eq!(map("a 'b;c' d"), "a ..... d");
        assert_eq!(
            map(r#"x "$(echo "a;b" | c)" ; y"#),
            "x ................... ; y"
        );
        assert_eq!(map("a $((1 + (2|3))) | b"), "a $............. | b");
        assert_eq!(map("a ${X:-;} ; b"), "a $...... ; b");
        assert_eq!(map(r#""${X:-it's}" ; b"#), "............ ; b");
        assert_eq!(map("a `b | c` | d"), "a ....... | d");
        assert_eq!(map(r"a \; b"), "a .. b");
    }

    #[test]
    fn groups_subshells_and_conditions_nest_in_command_position() {
        assert_eq!(map("(a; b) | c"), "...... | c");
        assert_eq!(map("if (a; b); then c"), "if ......; then c");
        assert_eq!(map("{ a; echo {b,c}; } | d"), ".................. | d");
        assert_eq!(map("f() { a; b; }; c"), "f() .........; c");
        assert_eq!(map("function f {a; b}; c"), "function f ......; c");
        assert_eq!(map("[[ a && b < c ]] && d"), "[[ ............. && d");
        // Elsewhere the same characters are plain text.
        assert_eq!(map("echo ( ; b"), "echo ( ; b");
        assert_eq!(map("xargs -I {} ; b"), "xargs -I {} ; b");
        assert_eq!(map("echo {a,b} ; c"), "echo {a,b} ; c");
    }

    #[test]
    fn comments_end_with_the_line_and_hide_quotes() {
        assert_eq!(map("a # it's\nb"), "a ######\nb");
        assert_eq!(map("a#b $# ; c"), "a#b $# ; c");
        assert_eq!(map("f() { a # it's\n}; b"), "f() ............; b");
    }

    #[test]
    fn closing_offsets() {
        let sub = |t: &str| closing_offset(Nesting::in_substitution(false), t);
        assert_eq!(sub("a)b"), Some(2));
        assert_eq!(sub("echo (a) ')' \")\" $(b))x"), Some(22));
        assert_eq!(sub("echo ("), None);
        let param = |t: &str, q| closing_offset(Nesting::in_parameter(q), t);
        assert_eq!(param("X:-it's}", true), Some(8));
        assert_eq!(param("X:-it's}", false), None);
        assert_eq!(param(r#"X:-"}"} "#, false), Some(7));
    }
}
