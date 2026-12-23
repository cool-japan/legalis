//! Pure-Rust recursive-descent arithmetic formula evaluator.
//!
//! Supports literals, variables, `+` `-` `*` `/` `()` grouping, and
//! comparison operators `<` `>` `<=` `>=` `==` `!=`.
//! Operator precedence: comparison < add/sub < mul/div < unary < primary.
//!
//! The formula text of a statute can come from a peer or a file, so the
//! evaluator bounds what it accepts: a formula longer than
//! [`MAX_FORMULA_LEN`] bytes or with parentheses nested deeper than
//! [`MAX_NESTING`] is refused before it can exhaust the stack, and a
//! literal, a variable or an intermediate value that is not finite (NaN, an
//! infinity, an overflow of `f64`) is refused instead of being compared,
//! so that a comparison can never turn an undefined value into `0` or `1`.
//!
//! # Safety
//! This is a self-contained Rust parser with no dynamic code execution.
//! It operates purely on the input string and a variable-resolver closure.

/// The longest formula accepted, in bytes.
pub(crate) const MAX_FORMULA_LEN: usize = 4096;

/// The deepest nesting of parentheses accepted.
pub(crate) const MAX_NESTING: usize = 64;

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
    LParen,
    RParen,
    Eof,
}

struct Lexer<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Lexer<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn two_byte(&mut self, second: u8, both: Token, single: Token) -> Token {
        if self.bytes.get(self.pos + 1) == Some(&second) {
            self.pos += 2;
            both
        } else {
            self.pos += 1;
            single
        }
    }

    fn next_token(&mut self) -> Result<Token, String> {
        self.skip_ws();
        let Some(&c) = self.bytes.get(self.pos) else {
            return Ok(Token::Eof);
        };
        let single = |lexer: &mut Self, token: Token| {
            lexer.pos += 1;
            Ok(token)
        };
        match c {
            b'+' => single(self, Token::Plus),
            b'-' => single(self, Token::Minus),
            b'*' => single(self, Token::Star),
            b'/' => single(self, Token::Slash),
            b'(' => single(self, Token::LParen),
            b')' => single(self, Token::RParen),
            b'<' => Ok(self.two_byte(b'=', Token::Le, Token::Lt)),
            b'>' => Ok(self.two_byte(b'=', Token::Ge, Token::Gt)),
            b'=' if self.bytes.get(self.pos + 1) == Some(&b'=') => {
                self.pos += 2;
                Ok(Token::Eq)
            }
            b'!' if self.bytes.get(self.pos + 1) == Some(&b'=') => {
                self.pos += 2;
                Ok(Token::Ne)
            }
            b'0'..=b'9' | b'.' => {
                let start = self.pos;
                while self
                    .bytes
                    .get(self.pos)
                    .is_some_and(|b| b.is_ascii_digit() || *b == b'.')
                {
                    self.pos += 1;
                }
                let s = std::str::from_utf8(&self.bytes[start..self.pos])
                    .map_err(|_| "invalid UTF-8 in number".to_string())?;
                let n = s
                    .parse::<f64>()
                    .map_err(|_| format!("invalid number: {}", s))?;
                finite(n, || format!("number {s}"))?;
                Ok(Token::Number(n))
            }
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let start = self.pos;
                while self
                    .bytes
                    .get(self.pos)
                    .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
                {
                    self.pos += 1;
                }
                let s = std::str::from_utf8(&self.bytes[start..self.pos])
                    .map_err(|_| "invalid UTF-8 in identifier".to_string())?;
                Ok(Token::Ident(s.to_string()))
            }
            c => Err(format!("unexpected character: {}", c as char)),
        }
    }
}

/// `value`, or an error naming `what` when it is not finite.
fn finite(value: f64, what: impl FnOnce() -> String) -> Result<f64, String> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(format!(
            "non-finite intermediate value: {} is {value}",
            what()
        ))
    }
}

