//! `test` and `[`: file, string and integer conditions.

use oasis_types::error::{OasisError, Result};
use oasis_vfs::{AccessMode, EntryKind};

use crate::cmd_helpers::{complain, error_text};
use crate::interpreter::{CommandOutput, Environment};

// ---------------------------------------------------------------------------
// test / [
// ---------------------------------------------------------------------------

/// Deepest nesting of parentheses.
const MAX_DEPTH: usize = 32;

/// A unary file or string test (`-f path`, `-z str`); `None` when `op` is
/// no such operator.
pub(crate) fn unary_test(op: &str, operand: &str, env: &mut Environment<'_>) -> Option<bool> {
    let stat = |env: &mut Environment<'_>| {
        // An empty name is no file, not the working directory.
        if operand.is_empty() {
            return None;
        }
        let full = crate::interpreter::resolve_path(&env.cwd, operand);
        env.vfs.stat(&full).ok()
    };
    Some(match op {
        "-e" | "-a" => stat(env).is_some(),
        "-r" | "-w" | "-x" => {
            let mode = match op {
                "-r" => AccessMode::Read,
                "-w" => AccessMode::Write,
                _ => AccessMode::Execute,
            };
            let full = crate::interpreter::resolve_path(&env.cwd, operand);
            stat(env).is_some()
                && env
                    .vfs
                    .get_permissions(&full)
                    .is_ok_and(|p| p.allows(&env.vfs.context(), mode))
        },
        "-f" => stat(env).is_some_and(|m| m.kind == EntryKind::File),
        "-d" => stat(env).is_some_and(|m| m.kind == EntryKind::Directory),
        "-s" => stat(env).is_some_and(|m| m.size > 0 || m.kind == EntryKind::Directory),
        "-L" | "-h" => {
            let full = crate::interpreter::resolve_path(&env.cwd, operand);
            env.vfs.is_symlink(&full)
        },
        "-n" => !operand.is_empty(),
        "-z" => operand.is_empty(),
        _ => return None,
    })
}

/// Whether `op` is an operator of [`binary_test`].
fn is_binary(op: &str) -> bool {
    matches!(
        op,
        "=" | "==" | "!=" | "<" | ">" | "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge" | "-ef"
    )
}

/// A comparison `a op b`.
pub(crate) fn binary_test(a: &str, op: &str, b: &str, env: &mut Environment<'_>) -> Result<bool> {
    let num = |s: &str| -> Result<i64> {
        s.trim()
            .parse()
            .map_err(|_| OasisError::Command(format!("{s}: integer expected").into()))
    };
    Ok(match op {
        "=" | "==" => a == b,
        "!=" => a != b,
        "<" => a < b,
        ">" => a > b,
        "-eq" => num(a)? == num(b)?,
        "-ne" => num(a)? != num(b)?,
        "-lt" => num(a)? < num(b)?,
        "-le" => num(a)? <= num(b)?,
        "-gt" => num(a)? > num(b)?,
        "-ge" => num(a)? >= num(b)?,
        "-ef" => {
            let path = |p| crate::interpreter::resolve_path(&env.cwd, p);
            path(a) == path(b) && env.vfs.exists(&path(a))
        },
        _ => {
            return Err(OasisError::Command(
                format!("{op}: unknown operator").into(),
            ));
        },
    })
}

/// The recursive-descent evaluator of a `test` expression: `-o`, then
/// `-a`, then `!`, then parentheses and single tests.
struct Test<'a, 'e, 'v> {
    args: &'a [&'a str],
    pos: usize,
    depth: usize,
    env: &'e mut Environment<'v>,
}

