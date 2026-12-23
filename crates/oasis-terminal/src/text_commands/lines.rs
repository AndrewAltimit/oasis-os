//! `head`, `tail`, `wc`, `tac`, `rev` and `nl`.

use oasis_types::error::{OasisError, Result};

use crate::cmd_helpers::{FlagSpec, Flags, parse_flags, read_inputs};
use crate::interpreter::{CommandOutput, Environment};

const HEAD_USAGE: &str = "head [-n N|-N] [-c N] [file...]";
const TAIL_USAGE: &str = "tail [-n N|-N|-n +N] [-c N] [file...]";
const WC_USAGE: &str = "wc [-clmw] [file...]";

// ---------------------------------------------------------------------------
// head / tail
// ---------------------------------------------------------------------------

/// A line or byte count with its sign (`-n -2`, `-n +5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Count {
    sign: Option<char>,
    n: usize,
    bytes: bool,
}

/// Parse `head` / `tail` arguments: `-n N`, `-nN`, `-c N` or the historical
/// `-N`, and the files.
fn parse_count<'a>(args: &[&'a str], usage: &str) -> Result<(Count, Vec<&'a str>)> {
    let bad = |v: &str| OasisError::Command(format!("invalid count: {v}").into());
    let is_number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let mut plain = None;
    let mut rest = Vec::with_capacity(args.len());
    let mut args = args.iter().copied();
    while let Some(arg) = args.next() {
        match arg.strip_prefix('-') {
            // After `--` a `-5` is a file name (`head -- -5`).
            Some("-") => {
                rest.push(arg);
                rest.extend(args.by_ref());
            },
            Some(digits) if is_number(digits) => plain = Some(digits),
            // The option's value may look like one (`head -n -2`).
            Some("n" | "c") => {
                rest.push(arg);
                rest.extend(args.next());
            },
            _ => rest.push(arg),
        }
    }
    let spec = FlagSpec {
        switches: "q",
        valued: "nc",
        long: &[("lines", 'n'), ("bytes", 'c'), ("quiet", 'q')],
    };
    let flags: Flags<'a> = parse_flags(&rest, &spec, usage)?;
    let bytes = flags.value('c').is_some();
    let text = flags
        .value('c')
        .or(flags.value('n'))
        .or(plain)
        .unwrap_or("10");
    let sign = text.chars().next().filter(|c| matches!(c, '+' | '-'));
    let digits = &text[sign.map_or(0, char::len_utf8)..];
    if !is_number(digits) {
        return Err(bad(text));
    }
    let n = digits.parse().map_err(|_| bad(text))?;
    Ok((Count { sign, n, bytes }, flags.positional))
}

/// `text[start..end]` with both ends moved onto character boundaries.
fn byte_slice(text: &str, start: usize, end: usize) -> &str {
    let end = text.floor_char_boundary(end);
    &text[text.floor_char_boundary(start).min(end)..end]
}

/// Run `pick` on every input; several get `==> name <==` headings.
fn each_input(
    command: &str,
    files: &[&str],
    env: &mut Environment<'_>,
    pick: impl Fn(&str) -> String,
) -> Result<CommandOutput> {
    let inputs = read_inputs(command, files, env)?;
    let sections: Vec<String> = inputs
        .texts
        .iter()
        .map(|(name, text)| {
            if files.len() > 1 {
                format!("==> {name} <==\n{}", pick(text))
            } else {
                pick(text)
            }
        })
        .collect();
    let separator = if files.len() > 1 { "\n\n" } else { "\n" };
    Ok(inputs.finish(0, CommandOutput::Text(sections.join(separator))))
}

define_command!(
    HeadCmd,
    "head",
    "Show first N lines of a file",
    HEAD_USAGE,
    "text",
    |args, env| {
        let (count, files) = parse_count(args, HEAD_USAGE)?;
        each_input("head", &files, env, |text| {
            let keep = |total: usize| match count.sign {
                Some('-') => total.saturating_sub(count.n),
                _ => count.n,
            };
            if count.bytes {
                return byte_slice(text, 0, keep(text.len())).to_string();
            }
            let lines: Vec<&str> = text.lines().collect();
            lines[..keep(lines.len()).min(lines.len())].join("\n")
        })
    }
);

