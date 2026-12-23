//! Integer arithmetic for `$(( ... ))` and `(( ... ))`.
//!
//! The C-like operators a POSIX shell has, on wrapping 64-bit integers:
//! `**`, `* / %`, `+ -`, `<< >>`, comparisons, `& ^ |`, `&& ||`, `?:`,
//! assignments (`=`, `+=`, ...), `++` / `--`, `,` and parentheses. Numbers
//! are decimal or `0x` hexadecimal; a leading zero does not mean octal
//! (`08` is 8). A name is a shell variable: unset or empty is 0, and a
//! value that is not a number is evaluated as an expression itself.

/// The variables an expression reads and assigns.
pub(crate) trait Variables {
    /// Current value (`None`: unset).
    fn get(&self, name: &str) -> Option<String>;
    /// Assign `value`.
    fn set(&mut self, name: &str, value: i64) -> Result<(), String>;
}

/// Nesting limit of parentheses, prefix operators, assignments and
/// variables holding expressions (the parser recurses on the host stack).
const MAX_DEPTH: usize = 32;

/// Most variables holding expressions one evaluation may go into: with `a`
/// = `b+b`, `b` = `c+c` and so on, each level doubles the work.
const MAX_NESTED_EVALS: u32 = 10_000;

/// Operators, longest first (the tokenizer takes the first that fits).
const OPERATORS: [&str; 39] = [
    "<<=", ">>=", "**", "<<", ">>", "<=", ">=", "==", "!=", "&&", "||", "++", "--", "+=", "-=",
    "*=", "/=", "%=", "&=", "|=", "^=", "+", "-", "*", "/", "%", "<", ">", "=", "!", "~", "&", "|",
    "^", "?", ":", ",", "(", ")",
];

