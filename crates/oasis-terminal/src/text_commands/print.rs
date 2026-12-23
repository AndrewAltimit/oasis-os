//! `echo` and `printf`.
//!
//! Text in this shell carries no final newline (every command's output is
//! its own lines), so `echo -n` and a `printf` format without `\n` print
//! the same as with one.

use oasis_types::error::{OasisError, Result};

use crate::interpreter::CommandOutput;

/// Longest `printf` result, and widest field.
const MAX_OUTPUT: usize = 256 * 1024;
const MAX_WIDTH: usize = 4096;

type Chars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

/// Take up to `max` digits in `radix` off `chars`.
fn take_number(chars: &mut Chars<'_>, radix: u32, max: usize) -> Option<u32> {
    let mut n = None;
    for _ in 0..max {
        let Some(d) = chars.peek().and_then(|c| c.to_digit(radix)) else {
            break;
        };
        n = Some(n.unwrap_or(0u32).wrapping_mul(radix) | d);
        chars.next();
    }
    n
}

/// Append what the escape after a backslash stands for, taking it off
/// `chars`; an unknown one is copied as written. `false` for `\c`, which
/// ends the output.
fn unescape(chars: &mut Chars<'_>, out: &mut String) -> bool {
    if let Some(n) = take_number(chars, 8, 3) {
        out.extend(char::from_u32(n));
        return true;
    }
    let Some(c) = chars.next() else {
        out.push('\\');
        return true;
    };
    match c {
        'n' => out.push('\n'),
        't' => out.push('\t'),
        'r' => out.push('\r'),
        'a' => out.push('\x07'),
        'b' => out.push('\x08'),
        'f' => out.push('\x0c'),
        'v' => out.push('\x0b'),
        'e' | 'E' => out.push('\x1b'),
        '\\' => out.push('\\'),
        '"' => out.push('"'),
        '\'' => out.push('\''),
        'c' => return false,
        'x' | 'u' | 'U' => {
            let max = match c {
                'x' => 2,
                'u' => 4,
                _ => 8,
            };
            match take_number(chars, 16, max) {
                Some(n) => out.push(char::from_u32(n).unwrap_or(char::REPLACEMENT_CHARACTER)),
                None => out.extend(['\\', c]),
            }
        },
        other => out.extend(['\\', other]),
    }
    true
}

/// Replace the backslash escapes of `text`; `false` when `\c` ended it.
fn unescape_all(text: &str, out: &mut String) -> bool {
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
        } else if !unescape(&mut chars, out) {
            return false;
        }
    }
    true
}

/// `text` as command output: the final newline ends the last line.
fn printed(mut text: String) -> CommandOutput {
    if text.is_empty() {
        return CommandOutput::None;
    }
    if text.ends_with('\n') {
        text.pop();
    }
    CommandOutput::Text(text)
}

define_command!(
    EchoCmd,
    "echo",
    "Print text",
    "echo [-neE] [text...]",
    "general",
    |args, _env| {
        let is_flag = |a: &&&str| {
            a.strip_prefix('-')
                .is_some_and(|f| !f.is_empty() && f.chars().all(|c| "neE".contains(c)))
        };
        let flags: String = args.iter().take_while(is_flag).copied().collect();
        let text = args[args.iter().take_while(is_flag).count()..].join(" ");
        let escapes = flags.chars().rfind(|c| matches!(c, 'e' | 'E')) == Some('e');
        let mut out = String::new();
        if escapes {
            unescape_all(&text, &mut out);
        } else {
            out = text;
        }
        if flags.contains('n') {
            return Ok(printed(out));
        }
        Ok(CommandOutput::Text(out))
    }
);

/// A `%` conversion of a `printf` format.
#[derive(Debug, Default)]
struct Conversion {
    left: bool,
    zero: bool,
    plus: bool,
    space: bool,
    alt: bool,
    width: usize,
    precision: Option<usize>,
}