define_command!(
    TailCmd,
    "tail",
    "Show last N lines of a file",
    TAIL_USAGE,
    "text",
    |args, env| {
        let (count, files) = parse_count(args, TAIL_USAGE)?;
        each_input("tail", &files, env, |text| {
            // `+N` starts at line (byte) N.
            let start = |total: usize| match count.sign {
                Some('+') => count.n.saturating_sub(1).min(total),
                _ => total.saturating_sub(count.n),
            };
            if count.bytes {
                return byte_slice(text, start(text.len()), text.len()).to_string();
            }
            let lines: Vec<&str> = text.lines().collect();
            lines[start(lines.len())..].join("\n")
        })
    }
);

// ---------------------------------------------------------------------------
// wc
// ---------------------------------------------------------------------------

define_command!(
    WcCmd,
    "wc",
    "Count lines, words, and bytes",
    WC_USAGE,
    "text",
    |args, env| {
        let flags = parse_flags(args, &FlagSpec::switches("clmw"), WC_USAGE)?;
        let inputs = read_inputs("wc", &flags.positional, env)?;
        let picked: Vec<char> =
            if flags.has('l') || flags.has('w') || flags.has('m') || flags.has('c') {
                "lwmc".chars().filter(|&c| flags.has(c)).collect()
            } else {
                vec!['l', 'w', 'c']
            };
        let count = |text: &str, what: char| match what {
            'l' => text.lines().count(),
            'w' => text.split_whitespace().count(),
            'm' => text.chars().count(),
            _ => text.len(),
        };
        let mut rows: Vec<(Vec<usize>, &str)> = inputs
            .texts
            .iter()
            .map(|(name, text)| {
                (
                    picked.iter().map(|&c| count(text, c)).collect(),
                    name.as_str(),
                )
            })
            .collect();
        let several = flags.positional.len() > 1;
        if several {
            let total = (0..picked.len())
                .map(|i| rows.iter().map(|(counts, _)| counts[i]).sum())
                .collect();
            rows.push((total, "total"));
        }
        let lines: Vec<String> = rows
            .iter()
            .map(|(counts, name)| {
                // One count alone prints bare (`wc -l f` feeds arithmetic).
                if let ([n], false) = (&counts[..], several) {
                    return n.to_string();
                }
                let mut line = counts
                    .iter()
                    .map(|n| format!("{n:>8}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                if !name.is_empty() {
                    line.push(' ');
                    line.push_str(name);
                }
                line
            })
            .collect();
        Ok(inputs.finish(0, CommandOutput::Text(lines.join("\n"))))
    }
);

// ---------------------------------------------------------------------------
// tac / rev / nl
// ---------------------------------------------------------------------------

define_command!(
    TacCmd,
    "tac",
    "Print lines in reverse order",
    "tac [file...]",
    "text",
    |args, env| {
        let flags = parse_flags(args, &FlagSpec::default(), "tac [file...]")?;
        each_input("tac", &flags.positional, env, |text| {
            let mut lines: Vec<&str> = text.lines().collect();
            lines.reverse();
            lines.join("\n")
        })
    }
);

define_command!(
    RevCmd,
    "rev",
    "Reverse the characters of each line",
    "rev [file...]",
    "text",
    |args, env| {
        let flags = parse_flags(args, &FlagSpec::default(), "rev [file...]")?;
        each_input("rev", &flags.positional, env, |text| {
            let lines: Vec<String> = text.lines().map(|l| l.chars().rev().collect()).collect();
            lines.join("\n")
        })
    }
);

define_command!(
    NlCmd,
    "nl",
    "Number the lines that are not blank",
    "nl [file...]",
    "text",
    |args, env| {
        let flags = parse_flags(args, &FlagSpec::default(), "nl [file...]")?;
        let inputs = read_inputs("nl", &flags.positional, env)?;
        let mut n = 0;
        let mut out = Vec::new();
        for line in inputs.texts.iter().flat_map(|(_, text)| text.lines()) {
            if line.trim().is_empty() {
                out.push(line.to_string());
            } else {
                n += 1;
                out.push(format!("{n:>6}  {line}"));
            }
        }
        Ok(inputs.finish(0, CommandOutput::Text(out.join("\n"))))
    }
);

register_commands!(register, [HeadCmd, TailCmd, WcCmd, TacCmd, RevCmd, NlCmd]);