struct Parser<'a> {
    lexer: Lexer<'a>,
    current: Token,
    resolve: &'a dyn Fn(&str) -> Option<f64>,
    /// Parentheses currently open.
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str, resolve: &'a dyn Fn(&str) -> Option<f64>) -> Result<Self, String> {
        let mut lexer = Lexer::new(input);
        let current = lexer.next_token()?;
        Ok(Self {
            lexer,
            current,
            resolve,
            depth: 0,
        })
    }

    fn advance(&mut self) -> Result<(), String> {
        self.current = self.lexer.next_token()?;
        Ok(())
    }

    fn parse_expr(&mut self) -> Result<f64, String> {
        self.parse_comparison()
    }

    fn parse_comparison(&mut self) -> Result<f64, String> {
        let mut left = self.parse_additive()?;
        loop {
            let compare: fn(f64, f64) -> bool = match self.current {
                Token::Lt => crate::numeric::approx_lt,
                Token::Gt => crate::numeric::approx_gt,
                Token::Le => crate::numeric::approx_le,
                Token::Ge => crate::numeric::approx_ge,
                Token::Eq => crate::numeric::approx_eq,
                Token::Ne => |a, b| !crate::numeric::approx_eq(a, b),
                _ => break,
            };
            self.advance()?;
            let right = self.parse_additive()?;
            // Both operands are finite: every primary and every arithmetic
            // result is checked where it is produced.
            finite(left, || "the left operand of a comparison".to_string())?;
            finite(right, || "the right operand of a comparison".to_string())?;
            left = if compare(left, right) { 1.0 } else { 0.0 };
        }
        Ok(left)
    }

    fn parse_additive(&mut self) -> Result<f64, String> {
        let mut left = self.parse_multiplicative()?;
        loop {
            match self.current {
                Token::Plus => {
                    self.advance()?;
                    let right = self.parse_multiplicative()?;
                    left = finite(left + right, || "a sum".to_string())?;
                }
                Token::Minus => {
                    self.advance()?;
                    let right = self.parse_multiplicative()?;
                    left = finite(left - right, || "a difference".to_string())?;
                }
                _ => break,
            }
        }
        Ok(left)
    }

    fn parse_multiplicative(&mut self) -> Result<f64, String> {
        let mut left = self.parse_unary()?;
        loop {
            match self.current {
                Token::Star => {
                    self.advance()?;
                    let right = self.parse_unary()?;
                    left = finite(left * right, || "a product".to_string())?;
                }
                Token::Slash => {
                    self.advance()?;
                    let right = self.parse_unary()?;
                    if right == 0.0 {
                        return Err("division by zero".to_string());
                    }
                    left = finite(left / right, || "a quotient".to_string())?;
                }
                _ => break,
            }
        }
        Ok(left)
    }

    /// Any number of unary minus signs, counted in a loop (not by
    /// recursion), then a primary.
    fn parse_unary(&mut self) -> Result<f64, String> {
        let mut negative = false;
        while matches!(self.current, Token::Minus) {
            negative = !negative;
            self.advance()?;
        }
        let value = self.parse_primary()?;
        Ok(if negative { -value } else { value })
    }

    fn parse_primary(&mut self) -> Result<f64, String> {
        match std::mem::replace(&mut self.current, Token::Eof) {
            Token::Number(n) => {
                self.advance()?;
                Ok(n)
            }
            Token::Ident(name) => {
                self.advance()?;
                let value =
                    (self.resolve)(&name).ok_or_else(|| format!("unknown variable: {}", name))?;
                finite(value, || format!("variable {name}"))
            }
            Token::LParen => {
                if self.depth >= MAX_NESTING {
                    return Err(format!("formula nested deeper than {MAX_NESTING}"));
                }
                self.depth += 1;
                self.advance()?;
                let val = self.parse_expr()?;
                if matches!(self.current, Token::RParen) {
                    self.depth -= 1;
                    self.advance()?;
                    Ok(val)
                } else {
                    Err("expected closing parenthesis".to_string())
                }
            }
            Token::Eof => Err("unexpected end of formula".to_string()),
            _ => Err("unexpected token in expression".to_string()),
        }
    }
}

/// Evaluates an arithmetic formula string with a variable resolver closure.
///
/// Returns `Ok(f64)` on success, or `Err(reason)` on failure, also for a
/// formula longer than [`MAX_FORMULA_LEN`] bytes, nested deeper than
/// [`MAX_NESTING`], or producing a value that is not finite anywhere in its
/// evaluation. The `resolve_var` closure maps variable names to their
/// numeric values.
///
/// This is a safe, pure-Rust recursive-descent parser — no dynamic
/// code execution or external crate dependencies.
pub(crate) fn eval(
    formula: &str,
    resolve_var: &dyn Fn(&str) -> Option<f64>,
) -> Result<f64, String> {
    if formula.len() > MAX_FORMULA_LEN {
        return Err(format!("formula longer than {MAX_FORMULA_LEN} bytes"));
    }
    let mut parser = Parser::new(formula, resolve_var)?;
    let result = parser.parse_expr()?;
    if !matches!(parser.current, Token::Eof) {
        return Err("unexpected tokens after expression".to_string());
    }
    finite(result, || "the formula result".to_string())
}
