//! `diff`: line-by-line file comparison.

use oasis_types::error::OasisError;

use crate::cmd_helpers::{FlagSpec, parse_flags, read_inputs};
use crate::interpreter::CommandOutput;

const DIFF_USAGE: &str = "diff [-uqi] <file1> <file2>";

/// Table cells the comparison may use; a larger differing middle part is
/// shown as one change.
const MAX_CELLS: usize = 1_000_000;

/// Lines of context around a `-u` change.
const CONTEXT: usize = 3;

/// `a[a0..a1]` was replaced by `b[b0..b1]` (either may be empty).
type Change = (usize, usize, usize, usize);

/// The changes turning `a` into `b`, from a longest common subsequence.
fn changes(a: &[&str], b: &[&str]) -> Vec<Change> {
    let prefix = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (n, m) = (a.len() - prefix - suffix, b.len() - prefix - suffix);
    let (mid_a, mid_b) = (&a[prefix..prefix + n], &b[prefix..prefix + m]);
    if n == 0 && m == 0 {
        return Vec::new();
    }
    let width = m + 1;
    if n == 0 || m == 0 || (n + 1).saturating_mul(width) > MAX_CELLS {
        return vec![(prefix, prefix + n, prefix, prefix + m)];
    }
    // common[i][j]: longest common subsequence of mid_a[i..], mid_b[j..].
    let mut common = vec![0u32; (n + 1) * width];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            common[i * width + j] = if mid_a[i] == mid_b[j] {
                common[(i + 1) * width + j + 1] + 1
            } else {
                common[(i + 1) * width + j].max(common[i * width + j + 1])
            };
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && mid_a[i] == mid_b[j] {
            i += 1;
            j += 1;
            continue;
        }
        let (i0, j0) = (i, j);
        while (i < n || j < m) && !(i < n && j < m && mid_a[i] == mid_b[j]) {
            if j == m || i < n && common[(i + 1) * width + j] >= common[i * width + j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
        out.push((prefix + i0, prefix + i, prefix + j0, prefix + j));
    }
    out
}

/// `3` or `3,5` for the lines after index `start` up to `end`.
fn span(start: usize, end: usize) -> String {
    if end <= start + 1 {
        end.max(start).to_string()
    } else {
        format!("{},{end}", start + 1)
    }
}

/// The traditional `2,3c2` format.
fn normal(changes: &[Change], a: &[&str], b: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for &(a0, a1, b0, b1) in changes {
        let op = match (a0 == a1, b0 == b1) {
            (true, _) => 'a',
            (_, true) => 'd',
            _ => 'c',
        };
        out.push(format!("{}{op}{}", span(a0, a1), span(b0, b1)));
        out.extend(a[a0..a1].iter().map(|l| format!("< {l}")));
        if op == 'c' {
            out.push("---".to_string());
        }
        out.extend(b[b0..b1].iter().map(|l| format!("> {l}")));
    }
    out
}

/// The `diff -u` format.
fn unified(changes: &[Change], a: &[&str], b: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = changes;
    while let Some(first) = rest.first() {
        // Changes whose context would touch share a hunk.
        let len = 1 + rest
            .windows(2)
            .take_while(|w| w[1].0 - w[0].1 <= 2 * CONTEXT)
            .count();
        let (hunk, tail) = rest.split_at(len);
        rest = tail;
        let before = first.0.min(CONTEXT);
        let last = hunk[len - 1];
        let after = (a.len() - last.1).min(CONTEXT);
        let (a0, a1) = (first.0 - before, last.1 + after);
        let (b0, b1) = (first.2 - before, last.3 + after);
        let range = |lo: usize, hi: usize| match hi - lo {
            0 => format!("{lo},0"),
            1 => format!("{}", lo + 1),
            n => format!("{},{n}", lo + 1),
        };
        out.push(format!("@@ -{} +{} @@", range(a0, a1), range(b0, b1)));
        let mut at = a0;
        for &(c0, c1, d0, d1) in hunk {
            out.extend(a[at..c0].iter().map(|l| format!(" {l}")));
            out.extend(a[c0..c1].iter().map(|l| format!("-{l}")));
            out.extend(b[d0..d1].iter().map(|l| format!("+{l}")));
            at = c1;
        }
        out.extend(a[at..a1].iter().map(|l| format!(" {l}")));
    }
    out
}

define_command!(
    DiffCmd,
    "diff",
    "Compare two files line by line",
    DIFF_USAGE,
    "text",
    |args, env| {
        let flags = parse_flags(args, &FlagSpec::switches("uqi"), DIFF_USAGE)?;
        let [name1, name2] = flags.positional[..] else {
            return Err(OasisError::Command(format!("usage: {DIFF_USAGE}").into()));
        };
        let mut texts = Vec::new();
        for name in [name1, name2] {
            texts.extend(read_inputs("diff", &[name], env)?.texts);
        }
        let a: Vec<&str> = texts[0].1.lines().collect();
        let b: Vec<&str> = texts[1].1.lines().collect();
        let changes = if flags.has('i') {
            let fold = |lines: &[&str]| lines.iter().map(|l| l.to_lowercase()).collect::<Vec<_>>();
            let (a, b) = (fold(&a), fold(&b));
            changes(
                &a.iter().map(String::as_str).collect::<Vec<_>>(),
                &b.iter().map(String::as_str).collect::<Vec<_>>(),
            )
        } else {
            changes(&a, &b)
        };
        // Silent when equal; exit 1 when the files differ.
        if changes.is_empty() {
            return Ok(CommandOutput::None);
        }
        let lines = if flags.has('q') {
            vec![format!("Files {name1} and {name2} differ")]
        } else if flags.has('u') {
            let mut lines = vec![format!("--- {name1}"), format!("+++ {name2}")];
            lines.extend(unified(&changes, &a, &b));
            lines
        } else {
            normal(&changes, &a, &b)
        };
        Ok(CommandOutput::status(
            1,
            CommandOutput::Text(lines.join("\n")),
        ))
    }
);

register_commands!(register, [DiffCmd]);
