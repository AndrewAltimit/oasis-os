//! The script parser: [`parse_script`] turns statements into a [`Node`]
//! tree of nested `if` / `while` / `until` / `for` / `case` blocks.

use oasis_types::error::{OasisError, Result};

use super::split::{COMPOUND_KEYWORDS, find_pattern_end, first_word};
use super::{Stmt, find_keyword, split_statements};
use crate::nesting::{Nesting, closing_offset};

/// Maximum nesting of `if` / loop / `case` blocks (the parser recurses
/// once per level).
const MAX_BLOCK_NESTING: usize = 64;

/// A parsed shell construct.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Node {
    /// A plain command line (may contain `&&`, `||`, pipes, redirects).
    Simple { text: String, line: usize },
    /// `if C; then B; [elif C; then B;]... [else B;] fi`.
    If {
        branches: Vec<(Vec<Node>, Vec<Node>)>,
        else_body: Option<Vec<Node>>,
    },
    /// `while C; do B; done` (`until` = true inverts the condition).
    Loop {
        cond: Vec<Node>,
        until: bool,
        body: Vec<Node>,
    },
    /// `for VAR [in WORDS]; do B; done` (`words` is expanded at run time).
    For {
        var: String,
        words: String,
        body: Vec<Node>,
    },
    /// `case WORD in PAT) B ;; ... esac`.
    Case {
        word: String,
        arms: Vec<(String, Vec<Node>)>,
    },
    /// `{ LIST; }`: runs in the shell itself.
    Group(Vec<Node>),
    /// `( LIST )`: its `cd`s, variables, aliases and functions end with it.
    Subshell(Vec<Node>),
    /// Pipelines joined by `&&` / `||` in which at least one stage is a
    /// compound command: `cat f | while read x; do ...; done > out`,
    /// `test -f a && { b; c; }`.
    List(Vec<Part>),
}

/// How a [`Part`] is joined to the one before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListOp {
    /// The first part.
    Start,
    /// `|`.
    Pipe,
    /// `&&`.
    And,
    /// `||`.
    Or,
}

/// One pipeline stage of a [`Node::List`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Part {
    pub(crate) op: ListOp,
    /// Preceded by `!` (on a pipeline's first stage: negate its status).
    pub(crate) negate: bool,
    pub(crate) stage: Stage,
    pub(crate) line: usize,
}

/// What a [`Part`] runs.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Stage {
    /// A simple command (with its redirections).
    Text(String),
    /// A compound command and the redirections after it.
    Compound {
        node: Box<Node>,
        redirections: String,
    },
}

/// Whether `rest` (text after a closing `done` / `fi` / `esac` / `}` / `)`)
/// continues the command: a pipe, redirection or `&&` / `||`.
fn is_compound_suffix(rest: &str) -> bool {
    rest.starts_with(['|', '>', '<'])
        || rest.starts_with("&&")
        || rest.starts_with("&>")
        || rest.starts_with("2>")
        || rest.starts_with("1>")
}

/// Split a leading `!` off `text`.
fn strip_bang(text: &str) -> (bool, &str) {
    let text = text.trim_start();
    match text.strip_prefix('!') {
        Some(rest) if rest.starts_with(char::is_whitespace) => (true, rest.trim_start()),
        _ => (false, text),
    }
}

/// Whether a compound command starts at the start of `text` (after a `!`).
fn starts_compound(text: &str) -> bool {
    let (_, text) = strip_bang(text);
    let word = first_word(text);
    COMPOUND_KEYWORDS.contains(&word)
        || word == "{"
        || (text.starts_with('(') && !text.starts_with("(("))
}

/// Split `text` at its top-level `|`, `&&` and `||`.
fn split_list(text: &str) -> Vec<(ListOp, usize, &str)> {
    let top = crate::pipeline::scan(text).top;
    let b = text.as_bytes();
    let mut out = Vec::new();
    let (mut op, mut start, mut i) = (ListOp::Start, 0, 0);
    while i < b.len() {
        let doubled = b.get(i + 1) == Some(&b[i]) && top.get(i + 1) == Some(&true);
        let (next, len) = match b[i] {
            _ if !top[i] => (None, 1),
            b'&' if doubled => (Some(ListOp::And), 2),
            b'|' if doubled => (Some(ListOp::Or), 2),
            b'|' => (Some(ListOp::Pipe), 1),
            _ => (None, 1),
        };
        i += len;
        if let Some(next) = next {
            out.push((op, start, &text[start..i - len]));
            (op, start) = (next, i);
        }
    }
    out.push((op, start, &text[start..]));
    out
}

