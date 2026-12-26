//! A small interpreter for the boolean expressions of Solidity, Vyper, Rust
//! and Leo that the generators write. It follows the precedence of the
//! languages, not the structure of the lowering, and panics on anything it
//! does not know, so that a new form of expression cannot pass unseen.

use std::collections::BTreeMap;

use crate::evm::{hex_literal, keccak};
use crate::lowering::dialect::{Language, decimal, field_digest};
use crate::lowering::tests::Value as Fact;

#[derive(Debug, Clone, PartialEq)]
enum Value {
    Number(u128),
    Flag(bool),
    Text(String),
    /// A digest as hexadecimal text, or a field element in decimal.
    Digest(String),
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Word(String),
    Number(String),
    Text(String),
    Symbol(&'static str),
}

const SYMBOLS: [&str; 20] = [
    "==", "!=", ">=", "<=", "&&", "||", "::", ">", "<", "!", "(", ")", "{", "}", ",", ".", "+",
    "*", "?", ":",
];

pub(super) struct Interpreter<'v> {
    language: Language,
    tokens: Vec<Token>,
    at: usize,
    facts: &'v BTreeMap<String, Fact>,
}

impl<'v> Interpreter<'v> {
    pub(super) fn new(language: Language, source: &str, facts: &'v BTreeMap<String, Fact>) -> Self {
        Self {
            language,
            tokens: tokens(source),
            at: 0,
            facts,
        }
    }

    pub(super) fn truth(mut self) -> bool {
        let value = self.choice();
        assert_eq!(self.at, self.tokens.len(), "rest of {:?}", self.tokens);
        flag(value)
    }

    fn eat(&mut self, symbol: &str) -> bool {
        let found = matches!(self.tokens.get(self.at), Some(Token::Symbol(s)) if *s == symbol);
        self.at += usize::from(found);
        found
    }

    fn word(&mut self, word: &str) -> bool {
        let found = matches!(self.tokens.get(self.at), Some(Token::Word(w)) if w == word);
        self.at += usize::from(found);
        found
    }

    fn expect(&mut self, symbol: &str) {
        assert!(
            self.eat(symbol),
            "{symbol} at {} in {:?}",
            self.at,
            self.tokens
        );
    }

    fn choice(&mut self) -> Value {
        let condition = self.or();
        if !self.eat("?") {
            return condition;
        }
        let yes = self.choice();
        self.expect(":");
        let no = self.choice();
        if flag(condition) { yes } else { no }
    }

    fn or(&mut self) -> Value {
        let mut left = self.and();
        while self.eat("||") || self.word("or") {
            let right = self.and();
            left = Value::Flag(flag(left) | flag(right));
        }
        left
    }

    fn and(&mut self) -> Value {
        let mut left = self.negation();
        while self.eat("&&") || self.word("and") {
            let right = self.negation();
            left = Value::Flag(flag(left) & flag(right));
        }
        left
    }

    /// `not` of Vyper binds weaker than a comparison.
    fn negation(&mut self) -> Value {
        if self.language == Language::Vyper && self.word("not") {
            return Value::Flag(!flag(self.negation()));
        }
        self.comparison()
    }

    fn comparison(&mut self) -> Value {
        let left = self.sum();
        for (symbol, test) in [
            ("==", (|o| o == 0) as fn(i8) -> bool),
            ("!=", |o| o != 0),
            (">=", |o| o >= 0),
            ("<=", |o| o <= 0),
            (">", |o| o > 0),
            ("<", |o| o < 0),
        ] {
            if self.eat(symbol) {
                let right = self.sum();
                let ordering = match (&left, &right) {
                    (Value::Number(a), Value::Number(b)) => a.cmp(b) as i8,
                    (Value::Text(a), Value::Text(b)) | (Value::Digest(a), Value::Digest(b)) => {
                        assert!(["==", "!="].contains(&symbol));
                        i8::from(a != b)
                    }
                    other => panic!("comparison of {other:?}"),
                };
                return Value::Flag(test(ordering));
            }
        }
        left
    }

    fn sum(&mut self) -> Value {
        let mut left = self.product();
        while self.eat("+") {
            let right = self.product();
            left = Value::Number(
                number(left)
                    .checked_add(number(right))
                    .expect("no overflow"),
            );
        }
        left
    }

    fn product(&mut self) -> Value {
        let mut left = self.unary();
        while self.eat("*") {
            let right = self.unary();
            left = Value::Number(
                number(left)
                    .checked_mul(number(right))
                    .expect("no overflow"),
            );
        }
        left
    }

    fn unary(&mut self) -> Value {
        if self.eat("!") {
            assert_ne!(self.language, Language::Vyper);
            return Value::Flag(!flag(self.unary()));
        }
        let value = self.primary();
        if self.word("as") {
            assert!(self.word("u128"));
        }
        value
    }

    fn arguments(&mut self) -> Vec<Value> {
        self.expect("(");
        let mut arguments = Vec::new();
        while !self.eat(")") {
            arguments.push(self.choice());
            self.eat(",");
        }
        arguments
    }

