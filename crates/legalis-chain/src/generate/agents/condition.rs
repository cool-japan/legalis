//! The conditions of enforcement rules: a small language that a contract can
//! evaluate.
//!
//! ```text
//! condition = all { "or" all }
//! all       = one { "and" one }
//! one       = "not" one | "(" condition ")" | metric operator limit
//! operator  = "<" | "<=" | ">" | ">=" | "==" | "!="
//! limit     = decimal number | name
//! ```
//!
//! `||`, `&&` and `!` are other spellings of the three words. The metric
//! `balance` is the balance of the account in wei; every other one is
//! reported to the contract. A limit that is a name is set by the
//! administrator.

use std::collections::BTreeSet;

use num_bigint::BigUint;

use crate::functions::ChainResult;
use crate::generate::intents::word;
use crate::ident::comment;
use crate::types_19::ChainError;

/// Most bytes of a condition; the text is in the contract.
const MAX_LENGTH: usize = 256;
/// Most levels of parentheses and negations.
const MAX_DEPTH: usize = 16;
/// Most bytes of a name, the length of a text in a slot.
const MAX_NAME: usize = 32;
const BALANCE: &str = "balance";

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Name(String),
    Number(BigUint),
    /// An operator, a parenthesis or one of `or`, `and`, `not`.
    Sign(&'static str),
}

/// The right side of a comparison.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Limit {
    Number(BigUint),
    Parameter(String),
}

/// The condition of a rule.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Condition {
    Any(Vec<Condition>),
    All(Vec<Condition>),
    Not(Box<Condition>),
    Test {
        metric: String,
        operator: &'static str,
        limit: Limit,
    },
}

fn tokens(text: &str) -> Result<Vec<Token>, String> {
    const SIGNS: [(&str, &str); 13] = [
        ("<=", "<="),
        (">=", ">="),
        ("==", "=="),
        ("!=", "!="),
        ("&&", "and"),
        ("||", "or"),
        ("<", "<"),
        (">", ">"),
        ("!", "not"),
        ("(", "("),
        (")", ")"),
        ("\u{2264}", "<="),
        ("\u{2265}", ">="),
    ];
    let mut out = Vec::new();
    let mut rest = text.trim_start();
    while let Some(first) = rest.chars().next() {
        if let Some((sign, meaning)) = SIGNS.iter().find(|(sign, _)| rest.starts_with(sign)) {
            out.push(Token::Sign(meaning));
            rest = rest[sign.len()..].trim_start();
            continue;
        }
        let end = rest
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .unwrap_or(rest.len());
        let found = &rest[..end];
        out.push(match found.to_ascii_lowercase().as_str() {
            "" => return Err(format!("the character {first:?}")),
            "or" => Token::Sign("or"),
            "and" => Token::Sign("and"),
            "not" => Token::Sign("not"),
            _ if first.is_ascii_digit() => {
                Token::Number(word("the number", found).map_err(|e| e.to_string())?)
            }
            _ if found.len() > MAX_NAME => return Err(format!("the long name '{found}'")),
            _ => Token::Name(found.to_string()),
        });
        rest = rest[end..].trim_start();
    }
    Ok(out)
}

struct Reader {
    tokens: std::vec::IntoIter<Token>,
}

impl Reader {
    fn takes(&mut self, sign: &str) -> bool {
        let here = matches!(self.tokens.as_slice().first(), Some(Token::Sign(s)) if *s == sign);
        if here {
            self.tokens.next();
        }
        here
    }

    fn any(&mut self, depth: usize) -> Result<Condition, String> {
        let mut parts = vec![self.all(depth)?];
        while self.takes("or") {
            parts.push(self.all(depth)?);
        }
        Ok(single(parts, Condition::Any))
    }

    fn all(&mut self, depth: usize) -> Result<Condition, String> {
        let mut parts = vec![self.one(depth)?];
        while self.takes("and") {
            parts.push(self.one(depth)?);
        }
        Ok(single(parts, Condition::All))
    }

