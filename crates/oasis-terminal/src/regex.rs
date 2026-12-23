//! A small regular expression engine for `grep`, `sed` and `[[ =~ ]]`.
//!
//! POSIX basic and extended syntax with the usual additions (`\d`, `\w`,
//! `\s`, `\b`, `\<`, `\>`, `*?`). Patterns are compiled to a short program
//! and all of its threads advance together over the text, so matching takes
//! time proportional to text length times program length whatever the
//! pattern (no backtracking, hence no `(a*)*b` blow-up). Alternatives are
//! tried in order (`a|ab` prefers `a`). Backreferences in a pattern are not
//! supported.

use std::cell::Cell;

/// How a pattern is written and compared.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Options {
    /// Extended syntax (`grep -E`): `+ ? | ( ) { }` are operators as they
    /// stand; in basic syntax they need a backslash.
    pub(crate) extended: bool,
    /// Ignore case.
    pub(crate) ignore_case: bool,
    /// No operators at all (`grep -F`).
    pub(crate) fixed: bool,
    /// Match whole words only (`grep -w`).
    pub(crate) word: bool,
    /// Match whole lines only (`grep -x`).
    pub(crate) line: bool,
}

/// Longest program a pattern may compile to (`(a{255}){255}` would
/// otherwise need 65,000 instructions).
const MAX_PROGRAM: usize = 4000;

/// Deepest nesting of groups.
const MAX_GROUP_DEPTH: usize = 32;

/// Most repeats of repeats (`a+++`).
const MAX_STACKED_REPEATS: usize = 8;

/// Steps one compiled pattern may take over its life (some seconds): a
/// large pattern on a large file must not freeze the shell.
const MAX_STEPS: u64 = 400_000_000;

/// Largest count in `{m,n}`.
const MAX_REPEAT: usize = 255;

/// Groups whose text is kept (`\1` to `\9`).
const MAX_GROUPS: usize = 9;

/// A character set: `[...]`, `\w`, `.`.
#[derive(Debug, Clone, PartialEq)]
struct Set {
    negate: bool,
    ranges: Vec<(char, char)>,
}

impl Set {
    fn contains(&self, c: char) -> bool {
        self.ranges.iter().any(|&(lo, hi)| lo <= c && c <= hi) != self.negate
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Ast {
    Empty,
    Char(char),
    Any,
    Set(Set),
    Assert(Assert),
    Group(Box<Ast>, Option<usize>),
    Concat(Vec<Ast>),
    Alternate(Vec<Ast>),
    Repeat {
        node: Box<Ast>,
        min: usize,
        /// `None`: no limit.
        max: Option<usize>,
        greedy: bool,
    },
}

/// A condition on a position in the text.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Assert {
    LineStart,
    LineEnd,
    Boundary,
    NotBoundary,
    WordStart,
    WordEnd,
    /// No word character before / after (`grep -w`).
    NoWordBefore,
    NoWordAfter,
}

#[derive(Debug, Clone)]
enum Inst {
    Char(char),
    Any,
    Set(Set),
    Assert(Assert),
    /// Continue at both; the first is preferred.
    Split(usize, usize),
    Jump(usize),
    Save(usize),
    Match,
}

/// Start and end (in characters) of the match and of each `( ... )`.
pub(crate) type Captures = Vec<Option<(usize, usize)>>;

/// A compiled pattern.
#[derive(Debug)]
pub(crate) struct Regex {
    program: Vec<Inst>,
    ignore_case: bool,
    /// The pattern is plain text: searched for directly.
    literal: Option<String>,
    /// Steps left of [`MAX_STEPS`].
    steps: Cell<u64>,
}

fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

struct Parser<'p> {
    chars: Vec<char>,
    pos: usize,
    options: &'p Options,
    groups: usize,
    depth: usize,
}

