//! Writes the checks of a [`Rule`](super::Rule) in the languages of the
//! contract targets (Circom, which has no expressions over booleans, is in
//! [`super::circom`]).
//!
//! Text values are compared as follows. Every form is injective for the
//! values a caller can pass, or compares a collision-resistant digest.
//!
//! | language | text input | test |
//! |----------|-----------|------|
//! | Solidity, Vyper | the string | Keccak-256 equality |
//! | Rust family | the string | equality, substring |
//! | Move, TEAL, Clarity | the UTF-8 bytes | equality |
//! | Cairo | `ByteArray` | equality (ASCII values only) |
//! | FunC | a slice of UTF-8 bytes, at most 127 | SHA-256 equality |
//! | Sway | SHA-256 digest (`b256`) of the UTF-8 bytes | equality |
//! | Noir, Leo, Circom | the first 31 bytes of the Keccak-256 digest, as a field element | equality |

use legalis_core::ComparisonOp;

use super::super::evm::{hex_literal, keccak};
use super::super::functions::ChainResult;
use super::super::ident::{quoted, rust_quoted, short_digest};
use super::super::types_19::ChainError;
use super::{Expr, Input, InputKind, Rule, Sum};

/// A language that has boolean expressions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Language {
    Solidity,
    Vyper,
    /// Rust with `u64` numbers and `String` texts.
    Rust,
    /// Rust with `U256` numbers.
    Stylus,
    Move,
    Cairo,
    FunC,
    Teal,
    Sway,
    Clarity,
    Noir,
    Leo,
}

impl Language {
    fn name(self) -> &'static str {
        match self {
            Self::Solidity => "Solidity",
            Self::Vyper => "Vyper",
            Self::Rust => "Rust",
            Self::Stylus => "Stylus",
            Self::Move => "Move",
            Self::Cairo => "Cairo",
            Self::FunC => "FunC",
            Self::Teal => "TEAL",
            Self::Sway => "Sway",
            Self::Clarity => "Clarity",
            Self::Noir => "Noir",
            Self::Leo => "Leo",
        }
    }

    /// The parameter type of an input.
    pub(crate) fn type_of(self, kind: InputKind) -> &'static str {
        use InputKind::{Fact, Number, Text, Time};
        match (self, kind) {
            (Self::Solidity | Self::Vyper, Number | Time) => "uint256",
            (Self::Solidity, Text) => "string memory",
            (Self::Vyper, Text) => "String[1024]",
            (Self::Stylus, Number | Time) => "U256",
            (Self::Rust | Self::Stylus, Text) => "String",
            (Self::Move, Text) => "vector<u8>",
            (Self::Cairo, Text) => "ByteArray",
            (Self::FunC, Number | Time | Fact) => "int",
            (Self::FunC, Text) => "slice",
            (Self::Teal, Number | Time | Fact) => "8-byte integer",
            (Self::Teal, Text) => "bytes",
            (Self::Sway, Text) => "b256",
            (Self::Clarity, Number | Time) => "uint",
            (Self::Clarity, Text) => "(buff 1024)",
            (Self::Noir, Text) => "Field",
            (Self::Leo, Text) => "field",
            (_, Number | Time) => "u64",
            (_, Fact) => "bool",
        }
    }
}

/// The parts of an infix language.
struct Infix {
    and: &'static str,
    or: &'static str,
    not: &'static str,
    yes: &'static str,
    no: &'static str,
}

const C_LIKE: Infix = Infix {
    and: "&&",
    or: "||",
    not: "!",
    yes: "true",
    no: "false",
};

/// The digest under which the field languages know a text.
pub(crate) fn field_digest(text: &str) -> [u8; 31] {
    let digest = keccak(text.as_bytes());
    let mut out = [0; 31];
    out.copy_from_slice(&digest[..31]);
    out
}

/// A big-endian number in decimal.
pub(crate) fn decimal(bytes: &[u8]) -> String {
    num_bigint::BigUint::from_bytes_be(bytes).to_string()
}

/// Writes tests over the inputs of one rule.
pub(crate) struct Writer<'r> {
    language: Language,
    names: Vec<&'r str>,
}

impl<'r> Writer<'r> {
    pub(crate) fn new(language: Language, inputs: &'r [Input]) -> Self {
        let names = inputs
            .iter()
            .map(|input| match (language, input.kind) {
                (Language::Solidity | Language::Vyper, InputKind::Time) => "block.timestamp",
                _ => input.name.as_str(),
            })
            .collect();
        Self { language, names }
    }