/// Whether the statement `text` holds a compound command: at its start or
/// after a `|`, `&&` or `||`.
pub(super) fn holds_compound(text: &str) -> bool {
    starts_compound(text)
        || split_list(text)
            .iter()
            .any(|(_, _, stage)| starts_compound(stage))
}

fn syntax_error(msg: impl std::fmt::Display) -> OasisError {
    OasisError::Command(format!("syntax error: {msg}").into())
}

struct Parser {
    stmts: Vec<Stmt>,
    pos: usize,
    /// Current block nesting (see `MAX_BLOCK_NESTING`).
    depth: usize,
    /// The text on the same statement after the closing keyword or bracket
    /// of the compound command just parsed: redirections and the rest of
    /// its list. That statement is the one before `pos`.
    suffix: Option<String>,
    /// Parsing failed because the text ended inside a block: more lines
    /// could complete it (see [`is_incomplete`]).
    hit_end: bool,
}

impl Parser {
    fn peek_word(&self) -> Option<&str> {
        self.stmts.get(self.pos).map(|s| first_word(&s.text))
    }

    fn line(&self) -> usize {
        self.stmts
            .get(self.pos)
            .or(self.stmts.last())
            .map_or(0, |s| s.line)
    }

    /// Consume keyword `kw` at the start of the current statement. Any
    /// text following it on the same statement stays in place as the next
    /// statement (`then echo hi` -> `then` + `echo hi`).
    fn take_keyword(&mut self, kw: &str) -> bool {
        let Some(stmt) = self.stmts.get_mut(self.pos) else {
            return false;
        };
        if first_word(&stmt.text) != kw {
            return false;
        }
        let rest = stmt.text.trim_start()[kw.len()..].trim().to_string();
        if rest.is_empty() {
            self.pos += 1;
        } else {
            stmt.text = rest;
        }
        true
    }

    /// Consume the closing keyword `kw` (`done`, `fi`, `esac`) of a
    /// compound command, recording what follows it on the same statement
    /// (`done | sort`) in `self.suffix`.
    fn expect_closer(&mut self, kw: &str, construct: &str) -> Result<()> {
        if let Some(stmt) = self.stmts.get(self.pos) {
            let text = stmt.text.trim_start();
            if let Some(rest) = text.strip_prefix(kw)
                && is_compound_suffix(rest.trim_start())
            {
                self.suffix = Some(rest.trim().to_string());
                self.pos += 1;
                return Ok(());
            }
        }
        self.expect_keyword(kw, construct)
    }

    fn expect_keyword(&mut self, kw: &str, construct: &str) -> Result<()> {
        if self.take_keyword(kw) {
            Ok(())
        } else {
            self.hit_end = self.pos >= self.stmts.len();
            Err(syntax_error(format_args!(
                "{construct}: missing '{kw}' (line {})",
                self.line()
            )))
        }
    }

    /// Parse statements until one whose first word is in `terms` (not
    /// consumed) or end of input.
    fn parse_block(&mut self, terms: &[&str]) -> Result<Vec<Node>> {
        if self.depth >= MAX_BLOCK_NESTING {
            return Err(syntax_error(format_args!(
                "blocks nested deeper than {MAX_BLOCK_NESTING} (line {})",
                self.line()
            )));
        }
        self.depth += 1;
        let nodes = self.parse_block_inner(terms);
        self.depth -= 1;
        nodes
    }

    fn parse_block_inner(&mut self, terms: &[&str]) -> Result<Vec<Node>> {
        let mut nodes = Vec::new();
        while let Some(word) = self.peek_word().map(str::to_string) {
            let word = word.as_str();
            if terms.contains(&word) {
                break;
            }
            if matches!(
                word,
                "then" | "do" | "done" | "fi" | "else" | "elif" | "esac" | ";;" | "}" | ")"
            ) {
                return Err(syntax_error(format_args!(
                    "unexpected '{word}' (line {})",
                    self.line()
                )));
            }
            nodes.push(self.parse_statement()?);
        }
        Ok(nodes)
    }

