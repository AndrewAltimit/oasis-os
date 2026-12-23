//! `tee`, `tr` and `cut`.

use oasis_types::error::{OasisError, Result};

use crate::cmd_helpers::{FlagSpec, parse_flags, read_inputs};
use crate::interpreter::CommandOutput;

const TEE_USAGE: &str = "tee [-a] <file>...";
const TR_USAGE: &str = "tr [-cds] <set1> [set2]";
const CUT_USAGE: &str = "cut (-f <fields> [-d <delim>] [-s] | -c <chars>) [file...]";

// ---------------------------------------------------------------------------
// tee
// ---------------------------------------------------------------------------

define_command!(
    TeeCmd,
    "tee",
    "Read stdin, write to files and stdout",
    TEE_USAGE,
    "text",
    |args, env| {
        let flags = parse_flags(args, &FlagSpec::switches("a"), TEE_USAGE)?;
        if flags.positional.is_empty() {
            return Err(OasisError::Command(format!("usage: {TEE_USAGE}").into()));
        }
        let input = env.stdin.clone().unwrap_or_default();
        for file in &flags.positional {
            crate::pipeline::write_redirect(&input, file, flags.has('a'), &env.cwd, env.vfs)?;
        }
        Ok(CommandOutput::Text(input))
    }
);

// ---------------------------------------------------------------------------
// tr
// ---------------------------------------------------------------------------

/// Expand a `tr` set: `a-z` ranges (ascending, at most 256 characters),
/// classes (`[:upper:]`) and the escapes `\n`, `\t`, `\r`, `\0`, `\\` and
/// `\-`.
fn expand_tr_set(set: &str) -> Result<Vec<char>> {
    let bad = |what: String| OasisError::Command(format!("tr: {what}").into());
    let set: Vec<char> = set.chars().collect();
    let mut chars = Vec::new();
    let mut i = 0;
    // One character of the set, unescaped.
    let next = |i: &mut usize| {
        let c = set.get(*i).copied()?;
        *i += 1;
        if c != '\\' {
            return Some(c);
        }
        let escaped = set.get(*i).copied();
        *i += 1;
        Some(match escaped {
            Some('n') => '\n',
            Some('t') => '\t',
            Some('r') => '\r',
            Some('0') => '\0',
            Some(other) => other,
            None => '\\',
        })
    };
    while i < set.len() {
        if set[i..].starts_with(&['[', ':'])
            && let Some(end) = set[i..].windows(2).skip(2).position(|w| w == [':', ']'])
        {
            let name: String = set[i + 2..i + 2 + end].iter().collect();
            let ranges = crate::regex::class_ranges(&name)
                .ok_or_else(|| bad(format!("unknown class [:{name}:]")))?;
            chars.extend(ranges.into_iter().flat_map(|(lo, hi)| lo..=hi));
            i += end + 4;
            continue;
        }
        let Some(lo) = next(&mut i) else { break };
        if set.get(i) != Some(&'-') || i + 1 >= set.len() {
            chars.push(lo);
            continue;
        }
        i += 1;
        let hi = next(&mut i).unwrap_or(lo);
        if hi < lo || (hi as u32 - lo as u32) >= 256 {
            return Err(bad(format!("invalid range '{lo}-{hi}'")));
        }
        chars.extend(lo..=hi);
    }
    Ok(chars)
}