    fn primary(&mut self) -> Value {
        if self.eat("(") {
            let value = self.choice();
            self.expect(")");
            return value;
        }
        let token = self.tokens.get(self.at).cloned().expect("an operand");
        self.at += 1;
        match token {
            Token::Number(digits) => literal(&digits),
            Token::Text(text) => Value::Text(text),
            Token::Word(word) => self.named(&word),
            Token::Symbol(symbol) => panic!("{symbol} as an operand of {:?}", self.tokens),
        }
    }

    fn named(&mut self, word: &str) -> Value {
        match (self.language, word) {
            (Language::Vyper, "True") => return Value::Flag(true),
            (Language::Vyper, "False") => return Value::Flag(false),
            (Language::Vyper, _) => {}
            (_, "true") => return Value::Flag(true),
            (_, "false") => return Value::Flag(false),
            _ => {}
        }
        match (self.language, word) {
            (Language::Rust, "if") => {
                let condition = flag(self.or());
                self.expect("{");
                let yes = self.choice();
                self.expect("}");
                assert!(self.word("else"));
                self.expect("{");
                let no = self.choice();
                self.expect("}");
                return if condition { yes } else { no };
            }
            (Language::Rust, "u128") => {
                self.expect("::");
                assert!(self.word("from"));
                return self.arguments().remove(0);
            }
            (Language::Solidity | Language::Vyper, "keccak256") => {
                return match self.arguments().remove(0) {
                    Value::Text(text) => Value::Digest(hex_literal(&keccak(text.as_bytes()))),
                    other => panic!("keccak256 of {other:?}"),
                };
            }
            (Language::Solidity, "bytes" | "uint256") => return self.arguments().remove(0),
            (Language::Vyper, "convert") => {
                self.expect("(");
                let value = self.or();
                self.expect(",");
                assert!(self.word("uint256"));
                self.expect(")");
                return Value::Number(u128::from(flag(value)));
            }
            _ => {}
        }
        let name = if word == "block" {
            self.expect(".");
            assert!(self.word("timestamp"));
            "block.timestamp"
        } else {
            word
        };
        let value = match self.facts.get(name) {
            Some(Fact::Number(n)) => Value::Number(u128::from(*n)),
            Some(Fact::Flag(f)) => Value::Flag(*f),
            Some(Fact::Text(t)) if self.language == Language::Leo => {
                Value::Digest(decimal(&field_digest(t)))
            }
            Some(Fact::Text(t)) => Value::Text(t.clone()),
            None => panic!("{name} is not an input"),
        };
        if self.language == Language::Rust && self.eat(".") {
            assert!(self.word("contains"));
            return match (value, self.arguments().remove(0)) {
                (Value::Text(text), Value::Text(needle)) => Value::Flag(text.contains(&needle)),
                other => panic!("contains of {other:?}"),
            };
        }
        value
    }
}

fn flag(value: Value) -> bool {
    match value {
        Value::Flag(flag) => flag,
        other => panic!("{other:?} is not a boolean"),
    }
}

fn number(value: Value) -> u128 {
    match value {
        Value::Number(number) => number,
        other => panic!("{other:?} is not a number"),
    }
}

fn literal(digits: &str) -> Value {
    if digits.starts_with("0x") {
        assert_eq!(digits.len(), 66, "a bytes32 literal");
        return Value::Digest(digits.to_string());
    }
    if let Some(field) = digits.strip_suffix("field") {
        return Value::Digest(field.to_string());
    }
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    let suffix = digits[end..].trim_start_matches('_');
    assert!(["", "u64", "u128"].contains(&suffix), "{digits}");
    Value::Number(digits[..end].parse().expect("a number"))
}

fn tokens(source: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut rest = source.trim_start();
    while let Some(first) = rest.chars().next() {
        let taken;
        if first.is_ascii_alphanumeric() || first == '_' {
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            let word = rest[..end].to_string();
            tokens.push(if first.is_ascii_digit() {
                Token::Number(word)
            } else {
                Token::Word(word)
            });
            taken = end;
        } else if first == '"' {
            let mut text = String::new();
            let mut escaped = false;
            let mut end = 0;
            for (index, c) in rest.char_indices().skip(1) {
                match (escaped, c) {
                    (false, '\\') => escaped = true,
                    (false, '"') => {
                        end = index + 1;
                        break;
                    }
                    (true, '"' | '\\') | (false, _) => {
                        text.push(c);
                        escaped = false;
                    }
                    (true, _) => panic!("escape \\{c}"),
                }
            }
            assert!(end > 0, "an open string in {source}");
            tokens.push(Token::Text(text));
            taken = end;
        } else {
            let symbol = SYMBOLS
                .into_iter()
                .find(|s| rest.starts_with(s))
                .unwrap_or_else(|| panic!("{first:?} in {source}"));
            tokens.push(Token::Symbol(symbol));
            taken = symbol.len();
        }
        rest = rest[taken..].trim_start();
    }
    tokens
}
