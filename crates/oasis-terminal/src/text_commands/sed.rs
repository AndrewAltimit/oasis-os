//! `sed`: edit text line by line.
//!
//! The commonly used subset: `s`, `y`, `d`, `p`, `q`, `=`, `a`, `i`, `c`
//! with line, `$`, `/regex/` and range addresses. There is no hold space
//! and no branching.

use oasis_types::error::{OasisError, Result};

use crate::cmd_helpers::{FlagSpec, complain, error_text, parse_flags, read_inputs};
use crate::interpreter::{CommandOutput, resolve_path};
use crate::regex::{Options, Regex};

const SED_USAGE: &str = "sed [-nEi] [-e <script>] <script> [file...]";

/// Longest line `s` may build (`s/./&&&&/g` run repeatedly by a script).
const MAX_LINE: usize = 1024 * 1024;

#[derive(Debug)]
enum Address {
    Line(usize),
    Last,
    Match(Regex),
}

#[derive(Debug)]
enum Piece {
    Text(String),
    /// `&` (0) or `\1` to `\9`.
    Group(usize),
}

#[derive(Debug)]
enum Function {
    Substitute {
        regex: Regex,
        replacement: Vec<Piece>,
        /// The first match to replace.
        nth: usize,
        /// Replace the later ones too.
        global: bool,
        print: bool,
    },
    Transliterate(Vec<char>, Vec<char>),
    Delete,
    Print,
    Quit,
    LineNumber,
    Append(String),
    Insert(String),
    Change(String),
}

#[derive(Debug)]
struct Command {
    from: Option<Address>,
    to: Option<Address>,
    negate: bool,
    function: Function,
    /// Inside the range `from,to`.
    active: bool,
}

impl Command {
    /// Fails when one of its patterns gave up (see [`Regex::check`]).
    fn check(&self) -> Result<()> {
        let addresses = [&self.from, &self.to].into_iter().flatten();
        let patterns = addresses.filter_map(|a| match a {
            Address::Match(regex) => Some(regex),
            _ => None,
        });
        let substitute = match &self.function {
            Function::Substitute { regex, .. } => Some(regex),
            _ => None,
        };
        for regex in patterns.chain(substitute) {
            regex.check().map_err(error)?;
        }
        Ok(())
    }
}

