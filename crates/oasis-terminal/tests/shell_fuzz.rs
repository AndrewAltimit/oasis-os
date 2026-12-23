//! Random command lines must neither panic, hang nor eat memory.

#![allow(clippy::unwrap_used)]

use std::time::Duration;

use oasis_terminal::{CommandRegistry, Environment, register_builtins};
use oasis_vfs::{MemoryVfs, Vfs};

/// Pieces of shell syntax, command names and awkward operands.
const PIECES: &[&str] = &[
    "(",
    ")",
    "((",
    "))",
    "{",
    "}",
    "[[",
    "]]",
    "[",
    "]",
    "$(",
    "$((",
    "${",
    "$",
    "`",
    "'",
    "\"",
    "\\",
    ";",
    ";;",
    "&",
    "&&",
    "||",
    "|",
    "!",
    "#",
    "\n",
    " ",
    " ",
    " ",
    " ",
    " ",
    "=",
    "+=",
    "<",
    ">",
    ">>",
    "2>",
    "2>&1",
    "<<",
    "<<<",
    "<<E\n",
    "\nE\n",
    "if",
    "then",
    "else",
    "elif",
    "fi",
    "for",
    "in",
    "do",
    "done",
    "while",
    "until",
    "case",
    "esac",
    "function",
    "f()",
    "f",
    "x",
    "X",
    "$X",
    "$?",
    "$@",
    "$1",
    "${X:",
    "${#X}",
    "${X//",
    "${X%%",
    ":-",
    "*",
    "?",
    "/",
    "**",
    "+",
    "-",
    "%",
    "<<",
    ",",
    "..",
    "{1..3}",
    "{a,b}",
    "1",
    "0",
    "-1",
    "9223372036854775807",
    "999",
    "é",
    "echo",
    "printf",
    "'%*d%s'",
    "read X",
    "shift",
    "exit",
    "return",
    "break",
    "continue",
    "eval",
    "source s",
    "local",
    "set --",
    "true",
    "false",
    "test",
    "seq 3",
    "cat",
    "grep",
    "'\\(a*\\)*'",
    "-E",
    "sed",
    "s/x*/&&/g",
    "1,2d",
    "sort",
    "-k2",
    "cut",
    "-f1-",
    "tr",
    "a-z",
    "[:alpha:]",
    "head",
    "-n",
    "tail",
    "+2",
    "uniq",
    "wc",
    "tee x",
    "find",
    "-name",
    "ls",
    "cd",
    "/w",
    "diff t t",
    "xargs",
    "expr",
    "date",
    "+%s",
    "history",
    "!!",
    "!$",
    "alias",
    "unset",
    "time",
    "command",
    "-v",
    "help",
    "type",
    "rm",
    "cp",
    "mv",
    "t",
    "s",
    "&",
    "wait",
    "jobs",
    "fg",
    "kill %1",
    "rev",
    "tac",
];

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// A well-formed word.
fn word(rng: &mut Rng, depth: usize) -> String {
    let leaf = depth == 0;
    match rng.below(if leaf { 8 } else { 14 }) {
        0 => "$X".to_string(),
        1 => "\"a $1 b\"".to_string(),
        2 => "'q $X'".to_string(),
        3 => "*".to_string(),
        4 => "{1..3}".to_string(),
        5 => rng.below(20).to_string(),
        6 | 7 => ["a", "t", "s", "é"][rng.below(4)].to_string(),
        8 => format!("$({})", command(rng, depth - 1)),
        9 => format!("\"$({})\"", command(rng, depth - 1)),
        10 => format!("$(( {} ))", arithmetic(rng, depth - 1)),
        11 => {
            let op = [":-", ":=", ":+", "#", "##", "%", "%%", "/", "//"][rng.below(9)];
            format!("${{X{op}{}}}", word(rng, depth - 1))
        },
        12 => format!("${{X:{}:{}}}", rng.below(5), rng.below(5)),
        _ => format!("`echo {}`", ["a", "$X", "'b'"][rng.below(3)]),
    }
}

fn arithmetic(rng: &mut Rng, depth: usize) -> String {
    if depth == 0 {
        return ["1", "X", "0", "X++", "9223372036854775807", "-1"][rng.below(6)].to_string();
    }
    let op = [
        "+", "-", "*", "/", "%", "**", "<<", ">>", "&&", "||", "<", "==", ",", "?1:",
    ][rng.below(14)];
    let (a, b) = (arithmetic(rng, depth - 1), arithmetic(rng, depth - 1));
    format!("({a}) {op} ({b})")
}

