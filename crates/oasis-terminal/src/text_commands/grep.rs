//! `grep`: regular expression search in files, directory trees and stdin.

use oasis_types::error::{OasisError, Result};
use oasis_vfs::{EntryKind, Vfs};

use crate::cmd_helpers::{FlagSpec, complain, error_text, parse_flags};
use crate::interpreter::{CommandOutput, Environment, resolve_path};
use crate::regex::{Options, Regex};

const GREP_USAGE: &str = "grep [-EFHLRchilnoqrsvwx] [-e <pattern>] [-m N] [-A N] [-B N] [-C N] \
                          <pattern> [file...]";

/// Deepest directory `grep -r` enters.
const MAX_DEPTH: usize = 64;

/// Files larger than this are skipped by `grep -r`.
const MAX_TREE_FILE: u64 = 10 * 1024 * 1024;

/// What to do with the matching lines.
struct Search {
    patterns: Vec<Regex>,
    invert: bool,
    numbers: bool,
    only_matching: bool,
    max: usize,
    before: usize,
    after: usize,
}

impl Search {
    fn matches(&self, line: &str) -> bool {
        self.patterns.iter().any(|p| p.is_match(line)) != self.invert
    }

    /// The parts of `line` that match (`-o`).
    fn parts(&self, line: &str) -> Vec<String> {
        let chars: Vec<char> = line.chars().collect();
        let mut out = Vec::new();
        let mut from = 0;
        while from <= chars.len() {
            let best = self
                .patterns
                .iter()
                .filter_map(|p| p.find_at(&chars, from)?[0])
                .min_by_key(|&(start, end)| (start, std::cmp::Reverse(end)));
            let Some((start, end)) = best else { break };
            if end > start {
                out.push(chars[start..end].iter().collect());
            }
            from = end.max(start + 1);
        }
        out
    }

    /// Search `text`: the output lines (`label` in front) and how many
    /// lines matched.
    fn run(&self, text: &str, label: &str) -> (Vec<String>, usize) {
        let lines: Vec<&str> = text.lines().collect();
        let hits: Vec<usize> = (0..lines.len())
            .filter(|&i| self.matches(lines[i]))
            .take(self.max)
            .collect();
        let mut out = Vec::new();
        let row = |i: usize, sep: char, text: &str| {
            let mut row = String::new();
            if !label.is_empty() {
                row.push_str(label);
                row.push(sep);
            }
            if self.numbers {
                row.push_str(&format!("{}{sep}", i + 1));
            }
            row.push_str(text);
            row
        };
        // The next line not yet printed.
        let mut next = 0;
        for (n, &hit) in hits.iter().enumerate() {
            if self.only_matching {
                if !self.invert {
                    out.extend(self.parts(lines[hit]).iter().map(|p| row(hit, ':', p)));
                }
                continue;
            }
            let start = hit.saturating_sub(self.before).max(next);
            if start > next && next > 0 && self.before + self.after > 0 {
                out.push("--".to_string());
            }
            out.extend((start..hit).map(|i| row(i, '-', lines[i])));
            out.push(row(hit, ':', lines[hit]));
            let until = hits
                .get(n + 1)
                .copied()
                .unwrap_or(lines.len())
                .min((hit + 1).saturating_add(self.after));
            out.extend((hit + 1..until).map(|i| row(i, '-', lines[i])));
            next = until;
        }
        (out, hits.len())
    }
}

/// Collect the files below `dir`, shown with the prefix the user typed.
fn walk(vfs: &dyn Vfs, dir: &str, shown: &str, depth: usize, out: &mut Vec<(String, String)>) {
    let Ok(entries) = vfs.readdir(dir) else {
        return;
    };
    for e in entries {
        let join = |base: &str| match base {
            "" => e.name.clone(),
            base => format!("{}/{}", base.trim_end_matches('/'), e.name),
        };
        let path = join(if dir == "/" { "/" } else { dir });
        let shown = join(shown);
        match e.kind {
            EntryKind::Directory => {
                if depth < MAX_DEPTH && !vfs.is_symlink(&path) {
                    walk(vfs, &path, &shown, depth + 1, out);
                }
            },
            EntryKind::File if e.size <= MAX_TREE_FILE => out.push((path, shown)),
            EntryKind::File => {},
        }
    }
}

/// The value of option `flag` as a count.
fn count(flags: &crate::cmd_helpers::Flags<'_>, flag: char) -> Result<Option<usize>> {
    flags
        .value(flag)
        .map(|v| {
            v.parse()
                .map_err(|_| OasisError::Command(format!("grep: -{flag}: bad count '{v}'").into()))
        })
        .transpose()
}