type Parsed<T> = Result<T, String>;

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    /// Whether operator `op` is next (backslashed in basic syntax).
    fn at_op(&self, op: char) -> bool {
        if self.options.extended {
            self.peek() == Some(op)
        } else {
            self.peek() == Some('\\') && self.chars.get(self.pos + 1) == Some(&op)
        }
    }

    fn take_op(&mut self, op: char) -> bool {
        let found = self.at_op(op);
        if found {
            self.pos += if self.options.extended { 1 } else { 2 };
        }
        found
    }

    fn alternation(&mut self) -> Parsed<Ast> {
        let mut arms = vec![self.sequence()?];
        while self.take_op('|') {
            arms.push(self.sequence()?);
        }
        Ok(match arms.len() {
            1 => arms.remove(0),
            _ => Ast::Alternate(arms),
        })
    }

    fn sequence(&mut self) -> Parsed<Ast> {
        let mut items = Vec::new();
        while self.peek().is_some() && !self.at_op('|') && !(self.depth > 0 && self.at_op(')')) {
            let first = items.is_empty();
            let atom = self.atom(first)?;
            items.push(self.repeats(atom)?);
        }
        Ok(match items.len() {
            0 => Ast::Empty,
            1 => items.remove(0),
            _ => Ast::Concat(items),
        })
    }

    fn repeats(&mut self, mut node: Ast) -> Parsed<Ast> {
        for _ in 0..=MAX_STACKED_REPEATS {
            let (min, max) = if self.peek() == Some('*') {
                self.pos += 1;
                (0, None)
            } else if self.take_op('+') {
                (1, None)
            } else if self.take_op('?') {
                (0, Some(1))
            } else if self.at_op('{') {
                match self.bounds()? {
                    Some(bounds) => bounds,
                    None => return Ok(node),
                }
            } else {
                return Ok(node);
            };
            let greedy = !(self.options.extended && self.peek() == Some('?'));
            if !greedy {
                self.pos += 1;
            }
            // `a**` is `a*`: nesting repeats would only grow the tree.
            if matches!(
                &node,
                Ast::Repeat {
                    min: 0,
                    max: None,
                    ..
                }
            ) {
                continue;
            }
            node = Ast::Repeat {
                node: Box::new(node),
                min,
                max,
                greedy,
            };
        }
        Err("too many repeats in a row".to_string())
    }

    /// `{m}`, `{m,}`, `{,n}` or `{m,n}`; `None` (consuming nothing) when
    /// the text after `{` is no such thing and the brace is literal.
    fn bounds(&mut self) -> Parsed<Option<(usize, Option<usize>)>> {
        let start = self.pos;
        self.take_op('{');
        let from = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_digit() || c == ',') {
            self.pos += 1;
        }
        let text: String = self.chars[from..self.pos].iter().collect();
        if text.is_empty() || !self.take_op('}') {
            self.pos = start;
            return if self.options.extended {
                Ok(None)
            } else {
                Err("bad \\{ \\}".to_string())
            };
        }
        let number = |s: &str| -> Parsed<usize> {
            s.parse()
                .ok()
                .filter(|&n| n <= MAX_REPEAT)
                .ok_or_else(|| format!("repeat count over {MAX_REPEAT}"))
        };
        let (min, max) = match text.split_once(',') {
            None => {
                let n = number(&text)?;
                (n, Some(n))
            },
            Some((m, n)) => (
                if m.is_empty() { 0 } else { number(m)? },
                if n.is_empty() { None } else { Some(number(n)?) },
            ),
        };
        if max.is_some_and(|max| max < min) {
            return Err("repeat counts out of order".to_string());
        }
        Ok(Some((min, max)))
    }

    /// One item; `first`: at the start of a sequence, where `*` is literal.
    fn atom(&mut self, first: bool) -> Parsed<Ast> {
        if self.take_op('(') {
            if self.depth >= MAX_GROUP_DEPTH {
                return Err("groups nested too deeply".to_string());
            }
            let index = if self.options.extended
                && self.peek() == Some('?')
                && self.chars.get(self.pos + 1) == Some(&':')
            {
                self.pos += 2;
                None
            } else {
                self.groups += 1;
                Some(self.groups).filter(|&g| g <= MAX_GROUPS)
            };
            self.depth += 1;
            let inner = self.alternation()?;
            self.depth -= 1;
            if !self.take_op(')') {
                return Err("unmatched (".to_string());
            }
            return Ok(Ast::Group(Box::new(inner), index));
        }
        let c = self.chars[self.pos];
        self.pos += 1;
        let next_ends =
            |p: &Self| p.peek().is_none() || p.at_op('|') || (p.depth > 0 && p.at_op(')'));
        Ok(match c {
            '.' => Ast::Any,
            '[' => Ast::Set(self.bracket()?),
            '^' if self.options.extended || first => Ast::Assert(Assert::LineStart),
            '$' if self.options.extended || next_ends(self) => Ast::Assert(Assert::LineEnd),
            '*' | '+' | '?' if self.options.extended && first => {
                return Err(format!("nothing to repeat before '{c}'"));
            },
            ')' if self.options.extended => return Err("unmatched )".to_string()),
            '\\' => {
                let Some(e) = self.peek() else {
                    return Err("trailing backslash".to_string());
                };
                self.pos += 1;
                escape(e)?
            },
            c => Ast::Char(c),
        })
    }

    /// `[...]` after its `[`.
    fn bracket(&mut self) -> Parsed<Set> {
        let negate = self.peek() == Some('^');
        self.pos += usize::from(negate);
        let mut ranges = Vec::new();
        let start = self.pos;
        loop {
            let Some(c) = self.peek() else {
                return Err("unmatched [".to_string());
            };
            self.pos += 1;
            match c {
                // A `]` right after the `[` is a member.
                ']' if self.pos - 1 > start => break,
                '[' if self.peek() == Some(':') => {
                    let rest = &self.chars[self.pos + 1..];
                    let Some(end) = rest.windows(2).position(|w| w == [':', ']']) else {
                        return Err("unmatched [:".to_string());
                    };
                    let name: String = rest[..end].iter().collect();
                    ranges.extend(
                        class_ranges(&name)
                            .ok_or_else(|| format!("unknown character class '{name}'"))?,
                    );
                    self.pos += end + 3;
                    continue;
                },
                '\\' if matches!(self.peek(), Some('d' | 'w' | 's')) => {
                    let e = self.peek().unwrap_or('w');
                    self.pos += 1;
                    ranges.extend(perl_ranges(e));
                    continue;
                },
                _ => {},
            }
            let lo = self.bracket_char(c);
            let is_range =
                self.peek() == Some('-') && self.chars.get(self.pos + 1).is_some_and(|&c| c != ']');
            if !is_range {
                ranges.push((lo, lo));
                continue;
            }
            self.pos += 1;
            let hi = self.chars[self.pos];
            self.pos += 1;
            let hi = self.bracket_char(hi);
            if hi < lo {
                return Err(format!("bad range '{lo}-{hi}'"));
            }
            ranges.push((lo, hi));
        }
        Ok(Set { negate, ranges })
    }

    /// A member of a bracket: `\n`, `\t`, `\]`, `\\` ... are escapes.
    fn bracket_char(&mut self, c: char) -> char {
        if c != '\\' {
            return c;
        }
        match self.peek() {
            Some(e @ ('n' | 't' | 'r' | ']' | '[' | '\\' | '-' | '^' | '/')) => {
                self.pos += 1;
                control(e)
            },
            _ => '\\',
        }
    }
}