fn error(msg: impl std::fmt::Display) -> OasisError {
    OasisError::Command(format!("sed: {msg}").into())
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    extended: bool,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn skip(&mut self, set: &[char]) {
        while self.peek().is_some_and(|c| set.contains(&c)) {
            self.pos += 1;
        }
    }

    /// The text up to an unescaped `delim`, which is consumed; `\delim`
    /// stands for the character itself.
    fn delimited(&mut self, delim: char) -> Result<String> {
        let mut out = String::new();
        while let Some(c) = self.peek() {
            self.pos += 1;
            if c == delim {
                return Ok(out);
            }
            if c != '\\' {
                out.push(c);
                continue;
            }
            match self.peek() {
                Some(next) if next == delim => out.push(next),
                Some(next) => out.extend(['\\', next]),
                None => out.push('\\'),
            }
            self.pos += 1;
        }
        Err(error(format!("missing '{delim}'")))
    }

    fn regex(&self, pattern: &str, ignore_case: bool) -> Result<Regex> {
        let options = Options {
            extended: self.extended,
            ignore_case,
            ..Options::default()
        };
        Regex::new(pattern, options).map_err(|e| error(format!("'{pattern}': {e}")))
    }

    fn number(&mut self) -> Result<usize> {
        let start = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.pos += 1;
        }
        let digits: String = self.chars[start..self.pos].iter().collect();
        digits
            .parse()
            .map_err(|_| error(format!("bad number '{digits}'")))
    }

    fn address(&mut self) -> Result<Option<Address>> {
        Ok(Some(match self.peek() {
            Some(c) if c.is_ascii_digit() => Address::Line(self.number()?),
            Some('$') => {
                self.pos += 1;
                Address::Last
            },
            Some('/') => {
                self.pos += 1;
                let pattern = self.delimited('/')?;
                Address::Match(self.regex(&pattern, false)?)
            },
            _ => return Ok(None),
        }))
    }

    /// The `REPLACEMENT` of `s`.
    fn replacement(text: &str) -> Vec<Piece> {
        let mut pieces = Vec::new();
        let mut plain = String::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            let group = match c {
                '&' => 0,
                '\\' => match chars.next() {
                    Some(d @ '0'..='9') => d as usize - '0' as usize,
                    other => {
                        plain.push(match other {
                            Some('n') => '\n',
                            Some('t') => '\t',
                            Some(c) => c,
                            None => '\\',
                        });
                        continue;
                    },
                },
                c => {
                    plain.push(c);
                    continue;
                },
            };
            if !plain.is_empty() {
                pieces.push(Piece::Text(std::mem::take(&mut plain)));
            }
            pieces.push(Piece::Group(group));
        }
        if !plain.is_empty() {
            pieces.push(Piece::Text(plain));
        }
        pieces
    }

    fn substitute(&mut self, delim: char) -> Result<Function> {
        let pattern = self.delimited(delim)?;
        let replacement = Self::replacement(&self.delimited(delim)?);
        let (mut nth, mut global, mut print, mut ignore_case) = (1, false, false, false);
        while let Some(c) = self.peek() {
            match c {
                'g' => global = true,
                'p' => print = true,
                'i' | 'I' => ignore_case = true,
                '1'..='9' => {
                    nth = self.number()?;
                    continue;
                },
                _ => break,
            }
            self.pos += 1;
        }
        Ok(Function::Substitute {
            regex: self.regex(&pattern, ignore_case)?,
            replacement,
            nth,
            global,
            print,
        })
    }

    /// The text of `a`, `i` and `c`: the rest of the line.
    fn text(&mut self) -> String {
        self.skip(&[' ', '\t']);
        if self.peek() == Some('\\') {
            self.pos += 1;
            self.skip(&['\n']);
        }
        let start = self.pos;
        while self.peek().is_some_and(|c| c != '\n') {
            self.pos += 1;
        }
        self.chars[start..self.pos].iter().collect()
    }

    fn script(mut self) -> Result<Vec<Command>> {
        const BLANK: &[char] = &[' ', '\t'];
        let mut commands = Vec::new();
        loop {
            self.skip(&[' ', '\t', '\n', ';']);
            if self.peek().is_none() {
                return Ok(commands);
            }
            let from = self.address()?;
            self.skip(BLANK);
            let mut to = None;
            if from.is_some() && self.peek() == Some(',') {
                self.pos += 1;
                self.skip(BLANK);
                to = self.address()?;
                if to.is_none() {
                    return Err(error("missing address after ','"));
                }
                self.skip(BLANK);
            }
            let negate = self.peek() == Some('!');
            self.pos += usize::from(negate);
            self.skip(BLANK);
            let Some(name) = self.peek() else {
                return Err(error("missing command"));
            };
            self.pos += 1;
            let function = match name {
                's' | 'y' => {
                    let delim = self.peek().filter(|c| *c != '\\' && *c != '\n');
                    let delim = delim.ok_or_else(|| error(format!("'{name}': missing '/'")))?;
                    self.pos += 1;
                    if name == 's' {
                        self.substitute(delim)?
                    } else {
                        let from: Vec<char> = self.delimited(delim)?.chars().collect();
                        let to: Vec<char> = self.delimited(delim)?.chars().collect();
                        if from.len() != to.len() {
                            return Err(error("'y': the two sets differ in length"));
                        }
                        Function::Transliterate(from, to)
                    }
                },
                'd' => Function::Delete,
                'p' => Function::Print,
                'q' => Function::Quit,
                '=' => Function::LineNumber,
                'a' => Function::Append(self.text()),
                'i' => Function::Insert(self.text()),
                'c' => Function::Change(self.text()),
                other => return Err(error(format!("unknown command '{other}'"))),
            };
            self.skip(BLANK);
            if let Some(c) = self.peek()
                && c != ';'
                && c != '\n'
            {
                return Err(error(format!("unexpected '{c}' after '{name}'")));
            }
            commands.push(Command {
                from,
                to,
                negate,
                function,
                active: false,
            });
        }
    }
}

impl Command {
    /// Whether the command applies to line `number` (updating a range).
    fn selects(&mut self, number: usize, last: bool, line: &str) -> bool {
        let hit = |a: &Address| match a {
            Address::Line(n) => *n == number,
            Address::Last => last,
            Address::Match(regex) => regex.is_match(line),
        };
        let selected = match (&self.from, &self.to) {
            (None, _) => true,
            (Some(from), None) => hit(from),
            (Some(from), Some(to)) => {
                if self.active {
                    self.active = match to {
                        Address::Line(n) => number < *n,
                        to => !hit(to),
                    };
                    true
                } else if hit(from) {
                    // The end is looked for from the next line on, but a
                    // line number already passed ends the range here.
                    self.active = !matches!(to, Address::Line(n) if *n <= number) && !last;
                    true
                } else {
                    false
                }
            },
        };
        selected != self.negate
    }
}

/// `s` on one line: the new text, or `None` when nothing matched.
fn substitute(
    line: &str,
    regex: &Regex,
    replacement: &[Piece],
    nth: usize,
    global: bool,
) -> Result<Option<String>> {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let (mut from, mut copied, mut count) = (0, 0, 0);
    let mut last_end = None;
    let mut changed = false;
    while from <= chars.len() {
        let Some(groups) = regex.find_at(&chars, from) else {
            break;
        };
        let Some((start, end)) = groups[0] else { break };
        // An empty match right after the previous one does not count.
        if start == end && last_end == Some(start) {
            from = start + 1;
            continue;
        }
        last_end = Some(end);
        count += 1;
        if count >= nth {
            out.extend(&chars[copied..start]);
            for piece in replacement {
                match piece {
                    Piece::Text(text) => out.push_str(text),
                    Piece::Group(n) => {
                        if let Some(&Some((a, b))) = groups.get(*n) {
                            out.extend(&chars[a..b]);
                        }
                    },
                }
            }
            copied = end;
            changed = true;
            if out.len() > MAX_LINE {
                return Err(error("line too long"));
            }
            if !global {
                break;
            }
        }
        from = if end == start { end + 1 } else { end };
    }
    out.extend(&chars[copied.min(chars.len())..]);
    Ok(changed.then_some(out))
}

