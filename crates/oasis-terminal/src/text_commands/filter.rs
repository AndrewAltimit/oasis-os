//! `sort` and `uniq`.

use std::cmp::Ordering;

use oasis_types::error::{OasisError, Result};

use crate::cmd_helpers::{FlagSpec, parse_flags, read_inputs};
use crate::interpreter::CommandOutput;

const SORT_USAGE: &str = "sort [-bfnru] [-t <sep>] [-k <field>[,<last>]] [file...]";
const UNIQ_USAGE: &str = "uniq [-cdiu] [file]";

// ---------------------------------------------------------------------------
// sort
// ---------------------------------------------------------------------------

/// The number a line starts with (`-3.5kg` is -3.5; none is 0).
fn leading_number(s: &str) -> f64 {
    let s = s.trim_start();
    let mut end = 0;
    let mut dot = false;
    for (i, c) in s.char_indices() {
        match c {
            '-' if i == 0 => {},
            '.' if !dot => dot = true,
            c if c.is_ascii_digit() => {},
            _ => break,
        }
        end = i + 1;
    }
    s[..end].parse().unwrap_or(0.0)
}

/// The sort key `-k FIRST[,LAST]` picks from a line (1-based fields,
/// separated by `sep` or by runs of blanks).
fn key_fields<'l>(line: &'l str, sep: Option<&str>, first: usize, last: usize) -> &'l str {
    // Byte ranges of the fields.
    let mut fields: Vec<(usize, usize)> = Vec::new();
    match sep {
        Some(sep) => {
            let mut at = 0;
            for part in line.split(sep) {
                fields.push((at, at + part.len()));
                at += part.len() + sep.len();
            }
        },
        None => {
            let base = line.as_ptr() as usize;
            fields.extend(line.split_whitespace().map(|w| {
                let start = w.as_ptr() as usize - base;
                (start, start + w.len())
            }));
        },
    }
    let Some(&(start, _)) = fields.get(first - 1) else {
        return "";
    };
    let end = fields[..last.min(fields.len())]
        .last()
        .map_or(start, |f| f.1);
    &line[start..end.max(start)]
}

/// `-k` values: `2`, `2,3`, `2n`, `2,2nr` (letters as in the options).
fn parse_key(text: &str) -> Result<(usize, usize, String)> {
    let bad = || OasisError::Command(format!("sort: bad key '{text}'").into());
    let mut letters = String::new();
    let mut number = |part: &str| -> Result<usize> {
        let end = part
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(part.len());
        if !part[end..].chars().all(|c| "bfnr".contains(c)) {
            return Err(bad());
        }
        letters.push_str(&part[end..]);
        part[..end].parse().ok().filter(|&n| n > 0).ok_or_else(bad)
    };
    let (first, last) = match text.split_once(',') {
        Some((a, b)) => (number(a)?, number(b)?),
        None => (number(text)?, usize::MAX),
    };
    Ok((first, last, letters))
}

define_command!(
    SortCmd,
    "sort",
    "Sort lines of text",
    SORT_USAGE,
    "text",
    |args, env| {
        let spec = FlagSpec {
            switches: "bfnru",
            valued: "kt",
            long: &[
                ("reverse", 'r'),
                ("numeric-sort", 'n'),
                ("unique", 'u'),
                ("ignore-case", 'f'),
                ("key", 'k'),
                ("field-separator", 't'),
            ],
        };
        let flags = parse_flags(args, &spec, SORT_USAGE)?;
        let key = flags.value('k').map(parse_key).transpose()?;
        let has = |c| flags.has(c) || key.as_ref().is_some_and(|k| k.2.contains(c));
        let (numeric, fold, reverse) = (has('n'), has('f'), has('r'));
        let sep = match flags.value('t') {
            Some("\\t") => Some("\t"),
            Some("") => return Err(OasisError::Command("sort: empty separator".into())),
            sep => sep,
        };
        let inputs = read_inputs("sort", &flags.positional, env)?;

        // (text key, numeric key, line), so keys are computed once.
        let mut rows: Vec<(String, f64, &str)> = inputs
            .texts
            .iter()
            .flat_map(|(_, text)| text.lines())
            .map(|line| {
                let field = match &key {
                    Some((first, last, _)) => key_fields(line, sep, *first, *last),
                    None => line,
                };
                if numeric {
                    (String::new(), leading_number(field), line)
                } else if fold {
                    (field.to_lowercase(), 0.0, line)
                } else {
                    (field.to_string(), 0.0, line)
                }
            })
            .collect();
        let by_key = |a: &(String, f64, &str), b: &(String, f64, &str)| {
            a.1.partial_cmp(&b.1)
                .unwrap_or(Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        };
        rows.sort_by(|a, b| {
            // Equal keys fall back to the whole line (not with `-u`,
            // which keeps the first of them).
            let whole = || {
                if flags.has('u') {
                    Ordering::Equal
                } else {
                    a.2.cmp(b.2)
                }
            };
            let order = by_key(a, b).then_with(whole);
            if reverse { order.reverse() } else { order }
        });
        if flags.has('u') {
            rows.dedup_by(|a, b| by_key(a, b) == Ordering::Equal);
        }
        let lines: Vec<&str> = rows.iter().map(|r| r.2).collect();
        Ok(inputs.finish(0, CommandOutput::Text(lines.join("\n"))))
    }
);

// ---------------------------------------------------------------------------
// uniq
// ---------------------------------------------------------------------------

define_command!(
    UniqCmd,
    "uniq",
    "Remove adjacent duplicate lines",
    UNIQ_USAGE,
    "text",
    |args, env| {
        let flags = parse_flags(args, &FlagSpec::switches("cdiu"), UNIQ_USAGE)?;
        if flags.positional.len() > 1 {
            return Err(OasisError::Command(format!("usage: {UNIQ_USAGE}").into()));
        }
        let inputs = read_inputs("uniq", &flags.positional, env)?;
        let mut groups: Vec<(usize, &str)> = Vec::new();
        for line in inputs.texts.iter().flat_map(|(_, text)| text.lines()) {
            let same = |other: &str| {
                other == line || flags.has('i') && other.to_lowercase() == line.to_lowercase()
            };
            match groups.last_mut() {
                Some((count, first)) if same(first) => *count += 1,
                _ => groups.push((1, line)),
            }
        }
        let result: Vec<String> = groups
            .into_iter()
            .filter(|&(n, _)| (!flags.has('d') || n > 1) && (!flags.has('u') || n == 1))
            .map(|(n, line)| {
                if flags.has('c') {
                    format!("{n:>7} {line}")
                } else {
                    line.to_string()
                }
            })
            .collect();
        Ok(inputs.finish(0, CommandOutput::Text(result.join("\n"))))
    }
);

register_commands!(register, [SortCmd, UniqCmd]);
