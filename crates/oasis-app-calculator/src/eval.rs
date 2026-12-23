//! The expression evaluator: tokenizer + recursive-descent parser with
//! operator precedence, a recursion bound and finite-result checks.

use oasis_i18n::tr;

/// Errors that can occur during expression evaluation.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CalcError {
    /// Division or modulo by zero.
    #[error("Division by zero")]
    DivisionByZero,
    /// Expression could not be parsed.
    #[error("Invalid expression: {0}")]
    InvalidExpression(String),
    /// Mismatched parentheses.
    #[error("Unmatched parentheses")]
    UnmatchedParen,
    /// Input was empty or whitespace-only.
    #[error("Empty expression")]
    EmptyExpression,
    /// Expression nesting exceeds the maximum depth.
    #[error("Expression too deeply nested (max {MAX_DEPTH} levels)")]
    TooDeep,
    /// The result is infinite or not a number (`0^-1`, `9^999`, ...).
    #[error("Result is undefined or out of range")]
    NotFinite,
}

impl CalcError {
    /// The message for the display, in the UI's language.
    #[must_use]
    pub fn message(&self) -> &'static str {
        match self {
            Self::DivisionByZero => tr!("calculator.div_zero"),
            Self::InvalidExpression(_) => tr!("calculator.invalid"),
            Self::UnmatchedParen => tr!("calculator.parens"),
            Self::EmptyExpression => tr!("calculator.empty_expr"),
            Self::TooDeep => tr!("calculator.too_deep"),
            Self::NotFinite => tr!("calculator.undefined"),
        }
    }
}

/// Maximum recursion depth for the expression parser.
const MAX_DEPTH: usize = 100;

/// Tokens produced by the lexer.
#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Power,
    LeftParen,
    RightParen,
}

/// Tokenize an expression string into a sequence of `Token`s.
fn tokenize(expr: &str) -> Result<Vec<Token>, CalcError> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = expr.chars().collect();
    let len = chars.len();
    let mut i = 0;

    while i < len {
        let ch = chars[i];

        if ch.is_whitespace() {
            i += 1;
            continue;
        }

        match ch {
            '+' => {
                tokens.push(Token::Plus);
                i += 1;
            },
            '-' => {
                tokens.push(Token::Minus);
                i += 1;
            },
            '*' => {
                tokens.push(Token::Star);
                i += 1;
            },
            '/' => {
                tokens.push(Token::Slash);
                i += 1;
            },
            '%' => {
                tokens.push(Token::Percent);
                i += 1;
            },
            '^' => {
                tokens.push(Token::Power);
                i += 1;
            },
            '(' => {
                tokens.push(Token::LeftParen);
                i += 1;
            },
            ')' => {
                tokens.push(Token::RightParen);
                i += 1;
            },
            c if c.is_ascii_digit() || c == '.' => {
                let start = i;
                let mut has_dot = c == '.';
                i += 1;
                while i < len && (chars[i].is_ascii_digit() || chars[i] == '.') {
                    if chars[i] == '.' {
                        if has_dot {
                            break;
                        }
                        has_dot = true;
                    }
                    i += 1;
                }
                // Optional exponent (`1.5e-12`): how the display writes
                // magnitudes its fixed form can't show, so MR / Ans text
                // must read back.
                if i < len && (chars[i] == 'e' || chars[i] == 'E') {
                    let mut j = i + 1;
                    if j < len && (chars[j] == '+' || chars[j] == '-') {
                        j += 1;
                    }
                    if j < len && chars[j].is_ascii_digit() {
                        while j < len && chars[j].is_ascii_digit() {
                            j += 1;
                        }
                        i = j;
                    }
                }
                let num_str: String = chars[start..i].iter().collect();
                let value = num_str.parse::<f64>().map_err(|_| {
                    CalcError::InvalidExpression(format!("invalid number: {num_str}"))
                })?;
                tokens.push(Token::Number(value));
            },
            other => {
                return Err(CalcError::InvalidExpression(format!(
                    "unexpected character: '{other}'"
                )));
            },
        }
    }

    Ok(tokens)
}