/// A well-formed command line.
fn command(rng: &mut Rng, depth: usize) -> String {
    if depth == 0 {
        return ["echo a", "true", "false", "seq 3", "cat t", "X=1", "read X"][rng.below(7)]
            .to_string();
    }
    let d = depth - 1;
    match rng.below(18) {
        0..=2 => format!("echo {} {}", word(rng, d), word(rng, d)),
        3 => format!("X={}; X+={}", word(rng, d), word(rng, d)),
        4 => format!("{} | {}", command(rng, d), command(rng, d)),
        5 => format!("{} && {}", command(rng, d), command(rng, d)),
        6 => format!("! {} || {}", command(rng, 0), command(rng, d)),
        7 => format!("({})", command(rng, d)),
        8 => format!("{{ {}; }} > x 2>&1", command(rng, d)),
        9 => format!(
            "if {}; then {}; else {}; fi",
            command(rng, d),
            command(rng, d),
            command(rng, d)
        ),
        10 => format!(
            "for i in {} {}; do {}; done",
            word(rng, d),
            word(rng, d),
            command(rng, d)
        ),
        11 => format!("seq 3 | while read X; do {}; done", command(rng, d)),
        12 => format!(
            "case {} in {}) {};; *) {};; esac",
            word(rng, d),
            word(rng, 0),
            command(rng, d),
            command(rng, d)
        ),
        13 => format!("f() {{ {}; }}; f {}", command(rng, d), word(rng, d)),
        14 => format!("[[ {} == {} ]]", word(rng, d), word(rng, d)),
        15 => format!("(( {} ))", arithmetic(rng, d)),
        16 => format!(
            "sed s/{}/{}/ <<< {}",
            rng.below(9),
            rng.below(9),
            word(rng, d)
        ),
        _ => format!("{}\n{}", command(rng, d), command(rng, d)),
    }
}

#[test]
fn random_programs_do_not_panic_or_hang() {
    run_lines(1500, |rng| {
        let mut line = command(rng, 4);
        // One in four is damaged.
        if rng.below(4) == 0 {
            let at = line.floor_char_boundary(rng.below(line.len() + 1));
            line.insert_str(at, PIECES[rng.below(PIECES.len())]);
            line.truncate(line.floor_char_boundary(line.len() - rng.below(3)));
        }
        line
    });
}

#[test]
fn random_lines_do_not_panic_or_hang() {
    run_lines(3000, |rng| {
        (0..1 + rng.below(14))
            .flat_map(|_| {
                let space = if rng.below(3) > 0 { " " } else { "" };
                [PIECES[rng.below(PIECES.len())], space]
            })
            .collect()
    });
}

/// Run `lines` lines from `next` (`SHELL_FUZZ_LINES`, `SHELL_FUZZ_SEED` and
/// `SHELL_FUZZ_TRACE` adjust a manual run).
fn run_lines(lines: usize, next: impl Fn(&mut Rng) -> String) {
    let lines: usize = std::env::var("SHELL_FUZZ_LINES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(lines);
    let seed = std::env::var("SHELL_FUZZ_SEED")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(0x9e37_79b9_7f4a_7c15);
    let mut rng = Rng(seed);
    let mut slowest = (Duration::ZERO, String::new());
    for round in 0..lines.div_ceil(50) {
        let mut reg = CommandRegistry::new();
        register_builtins(&mut reg);
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/w").unwrap();
        vfs.write("/w/t", b"b 2\na 10\n").unwrap();
        vfs.write("/w/s", b"echo $1; X=2").unwrap();
        for _ in 0..50 {
            let line = next(&mut rng);
            if std::env::var_os("SHELL_FUZZ_TRACE").is_some() {
                eprintln!("{round}: {line:?}");
            }
            let mut env = Environment {
                cwd: "/w".to_string(),
                vfs: &mut vfs,
                power: None,
                time: None,
                usb: None,
                network: None,
                tls: None,
                stdin: None,
                stderr: String::new(),
            };
            let start = web_time::Instant::now();
            let _ = reg.execute(&line, &mut env);
            reg.run_detached(&mut env, |reg, env| {
                let _ = reg.run_script_source(&line, env);
            });
            let took = start.elapsed();
            if took > slowest.0 {
                slowest = (took, line);
            }
        }
    }
    // Loops stop at their iteration limit; anything near this is a hang.
    assert!(
        slowest.0 < Duration::from_secs(20),
        "{:?} took {:?}",
        slowest.1,
        slowest.0
    );
    eprintln!("slowest: {:?} {:?}", slowest.0, slowest.1);
}