/// The binding strength of binary operator `op` (higher binds tighter).
fn precedence(op: &str) -> Option<u8> {
    Some(match op {
        "||" => 1,
        "&&" => 2,
        "|" => 3,
        "^" => 4,
        "&" => 5,
        "==" | "!=" => 6,
        "<" | "<=" | ">" | ">=" => 7,
        "<<" | ">>" => 8,
        "+" | "-" => 9,
        "*" | "/" | "%" => 10,
        "**" => 11,
        _ => return None,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Num(i64),
    Name(String),
    Op(&'static str),
}

fn tokenize(text: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut rest = text.trim_start();
    while let Some(c) = rest.chars().next() {
        let len = if c.is_ascii_digit() {
            let len = rest
                .find(|c: char| !c.is_ascii_alphanumeric())
                .unwrap_or(rest.len());
            let word = &rest[..len];
            let value = match word.strip_prefix("0x").or(word.strip_prefix("0X")) {
                Some(hex) => i64::from_str_radix(hex, 16),
                None => word.parse(),
            };
            tokens.push(Token::Num(
                value.map_err(|_| format!("{word}: invalid number"))?,
            ));
            len
        } else if c.is_alphabetic() || c == '_' {
            let len = rest
                .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            tokens.push(Token::Name(rest[..len].to_string()));
            len
        } else {
            let op = OPERATORS
                .iter()
                .find(|op| rest.starts_with(**op))
                .ok_or_else(|| format!("unexpected character '{c}'"))?;
            tokens.push(Token::Op(op));
            op.len()
        };
        rest = rest[len..].trim_start();
    }
    Ok(tokens)
}

struct Parser<'a> {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
    /// What is left of [`MAX_NESTED_EVALS`].
    evals: u32,
    vars: &'a mut dyn Variables,
}

/// Evaluate `text`; an empty expression is 0.
pub(crate) fn eval(text: &str, vars: &mut dyn Variables) -> Result<i64, String> {
    eval_at(text, vars, 0, &mut { MAX_NESTED_EVALS })
}

fn eval_at(
    text: &str,
    vars: &mut dyn Variables,
    depth: usize,
    evals: &mut u32,
) -> Result<i64, String> {
    *evals = evals
        .checked_sub(1)
        .ok_or("too many variables to evaluate")?;
    let tokens = tokenize(text)?;
    if tokens.is_empty() {
        return Ok(0);
    }
    let mut parser = Parser {
        tokens,
        pos: 0,
        depth,
        evals: *evals,
        vars,
    };
    let value = parser.comma(true)?;
    *evals = parser.evals;
    match parser.tokens.get(parser.pos) {
        None => Ok(value),
        Some(t) => Err(format!("unexpected {}", describe(t))),
    }
}

fn describe(token: &Token) -> String {
    match token {
        Token::Num(n) => format!("'{n}'"),
        Token::Name(n) => format!("'{n}'"),
        Token::Op(op) => format!("'{op}'"),
    }
}

/// `a op b` for an arithmetic operator.
fn apply(op: &str, a: i64, b: i64) -> Result<i64, String> {
    Ok(match op {
        "+" => a.wrapping_add(b),
        "-" => a.wrapping_sub(b),
        "*" => a.wrapping_mul(b),
        "/" | "%" if b == 0 => return Err("division by zero".to_string()),
        "/" => a.wrapping_div(b),
        "%" => a.wrapping_rem(b),
        "**" if b < 0 => return Err("negative exponent".to_string()),
        // Repeated squaring wraps like the other operators; only the low
        // 32 bits of a huge exponent are used.
        "**" => a.wrapping_pow(u32::try_from(b).unwrap_or(u32::MAX)),
        "<<" => a.wrapping_shl(b as u32),
        ">>" => a.wrapping_shr(b as u32),
        "&" => a & b,
        "^" => a ^ b,
        "|" => a | b,
        "<" => i64::from(a < b),
        "<=" => i64::from(a <= b),
        ">" => i64::from(a > b),
        ">=" => i64::from(a >= b),
        "==" => i64::from(a == b),
        "!=" => i64::from(a != b),
        _ => return Err(format!("unknown operator '{op}'")),
    })
}

impl Parser<'_> {
    fn op(&self) -> Option<&'static str> {
        match self.tokens.get(self.pos) {
            Some(Token::Op(op)) => Some(op),
            _ => None,
        }
    }

    fn take(&mut self, op: &str) -> bool {
        let found = self.op() == Some(op);
        self.pos += usize::from(found);
        found
    }

    fn expect(&mut self, op: &str) -> Result<(), String> {
        if self.take(op) {
            Ok(())
        } else {
            Err(format!("missing '{op}'"))
        }
    }

    /// Run `f` one nesting level deeper.
    fn deeper<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T, String>) -> Result<T, String> {
        if self.depth >= MAX_DEPTH {
            return Err("expression nested too deeply".to_string());
        }
        self.depth += 1;
        let result = f(self);
        self.depth -= 1;
        result
    }

    /// `a, b`: the value of the last. `live`: evaluate (rather than skip
    /// over, as `&&`, `||` and `?:` do with the side not taken).
    fn comma(&mut self, live: bool) -> Result<i64, String> {
        let mut value = self.assignment(live)?;
        while self.take(",") {
            value = self.assignment(live)?;
        }
        Ok(value)
    }

    fn assignment(&mut self, live: bool) -> Result<i64, String> {
        if let (Some(Token::Name(name)), Some(Token::Op(op))) =
            (self.tokens.get(self.pos), self.tokens.get(self.pos + 1))
            && let Some(binary) = op.strip_suffix('=')
            && !matches!(*op, "==" | "!=" | "<=" | ">=")
        {
            let name = name.clone();
            self.pos += 2;
            let right = self.deeper(|p| p.assignment(live))?;
            if !live {
                return Ok(0);
            }
            let value = if binary.is_empty() {
                right
            } else {
                apply(binary, self.variable(&name)?, right)?
            };
            self.vars.set(&name, value)?;
            return Ok(value);
        }
        let cond = self.binary(1, live)?;
        if !self.take("?") {
            return Ok(cond);
        }
        let a = self.deeper(|p| p.assignment(live && cond != 0))?;
        self.expect(":")?;
        let b = self.deeper(|p| p.assignment(live && cond == 0))?;
        Ok(if cond != 0 { a } else { b })
    }

    fn binary(&mut self, min: u8, live: bool) -> Result<i64, String> {
        let mut left = self.unary(live)?;
        while let Some(op) = self.op()
            && let Some(prec) = precedence(op)
            && prec >= min
        {
            self.pos += 1;
            let rhs_live = live
                && match op {
                    "&&" => left != 0,
                    "||" => left == 0,
                    _ => true,
                };
            // `**` groups to the right, everything else to the left.
            let right = if op == "**" {
                self.deeper(|p| p.binary(prec, rhs_live))?
            } else {
                self.binary(prec + 1, rhs_live)?
            };
            left = match op {
                "&&" => i64::from(left != 0 && right != 0),
                "||" => i64::from(left != 0 || right != 0),
                _ if live => apply(op, left, right)?,
                _ => 0,
            };
        }
        Ok(left)
    }

    fn unary(&mut self, live: bool) -> Result<i64, String> {
        let Some(op) = self.op() else {
            return self.primary(live);
        };
        match op {
            "-" | "+" | "!" | "~" => {
                self.pos += 1;
                let v = self.deeper(|p| p.unary(live))?;
                Ok(match op {
                    "-" => v.wrapping_neg(),
                    "!" => i64::from(v == 0),
                    "~" => !v,
                    _ => v,
                })
            },
            "++" | "--" => {
                self.pos += 1;
                let Some(Token::Name(name)) = self.tokens.get(self.pos).cloned() else {
                    return Err(format!("'{op}' needs a variable"));
                };
                self.pos += 1;
                self.step(&name, op, live).map(|(_, new)| new)
            },
            _ => self.primary(live),
        }
    }

    /// `++` / `--` on `name`: the old and the new value.
    fn step(&mut self, name: &str, op: &str, live: bool) -> Result<(i64, i64), String> {
        if !live {
            return Ok((0, 0));
        }
        let old = self.variable(name)?;
        let new = apply(&op[..1], old, 1)?;
        self.vars.set(name, new)?;
        Ok((old, new))
    }

    fn primary(&mut self, live: bool) -> Result<i64, String> {
        let token = self.tokens.get(self.pos).cloned();
        self.pos += 1;
        match token {
            Some(Token::Num(n)) => Ok(n),
            Some(Token::Name(name)) => match self.op() {
                Some(op @ ("++" | "--")) => {
                    self.pos += 1;
                    self.step(&name, op, live).map(|(old, _)| old)
                },
                _ if live => self.variable(&name),
                _ => Ok(0),
            },
            Some(Token::Op("(")) => {
                let v = self.deeper(|p| p.comma(live))?;
                self.expect(")")?;
                Ok(v)
            },
            Some(t) => Err(format!("unexpected {}", describe(&t))),
            None => Err("unexpected end of expression".to_string()),
        }
    }

    fn variable(&mut self, name: &str) -> Result<i64, String> {
        let value = self.vars.get(name).unwrap_or_default();
        let value = value.trim();
        if let Ok(n) = value.parse() {
            return Ok(n);
        }
        if self.depth >= MAX_DEPTH {
            return Err(format!("{name}: expression nested too deeply"));
        }
        eval_at(value, self.vars, self.depth + 1, &mut self.evals)
            .map_err(|e| format!("{name}: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    impl Variables for HashMap<String, String> {
        fn get(&self, name: &str) -> Option<String> {
            HashMap::get(self, name).cloned()
        }
        fn set(&mut self, name: &str, value: i64) -> Result<(), String> {
            self.insert(name.to_string(), value.to_string());
            Ok(())
        }
    }

    fn ev(text: &str) -> Result<i64, String> {
        eval(text, &mut HashMap::new())
    }

    #[test]
    fn variables_naming_each_other_are_bounded() {
        let mut vars = HashMap::new();
        vars.insert("x0".to_string(), "1".to_string());
        for i in 1..=30 {
            vars.insert(format!("x{i}"), format!("x{0}+x{0}", i - 1));
        }
        assert_eq!(eval("x10", &mut vars), Ok(1024));
        assert!(eval("x30", &mut vars).unwrap_err().contains("too many"));
    }

    #[test]
    fn precedence_and_grouping() {
        for (text, want) in [
            ("1 + 2 * 3", 7),
            ("(1+2)*3", 9),
            ("7/2", 3),
            ("-7 % 3", -1),
            ("2 ** 3 ** 2", 512),
            ("10 - 3 - 2", 5),
            ("1 << 4 | 1", 17),
            ("3 > 2 && 2 >= 2", 1),
            ("!5 || ~0 == -1", 1),
            ("5 ? 10 : 20", 10),
            ("0 ? 10 : 0 ? 1 : 30", 30),
            ("1, 2, 3", 3),
            ("0x1F + 08", 39),
            ("", 0),
            ("- -3", 3),
        ] {
            assert_eq!(ev(text), Ok(want), "{text}");
        }
    }

    #[test]
    fn variables_and_assignment() {
        let mut vars = HashMap::from([
            ("X".to_string(), "5".to_string()),
            ("E".to_string(), "X * 2".to_string()),
            ("LOOP".to_string(), "LOOP".to_string()),
        ]);
        assert_eq!(eval("X + UNSET + E", &mut vars), Ok(15));
        assert_eq!(eval("Y = X += 2", &mut vars), Ok(7));
        assert_eq!(eval("Y++ + ++Y", &mut vars), Ok(16));
        assert_eq!(vars["X"], "7");
        assert_eq!(vars["Y"], "9");
        // The side not taken has no effects.
        assert_eq!(eval("0 && (X = 99)", &mut vars), Ok(0));
        assert_eq!(eval("1 ? 1 : X++", &mut vars), Ok(1));
        assert_eq!(eval("0 && 1/0", &mut vars), Ok(0));
        assert_eq!(vars["X"], "7");
        assert!(eval("LOOP", &mut vars).is_err());
    }

    #[test]
    fn errors_and_extremes_do_not_panic() {
        for text in [
            "1/0",
            "1%0",
            "2**-1",
            "1 +",
            "(1",
            "1)",
            "1 2",
            "++3",
            "a b",
            "1.5",
            "$",
            "=",
            "?",
            "1?2",
            "99999999999999999999",
            "0xzz",
        ] {
            assert!(ev(text).is_err(), "{text}");
        }
        assert_eq!(ev("9223372036854775807 + 1"), Ok(i64::MIN));
        assert_eq!(ev("(-9223372036854775807 - 1) / -1"), Ok(i64::MIN));
        assert_eq!(ev("1 << 64"), Ok(1));
        assert!(ev("3 ** 99999999999").is_ok());
        assert!(ev(&"(".repeat(10_000)).is_err());
        assert!(ev(&format!("{}1", "-  ".repeat(10_000))).is_err());
        assert!(ev(&vec!["2"; 10_000].join("**")).is_err());
        assert_eq!(ev(&vec!["1"; 10_000].join("+")), Ok(10_000));
    }
}