fn run_grep(args: &[&str], env: &mut Environment<'_>) -> Result<CommandOutput> {
    let spec = FlagSpec {
        switches: "EFGHLRachilnoqrsvwx",
        valued: "ABCem",
        long: &[
            ("ignore-case", 'i'),
            ("invert-match", 'v'),
            ("count", 'c'),
            ("line-number", 'n'),
            ("quiet", 'q'),
            ("recursive", 'r'),
            ("extended-regexp", 'E'),
            ("fixed-strings", 'F'),
            ("word-regexp", 'w'),
            ("line-regexp", 'x'),
            ("only-matching", 'o'),
            ("files-with-matches", 'l'),
        ],
    };
    // `-5` is `-C 5`.
    let mut context = None;
    let (mut literal, mut options_ended) = (false, false);
    let args: Vec<&str> = args
        .iter()
        .copied()
        .filter(|&a| {
            let digits = a.strip_prefix('-').unwrap_or("");
            let is_context =
                !literal && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
            // Neither operands after `--` nor the value of `-e` count.
            literal = literal && options_ended || a == "-e" || a == "--";
            options_ended |= a == "--";
            if is_context {
                context = digits.parse().ok();
            }
            !is_context
        })
        .collect();
    let flags = parse_flags(&args, &spec, GREP_USAGE)?;
    let mut operands = &flags.positional[..];
    let mut patterns: Vec<&str> = flags.values('e').collect();
    if patterns.is_empty() {
        let Some((&pattern, rest)) = operands.split_first() else {
            return Err(OasisError::Command(format!("usage: {GREP_USAGE}").into()));
        };
        patterns.push(pattern);
        operands = rest;
    }
    let options = Options {
        extended: flags.has('E'),
        ignore_case: flags.has('i'),
        fixed: flags.has('F'),
        word: flags.has('w'),
        line: flags.has('x'),
    };
    let around = count(&flags, 'C')?.or(context).unwrap_or(0);
    let search = Search {
        patterns: patterns
            .iter()
            // A pattern holding several lines matches any of them.
            .flat_map(|p| p.split('\n'))
            .map(|p| {
                Regex::new(p, options)
                    .map_err(|e| OasisError::Command(format!("grep: '{p}': {e}").into()))
            })
            .collect::<Result<_>>()?,
        invert: flags.has('v'),
        numbers: flags.has('n'),
        only_matching: flags.has('o'),
        max: count(&flags, 'm')?.unwrap_or(usize::MAX),
        before: count(&flags, 'B')?.unwrap_or(around),
        after: count(&flags, 'A')?.unwrap_or(around),
    };

    // What to search: (path, name shown); no path is stdin.
    let recursive = flags.has('r') || flags.has('R');
    let mut failed = false;
    let mut targets: Vec<(Option<String>, String)> = Vec::new();
    if operands.is_empty() && recursive {
        let mut files = Vec::new();
        walk(env.vfs, &env.cwd, "", 0, &mut files);
        targets.extend(files.into_iter().map(|(p, s)| (Some(p), s)));
    } else if operands.is_empty() {
        targets.push((None, String::new()));
    }
    for &operand in operands {
        if operand == "-" {
            targets.push((None, "(standard input)".to_string()));
            continue;
        }
        let path = resolve_path(&env.cwd, operand);
        let is_dir = env
            .vfs
            .stat(&path)
            .is_ok_and(|m| m.kind == EntryKind::Directory);
        if is_dir && recursive {
            let mut files = Vec::new();
            walk(env.vfs, &path, operand, 0, &mut files);
            targets.extend(files.into_iter().map(|(p, s)| (Some(p), s)));
        } else if is_dir {
            if operands.len() == 1 {
                return Err(OasisError::Command(
                    format!("grep: {operand}: is a directory (use -r)").into(),
                ));
            }
            complain(env, "grep", &format!("{operand}: is a directory"));
            failed = true;
        } else {
            targets.push((Some(path), operand.to_string()));
        }
    }
    let show_names = !flags.has('h') && (flags.has('H') || recursive || operands.len() > 1);

    let mut out: Vec<String> = Vec::new();
    let mut any = false;
    for (path, name) in targets {
        let text = match &path {
            None => env.stdin.clone().unwrap_or_default(),
            Some(path) => match env.vfs.read(path) {
                Ok(data) if recursive && data.contains(&0) => continue,
                Ok(data) => String::from_utf8_lossy(&data).into_owned(),
                Err(e) if operands.len() == 1 && !recursive => return Err(e),
                Err(e) => {
                    failed = true;
                    if !flags.has('s') {
                        complain(env, "grep", &error_text(&e));
                    }
                    continue;
                },
            },
        };
        let (lines, hits) = search.run(&text, if show_names { &name } else { "" });
        any |= hits > 0;
        if flags.has('q') {
            if any {
                break;
            }
        } else if flags.has('l') || flags.has('L') {
            if (hits > 0) == flags.has('l') {
                out.push(name);
            }
        } else if flags.has('c') {
            out.push(if show_names {
                format!("{name}:{hits}")
            } else {
                hits.to_string()
            });
        } else {
            out.extend(lines);
        }
    }
    for pattern in &search.patterns {
        pattern
            .check()
            .map_err(|e| OasisError::Command(format!("grep: {e}").into()))?;
    }
    // Exit status 1 when nothing matched. No placeholder text: the output
    // feeds pipes and `$(...)` (`grep x f | wc -l` counts 0).
    // `-q` asks only whether there is a match: a missing file does not undo
    // one.
    let code = if failed && !(any && flags.has('q')) {
        2
    } else {
        i32::from(!any)
    };
    let output = if out.is_empty() {
        CommandOutput::None
    } else {
        CommandOutput::Text(out.join("\n"))
    };
    Ok(CommandOutput::status(code, output))
}

define_command!(
    GrepCmd,
    "grep",
    "Search for a regular expression in text",
    GREP_USAGE,
    "text",
    |args, env| { run_grep(args, env) }
);

register_commands!(register, [GrepCmd]);