impl Conversion {
    /// Pad `body` (already with sign/prefix) to the width.
    fn pad(&self, body: &str, zeros: bool) -> String {
        let fill = self.width.saturating_sub(body.chars().count());
        if self.left {
            format!("{body}{}", " ".repeat(fill))
        } else if zeros {
            let sign = body.len() - body.trim_start_matches(['+', '-', ' ']).len();
            format!("{}{}{}", &body[..sign], "0".repeat(fill), &body[sign..])
        } else {
            format!("{}{body}", " ".repeat(fill))
        }
    }

    fn signed(&self, negative: bool, digits: &str) -> String {
        let sign = match (negative, self.plus, self.space) {
            (true, _, _) => "-",
            (_, true, _) => "+",
            (_, _, true) => " ",
            _ => "",
        };
        format!("{sign}{digits}")
    }
}

fn bad_number(arg: &str) -> OasisError {
    OasisError::Command(format!("printf: {arg}: not a number").into())
}

/// An integer argument: decimal, `0x..`, or `'c` for a character's code.
fn integer(arg: &str) -> Result<i64> {
    if let Some(c) = arg.strip_prefix(['\'', '"']) {
        return Ok(c.chars().next().map_or(0, |c| i64::from(u32::from(c))));
    }
    let arg = arg.trim();
    let (negative, digits) = match arg.strip_prefix('-') {
        Some(d) => (true, d),
        None => (false, arg.strip_prefix('+').unwrap_or(arg)),
    };
    if digits.is_empty() {
        return if arg.is_empty() {
            Ok(0)
        } else {
            Err(bad_number(arg))
        };
    }
    let value = match digits.strip_prefix("0x").or(digits.strip_prefix("0X")) {
        Some(hex) => i64::from_str_radix(hex, 16),
        None if digits.starts_with(|c: char| c.is_ascii_digit()) => digits.parse(),
        None => return Err(bad_number(arg)),
    }
    .map_err(|_| bad_number(arg))?;
    Ok(if negative { -value } else { value })
}

/// `value` in C's `%e` style (`1.500000e+03`).
fn exponent(value: f64, precision: usize) -> String {
    let text = format!("{value:.precision$e}");
    match text.split_once('e') {
        Some((mantissa, exp)) => {
            let (sign, digits) = match exp.strip_prefix('-') {
                Some(d) => ('-', d),
                None => ('+', exp),
            };
            format!("{mantissa}e{sign}{digits:0>2}")
        },
        None => text,
    }
}