    fn name(&self, index: usize) -> ChainResult<&'r str> {
        self.names
            .get(index)
            .copied()
            .ok_or_else(|| ChainError::GenerationError("a check reads no input".to_string()))
    }

    fn infix(&self) -> Infix {
        match self.language {
            Language::Vyper => Infix {
                and: "and",
                or: "or",
                not: "not ",
                yes: "True",
                no: "False",
            },
            // No short-circuit operators; every operand is total.
            Language::Noir => Infix {
                and: "&",
                or: "|",
                ..C_LIKE
            },
            Language::FunC => Infix {
                and: "&",
                or: "|",
                yes: "-1",
                no: "0",
                ..C_LIKE
            },
            _ => C_LIKE,
        }
    }

    fn refuse<T>(&self, variant: &str, reason: &str) -> ChainResult<T> {
        Err(ChainError::condition(variant, self.language.name(), reason))
    }

    /// The test as an expression (for TEAL: instructions that leave 0 or 1
    /// on the stack, one per line).
    ///
    /// # Errors
    ///
    /// [`ChainError::UnsupportedCondition`] when the language has no such
    /// test.
    pub(crate) fn test(&self, expr: &Expr) -> ChainResult<String> {
        match self.language {
            Language::Teal => {
                let mut code = Vec::new();
                self.teal(expr, &mut code)?;
                Ok(code.join("\n"))
            }
            Language::Clarity => self.clarity(expr),
            _ => self.infix_test(expr),
        }
    }

    fn infix_test(&self, expr: &Expr) -> ChainResult<String> {
        let syntax = self.infix();
        let join = |parts: &[Expr], operator: &str| -> ChainResult<String> {
            let parts: Vec<String> = parts
                .iter()
                .map(|part| self.operand(part))
                .collect::<ChainResult<_>>()?;
            Ok(parts.join(&format!(" {operator} ")))
        };
        Ok(match expr {
            Expr::Const(true) => syntax.yes.to_string(),
            Expr::Const(false) => syntax.no.to_string(),
            Expr::Fact { input, wanted } => {
                let name = self.name(*input)?;
                match (self.language, wanted) {
                    // Any non-zero integer means yes.
                    (Language::FunC, true) => format!("{name} != 0"),
                    (Language::FunC, false) => format!("{name} == 0"),
                    (_, true) => name.to_string(),
                    (_, false) => format!("{}{name}", syntax.not),
                }
            }
            Expr::Text {
                input,
                values,
                member,
            } => {
                let (operator, joint) = if *member {
                    ("==", syntax.or)
                } else {
                    ("!=", syntax.and)
                };
                let name = self.name(*input)?;
                let tests: Vec<String> = values
                    .iter()
                    .map(|value| {
                        let (left, right) = self.text_pair(name, value)?;
                        Ok(format!("{left} {operator} {right}"))
                    })
                    .collect::<ChainResult<_>>()?;
                match tests.as_slice() {
                    [single] => single.clone(),
                    several => several
                        .iter()
                        .map(|test| format!("({test})"))
                        .collect::<Vec<_>>()
                        .join(&format!(" {joint} ")),
                }
            }
            Expr::Contains {
                input,
                needle,
                wanted,
            } => match self.language {
                Language::Rust | Language::Stylus => format!(
                    "{}{}.contains(\"{}\")",
                    if *wanted { "" } else { "!" },
                    self.name(*input)?,
                    rust_quoted(needle)
                ),
                _ => {
                    return self.refuse("Pattern", "the language has no substring test");
                }
            },
            Expr::Compare {
                left,
                operator,
                right,
            } => {
                let (left, right) = self.sides(left, right)?;
                format!("{left} {} {right}", operator_symbol(*operator))
            }
            Expr::Score {
                terms,
                threshold,
                reached,
            } => {
                let terms: Vec<String> = terms
                    .iter()
                    .map(|(weight, test)| self.weighted(*weight, test))
                    .collect::<ChainResult<_>>()?;
                format!(
                    "{} {} {}",
                    terms.join(" + "),
                    if *reached { ">=" } else { "<" },
                    match self.language {
                        Language::Leo => format!("{threshold}u64"),
                        _ => threshold.to_string(),
                    }
                )
            }
            Expr::All(parts) => join(parts, syntax.and)?,
            Expr::Any(parts) => join(parts, syntax.or)?,
        })
    }

    /// The test in parentheses unless it is a single word.
    fn operand(&self, expr: &Expr) -> ChainResult<String> {
        let test = self.infix_test(expr)?;
        let word = test
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '!' | '-'));
        Ok(if word { test } else { format!("({test})") })
    }

    fn weighted(&self, weight: u64, test: &Expr) -> ChainResult<String> {
        let condition = self.infix_test(test)?;
        Ok(match self.language {
            Language::Solidity => {
                format!("(({condition}) ? uint256({weight}) : uint256(0))")
            }
            Language::Vyper => format!("convert({condition}, uint256) * {weight}"),
            Language::FunC => format!("(({condition}) ? {weight} : 0)"),
            Language::Leo => format!("(({condition}) ? {weight}u64 : 0u64)"),
            Language::Move => format!("(if ({condition}) {weight} else 0)"),
            Language::Noir => format!("(({condition}) as u64) * {weight}"),
            _ => format!("(if {condition} {{ {weight}_u64 }} else {{ 0_u64 }})"),
        })
    }

    /// Both sides of the equality of a text input with a value.
    fn text_pair(&self, name: &str, value: &str) -> ChainResult<(String, String)> {
        let bytes = value.as_bytes();
        Ok(match self.language {
            Language::Solidity => (
                format!("keccak256(bytes({name}))"),
                hex_literal(&keccak(bytes)),
            ),
            Language::Vyper => (format!("keccak256({name})"), hex_literal(&keccak(bytes))),
            Language::Rust | Language::Stylus => {
                (name.to_string(), format!("\"{}\"", rust_quoted(value)))
            }
            Language::Move => {
                let hex = hex_literal(bytes);
                (
                    name.to_string(),
                    format!("x\"{}\"", hex.strip_prefix("0x").unwrap_or(&hex)),
                )
            }
            Language::Cairo => {
                if !value.is_ascii() {
                    return self.refuse(
                        "text comparison in a",
                        "a Cairo string literal holds ASCII characters only",
                    );
                }
                (format!("@{name}"), format!("@\"{}\"", quoted(value)))
            }
            Language::FunC => {
                if bytes.len() > 127 {
                    return self.refuse(
                        "text comparison in a",
                        "a value is longer than the 127 bytes of a cell",
                    );
                }
                (
                    format!("string_hash({name})"),
                    hex_literal(legalis_crypto::hash::sha256(bytes).as_bytes()),
                )
            }
            Language::Sway => (
                name.to_string(),
                hex_literal(legalis_crypto::hash::sha256(bytes).as_bytes()),
            ),
            Language::Noir => (name.to_string(), hex_literal(&field_digest(value))),
            Language::Leo => (
                name.to_string(),
                format!("{}field", decimal(&field_digest(value))),
            ),
            // Written by their own functions.
            Language::Teal | Language::Clarity => (name.to_string(), hex_literal(bytes)),
        })
    }

    /// Both sides of a numeric comparison. A comparison of single inputs
    /// and constants uses the type of the input; sums use a type that holds
    /// every possible value (or, in Solidity, Vyper and Clarity, arithmetic
    /// that stops the transaction when it does not fit).
    fn sides(&self, left: &Sum, right: &Sum) -> ChainResult<(String, String)> {
        if let Some(input) = left.as_input() {
            let name = self.name(input)?.to_string();
            if let Some(constant) = right.as_constant() {
                return Ok((name, self.constant(constant)));
            }
            if let Some(other) = right.as_input() {
                return Ok((name, self.name(other)?.to_string()));
            }
        }
        Ok((self.sum(left)?, self.sum(right)?))
    }

    fn constant(&self, value: u64) -> String {
        match self.language {
            Language::Stylus => format!("U256::from({value}u64)"),
            Language::Leo => format!("{value}u64"),
            Language::Clarity => format!("u{value}"),
            _ => value.to_string(),
        }
    }

    fn sum(&self, sum: &Sum) -> ChainResult<String> {
        let wide_constant = |value: u64| match self.language {
            Language::Rust | Language::Cairo => format!("{value}_u128"),
            Language::Stylus => format!("U256::from({value}u64)"),
            Language::Leo => format!("{value}u128"),
            Language::Sway => format!("{value}u64.as_u256()"),
            _ => value.to_string(),
        };
        let mut parts = Vec::new();
        for (coefficient, input) in &sum.terms {
            let name = self.name(*input)?;
            let wide = match self.language {
                Language::Rust => format!("u128::from({name})"),
                Language::Cairo => format!("core::traits::Into::<u64, u128>::into({name})"),
                Language::Move | Language::Leo => format!("({name} as u128)"),
                Language::Noir => format!("({name} as Field)"),
                Language::Sway => format!("{name}.as_u256()"),
                _ => name.to_string(),
            };
            parts.push(if *coefficient == 1 {
                wide
            } else {
                format!("{} * {wide}", wide_constant(*coefficient))
            });
        }
        if sum.constant != 0 || parts.is_empty() {
            parts.push(wide_constant(sum.constant));
        }
        let text = parts.join(" + ");
        Ok(match self.language {
            // Below 2^127, so neither the field nor the cast wraps.
            Language::Noir => format!("(({text}) as u128)"),
            _ => text,
        })
    }

    fn clarity(&self, expr: &Expr) -> ChainResult<String> {
        let list = |head: &str, parts: Vec<String>| format!("({head} {})", parts.join(" "));
        let not = |wanted: bool, test: String| {
            if wanted {
                test
            } else {
                format!("(not {test})")
            }
        };
        Ok(match expr {
            Expr::Const(value) => value.to_string(),
            Expr::Fact { input, wanted } => not(*wanted, self.name(*input)?.to_string()),
            Expr::Text {
                input,
                values,
                member,
            } => {
                let name = self.name(*input)?;
                if values.iter().any(|v| v.len() > 1024) {
                    return self
                        .refuse("text comparison in a", "a value is longer than 1024 bytes");
                }
                let tests: Vec<String> = values
                    .iter()
                    .map(|v| format!("(is-eq {name} {})", hex_literal(v.as_bytes())))
                    .collect();
                not(
                    *member,
                    match tests.as_slice() {
                        [single] => single.clone(),
                        _ => list("or", tests),
                    },
                )
            }
            Expr::Contains { .. } => {
                return self.refuse("Pattern", "the language has no substring test");
            }
            Expr::Compare {
                left,
                operator,
                right,
            } => {
                let side = |sum: &Sum| -> ChainResult<String> {
                    let mut parts = Vec::new();
                    for (coefficient, input) in &sum.terms {
                        let name = self.name(*input)?;
                        parts.push(if *coefficient == 1 {
                            name.to_string()
                        } else {
                            format!("(* u{coefficient} {name})")
                        });
                    }
                    if sum.constant != 0 || parts.is_empty() {
                        parts.push(format!("u{}", sum.constant));
                    }
                    Ok(match parts.as_slice() {
                        [single] => single.clone(),
                        _ => list("+", parts),
                    })
                };
                let (head, wanted) = match operator {
                    ComparisonOp::Equal => ("is-eq", true),
                    ComparisonOp::NotEqual => ("is-eq", false),
                    other => (operator_symbol(*other), true),
                };
                not(wanted, list(head, vec![side(left)?, side(right)?]))
            }
            Expr::Score {
                terms,
                threshold,
                reached,
            } => {
                let terms: Vec<String> = terms
                    .iter()
                    .map(|(weight, test)| Ok(format!("(if {} u{weight} u0)", self.clarity(test)?)))
                    .collect::<ChainResult<_>>()?;
                list(
                    if *reached { ">=" } else { "<" },
                    vec![list("+", terms), format!("u{threshold}")],
                )
            }
            Expr::All(parts) | Expr::Any(parts) => {
                let head = if matches!(expr, Expr::All(_)) {
                    "and"
                } else {
                    "or"
                };
                let parts = parts
                    .iter()
                    .map(|part| self.clarity(part))
                    .collect::<ChainResult<_>>()?;
                list(head, parts)
            }
        })
    }

    fn teal(&self, expr: &Expr, code: &mut Vec<String>) -> ChainResult<()> {
        let argument = |input: usize, code: &mut Vec<String>| -> ChainResult<()> {
            if self.name(input)? == "current_time" {
                code.push("global LatestTimestamp".to_string());
            } else {
                code.push(format!("txna ApplicationArgs {input}"));
            }
            Ok(())
        };
        let number = |input: usize, code: &mut Vec<String>| -> ChainResult<()> {
            argument(input, code)?;
            if self.name(input)? != "current_time" {
                code.push("btoi".to_string());
            }
            Ok(())
        };
        let fold = |parts: &[Expr], operator: &str, code: &mut Vec<String>| -> ChainResult<()> {
            for (position, part) in parts.iter().enumerate() {
                self.teal(part, code)?;
                if position > 0 {
                    code.push(operator.to_string());
                }
            }
            Ok(())
        };
        match expr {
            Expr::Const(value) => code.push(format!("int {}", u8::from(*value))),
            Expr::Fact { input, wanted } => {
                number(*input, code)?;
                code.push("int 0".to_string());
                code.push(if *wanted { "!=" } else { "==" }.to_string());
            }
            Expr::Text {
                input,
                values,
                member,
            } => {
                for (position, value) in values.iter().enumerate() {
                    if value.len() > 1024 {
                        return self
                            .refuse("text comparison in a", "a value is longer than 1024 bytes");
                    }
                    argument(*input, code)?;
                    code.push(format!("byte {}", hex_literal(value.as_bytes())));
                    code.push(if *member { "==" } else { "!=" }.to_string());
                    if position > 0 {
                        code.push(if *member { "||" } else { "&&" }.to_string());
                    }
                }
            }
            Expr::Contains { .. } => {
                return self.refuse("Pattern", "the language has no substring test");
            }
            Expr::Compare {
                left,
                operator,
                right,
            } => {
                let symbol = operator_symbol(*operator);
                if let (Some(a), Some(b)) = (left.as_input(), right.as_constant()) {
                    number(a, code)?;
                    code.push(format!("int {b}"));
                    code.push(symbol.to_string());
                } else {
                    // Byte arithmetic holds up to 512 bits.
                    for sum in [left, right] {
                        code.push(format!("int {}", sum.constant));
                        code.push("itob".to_string());
                        for (coefficient, input) in &sum.terms {
                            number(*input, code)?;
                            code.push("itob".to_string());
                            code.push(format!("int {coefficient}"));
                            code.push("itob".to_string());
                            code.push("b*".to_string());
                            code.push("b+".to_string());
                        }
                    }
                    code.push(format!("b{symbol}"));
                }
            }
            Expr::Score {
                terms,
                threshold,
                reached,
            } => {
                code.push("int 0".to_string());
                for (weight, test) in terms {
                    self.teal(test, code)?;
                    code.push(format!("int {weight}"));
                    code.push("*".to_string());
                    code.push("+".to_string());
                }
                code.push(format!("int {threshold}"));
                code.push(if *reached { ">=" } else { "<" }.to_string());
            }
            Expr::All(parts) => fold(parts, "&&", code)?,
            Expr::Any(parts) => fold(parts, "||", code)?,
        }
        Ok(())
    }
}