    /// Parse the statement at `pos` (more of them when a compound command
    /// in it spans several).
    fn parse_statement(&mut self) -> Result<Node> {
        let mut parts: Vec<Part> = Vec::new();
        let mut op = ListOp::Start;
        loop {
            let Some(stmt) = self.stmts.get_mut(self.pos) else {
                self.hit_end = true;
                return Err(syntax_error(format_args!(
                    "command missing at the end (line {})",
                    self.line()
                )));
            };
            let line = stmt.line;
            if starts_compound(&stmt.text) {
                let (negate, text) = strip_bang(&stmt.text);
                if negate {
                    stmt.text = text.to_string();
                }
                let node = self.parse_compound()?;
                let suffix = self.suffix.take().unwrap_or_default();
                let stages = split_list(&suffix);
                let redirections = stages[0].2.trim().to_string();
                let next = stages.get(1).map(|&(op, at, _)| (op, suffix[at..].trim()));
                if parts.is_empty() && !negate && redirections.is_empty() && next.is_none() {
                    return Ok(node);
                }
                parts.push(Part {
                    op,
                    negate,
                    stage: Stage::Compound {
                        node: Box::new(node),
                        redirections,
                    },
                    line,
                });
                let Some((next_op, rest)) = next else {
                    return Ok(Node::List(parts));
                };
                op = next_op;
                if !rest.is_empty() {
                    // Put what follows the operator back as a statement.
                    self.pos -= 1;
                    self.stmts[self.pos].text = rest.to_string();
                }
                continue;
            }
            let text = stmt.text.clone();
            let stages = split_list(&text);
            let compound = stages.iter().position(|(_, _, s)| starts_compound(s));
            if compound.is_none() && parts.is_empty() {
                self.pos += 1;
                return Ok(Node::Simple { text, line });
            }
            for &(stage_op, _, stage) in &stages[..compound.unwrap_or(stages.len())] {
                let (negate, stage) = strip_bang(stage);
                if stage.trim().is_empty() {
                    return Err(syntax_error(format_args!("empty command (line {line})")));
                }
                parts.push(Part {
                    op: if stage_op == ListOp::Start {
                        op
                    } else {
                        stage_op
                    },
                    negate,
                    stage: Stage::Text(stage.trim().to_string()),
                    line,
                });
            }
            let Some(at) = compound else {
                self.pos += 1;
                return Ok(Node::List(parts));
            };
            op = stages[at].0;
            self.stmts[self.pos].text = text[stages[at].1..].trim().to_string();
        }
    }

    fn parse_compound(&mut self) -> Result<Node> {
        match self.peek_word().unwrap_or("") {
            "if" => self.parse_if(),
            "while" | "until" => self.parse_loop(),
            "for" => self.parse_for(),
            "case" => self.parse_case(),
            _ => self.parse_group(),
        }
    }

    /// `{ LIST; }` or `( LIST )`; the splitter keeps it in one statement.
    fn parse_group(&mut self) -> Result<Node> {
        let line = self.line();
        let text = self.stmts[self.pos].text.clone();
        let subshell = text.starts_with('(');
        let Some(end) = closing_offset(Nesting::in_group(subshell), &text[1..]) else {
            self.hit_end = true;
            return Err(syntax_error(format_args!(
                "missing '{}' (line {line})",
                if subshell { ')' } else { '}' }
            )));
        };
        // `end` is just past the closing bracket, counted from 1.
        let (inner, rest) = (&text[1..end], text[end + 1..].trim());
        if !rest.is_empty() && !is_compound_suffix(rest) {
            return Err(syntax_error(format_args!(
                "unexpected '{}' (line {line})",
                first_word(rest)
            )));
        }
        let mut stmts = split_statements(inner);
        for s in &mut stmts {
            s.line += line - 1;
        }
        let mut parser = Parser {
            stmts,
            pos: 0,
            depth: self.depth,
            suffix: None,
            hit_end: false,
        };
        let nodes = parser.parse_block(&[])?;
        if nodes.is_empty() {
            return Err(syntax_error(format_args!("empty group (line {line})")));
        }
        self.pos += 1;
        self.suffix = Some(rest.to_string());
        Ok(if subshell {
            Node::Subshell(nodes)
        } else {
            Node::Group(nodes)
        })
    }

    /// Parse a condition list terminated by `kw` (consumed).
    fn parse_condition(&mut self, kw: &str, construct: &str) -> Result<Vec<Node>> {
        let cond = self.parse_block(&[kw])?;
        if cond.is_empty() {
            self.hit_end = self.pos >= self.stmts.len();
            return Err(syntax_error(format_args!(
                "{construct}: empty condition (line {})",
                self.line()
            )));
        }
        self.expect_keyword(kw, construct)?;
        Ok(cond)
    }

    fn parse_if(&mut self) -> Result<Node> {
        self.take_keyword("if");
        let mut branches = Vec::new();
        let mut else_body = None;
        let cond = self.parse_condition("then", "if")?;
        let body = self.parse_block(&["elif", "else", "fi"])?;
        branches.push((cond, body));
        loop {
            if self.take_keyword("elif") {
                let cond = self.parse_condition("then", "elif")?;
                let body = self.parse_block(&["elif", "else", "fi"])?;
                branches.push((cond, body));
            } else if self.take_keyword("else") {
                else_body = Some(self.parse_block(&["fi"])?);
                self.expect_closer("fi", "if")?;
                break;
            } else {
                self.expect_closer("fi", "if")?;
                break;
            }
        }
        Ok(Node::If {
            branches,
            else_body,
        })
    }

