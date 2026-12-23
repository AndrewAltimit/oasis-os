//! `seq` and `expr`.

use oasis_types::error::OasisError;

use crate::cmd_helpers::{FlagSpec, parse_flags};
use crate::interpreter::CommandOutput;

// ---------------------------------------------------------------------------
// seq
// ---------------------------------------------------------------------------

const SEQ_USAGE: &str = "seq [-w] [-s <sep>] [first [step]] <last>";

/// Most numbers `seq` prints.
const MAX_SEQ: i128 = 100_000;

/// A decimal number as an integer scaled by `10^places`.
fn scaled(text: &str, places: u32) -> Option<i128> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(d) => (true, d),
        None => (false, text),
    };
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let all_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() && fraction.is_empty() || !all_digits(whole) || !all_digits(fraction) {
        return None;
    }
    let padded = format!("{whole}{fraction:0<width$}", width = places as usize);
    let value: i128 = padded.parse::<i64>().ok()?.into();
    Some(if negative { -value } else { value })
}

define_command!(
    SeqCmd,
    "seq",
    "Print a sequence of numbers",
    SEQ_USAGE,
    "dev",
    |args, _env| {
        // Negative numbers are operands, not options.
        let is_number = |a: &str| scaled(a, 0).is_some() || scaled(a, 18).is_some();
        let (numbers, options): (Vec<&str>, Vec<&str>) =
            args.iter().copied().partition(|a| is_number(a));
        let spec = FlagSpec {
            switches: "w",
            valued: "s",
            long: &[("separator", 's'), ("equal-width", 'w')],
        };
        let flags = parse_flags(&options, &spec, SEQ_USAGE)?;
        if let Some(bad) = flags.positional.first() {
            return Err(OasisError::Command(
                format!("seq: invalid number: {bad}").into(),
            ));
        }
        let (first, step, last) = match numbers[..] {
            [last] => ("1", "1", last),
            [first, last] => (first, "1", last),
            [first, step, last] => (first, step, last),
            _ => return Err(OasisError::Command(format!("usage: {SEQ_USAGE}").into())),
        };
        let places = [first, step, last]
            .iter()
            .filter_map(|n| n.split_once('.'))
            .map(|(_, fraction)| fraction.len() as u32)
            .max()
            .unwrap_or(0);
        let parse = |n: &str| {
            scaled(n, places)
                .ok_or_else(|| OasisError::Command(format!("seq: {n}: number too large").into()))
        };
        let (first, step, last) = (parse(first)?, parse(step)?, parse(last)?);
        if step == 0 {
            return Err(OasisError::Command("seq: the step cannot be 0".into()));
        }
        let count = if (last - first) * step.signum() < 0 {
            0
        } else {
            (last - first) / step + 1
        };
        if count > MAX_SEQ {
            return Err(OasisError::Command(
                format!("seq: {count} numbers (at most {MAX_SEQ})").into(),
            ));
        }
        let scale = 10i128.pow(places);
        let mut result: Vec<String> = (0..count)
            .map(|i| {
                let n = first + i * step;
                let sign = if n < 0 { "-" } else { "" };
                let n = n.abs();
                if places == 0 {
                    format!("{sign}{n}")
                } else {
                    let width = places as usize;
                    format!("{sign}{}.{:0width$}", n / scale, n % scale)
                }
            })
            .collect();
        if flags.has('w') {
            let width = result.iter().map(String::len).max().unwrap_or(0);
            for n in &mut result {
                let at = usize::from(n.starts_with('-'));
                n.insert_str(at, &"0".repeat(width - n.len()));
            }
        }
        if result.is_empty() {
            return Ok(CommandOutput::None);
        }
        Ok(CommandOutput::Text(
            result.join(flags.value('s').unwrap_or("\n")),
        ))
    }
);

// ---------------------------------------------------------------------------
// expr
// ---------------------------------------------------------------------------

define_command!(
    ExprCmd,
    "expr",
    "Evaluate an arithmetic expression (whole numbers divide to whole numbers)",
    "expr <expression>",
    "dev",
    |args, _env| {
        if args.is_empty() {
            return Err(OasisError::Command("usage: expr <expression>".into()));
        }
        let value = eval_expr(&args.join(" "))
            .map_err(|e| OasisError::Command(format!("expr: {e}").into()))?;
        // Like the POSIX command: a result of 0 is "false".
        let code = i32::from(value.float() == 0.0);
        let text = match value {
            Number::Int(n) => n.to_string(),
            Number::Float(x) => x.to_string(),
        };
        Ok(CommandOutput::status(code, CommandOutput::Text(text)))
    }
);

/// Maximum nesting depth for parenthesised sub-expressions.
const EXPR_MAX_DEPTH: usize = 32;