/// Run `commands` over `lines`; `quiet` is `-n`.
fn edit(commands: &mut [Command], lines: &[&str], quiet: bool) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let (number, last) = (i + 1, i + 1 == lines.len());
        let mut line = (*line).to_string();
        let mut after = Vec::new();
        let (mut deleted, mut quit) = (false, false);
        for command in &mut *commands {
            if !command.selects(number, last, &line) {
                continue;
            }
            match &command.function {
                Function::Substitute {
                    regex,
                    replacement,
                    nth,
                    global,
                    print,
                } => {
                    if let Some(new) = substitute(&line, regex, replacement, *nth, *global)? {
                        line = new;
                        if *print {
                            out.push(line.clone());
                        }
                    }
                },
                Function::Transliterate(from, to) => {
                    line = line
                        .chars()
                        .map(|c| from.iter().position(|f| *f == c).map_or(c, |i| to[i]))
                        .collect();
                },
                Function::Delete => deleted = true,
                Function::Change(text) => {
                    // A changed range prints its text once, at the end.
                    if !command.active || command.negate {
                        out.push(text.clone());
                    }
                    deleted = true;
                },
                Function::Print => out.push(line.clone()),
                Function::Quit => quit = true,
                Function::LineNumber => out.push(number.to_string()),
                Function::Append(text) => after.push(text.clone()),
                Function::Insert(text) => out.push(text.clone()),
            }
            if deleted || quit {
                break;
            }
        }
        if !deleted && !quiet {
            out.push(line);
        }
        out.append(&mut after);
        if quit {
            break;
        }
    }
    commands.iter().try_for_each(Command::check)?;
    Ok(out)
}

/// `sed -i` on the file at `path` (called `name`). Its line ends stay as
/// they are.
fn edit_file(
    commands: &mut [Command],
    path: &str,
    name: &str,
    quiet: bool,
    vfs: &mut dyn oasis_vfs::Vfs,
) -> Result<()> {
    let Ok(text) = String::from_utf8(vfs.read(path)?) else {
        return Err(error(format!("{name}: not a text file")));
    };
    // Not `lines()`, which drops the `\r` of every CR LF.
    let old: Vec<&str> = match text.strip_suffix('\n') {
        Some(body) => body.split('\n').collect(),
        None if text.is_empty() => Vec::new(),
        None => text.split('\n').collect(),
    };
    let new = edit(commands, &old, quiet)?;
    let mut out = new.join("\n");
    if text.ends_with('\n') && !new.is_empty() {
        out.push('\n');
    }
    vfs.write(path, out.as_bytes())
}

define_command!(
    SedCmd,
    "sed",
    "Edit text line by line (s/old/new/g, 2,5d, /re/p)",
    SED_USAGE,
    "text",
    |args, env| {
        let spec = FlagSpec {
            switches: "nErsi",
            valued: "e",
            long: &[
                ("quiet", 'n'),
                ("silent", 'n'),
                ("regexp-extended", 'E'),
                ("in-place", 'i'),
                ("expression", 'e'),
            ],
        };
        let flags = parse_flags(args, &spec, SED_USAGE)?;
        let mut files = &flags.positional[..];
        let mut script: Vec<&str> = flags.values('e').collect();
        if script.is_empty() {
            let Some((&first, rest)) = files.split_first() else {
                return Err(OasisError::Command(format!("usage: {SED_USAGE}").into()));
            };
            script.push(first);
            files = rest;
        }
        let script = script.join("\n");
        let parse = || {
            Parser {
                chars: script.chars().collect(),
                pos: 0,
                extended: flags.has('E') || flags.has('r'),
            }
            .script()
        };
        let quiet = flags.has('n');
        if flags.has('i') {
            if files.is_empty() {
                return Err(error("-i needs a file"));
            }
            // One file that cannot be edited does not keep the rest from it.
            let mut failed = false;
            for file in files {
                let path = resolve_path(&env.cwd, file);
                match edit_file(&mut parse()?, &path, file, quiet, env.vfs) {
                    Ok(()) => {},
                    Err(e) if files.len() == 1 => return Err(e),
                    Err(e) => {
                        complain(env, "sed", error_text(&e).trim_start_matches("sed: "));
                        failed = true;
                    },
                }
            }
            return Ok(CommandOutput::status(
                i32::from(failed),
                CommandOutput::None,
            ));
        }
        // The files are one stream.
        let inputs = read_inputs("sed", files, env)?;
        let lines: Vec<&str> = inputs.texts.iter().flat_map(|(_, t)| t.lines()).collect();
        let out = edit(&mut parse()?, &lines, quiet)?;
        let output = if out.is_empty() {
            CommandOutput::None
        } else {
            CommandOutput::Text(out.join("\n"))
        };
        Ok(inputs.finish(0, output))
    }
);

register_commands!(register, [SedCmd]);