    fn parse_loop(&mut self) -> Result<Node> {
        let until = self.peek_word() == Some("until");
        let kw = if until { "until" } else { "while" };
        self.take_keyword(kw);
        let cond = self.parse_condition("do", kw)?;
        let body = self.parse_block(&["done"])?;
        self.expect_closer("done", kw)?;
        Ok(Node::Loop { cond, until, body })
    }

    fn parse_for(&mut self) -> Result<Node> {
        let stmt = &self.stmts[self.pos];
        let header = stmt.text.trim_start()["for".len()..].trim().to_string();
        self.pos += 1;
        let (var, rest) = header
            .split_once(char::is_whitespace)
            .map_or((header.as_str(), ""), |(v, r)| (v, r.trim()));
        if var.is_empty() || !var.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return Err(syntax_error(format_args!(
                "for: bad variable name '{var}' (line {})",
                stmt_line(&self.stmts, self.pos - 1)
            )));
        }
        let words = if first_word(rest) == "in" {
            rest["in".len()..].trim().to_string()
        } else if rest.is_empty() {
            // `for VAR; do` iterates over the positional parameters.
            "\"$@\"".to_string()
        } else {
            return Err(syntax_error(format_args!(
                "for: expected 'in' (line {})",
                stmt_line(&self.stmts, self.pos - 1)
            )));
        };
        self.expect_keyword("do", "for")?;
        let body = self.parse_block(&["done"])?;
        self.expect_closer("done", "for")?;
        Ok(Node::For {
            var: var.to_string(),
            words,
            body,
        })
    }

    fn parse_case(&mut self) -> Result<Node> {
        let line = self.line();
        let header = self.stmts[self.pos].text.trim_start()["case".len()..]
            .trim()
            .to_string();
        let in_pos = find_keyword(&header, "in")
            .ok_or_else(|| syntax_error(format_args!("case: missing 'in' (line {line})")))?;
        let word = header[..in_pos].trim().to_string();
        let after = header[in_pos + 2..].trim().to_string();
        if after.is_empty() {
            self.pos += 1;
        } else {
            self.stmts[self.pos].text = after;
        }

        let mut arms = Vec::new();
        loop {
            let Some(stmt) = self.stmts.get(self.pos) else {
                self.hit_end = true;
                return Err(syntax_error(format_args!(
                    "case: missing 'esac' (line {line})"
                )));
            };
            if first_word(&stmt.text) == "esac" {
                self.expect_closer("esac", "case")?;
                break;
            }
            if stmt.text == ";;" {
                self.pos += 1;
                continue;
            }
            let end = find_pattern_end(&stmt.text).ok_or_else(|| {
                syntax_error(format_args!(
                    "case: expected 'PATTERN)' (line {})",
                    stmt.line
                ))
            })?;
            let pattern = stmt.text[..end]
                .trim()
                .trim_start_matches('(')
                .trim()
                .to_string();
            let rest = stmt.text[end + 1..].trim().to_string();
            if rest.is_empty() {
                self.pos += 1;
            } else {
                self.stmts[self.pos].text = rest;
            }
            let body = self.parse_block(&[";;", "esac"])?;
            if self.stmts.get(self.pos).is_some_and(|s| s.text == ";;") {
                self.pos += 1;
            }
            arms.push((pattern, body));
        }
        Ok(Node::Case { word, arms })
    }
}

fn stmt_line(stmts: &[Stmt], idx: usize) -> usize {
    stmts.get(idx).map_or(0, |s| s.line)
}

/// Whether `src` stops in the middle of a block (`if` / loop / `case`,
/// `( ... )`, `{ ... }` or a function body), so that an interactive shell
/// should ask for more lines.
pub(crate) fn is_incomplete(src: &str) -> bool {
    let mut nesting = Nesting::new();
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        nesting.feed(c, chars.peek().copied());
    }
    if nesting.in_commands() {
        return true;
    }
    if !super::is_compound(src) {
        return false;
    }
    let mut parser = Parser {
        stmts: split_statements(src),
        pos: 0,
        depth: 0,
        suffix: None,
        hit_end: false,
    };
    parser.parse_block(&[]).is_err() && parser.hit_end
}

/// Parse statements into a node tree.
pub(crate) fn parse_script(stmts: Vec<Stmt>) -> Result<Vec<Node>> {
    let mut parser = Parser {
        stmts,
        pos: 0,
        depth: 0,
        suffix: None,
        hit_end: false,
    };
    let nodes = parser.parse_block(&[])?;
    if let Some(word) = parser.peek_word() {
        return Err(syntax_error(format_args!(
            "unexpected '{word}' (line {})",
            parser.line()
        )));
    }
    Ok(nodes)
}
