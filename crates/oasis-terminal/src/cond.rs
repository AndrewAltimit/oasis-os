//! `[[ ... ]]`: conditions on unsplit words, with `&&`, `||`, `!`,
//! parentheses, glob matching (`==`), regular expressions (`=~`) and
//! string order (`<`, `>`).

use oasis_types::error::{OasisError, Result};

use crate::dev_commands::condition::{binary_test, unary_test};
use crate::expander::{Word, case_glob, glob_match};
use crate::interpreter::{CommandRegistry, Environment};
use crate::regex::{Options, Regex};

/// Deepest nesting of parentheses.
const MAX_DEPTH: usize = 32;

fn error(msg: impl std::fmt::Display) -> OasisError {
    OasisError::Command(format!("[[: {msg}").into())
}

struct Cond<'w, 'e, 'v> {
    words: &'w [Word],
    pos: usize,
    depth: usize,
    env: &'e mut Environment<'v>,
}

impl CommandRegistry {
    /// Evaluate the text between `[[` and `]]`.
    #[inline(never)]
    pub(crate) fn eval_condition_text(
        &self,
        text: &str,
        env: &mut Environment<'_>,
    ) -> Result<bool> {
        let words = self.expand_unsplit(text, env)?;
        let mut cond = Cond {
            words: &words,
            pos: 0,
            depth: 0,
            env,
        };
        let value = cond.or()?;
        match words.get(cond.pos) {
            None => Ok(value),
            Some(w) => Err(error(format_args!("unexpected '{}'", w.text))),
        }
    }
}

impl Cond<'_, '_, '_> {
    /// Whether the unquoted word `op` is at `pos + ahead`.
    fn at(&self, ahead: usize, op: &str) -> bool {
        self.words
            .get(self.pos + ahead)
            .is_some_and(|w| !w.quoted && w.text == op)
    }

    fn take(&mut self, op: &str) -> bool {
        let found = self.at(0, op);
        self.pos += usize::from(found);
        found
    }

    fn or(&mut self) -> Result<bool> {
        let mut value = self.and()?;
        while self.take("||") {
            value |= self.and()?;
        }
        Ok(value)
    }

    fn and(&mut self) -> Result<bool> {
        let mut value = self.not()?;
        while self.take("&&") {
            value &= self.not()?;
        }
        Ok(value)
    }

    fn not(&mut self) -> Result<bool> {
        let mut negate = false;
        while self.take("!") {
            negate = !negate;
        }
        Ok(self.primary()? != negate)
    }

    fn primary(&mut self) -> Result<bool> {
        if self.take("(") {
            if self.depth >= MAX_DEPTH {
                return Err(error("expression nested too deeply"));
            }
            self.depth += 1;
            let value = self.or()?;
            self.depth -= 1;
            if !self.take(")") {
                return Err(error("missing ')'"));
            }
            return Ok(value);
        }
        let Some(first) = self.words.get(self.pos) else {
            return Err(error("expression expected"));
        };
        let ends = |ahead| {
            self.pos + ahead >= self.words.len()
                || ["&&", "||", ")"].iter().any(|op| self.at(ahead, op))
        };
        if ends(1) {
            self.pos += 1;
            return Ok(!first.text.is_empty());
        }
        let second = &self.words[self.pos + 1];
        if !first.quoted
            && ends(2)
            && let Some(value) = unary_test(&first.text, &second.text, self.env)
        {
            self.pos += 2;
            return Ok(value);
        }
        let Some(third) = self.words.get(self.pos + 2) else {
            return Err(error(format_args!("unexpected '{}'", second.text)));
        };
        self.pos += 3;
        let (a, op, b) = (
            first.text.as_str(),
            second.text.as_str(),
            third.text.as_str(),
        );
        match op {
            "=" | "==" | "!=" => {
                let matches = glob_match(&case_glob(std::slice::from_ref(third)), a);
                Ok(matches == (op != "!="))
            },
            "=~" => {
                let options = Options {
                    extended: true,
                    ..Options::default()
                };
                Regex::new(b, options)
                    .and_then(|re| {
                        let found = re.is_match(a);
                        re.check().map(|()| found)
                    })
                    .map_err(|e| error(format_args!("{b}: {e}")))
            },
            _ => binary_test(a, op, b, self.env).map_err(|e| match e {
                OasisError::Command(m) => error(m),
                e => e,
            }),
        }
    }
}