fn control(e: char) -> char {
    match e {
        'n' => '\n',
        't' => '\t',
        'r' => '\r',
        c => c,
    }
}

/// `\e` outside brackets.
fn escape(e: char) -> Parsed<Ast> {
    Ok(match e {
        'd' | 'w' | 's' => Ast::Set(Set {
            negate: false,
            ranges: perl_ranges(e),
        }),
        'D' | 'W' | 'S' => Ast::Set(Set {
            negate: true,
            ranges: perl_ranges(e.to_ascii_lowercase()),
        }),
        'b' => Ast::Assert(Assert::Boundary),
        'B' => Ast::Assert(Assert::NotBoundary),
        '<' => Ast::Assert(Assert::WordStart),
        '>' => Ast::Assert(Assert::WordEnd),
        '1'..='9' => return Err("backreferences are not supported".to_string()),
        c => Ast::Char(control(c)),
    })
}

fn perl_ranges(e: char) -> Vec<(char, char)> {
    match e {
        'd' => vec![('0', '9')],
        's' => vec![('\t', '\r'), (' ', ' ')],
        _ => vec![
            ('a', 'z'),
            ('A', 'Z'),
            ('0', '9'),
            ('_', '_'),
            ('\u{aa}', char::MAX),
        ],
    }
}