/// Format `format` once, taking arguments from `args`. `Ok(false)`: the
/// output was ended by `\c`.
fn format_once(
    format: &str,
    args: &mut std::iter::Peekable<std::slice::Iter<'_, &str>>,
    out: &mut String,
) -> Result<bool> {
    let mut chars = format.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if !unescape(&mut chars, out) {
                return Ok(false);
            }
            continue;
        }
        if c != '%' {
            out.push(c);
            continue;
        }
        let mut conv = Conversion::default();
        while let Some(&f) = chars.peek() {
            match f {
                '-' => conv.left = true,
                '0' => conv.zero = true,
                '+' => conv.plus = true,
                ' ' => conv.space = true,
                '#' => conv.alt = true,
                _ => break,
            }
            chars.next();
        }
        let mut count = |chars: &mut Chars<'_>| -> Result<i64> {
            if chars.next_if_eq(&'*').is_some() {
                return args.next().map_or(Ok(0), |a| integer(a));
            }
            let mut n = 0i64;
            while let Some(d) = chars.peek().and_then(|c| c.to_digit(10)) {
                n = n.saturating_mul(10).saturating_add(i64::from(d));
                chars.next();
            }
            Ok(n)
        };
        let clamp = |n: u64| usize::try_from(n).unwrap_or(MAX_WIDTH).min(MAX_WIDTH);
        let width = count(&mut chars)?;
        conv.left |= width < 0;
        conv.width = clamp(width.unsigned_abs());
        if chars.next_if_eq(&'.').is_some() {
            conv.precision = Some(clamp(count(&mut chars)?.max(0).unsigned_abs()));
        }
        while chars.next_if(|c| matches!(c, 'l' | 'h' | 'z')).is_some() {}
        let Some(kind) = chars.next() else {
            return Err(OasisError::Command(
                "printf: '%' at the end of the format (write %% for a percent sign)".into(),
            ));
        };
        if kind == '%' {
            out.push('%');
            continue;
        }
        if !"sbcdiuxXofFeEgG".contains(kind) {
            return Err(OasisError::Command(
                format!("printf: %{kind}: unknown conversion").into(),
            ));
        }
        let arg = args.next().copied().unwrap_or("");
        let text = match kind {
            's' | 'b' => {
                let mut text = String::new();
                let mut more = true;
                if kind == 'b' {
                    more = unescape_all(arg, &mut text);
                } else {
                    text = arg.to_string();
                }
                if let Some(p) = conv.precision {
                    text = text.chars().take(p).collect();
                }
                if !more {
                    out.push_str(&conv.pad(&text, false));
                    return Ok(false);
                }
                conv.pad(&text, false)
            },
            'c' => conv.pad(&arg.chars().take(1).collect::<String>(), false),
            'd' | 'i' | 'u' => {
                let n = integer(arg)?;
                let digits = n.unsigned_abs().to_string();
                let digits = format!("{digits:0>width$}", width = conv.precision.unwrap_or(1));
                let body = conv.signed(n < 0, &digits);
                conv.pad(&body, conv.zero && conv.precision.is_none())
            },
            'x' | 'X' | 'o' => {
                let n = integer(arg)?;
                let body = match (kind, conv.alt) {
                    ('x', false) => format!("{n:x}"),
                    ('x', true) => format!("{n:#x}"),
                    ('X', false) => format!("{n:X}"),
                    ('X', true) => format!("0X{n:X}"),
                    (_, false) => format!("{n:o}"),
                    (_, true) => format!("0{n:o}"),
                };
                conv.pad(&body, conv.zero)
            },
            _ => {
                let value: f64 = match arg.trim() {
                    "" => 0.0,
                    a => a.parse().map_err(|_| bad_number(arg))?,
                };
                let precision = conv.precision.unwrap_or(6);
                let magnitude = value.abs();
                let digits = match kind {
                    'e' | 'E' => exponent(magnitude, precision),
                    'g' | 'G' if magnitude != 0.0 && !(1e-4..1e15).contains(&magnitude) => {
                        exponent(magnitude, precision.saturating_sub(1))
                    },
                    'g' | 'G' => {
                        let whole = magnitude.max(1.0).log10() as usize + 1;
                        let text = format!("{magnitude:.*}", precision.saturating_sub(whole));
                        if text.contains('.') {
                            text.trim_end_matches('0').trim_end_matches('.').to_string()
                        } else {
                            text
                        }
                    },
                    _ => format!("{magnitude:.precision$}"),
                };
                let body = conv.signed(value.is_sign_negative(), &digits);
                let body = if kind.is_uppercase() {
                    body.to_uppercase()
                } else {
                    body
                };
                conv.pad(&body, conv.zero && value.is_finite())
            },
        };
        out.push_str(&text);
    }
    Ok(true)
}

define_command!(
    PrintfCmd,
    "printf",
    "Print formatted text (%s %d %x %f %5s %-5s %05d %.2f \\n \\t)",
    "printf <format> [args...]",
    "general",
    |args, _env| {
        let args = match args {
            ["--", rest @ ..] => rest,
            _ => args,
        };
        let Some((format, rest)) = args.split_first() else {
            return Err(OasisError::Command(
                "usage: printf <format> [args...]".into(),
            ));
        };
        let mut out = String::new();
        let mut rest = rest.iter().peekable();
        // The format repeats while it uses up arguments.
        loop {
            let left = rest.len();
            let more = format_once(format, &mut rest, &mut out)?;
            if out.len() > MAX_OUTPUT {
                return Err(OasisError::Command("printf: output too long".into()));
            }
            if !more || rest.len() == 0 || rest.len() == left {
                break;
            }
        }
        Ok(printed(out))
    }
);

register_commands!(register, [EchoCmd, PrintfCmd]);