    fn one(&mut self, depth: usize) -> Result<Condition, String> {
        if depth == 0 {
            return Err(format!("more than {MAX_DEPTH} levels"));
        }
        if self.takes("not") {
            return Ok(Condition::Not(Box::new(self.one(depth - 1)?)));
        }
        if self.takes("(") {
            let inner = self.any(depth - 1)?;
            return if self.takes(")") {
                Ok(inner)
            } else {
                Err("a parenthesis that is not closed".to_string())
            };
        }
        let Some(Token::Name(metric)) = self.tokens.next() else {
            return Err("no metric where one is expected".to_string());
        };
        let operator = match self.tokens.next() {
            Some(Token::Sign(sign)) if ["<", "<=", ">", ">=", "==", "!="].contains(&sign) => sign,
            _ => return Err(format!("no comparison after '{metric}'")),
        };
        let limit = match self.tokens.next() {
            Some(Token::Number(number)) => Limit::Number(number),
            Some(Token::Name(name)) if name == BALANCE => {
                return Err("the balance on the right side".to_string());
            }
            Some(Token::Name(name)) => Limit::Parameter(name),
            _ => return Err(format!("no limit after '{metric} {operator}'")),
        };
        Ok(Condition::Test {
            metric,
            operator,
            limit,
        })
    }
}

fn single(mut parts: Vec<Condition>, many: impl Fn(Vec<Condition>) -> Condition) -> Condition {
    match (parts.len(), parts.pop()) {
        (1, Some(only)) => only,
        (_, last) => {
            parts.extend(last);
            many(parts)
        }
    }
}

impl Condition {
    /// Reads a condition.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_unsupported`] recognises for a text
    /// that is none, such as a sentence: nothing could check it.
    pub(super) fn read(text: &str) -> ChainResult<Self> {
        let refuse = |why: String| {
            ChainError::unsupported(format!(
                "the rule condition '{}' ({}): a contract can check comparisons such as \
                 'balance < 1000 and score >= limit', joined by and, or, not",
                comment(text),
                comment(&why)
            ))
        };
        if text.len() > MAX_LENGTH {
            return Err(refuse(format!("longer than {MAX_LENGTH} bytes")));
        }
        let mut reader = Reader {
            tokens: tokens(text).map_err(&refuse)?.into_iter(),
        };
        let condition = reader.any(MAX_DEPTH).map_err(&refuse)?;
        if reader.tokens.next().is_some() {
            return Err(refuse("more text after the condition".to_string()));
        }
        Ok(condition)
    }

    fn visit(&self, f: &mut impl FnMut(&str, &Limit)) {
        match self {
            Self::Any(parts) | Self::All(parts) => parts.iter().for_each(|part| part.visit(f)),
            Self::Not(inner) => inner.visit(f),
            Self::Test { metric, limit, .. } => f(metric, limit),
        }
    }

    /// The metrics that have to be reported.
    pub(super) fn metrics(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        self.visit(&mut |metric, _| {
            if metric != BALANCE {
                out.insert(metric.to_string());
            }
        });
        out
    }

    /// The limits that have to be set.
    pub(super) fn parameters(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        self.visit(&mut |_, limit| {
            if let Limit::Parameter(name) = limit {
                out.insert(name.clone());
            }
        });
        out
    }

    /// The condition as an expression over `account`.
    pub(super) fn written(&self, vyper: bool) -> String {
        let of = if vyper { "self." } else { "" };
        let join = |parts: &[Self], word: &str| {
            let parts: Vec<String> = parts
                .iter()
                .map(|part| match part {
                    Self::Test { .. } | Self::Not(_) => part.written(vyper),
                    _ => format!("({})", part.written(vyper)),
                })
                .collect();
            parts.join(word)
        };
        match self {
            Self::Any(parts) => join(parts, if vyper { " or " } else { " || " }),
            Self::All(parts) => join(parts, if vyper { " and " } else { " && " }),
            Self::Not(inner) => {
                format!(
                    "{}({})",
                    if vyper { "not " } else { "!" },
                    inner.written(vyper)
                )
            }
            Self::Test {
                metric,
                operator,
                limit,
            } => {
                let metric = if metric == BALANCE {
                    "account.balance".to_string()
                } else {
                    format!("{of}metrics[keccak256(\"{metric}\")][account].value")
                };
                let limit = match limit {
                    Limit::Number(number) => number.to_string(),
                    Limit::Parameter(name) => format!("{of}parameters[keccak256(\"{name}\")]"),
                };
                format!("{metric} {operator} {limit}")
            }
        }
    }

    /// Whether everything that [`Self::written`] reads is there.
    pub(super) fn known(&self, vyper: bool) -> String {
        let (has, set, and) = if vyper {
            ("self._has", "self.is_parameter_set", " and ")
        } else {
            ("_has", "isParameterSet", " && ")
        };
        let metrics = self.metrics();
        let parameters = self.parameters();
        let parts: Vec<String> = metrics
            .iter()
            .map(|name| format!("{has}(keccak256(\"{name}\"), account)"))
            .chain(
                parameters
                    .iter()
                    .map(|name| format!("{set}[keccak256(\"{name}\")]")),
            )
            .collect();
        parts.join(and)
    }
}