/// The ranges of `[:name:]` (ASCII, as in the C locale).
pub(crate) fn class_ranges(name: &str) -> Option<Vec<(char, char)>> {
    Some(match name {
        "alpha" => vec![('A', 'Z'), ('a', 'z')],
        "digit" => vec![('0', '9')],
        "alnum" => vec![('0', '9'), ('A', 'Z'), ('a', 'z')],
        "upper" => vec![('A', 'Z')],
        "lower" => vec![('a', 'z')],
        "space" => vec![('\t', '\r'), (' ', ' ')],
        "blank" => vec![('\t', '\t'), (' ', ' ')],
        "punct" => vec![('!', '/'), (':', '@'), ('[', '`'), ('{', '~')],
        "xdigit" => vec![('0', '9'), ('A', 'F'), ('a', 'f')],
        "cntrl" => vec![('\0', '\u{1f}'), ('\u{7f}', '\u{7f}')],
        "print" => vec![(' ', '~')],
        "graph" => vec![('!', '~')],
        _ => return None,
    })
}

/// Append the code for `node` to `program`.
fn compile(node: &Ast, program: &mut Vec<Inst>) -> Parsed<()> {
    if program.len() > MAX_PROGRAM {
        return Err("pattern too large".to_string());
    }
    match node {
        Ast::Empty => {},
        Ast::Char(c) => program.push(Inst::Char(*c)),
        Ast::Any => program.push(Inst::Any),
        Ast::Set(set) => program.push(Inst::Set(set.clone())),
        Ast::Assert(a) => program.push(Inst::Assert(*a)),
        Ast::Group(inner, None) => compile(inner, program)?,
        Ast::Group(inner, Some(n)) => {
            program.push(Inst::Save(2 * n));
            compile(inner, program)?;
            program.push(Inst::Save(2 * n + 1));
        },
        Ast::Concat(items) => {
            for item in items {
                compile(item, program)?;
            }
        },
        Ast::Alternate(arms) => {
            let mut jumps = Vec::new();
            for (i, arm) in arms.iter().enumerate() {
                if i + 1 == arms.len() {
                    compile(arm, program)?;
                    break;
                }
                let split = program.len();
                program.push(Inst::Match);
                compile(arm, program)?;
                jumps.push(program.len());
                program.push(Inst::Match);
                program[split] = Inst::Split(split + 1, program.len());
            }
            let end = program.len();
            for j in jumps {
                program[j] = Inst::Jump(end);
            }
        },
        Ast::Repeat {
            node,
            min,
            max,
            greedy,
        } => {
            let split = |inside, after| {
                if *greedy {
                    Inst::Split(inside, after)
                } else {
                    Inst::Split(after, inside)
                }
            };
            for _ in 0..*min {
                let before = program.len();
                compile(node, program)?;
                if program.len() == before {
                    // Repeating nothing is nothing.
                    break;
                }
            }
            match max {
                None => {
                    let at = program.len();
                    program.push(Inst::Match);
                    compile(node, program)?;
                    program.push(Inst::Jump(at));
                    program[at] = split(at + 1, program.len());
                },
                Some(max) => {
                    let mut splits = Vec::new();
                    for _ in *min..*max {
                        splits.push(program.len());
                        program.push(Inst::Match);
                        compile(node, program)?;
                    }
                    let end = program.len();
                    for at in splits {
                        program[at] = split(at + 1, end);
                    }
                },
            }
        },
    }
    Ok(())
}