/// A value: decimal once a decimal took part, whole otherwise.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Number {
    Int(i64),
    Float(f64),
}

impl Number {
    fn float(self) -> f64 {
        match self {
            Self::Int(n) => n as f64,
            Self::Float(x) => x,
        }
    }

    fn compute(self, op: &str, other: Self) -> Result<Self, String> {
        let truth = |b: bool| Ok(Self::Int(i64::from(b)));
        if matches!(op, "/" | "%") && other.float() == 0.0 {
            return Err("division by zero".to_string());
        }
        if let (Self::Int(a), Self::Int(b)) = (self, other) {
            let result = match op {
                "+" => a.checked_add(b),
                "-" => a.checked_sub(b),
                "*" => a.checked_mul(b),
                "/" => a.checked_div(b),
                "%" => a.checked_rem(b),
                "=" | "==" => return truth(a == b),
                "!=" => return truth(a != b),
                "<" => return truth(a < b),
                "<=" => return truth(a <= b),
                ">" => return truth(a > b),
                _ => return truth(a >= b),
            };
            return result.map(Self::Int).ok_or("number too large".to_string());
        }
        let (a, b) = (self.float(), other.float());
        Ok(Self::Float(match op {
            "+" => a + b,
            "-" => a - b,
            "*" => a * b,
            "/" => a / b,
            "%" => a % b,
            "=" | "==" => return truth(a == b),
            "!=" => return truth(a != b),
            "<" => return truth(a < b),
            "<=" => return truth(a <= b),
            ">" => return truth(a > b),
            _ => return truth(a >= b),
        }))
    }
}

/// Evaluate `+ - * / %`, comparisons and parentheses.
fn eval_expr(input: &str) -> Result<Number, String> {
    let tokens = tokenize_expr(input)?;
    let mut pos = 0;
    let result = parse_binary(&tokens, &mut pos, 0, 0)?;
    match tokens.get(pos) {
        Some(token) => Err(format!("unexpected '{token}'")),
        None => Ok(result),
    }
}

fn tokenize_expr(input: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch.is_whitespace() {
            continue;
        }
        let mut token = ch.to_string();
        if ch.is_ascii_digit() || ch == '.' {
            while let Some(c) = chars.next_if(|c| c.is_ascii_digit() || *c == '.') {
                token.push(c);
            }
        } else if "<>=!".contains(ch) {
            token.extend(chars.next_if_eq(&'='));
        }
        if token == "!" || !ch.is_ascii_digit() && !".+-*/%()<>=!".contains(ch) {
            return Err(format!("unexpected '{token}'"));
        }
        tokens.push(token);
    }
    Ok(tokens)
}

/// Binary operators, loosest first.
const LEVELS: [&[&str]; 3] = [
    &["=", "==", "!=", "<", "<=", ">", ">="],
    &["+", "-"],
    &["*", "/", "%"],
];

fn parse_binary(
    tokens: &[String],
    pos: &mut usize,
    level: usize,
    depth: usize,
) -> Result<Number, String> {
    let Some(operators) = LEVELS.get(level) else {
        return parse_operand(tokens, pos, depth);
    };
    let mut left = parse_binary(tokens, pos, level + 1, depth)?;
    while let Some(op) = tokens.get(*pos).filter(|t| operators.contains(&t.as_str())) {
        *pos += 1;
        let right = parse_binary(tokens, pos, level + 1, depth)?;
        left = left.compute(op, right)?;
    }
    Ok(left)
}

fn parse_operand(tokens: &[String], pos: &mut usize, depth: usize) -> Result<Number, String> {
    let mut negative = false;
    while let Some(sign) = tokens.get(*pos).filter(|t| matches!(t.as_str(), "-" | "+")) {
        negative ^= sign == "-";
        *pos += 1;
    }
    let token = tokens.get(*pos).ok_or("the expression is incomplete")?;
    *pos += 1;
    let value = if token == "(" {
        if depth >= EXPR_MAX_DEPTH {
            return Err("too many nested parentheses".to_string());
        }
        let value = parse_binary(tokens, pos, 0, depth + 1)?;
        if tokens.get(*pos).is_none_or(|t| t != ")") {
            return Err("missing ')'".to_string());
        }
        *pos += 1;
        value
    } else if token.contains('.') {
        Number::Float(token.parse().map_err(|_| format!("bad number '{token}'"))?)
    } else if token.starts_with(|c: char| c.is_ascii_digit()) {
        Number::Int(
            token
                .parse()
                .map_err(|_| format!("number too large: {token}"))?,
        )
    } else {
        return Err(format!("expected a number, found '{token}'"));
    };
    if negative {
        return Number::Int(0).compute("-", value);
    }
    Ok(value)
}

register_commands!(register, [SeqCmd, ExprCmd]);