define_command!(
    TrCmd,
    "tr",
    "Translate, squeeze or delete characters",
    TR_USAGE,
    "text",
    |args, env| {
        let flags = parse_flags(args, &FlagSpec::switches("cCds"), TR_USAGE)?;
        let (delete, squeeze) = (flags.has('d'), flags.has('s'));
        let (set1, set2) = match flags.positional[..] {
            [a, b] if !delete || squeeze => (a, Some(b)),
            [a] if delete || squeeze => (a, None),
            [_] => {
                return Err(OasisError::Command(
                    format!("tr: missing second set (-d deletes)\nusage: {TR_USAGE}").into(),
                ));
            },
            _ => return Err(OasisError::Command(format!("usage: {TR_USAGE}").into())),
        };
        let set1 = expand_tr_set(set1)?;
        let set2 = set2.map(expand_tr_set).transpose()?;
        let complement = flags.has('c') || flags.has('C');
        let in_set1 = |c: char| set1.contains(&c) != complement;
        let text = env.stdin.clone().unwrap_or_default();

        let mut out = String::with_capacity(text.len());
        let mut squeezed = None;
        for c in text.chars() {
            let c = match &set2 {
                _ if delete && in_set1(c) => continue,
                // A short set2 repeats its last character.
                Some(set2) if !delete && in_set1(c) => {
                    let at = set1.iter().position(|&s| s == c).unwrap_or(usize::MAX);
                    set2.get(at).or(set2.last()).copied().unwrap_or(c)
                },
                _ => c,
            };
            let repeats = match &set2 {
                Some(set2) => set2.contains(&c),
                None => in_set1(c),
            };
            if squeeze && repeats && squeezed == Some(c) {
                continue;
            }
            squeezed = Some(c);
            out.push(c);
        }
        Ok(CommandOutput::Text(out))
    }
);

// ---------------------------------------------------------------------------
// cut
// ---------------------------------------------------------------------------

define_command!(
    CutCmd,
    "cut",
    "Extract fields or columns",
    CUT_USAGE,
    "text",
    |args, env| {
        let spec = FlagSpec {
            switches: "s",
            valued: "dfcb",
            long: &[("delimiter", 'd'), ("fields", 'f'), ("characters", 'c')],
        };
        let flags = parse_flags(args, &spec, CUT_USAGE)?;
        let delim = match flags.value('d') {
            Some("\\t") | None => "\t",
            Some("") => return Err(OasisError::Command("cut: empty delimiter".into())),
            Some(d) => d,
        };
        let columns = flags.value('c').or(flags.value('b'));
        let Some(list) = columns.or(flags.value('f')) else {
            return Err(OasisError::Command(format!("usage: {CUT_USAGE}").into()));
        };
        let ranges = parse_ranges(list)?;
        let picked = |i: usize| ranges.iter().any(|&(lo, hi)| (lo..=hi).contains(&(i + 1)));
        let inputs = read_inputs("cut", &flags.positional, env)?;

        let mut result = Vec::new();
        for line in inputs.texts.iter().flat_map(|(_, text)| text.lines()) {
            if columns.is_some() {
                let chars = line.chars().enumerate().filter(|(i, _)| picked(*i));
                result.push(chars.map(|(_, c)| c).collect());
            } else if line.contains(delim) {
                let parts = line.split(delim).enumerate().filter(|(i, _)| picked(*i));
                result.push(parts.map(|(_, p)| p).collect::<Vec<_>>().join(delim));
            } else if !flags.has('s') {
                // A line without the delimiter is passed through.
                result.push(line.to_string());
            }
        }
        Ok(inputs.finish(0, CommandOutput::Text(result.join("\n"))))
    }
);

/// Parse a list like `1,3`, `2-4`, `-3` or `5-` into 1-based ranges.
fn parse_ranges(list: &str) -> Result<Vec<(usize, usize)>> {
    list.split(',')
        .map(|part| {
            let number = |s: &str, default: usize| match s {
                "" => Some(default),
                s => s.parse().ok(),
            };
            let range = match part.split_once('-') {
                Some(("", "")) => None,
                Some((a, b)) => number(a, 1).zip(number(b, usize::MAX)),
                None => part.parse().ok().map(|n| (n, n)),
            };
            range
                .filter(|&(lo, hi)| 0 < lo && lo <= hi)
                .ok_or_else(|| OasisError::Command(format!("cut: bad range '{part}'").into()))
        })
        .collect()
}

register_commands!(register, [TeeCmd, TrCmd, CutCmd]);

#[cfg(test)]
mod tests {
    use super::expand_tr_set;

    #[test]
    fn tr_sets_expand_ranges_and_escapes() {
        let s = |t: &str| expand_tr_set(t).unwrap().into_iter().collect::<String>();
        assert_eq!(s("a-e"), "abcde");
        assert_eq!(s("a-cx"), "abcx");
        assert_eq!(s("-a"), "-a");
        assert_eq!(s("a-"), "a-");
        assert_eq!(s("\\n\\-x"), "\n-x");
        assert!(expand_tr_set("z-a").is_err());
    }
}