/// Recursive-descent parser state.
struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            pos: 0,
            depth: 0,
        }
    }

    /// Increment depth and check the limit.
    fn enter(&mut self) -> Result<(), CalcError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(CalcError::TooDeep);
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn advance(&mut self) -> Option<Token> {
        if self.pos < self.tokens.len() {
            let tok = self.tokens[self.pos].clone();
            self.pos += 1;
            Some(tok)
        } else {
            None
        }
    }

    /// Top-level: parse additive expression. A bare percentage added to or
    /// taken from something is a share of it (`200+10%` is 220).
    fn parse_expr(&mut self) -> Result<f64, CalcError> {
        let (mut left, _) = self.parse_term()?;

        while let Some(tok) = self.peek() {
            let sign = match tok {
                Token::Plus => 1.0,
                Token::Minus => -1.0,
                _ => break,
            };
            self.advance();
            let (right, percent) = self.parse_term()?;
            left += sign * if percent { left * right } else { right };
        }

        Ok(left)
    }

    /// Multiplicative: *, /, % and a parenthesis standing next to a value
    /// (`2(3+4)`, `(1+2)(3+4)`). The flag tells a lone percentage.
    fn parse_term(&mut self) -> Result<(f64, bool), CalcError> {
        let (mut left, mut percent) = self.parse_factor()?;

        while let Some(tok) = self.peek() {
            let tok = tok.clone();
            match tok {
                Token::Star | Token::Slash | Token::Percent => {
                    self.advance();
                },
                Token::LeftParen => {},
                Token::Number(_) if self.follows_paren() => {},
                _ => break,
            }
            percent = false;
            let (right, _) = self.parse_factor()?;
            match tok {
                Token::Slash | Token::Percent if right == 0.0 => {
                    return Err(CalcError::DivisionByZero);
                },
                Token::Slash => left /= right,
                Token::Percent => left %= right,
                _ => left *= right,
            }
        }

        Ok((left, percent))
    }

    /// Whether the token before the current one closes a parenthesis.
    fn follows_paren(&self) -> bool {
        self.pos > 0 && self.tokens[self.pos - 1] == Token::RightParen
    }

    /// A signed value, and whether it was a percentage: a `%` with nothing
    /// to divide by after it (`50%`, `50%*3`) means hundredths, otherwise
    /// it is left to [`Self::parse_term`] as modulo (`50%7`).
    fn parse_factor(&mut self) -> Result<(f64, bool), CalcError> {
        let mut value = self.parse_unary()?;
        let mut percent = false;
        while self.peek() == Some(&Token::Percent)
            && !matches!(
                self.tokens.get(self.pos + 1),
                Some(Token::Number(_) | Token::LeftParen)
            )
        {
            self.advance();
            value /= 100.0;
            percent = true;
        }
        Ok((value, percent))
    }

    /// Unary minus / plus. Binds looser than `^`, as written: `-2^2` is
    /// -4.
    fn parse_unary(&mut self) -> Result<f64, CalcError> {
        let sign = match self.peek() {
            Some(Token::Minus) => -1.0,
            Some(Token::Plus) => 1.0,
            _ => return self.parse_power(),
        };
        self.advance();
        // Counted like a paren level so `-----...5` can't overflow the
        // stack.
        self.enter()?;
        let val = self.parse_unary()?;
        self.leave();
        Ok(sign * val)
    }

    /// Power: ^ (right-associative; the exponent may be signed).
    fn parse_power(&mut self) -> Result<f64, CalcError> {
        let base = self.parse_primary()?;

        if let Some(Token::Power) = self.peek() {
            self.advance();
            // Each level counts toward MAX_DEPTH so `2^2^2^...` can't
            // overflow the stack.
            self.enter()?;
            let exp = self.parse_unary()?;
            self.leave();
            Ok(base.powf(exp))
        } else {
            Ok(base)
        }
    }

    /// Primary: number or parenthesised expression.
    fn parse_primary(&mut self) -> Result<f64, CalcError> {
        match self.advance() {
            Some(Token::Number(n)) => Ok(n),
            Some(Token::LeftParen) => {
                self.enter()?;
                let val = self.parse_expr()?;
                self.leave();
                match self.advance() {
                    Some(Token::RightParen) => Ok(val),
                    _ => Err(CalcError::UnmatchedParen),
                }
            },
            Some(tok) => Err(CalcError::InvalidExpression(format!(
                "unexpected token: {tok:?}"
            ))),
            None => Err(CalcError::InvalidExpression(
                "unexpected end of expression".to_string(),
            )),
        }
    }
}

/// Evaluate a mathematical expression string and return the result.
///
/// Supports: `+`, `-`, `*`, `/`, `^` (power), `%` (modulo before a number
/// or parenthesis, otherwise percent: `200+10%` is 220), numbers with an
/// optional exponent (`1.5e-12`), parentheses (with `*` implied next to
/// them) and signs.
///
/// Operator precedence (lowest to highest):
/// 1. Addition / subtraction
/// 2. Multiplication / division / modulo
/// 3. Percent
/// 4. Signs (`-2^2` is -4)
/// 5. Exponentiation (right-associative)
/// 6. Parentheses
pub fn evaluate(expr: &str) -> Result<f64, CalcError> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Err(CalcError::EmptyExpression);
    }

    evaluate_tokens(tokenize(trimmed)?)
}

/// Evaluate `rest` with the exact value `first` standing in front of it
/// (chaining from a previous result without re-parsing its rounded
/// display string).
pub(crate) fn evaluate_after(first: f64, rest: &str) -> Result<f64, CalcError> {
    let mut tokens = vec![Token::Number(first)];
    tokens.extend(tokenize(rest)?);
    evaluate_tokens(tokens)
}

/// Parse and evaluate a token list; non-finite results are errors (they
/// would display as `Infinity` / `NaN`, which can't be typed back in).
fn evaluate_tokens(tokens: Vec<Token>) -> Result<f64, CalcError> {
    if tokens.is_empty() {
        return Err(CalcError::EmptyExpression);
    }

    let mut parser = Parser::new(tokens);
    let result = parser.parse_expr()?;

    // Ensure all tokens were consumed.
    if parser.pos < parser.tokens.len() {
        return Err(CalcError::InvalidExpression(
            "trailing tokens after expression".to_string(),
        ));
    }

    if !result.is_finite() {
        return Err(CalcError::NotFinite);
    }
    Ok(result)
}