/// The live threads at one position: program counters in preference order
/// with their capture slots.
#[derive(Default)]
struct Threads {
    list: Vec<(usize, Vec<Option<usize>>)>,
    seen: Vec<bool>,
}

impl Regex {
    /// Compile `pattern`.
    pub(crate) fn new(pattern: &str, options: Options) -> Result<Self, String> {
        let special: &[char] = if options.fixed {
            &[]
        } else if options.extended {
            &['\\', '.', '[', '*', '^', '$', '+', '?', '{', '(', ')', '|']
        } else {
            &['\\', '.', '[', '*', '^', '$']
        };
        let literal =
            (!options.ignore_case && !options.word && !options.line && !pattern.contains(special))
                .then(|| pattern.to_string());
        let mut parser = Parser {
            chars: pattern.chars().collect(),
            pos: 0,
            options: &options,
            groups: 0,
            depth: 0,
        };
        let ast = if options.fixed {
            Ast::Concat(parser.chars.iter().map(|&c| Ast::Char(c)).collect())
        } else {
            let ast = parser.alternation()?;
            if parser.peek().is_some() {
                return Err("unmatched )".to_string());
            }
            ast
        };
        let around = |ast, before, after| {
            Ast::Concat(vec![
                Ast::Assert(before),
                Ast::Group(Box::new(ast), None),
                Ast::Assert(after),
            ])
        };
        let ast = if options.line {
            around(ast, Assert::LineStart, Assert::LineEnd)
        } else if options.word {
            around(ast, Assert::NoWordBefore, Assert::NoWordAfter)
        } else {
            ast
        };
        let mut program = vec![Inst::Save(0)];
        compile(&ast, &mut program)?;
        if program.len() > MAX_PROGRAM {
            return Err("pattern too large".to_string());
        }
        program.push(Inst::Save(1));
        program.push(Inst::Match);
        Ok(Self {
            program,
            ignore_case: options.ignore_case,
            literal,
            steps: Cell::new(MAX_STEPS),
        })
    }

    /// Fails when searching was given up ([`MAX_STEPS`]): the matches
    /// found are then not all of them.
    pub(crate) fn check(&self) -> Result<(), String> {
        if self.steps.get() == 0 {
            return Err("pattern too slow for this much text".to_string());
        }
        Ok(())
    }

    /// Whether the pattern matches anywhere in `text`.
    pub(crate) fn is_match(&self, text: &str) -> bool {
        if let Some(literal) = &self.literal {
            return text.contains(literal);
        }
        let chars: Vec<char> = text.chars().collect();
        self.run(&chars, 0, false).is_some()
    }

    /// The first match in `text` starting at character `from` or later.
    pub(crate) fn find_at(&self, text: &[char], from: usize) -> Option<Captures> {
        self.run(text, from, true)
    }

    fn holds(&self, a: Assert, text: &[char], at: usize) -> bool {
        let before = at > 0 && is_word(text[at - 1]);
        let after = at < text.len() && is_word(text[at]);
        match a {
            Assert::LineStart => at == 0,
            Assert::LineEnd => at == text.len(),
            Assert::Boundary => before != after,
            Assert::NotBoundary => before == after,
            Assert::WordStart => !before && after,
            Assert::WordEnd => before && !after,
            Assert::NoWordBefore => !before,
            Assert::NoWordAfter => !after,
        }
    }