pub(crate) fn operator_symbol(operator: ComparisonOp) -> &'static str {
    match operator {
        ComparisonOp::Equal => "==",
        ComparisonOp::NotEqual => "!=",
        ComparisonOp::GreaterThan => ">",
        ComparisonOp::GreaterOrEqual => ">=",
        ComparisonOp::LessThan => "<",
        ComparisonOp::LessOrEqual => "<=",
    }
}

/// Shortens input names to the 31 bytes of an Aleo identifier, and removes
/// the word it reserves.
///
/// # Errors
///
/// [`ChainError::GenerationError`] when two names become one.
pub(crate) fn fit_names(mut rule: Rule) -> ChainResult<Rule> {
    for input in &mut rule.inputs {
        if input.name.len() > 31 || input.name.contains("aleo") {
            let kept: String = input.name.replace("aleo", "al").chars().take(20).collect();
            input.name = format!("{kept}_{}", short_digest(&input.name));
        }
    }
    for (index, input) in rule.inputs.iter().enumerate() {
        if rule
            .inputs
            .iter()
            .skip(index + 1)
            .any(|i| i.name == input.name)
        {
            return Err(ChainError::GenerationError(format!(
                "two different facts both become the input {}",
                input.name
            )));
        }
    }
    Ok(rule)
}

/// The inputs that enter a comparison of sums.
pub(crate) fn summed_inputs(rule: &Rule) -> Vec<usize> {
    fn walk(expr: &Expr, found: &mut Vec<usize>) {
        match expr {
            Expr::Compare { left, right, .. }
                if left.as_input().is_none()
                    || right.terms.len() + usize::from(right.constant > 0) > 1 =>
            {
                for (_, input) in left.terms.iter().chain(&right.terms) {
                    if !found.contains(input) {
                        found.push(*input);
                    }
                }
            }
            Expr::Score { terms, .. } => terms.iter().for_each(|(_, e)| walk(e, found)),
            Expr::All(parts) | Expr::Any(parts) => parts.iter().for_each(|e| walk(e, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    rule.checks.iter().for_each(|check| walk(check, &mut found));
    found
}