impl Test<'_, '_, '_> {
    fn take(&mut self, op: &str) -> bool {
        let found = self.args.get(self.pos) == Some(&op);
        self.pos += usize::from(found);
        found
    }

    fn or(&mut self) -> Result<bool> {
        let mut value = self.and()?;
        while self.take("-o") {
            value |= self.and()?;
        }
        Ok(value)
    }

    fn and(&mut self) -> Result<bool> {
        let mut value = self.primary()?;
        while self.take("-a") {
            value &= self.primary()?;
        }
        Ok(value)
    }

    fn primary(&mut self) -> Result<bool> {
        let mut negate = false;
        loop {
            let rest = &self.args[self.pos.min(self.args.len())..];
            // A comparison wins over everything else, so any string can be
            // an operand (`[ "$X" = y ]` with X set to `!` or `-f`).
            let value = match *rest {
                [a, op, b, ..] if is_binary(op) => {
                    self.pos += 3;
                    binary_test(a, op, b, self.env)?
                },
                ["!", _, ..] => {
                    self.pos += 1;
                    negate = !negate;
                    continue;
                },
                ["(", _, ..] => {
                    if self.depth >= MAX_DEPTH {
                        return Err(OasisError::Command("expression nested too deeply".into()));
                    }
                    self.pos += 1;
                    self.depth += 1;
                    let value = self.or()?;
                    self.depth -= 1;
                    if !self.take(")") {
                        return Err(OasisError::Command("missing ')'".into()));
                    }
                    value
                },
                [first, ref tail @ ..] => {
                    let unary = tail
                        .first()
                        .and_then(|operand| unary_test(first, operand, self.env));
                    match (unary, tail) {
                        (Some(value), _) => {
                            self.pos += 2;
                            value
                        },
                        (None, [op, _, ..]) if !matches!(*op, "-a" | "-o" | ")") => {
                            return Err(OasisError::Command(
                                format!("{op}: unknown operator").into(),
                            ));
                        },
                        _ => {
                            self.pos += 1;
                            !first.is_empty()
                        },
                    }
                },
                [] => return Err(OasisError::Command("expression expected".into())),
            };
            return Ok(value != negate);
        }
    }
}

/// Run `test` on `args`: no output, exit status 0 (true) or 1 (false).
/// A malformed expression is an error (status 1, message on the terminal).
fn run_test(args: &[&str], env: &mut Environment<'_>) -> Result<CommandOutput> {
    let mut test = Test {
        args,
        pos: 0,
        depth: 0,
        env,
    };
    let result = if args.is_empty() {
        Ok(false)
    } else {
        test.or().and_then(|value| match args.get(test.pos) {
            None => Ok(value),
            Some(extra) => Err(OasisError::Command(
                format!("unexpected argument: {extra}").into(),
            )),
        })
    };
    let truth = result.map_err(|e| match e {
        OasisError::Command(m) => OasisError::Command(format!("test: {m}").into()),
        e => e,
    })?;
    Ok(CommandOutput::status(
        i32::from(!truth),
        CommandOutput::None,
    ))
}

/// [`run_test`]; an expression that makes no sense is status 2, so that
/// it is told from a false one.
fn test_status(args: &[&str], env: &mut Environment<'_>) -> Result<CommandOutput> {
    run_test(args, env).or_else(|e| {
        let text = error_text(&e);
        complain(env, "test", text.trim_start_matches("test: "));
        Ok(CommandOutput::status(2, CommandOutput::None))
    })
}

define_command!(
    TestCmd,
    "test",
    "Evaluate a condition; exit status 0 if true, 1 if false",
    "test [!] -e|-f|-d|-s path | -n|-z str | a =|!=|<|>|-eq|-ne|-lt|-le|-gt|-ge b [-a|-o ...]",
    "dev",
    |args, env| { test_status(args, env) }
);

define_command!(
    BracketCmd,
    "[",
    "Same as test; the last argument must be ]",
    "[ <expression> ]",
    "dev",
    |args, env| {
        match args.split_last() {
            Some((&"]", expr)) => test_status(expr, env),
            _ => Err(OasisError::Command("[: missing ']'".into())),
        }
    }
);

register_commands!(register, [TestCmd, BracketCmd]);