    /// Add the thread at `pc` and everything it reaches without reading a
    /// character, in preference order.
    fn add(
        &self,
        threads: &mut Threads,
        pc: usize,
        slots: Vec<Option<usize>>,
        text: &[char],
        at: usize,
    ) {
        let mut stack = vec![(pc, slots)];
        while let Some((pc, mut slots)) = stack.pop() {
            self.steps.set(self.steps.get().saturating_sub(1));
            if std::mem::replace(&mut threads.seen[pc], true) {
                continue;
            }
            match &self.program[pc] {
                Inst::Jump(to) => stack.push((*to, slots)),
                Inst::Split(a, b) => {
                    stack.push((*b, slots.clone()));
                    stack.push((*a, slots));
                },
                Inst::Save(n) => {
                    if let Some(slot) = slots.get_mut(*n) {
                        *slot = Some(at);
                    }
                    stack.push((pc + 1, slots));
                },
                Inst::Assert(a) => {
                    if self.holds(*a, text, at) {
                        stack.push((pc + 1, slots));
                    }
                },
                _ => threads.list.push((pc, slots)),
            }
        }
    }

    fn run(&self, text: &[char], from: usize, captures: bool) -> Option<Captures> {
        let n = self.program.len();
        let slots = if captures { 2 * (MAX_GROUPS + 1) } else { 0 };
        let mut now = Threads::default();
        let mut next = Threads::default();
        now.seen.resize(n, false);
        next.seen.resize(n, false);
        let mut found: Option<Vec<Option<usize>>> = None;
        for at in from..=text.len() {
            if self.steps.get() == 0 {
                return None;
            }
            if found.is_none() {
                self.add(&mut now, 0, vec![None; slots], text, at);
            }
            if now.list.is_empty() {
                // Nothing can start matching any more.
                if found.is_some() {
                    break;
                }
                now.seen.fill(false);
                continue;
            }
            let c = text.get(at).copied();
            for (pc, slots) in now.list.drain(..) {
                let same = |a: char, b: char| a == b || self.ignore_case && fold(a) == fold(b);
                let accepts = match (&self.program[pc], c) {
                    (Inst::Match, _) => {
                        // Threads after this one are less preferred.
                        found = Some(slots);
                        break;
                    },
                    (Inst::Char(p), Some(c)) => same(*p, c),
                    (Inst::Any, Some(_)) => true,
                    (Inst::Set(set), Some(c)) => {
                        set.contains(c)
                            || self.ignore_case
                                && (set.contains(fold(c))
                                    || c.to_uppercase().next().is_some_and(|u| set.contains(u)))
                    },
                    _ => false,
                };
                if accepts {
                    self.add(&mut next, pc + 1, slots, text, at + 1);
                }
            }
            if found.is_some() && !captures {
                break;
            }
            std::mem::swap(&mut now, &mut next);
            next.list.clear();
            next.seen.fill(false);
        }
        found.map(|slots| slots.chunks(2).map(|s| Some((s[0]?, s[1]?))).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(pattern: &str, extended: bool, text: &str) -> Option<String> {
        let options = Options {
            extended,
            ..Options::default()
        };
        let re = Regex::new(pattern, options).unwrap();
        let chars: Vec<char> = text.chars().collect();
        let m = re.find_at(&chars, 0);
        assert_eq!(m.is_some(), re.is_match(text), "{pattern} on {text}");
        m.and_then(|c| c[0])
            .map(|(a, b)| chars[a..b].iter().collect())
    }

    /// These overflowed the stack, or never came back.
    #[test]
    fn patterns_cannot_stall_the_shell() {
        let extended = Options {
            extended: true,
            ..Options::default()
        };
        let stacked = format!("a{}", "+".repeat(20_000));
        assert!(Regex::new(&stacked, extended).is_err());
        let re = Regex::new("x(?:){255}{255}{255}{255}{255}y", extended).unwrap();
        assert!(re.is_match("xy"));

        let re = Regex::new("(.?){250}x", extended).unwrap();
        assert!(!re.is_match("abc"));
        re.check().unwrap();
        re.steps.set(100);
        assert!(!re.is_match("abcx"));
        assert!(re.check().is_err());
    }

    #[test]
    fn extended_syntax() {
        for (pattern, text, want) in [
            ("b+", "abbbc", Some("bbb")),
            ("^a", "ba", None),
            ("c$", "abc", Some("c")),
            ("(foo|bar)baz", "xbarbaz", Some("barbaz")),
            ("a{2,3}", "aaaa", Some("aaa")),
            ("a{2}b", "aaab", Some("aab")),
            ("[[:digit:]]+", "ab123c", Some("123")),
            ("[^a-c]+", "abcxyz", Some("xyz")),
            ("[]x]+", "a]x]", Some("]x]")),
            (r"\bfoo\b", "a foo b", Some("foo")),
            (r"\bfoo\b", "afoob", None),
            (r"\w+@\w+\.\d", "hi me@host.5!", Some("me@host.5")),
            (r"\.", "a.b", Some(".")),
            ("a.*c", "xabcabcx", Some("abcabc")),
            ("a.*?c", "xabcabcx", Some("abc")),
            ("colou?r", "my color", Some("color")),
            ("", "abc", Some("")),
            ("x*", "abc", Some("")),
            ("a{x", "a{x", Some("a{x")),
            ("(a*)*b", "aaab", Some("aaab")),
            ("é+", "caféé", Some("éé")),
        ] {
            assert_eq!(find(pattern, true, text).as_deref(), want, "{pattern}");
        }
    }

    #[test]
    fn basic_syntax_takes_operators_literally() {
        assert_eq!(find("a+b", false, "aab a+b").as_deref(), Some("a+b"));
        assert_eq!(find(r"a\+b", false, "aab a+b").as_deref(), Some("aab"));
        assert_eq!(find(r"foo\|bar", false, "a bar").as_deref(), Some("bar"));
        assert_eq!(find("f(x)", false, "f(x)").as_deref(), Some("f(x)"));
        assert_eq!(find("*a", false, "b*a").as_deref(), Some("*a"));
        assert_eq!(find("a^b$c", false, "a^b$c").as_deref(), Some("a^b$c"));
        assert_eq!(find(r"a\{2\}", false, "baaa").as_deref(), Some("aa"));
    }

    #[test]
    fn captures_and_case() {
        let ext = Options {
            extended: true,
            ignore_case: true,
            ..Options::default()
        };
        let re = Regex::new(r"(\w+)=(x)?([a-z]*)", ext).unwrap();
        let text: Vec<char> = "  KEY=VAL".chars().collect();
        let c = re.find_at(&text, 0).unwrap();
        assert_eq!(c[0], Some((2, 9)));
        assert_eq!(c[1], Some((2, 5)));
        assert_eq!(c[2], None);
        assert_eq!(c[3], Some((6, 9)));
        assert!(re.find_at(&text, 6).is_none());
    }

    #[test]
    fn bad_and_hostile_patterns() {
        let ext = Options {
            extended: true,
            ..Options::default()
        };
        for bad in [
            "(",
            ")",
            "[a",
            "a{3,2}",
            "*a",
            "+",
            r"\1",
            "\\",
            "[z-a]",
            "[[:nope:]]",
            "a{999}",
            "((((a{255}){255}){255}){255})",
        ] {
            assert!(Regex::new(bad, ext).is_err(), "{bad}");
        }
        assert!(Regex::new(&"(".repeat(100_000), ext).is_err());
        let re = Regex::new(&format!("{}{}", "a?".repeat(30), "a".repeat(30)), ext).unwrap();
        assert!(re.is_match(&"a".repeat(30)));
        let re = Regex::new("(a|a)*(a|a)*$b", ext).unwrap();
        assert!(!re.is_match(&"a".repeat(20_000)));
    }
}
