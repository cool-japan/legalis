//! The part of FEEL (Friendly Enough Expression Language) that says what a
//! [`Condition`] can say.

use super::{ELAPSED_PERIOD, EVALUATION_DATE, PERCENTAGE_OF};
use crate::condition_expr::{number, numeric};
use chrono::NaiveDate;
use legalis_core::{ComparisonOp, Condition, DurationUnit, MAX_CONDITION_DEPTH};
use std::collections::HashMap;
use std::ops::Range;

// ---------------------------------------------------------------- writing

/// The type of an input, as `typeRef`.
pub(super) type TypeRef = &'static str;

/// What a condition is in a decision table.
pub(super) struct Column {
    pub(super) expression: String,
    pub(super) type_ref: TypeRef,
    /// The unary test in the cell.
    pub(super) test: String,
}

/// The names that a written condition uses.
#[derive(Default)]
pub(super) struct Names {
    /// The inputs and their types.
    pub(super) inputs: Vec<(String, TypeRef)>,
    /// The conditions that are described and not expressed: the name of the
    /// input, the description, and whether that is the whole condition.
    pub(super) described: Vec<(String, String, bool)>,
    /// How the described inputs of the document are called.
    pub(super) prefix: String,
    /// How many there are.
    pub(super) count: usize,
}

const KEYWORDS: [&str; 28] = [
    "and",
    "or",
    "not",
    "in",
    "between",
    "if",
    "then",
    "else",
    "for",
    "return",
    "some",
    "every",
    "satisfies",
    "instance",
    "of",
    "true",
    "false",
    "null",
    "function",
    "external",
    "is",
    "date",
    "matches",
    "duration",
    "time",
    "list",
    "context",
    "range",
];

/// Whether `text` is a name in FEEL.
fn is_name(text: &str) -> bool {
    let word = |word: &str| {
        word.starts_with(|c: char| c.is_alphabetic() || c == '_')
            && word.ends_with(|c: char| c.is_alphanumeric() || c == '_')
            && word
                .chars()
                .all(|c| c.is_alphanumeric() || "_.-/'".contains(c))
            && !KEYWORDS.contains(&word)
    };
    !text.is_empty() && text.split(' ').all(word)
}

pub(super) fn string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn symbol(operator: ComparisonOp) -> &'static str {
    match operator {
        ComparisonOp::Equal => "=",
        ComparisonOp::NotEqual => "!=",
        ComparisonOp::GreaterThan => ">",
        ComparisonOp::GreaterOrEqual => ">=",
        ComparisonOp::LessThan => "<",
        ComparisonOp::LessOrEqual => "<=",
    }
}

/// A comparison of an input with a value.
struct Atom {
    name: String,
    type_ref: TypeRef,
    kind: AtomKind,
}

enum AtomKind {
    Compare(ComparisonOp, String),
    /// Tests that hold after `in`.
    In(String),
    /// An expression of its own.
    Expression(String),
}

fn date(day: NaiveDate) -> String {
    format!("date(\"{day}\")")
}

fn atom(condition: &Condition) -> Option<Atom> {
    let compare = |name: &str, type_ref, operator: ComparisonOp, value: String| {
        is_name(name).then(|| Atom {
            name: name.to_string(),
            type_ref,
            kind: AtomKind::Compare(operator, value),
        })
    };
    let expression = |name: &str, type_ref, text: String| {
        is_name(name).then(|| Atom {
            name: name.to_string(),
            type_ref,
            kind: AtomKind::Expression(text),
        })
    };
    match condition {
        Condition::Age { operator, value } => {
            compare("age", "number", *operator, value.to_string())
        }
        Condition::Income { operator, value } => {
            compare("income", "number", *operator, value.to_string())
        }
        Condition::ResidencyDuration { operator, months } => {
            compare("residency_months", "number", *operator, months.to_string())
        }
        Condition::Duration {
            operator,
            value,
            unit,
        } => {
            let (type_ref, text) = match unit {
                DurationUnit::Days => ("dayTimeDuration", format!("P{value}D")),
                DurationUnit::Weeks => {
                    let days = u64::from(*value) * 7;
                    u32::try_from(days).ok()?;
                    ("dayTimeDuration", format!("P{days}D"))
                }
                DurationUnit::Months => ("yearMonthDuration", format!("P{value}M")),
                DurationUnit::Years => ("yearMonthDuration", format!("P{value}Y")),
            };
            let value = format!("duration(\"{text}\")");
            compare(ELAPSED_PERIOD, type_ref, *operator, value)
        }
        Condition::Percentage {
            operator,
            value,
            context,
        } if is_name(context) => Some(Atom {
            name: format!("{PERCENTAGE_OF}{context}"),
            type_ref: "number",
            kind: AtomKind::Compare(*operator, value.to_string()),
        }),
        Condition::AttributeEquals { key, value } => match value.as_str() {
            "true" | "false" => compare(key, "boolean", ComparisonOp::Equal, value.clone()),
            _ => compare(key, "string", ComparisonOp::Equal, string(value)),
        },
        Condition::HasAttribute { key } => expression(key, "Any", format!("{key} != null")),
        Condition::SetMembership {
            attribute,
            values,
            negated: false,
        } if !values.is_empty() => {
            let values: Vec<String> = values.iter().map(|v| string(v)).collect();
            is_name(attribute).then(|| Atom {
                name: attribute.clone(),
                type_ref: "string",
                kind: AtomKind::In(values.join(", ")),
            })
        }
        Condition::Pattern {
            attribute,
            pattern,
            negated: false,
        } => {
            let text = format!("matches({attribute}, {})", string(pattern));
            expression(attribute, "string", text)
        }
        Condition::DateRange { start, end } => {
            let kind = match (start, end) {
                (Some(start), Some(end)) => {
                    AtomKind::In(format!("[{}..{}]", date(*start), date(*end)))
                }
                (Some(start), None) => {
                    AtomKind::Compare(ComparisonOp::GreaterOrEqual, date(*start))
                }
                (None, Some(end)) => AtomKind::Compare(ComparisonOp::LessOrEqual, date(*end)),
                (None, None) => return None,
            };
            Some(Atom {
                name: EVALUATION_DATE.to_string(),
                type_ref: "date",
                kind,
            })
        }
        Condition::Threshold {
            attributes,
            operator,
            value,
        } => {
            let value_text = value.to_string();
            if number(&value_text) != Some(*value) {
                return None;
            }
            if let [(key, factor)] = attributes.as_slice()
                && *factor == 1.0
            {
                // Would be read as another condition.
                if numeric(key, *operator, &value_text).is_some() || key.starts_with(PERCENTAGE_OF)
                {
                    return None;
                }
                return compare(key, "number", *operator, value_text);
            }
            let terms: Option<Vec<String>> = attributes
                .iter()
                .map(|(key, factor)| {
                    let factor_text = factor.to_string();
                    let known = is_name(key) && number(&factor_text) == Some(*factor);
                    known.then(|| {
                        if *factor == 1.0 {
                            key.clone()
                        } else {
                            format!("{factor_text} * {key}")
                        }
                    })
                })
                .collect();
            let terms = terms?;
            let (first, _) = attributes.first()?;
            let text = format!("{} {} {value_text}", terms.join(" + "), symbol(*operator));
            expression(first, "number", text)
        }
        _ => None,
    }
}

impl Names {
    fn input(&mut self, name: &str, type_ref: TypeRef) {
        match self.inputs.iter_mut().find(|(n, _)| n == name) {
            Some((_, known)) if *known != type_ref => *known = "Any",
            Some(_) => {}
            None => self.inputs.push((name.to_string(), type_ref)),
        }
    }

    /// The inputs of an atom.
    fn atom(&mut self, condition: &Condition, atom: &Atom) {
        self.input(&atom.name, atom.type_ref);
        if let Condition::Threshold { attributes, .. } = condition {
            for (key, _) in attributes {
                self.input(key, "number");
            }
        }
    }

    /// The name of an input for a condition that is only described.
    fn describe(&mut self, condition: &Condition) -> String {
        let (text, whole) = match condition {
            Condition::Custom { description } => (description.clone(), true),
            other => (other.to_string(), false),
        };
        self.count += 1;
        let name = format!("{} {}", self.prefix, self.count);
        self.described.push((name.clone(), text, whole));
        name
    }

    /// `condition` as an input with a test.
    pub(super) fn column(&mut self, condition: &Condition) -> Column {
        let inner = match condition {
            Condition::SetMembership {
                attribute,
                values,
                negated: true,
            } => Some(Condition::SetMembership {
                attribute: attribute.clone(),
                values: values.clone(),
                negated: false,
            }),
            _ => None,
        };
        let negated = inner.is_some();
        let condition = inner.as_ref().unwrap_or(condition);
        let several = match condition {
            // One value would be read as a comparison.
            Condition::SetMembership { values, .. } => values.len() > 1,
            _ => true,
        };
        if let Some(atom) = atom(condition).filter(|_| several) {
            let test = match &atom.kind {
                AtomKind::Compare(ComparisonOp::Equal, value) => Some(value.clone()),
                AtomKind::Compare(ComparisonOp::NotEqual, value) => Some(format!("not({value})")),
                AtomKind::Compare(operator, value) => {
                    Some(format!("{} {value}", symbol(*operator)))
                }
                AtomKind::In(tests) if negated => Some(format!("not({tests})")),
                AtomKind::In(tests) => Some(tests.clone()),
                AtomKind::Expression(_) => None,
            };
            if let Some(test) = test {
                self.atom(condition, &atom);
                return Column {
                    expression: atom.name,
                    type_ref: atom.type_ref,
                    test,
                };
            }
        }
        let expression = self.expression(condition, Level::Or);
        Column {
            expression,
            type_ref: "boolean",
            test: if negated { "false" } else { "true" }.to_string(),
        }
    }

    /// `condition` as a FEEL expression.
    pub(super) fn expression(&mut self, condition: &Condition, level: Level) -> String {
        let (own, word, left, right) = match condition {
            Condition::Or(left, right) => (Level::Or, "or", left, right),
            Condition::And(left, right) => (Level::And, "and", left, right),
            Condition::Not(inner) => return format!("not({})", self.expression(inner, Level::Or)),
            Condition::SetMembership {
                attribute,
                values,
                negated: true,
            } => {
                let inner = Condition::SetMembership {
                    attribute: attribute.clone(),
                    values: values.clone(),
                    negated: false,
                };
                if atom(&inner).is_none() {
                    return self.describe(condition);
                }
                return format!("not({})", self.expression(&inner, Level::Or));
            }
            Condition::Pattern {
                attribute,
                pattern,
                negated: true,
            } => {
                let inner = Condition::Pattern {
                    attribute: attribute.clone(),
                    pattern: pattern.clone(),
                    negated: false,
                };
                if atom(&inner).is_none() {
                    return self.describe(condition);
                }
                return format!("not({})", self.expression(&inner, Level::Or));
            }
            leaf => {
                let Some(atom) = atom(leaf) else {
                    return self.describe(leaf);
                };
                self.atom(leaf, &atom);
                return match atom.kind {
                    AtomKind::Compare(operator, value) => {
                        format!("{} {} {value}", atom.name, symbol(operator))
                    }
                    AtomKind::In(tests) => format!("{} in ({tests})", atom.name),
                    AtomKind::Expression(text) => text,
                };
            }
        };
        // Read back to the right, as in `condition_expr`.
        let tighter = if own == Level::Or {
            Level::And
        } else {
            Level::Atom
        };
        let left = self.expression(left, tighter);
        let right = self.expression(right, own);
        let text = format!("{left} {word} {right}");
        if own < level {
            format!("({text})")
        } else {
            text
        }
    }
}

/// How tightly the surrounding operator binds.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Level {
    Or,
    And,
    Atom,
}

// ---------------------------------------------------------------- reading

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(String),
    Text(String),
    Name(String),
    /// Operators, brackets and keywords.
    Sign(&'static str),
}

const SIGNS: [&str; 22] = [
    "..", "!=", ">=", "<=", "**", "=", ">", "<", "(", ")", "[", "]", ",", "+", "-", "*", "/", "{",
    "}", ":", "?", ".",
];

const READ_KEYWORDS: [&str; 9] = [
    "and", "or", "in", "between", "true", "false", "null", "if", "for",
];

/// What the names of a document stand for.
#[derive(Default)]
pub(super) struct Scope {
    /// The declared names, longest first.
    pub(super) names: Vec<String>,
    /// The inputs that are only described, with the descriptions.
    pub(super) described: HashMap<String, String>,
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn tokenize(source: &str, scope: &Scope) -> Option<Vec<(Token, Range<usize>)>> {
    let mut tokens: Vec<(Token, Range<usize>)> = Vec::new();
    let mut at = 0;
    while let Some(rest) = source.get(at..)
        && let Some(c) = rest.chars().next()
    {
        if c.is_whitespace() {
            at += c.len_utf8();
            continue;
        }
        let start = at;
        if c == '"' {
            let (text, length) = read_string(rest)?;
            at += length;
            tokens.push((Token::Text(text), start..at));
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && rest[1..].starts_with(|c: char| c.is_ascii_digit())) {
            let mut length = rest.bytes().take_while(u8::is_ascii_digit).count();
            let fraction = rest.get(length..).unwrap_or_default();
            if let Some(digits) = fraction.strip_prefix('.')
                && digits.starts_with(|c: char| c.is_ascii_digit())
            {
                length += 1 + digits.bytes().take_while(u8::is_ascii_digit).count();
            }
            at += length;
            let text = rest.get(..length)?;
            let text = if text.starts_with('.') {
                format!("0{text}")
            } else {
                text.to_string()
            };
            tokens.push((Token::Number(text), start..at));
            continue;
        }
        let known = scope.names.iter().find(|name| {
            let after = rest.strip_prefix(name.as_str());
            !name.is_empty() && after.is_some_and(|a| !a.starts_with(is_name_char))
        });
        if let Some(name) = known {
            at += name.len();
            tokens.push((Token::Name(name.clone()), start..at));
            continue;
        }
        if is_name_char(c) {
            let length = rest
                .find(|c: char| !is_name_char(c) && c != '.')
                .unwrap_or(rest.len());
            // `[a..b]` is a range.
            let word = rest.get(..length)?;
            let word = word
                .split("..")
                .next()
                .unwrap_or(word)
                .trim_end_matches('.');
            at += word.len();
            if let Some(keyword) = READ_KEYWORDS.iter().find(|k| **k == word) {
                tokens.push((Token::Sign(keyword), start..at));
            } else if let Some((Token::Name(before), range)) = tokens.last_mut()
                && !source.get(range.end..start)?.is_empty()
            {
                // A name of several words that is not declared.
                before.push(' ');
                before.push_str(word);
                range.end = at;
            } else {
                tokens.push((Token::Name(word.to_string()), start..at));
            }
            continue;
        }
        let sign = SIGNS.iter().find(|sign| rest.starts_with(**sign))?;
        at += sign.len();
        tokens.push((Token::Sign(sign), start..at));
    }
    Some(tokens)
}

/// The text of the string literal at the start of `source`, and its length.
fn read_string(source: &str) -> Option<(String, usize)> {
    let mut text = String::new();
    let mut chars = source.char_indices().skip(1);
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Some((text, at + 1)),
            '\\' => match chars.next()?.1 {
                'n' => text.push('\n'),
                'r' => text.push('\r'),
                't' => text.push('\t'),
                'u' => {
                    let mut code = 0;
                    for _ in 0..4 {
                        code = code * 16 + chars.next()?.1.to_digit(16)?;
                    }
                    text.push(char::from_u32(code)?);
                }
                c @ ('"' | '\\' | '\'') => text.push(c),
                // `"\d"` is written in patterns without the second `\`.
                c => text.extend(['\\', c]),
            },
            c => text.push(c),
        }
    }
    None
}

/// The text of `source` when it is one string literal.
pub(super) fn string_literal(source: &str) -> Option<String> {
    let source = source.trim();
    if !source.starts_with('"') {
        return None;
    }
    let (text, length) = read_string(source)?;
    (length == source.len()).then_some(text)
}

#[derive(Debug, Clone)]
struct Node {
    kind: Kind,
    range: Range<usize>,
}

#[derive(Debug, Clone)]
enum Kind {
    Number(String),
    Text(String),
    Bool(bool),
    Null,
    Name(String),
    Call(String, Vec<Node>),
    Any(Vec<Node>),
    All(Vec<Node>),
    Compare(ComparisonOp, Box<Node>, Box<Node>),
    In(Box<Node>, Vec<Test>),
    /// A sum of names with factors, and a constant.
    Sum(Vec<(String, f64)>, f64),
}

/// A unary test.
#[derive(Debug, Clone)]
enum Test {
    Compare(ComparisonOp, Node),
    Range(Box<(Node, ComparisonOp, Node, ComparisonOp)>),
    Not(Vec<Test>),
}

struct Parser<'a> {
    tokens: &'a [(Token, Range<usize>)],
    at: usize,
    depth: usize,
}

const MAX_DEPTH: usize = 64;

impl Parser<'_> {
    fn eat(&mut self, sign: &str) -> bool {
        let found = matches!(self.tokens.get(self.at), Some((Token::Sign(s), _)) if *s == sign);
        self.at += usize::from(found);
        found
    }

    fn range(&self, from: usize) -> Range<usize> {
        let start = self.tokens.get(from).map_or(0, |(_, r)| r.start);
        let last = self.at.checked_sub(1).and_then(|at| self.tokens.get(at));
        start..last.map_or(start, |(_, r)| r.end)
    }

    fn expression(&mut self) -> Option<Node> {
        if self.depth >= MAX_DEPTH {
            return None;
        }
        self.depth += 1;
        let from = self.at;
        let mut parts = vec![self.conjunction()?];
        while self.eat("or") {
            parts.push(self.conjunction()?);
        }
        self.depth -= 1;
        Some(self.chain(from, parts, Kind::Any))
    }

    fn conjunction(&mut self) -> Option<Node> {
        let from = self.at;
        let mut parts = vec![self.comparison()?];
        while self.eat("and") {
            parts.push(self.comparison()?);
        }
        Some(self.chain(from, parts, Kind::All))
    }

    fn chain(&self, from: usize, mut parts: Vec<Node>, kind: fn(Vec<Node>) -> Kind) -> Node {
        match parts.pop() {
            Some(only) if parts.is_empty() => only,
            Some(last) => {
                parts.push(last);
                Node {
                    kind: kind(parts),
                    range: self.range(from),
                }
            }
            None => Node {
                kind: Kind::Null,
                range: self.range(from),
            },
        }
    }

    fn operator(&mut self) -> Option<ComparisonOp> {
        let signs = [
            ("=", ComparisonOp::Equal),
            ("!=", ComparisonOp::NotEqual),
            (">=", ComparisonOp::GreaterOrEqual),
            ("<=", ComparisonOp::LessOrEqual),
            (">", ComparisonOp::GreaterThan),
            ("<", ComparisonOp::LessThan),
        ];
        signs
            .into_iter()
            .find(|(sign, _)| self.eat(sign))
            .map(|(_, operator)| operator)
    }

    fn comparison(&mut self) -> Option<Node> {
        let from = self.at;
        let left = self.sum()?;
        let kind = if let Some(operator) = self.operator() {
            Kind::Compare(operator, Box::new(left), Box::new(self.sum()?))
        } else if self.eat("in") {
            // `x in (1, 2)`, or one test without the parentheses.
            let before = self.at;
            let tests = if self.eat("(") {
                self.tests().filter(|_| self.eat(")"))
            } else {
                None
            };
            let ends = |at: usize| !matches!(self.tokens.get(at), Some((Token::Sign(".."), _)));
            let tests = match tests.filter(|_| ends(self.at)) {
                Some(tests) => tests,
                None => {
                    self.at = before;
                    vec![self.test()?]
                }
            };
            Kind::In(Box::new(left), tests)
        } else if self.eat("between") {
            let low = self.sum()?;
            if !self.eat("and") {
                return None;
            }
            let high = self.sum()?;
            let range = (
                low,
                ComparisonOp::GreaterOrEqual,
                high,
                ComparisonOp::LessOrEqual,
            );
            Kind::In(Box::new(left), vec![Test::Range(Box::new(range))])
        } else {
            return Some(left);
        };
        Some(Node {
            kind,
            range: self.range(from),
        })
    }

    /// Unary tests with commas between them.
    fn tests(&mut self) -> Option<Vec<Test>> {
        if self.depth >= MAX_DEPTH {
            return None;
        }
        self.depth += 1;
        let mut tests = vec![self.test()?];
        while self.eat(",") {
            tests.push(self.test()?);
        }
        self.depth -= 1;
        Some(tests)
    }

    fn test(&mut self) -> Option<Test> {
        let is_not = matches!(self.tokens.get(self.at), Some((Token::Name(n), _)) if n == "not");
        if is_not {
            self.at += 1;
            let tests = if self.eat("(") {
                self.tests()?
            } else {
                return None;
            };
            return self.eat(")").then_some(Test::Not(tests));
        }
        if let Some(operator) = self.operator() {
            return Some(Test::Compare(operator, self.sum()?));
        }
        let from = self.at;
        let low = if self.eat("[") {
            Some(ComparisonOp::GreaterOrEqual)
        } else if self.eat("]") || self.eat("(") {
            Some(ComparisonOp::GreaterThan)
        } else {
            None
        };
        if let Some(low) = low
            && let Some(start) = self.sum()
            && self.eat("..")
        {
            let end = self.sum()?;
            let high = if self.eat("]") {
                ComparisonOp::LessOrEqual
            } else if self.eat(")") || self.eat("[") {
                ComparisonOp::LessThan
            } else {
                return None;
            };
            return Some(Test::Range(Box::new((start, low, end, high))));
        }
        self.at = from;
        Some(Test::Compare(ComparisonOp::Equal, self.sum()?))
    }

    /// `0.5 * x + y - 3`.
    fn sum(&mut self) -> Option<Node> {
        let from = self.at;
        let first = self.product()?;
        let mut sign = if self.eat("+") {
            1.0
        } else if self.eat("-") {
            -1.0
        } else {
            return Some(first);
        };
        let (mut terms, mut constant) = linear(&first)?;
        loop {
            let (more, number) = linear(&self.product()?)?;
            terms.extend(more.into_iter().map(|(name, factor)| (name, sign * factor)));
            constant += sign * number;
            sign = if self.eat("+") {
                1.0
            } else if self.eat("-") {
                -1.0
            } else {
                break;
            };
        }
        Some(Node {
            kind: Kind::Sum(terms, constant),
            range: self.range(from),
        })
    }

    fn product(&mut self) -> Option<Node> {
        let from = self.at;
        let first = self.unary()?;
        if !self.eat("*") {
            return Some(first);
        }
        let second = self.unary()?;
        let kind = match (linear(&first)?, linear(&second)?) {
            ((names, 0.0), (none, factor)) | ((none, factor), (names, 0.0)) if none.is_empty() => {
                let scale = |(name, by): (String, f64)| (name, by * factor);
                Kind::Sum(names.into_iter().map(scale).collect(), 0.0)
            }
            _ => return None,
        };
        Some(Node {
            kind,
            range: self.range(from),
        })
    }

    fn unary(&mut self) -> Option<Node> {
        let from = self.at;
        if self.eat("-") {
            let inner = self.primary()?;
            let kind = match inner.kind {
                Kind::Number(text) => Kind::Number(format!("-{text}")),
                _ => {
                    let (terms, constant) = linear(&inner)?;
                    let terms = terms.into_iter().map(|(name, by)| (name, -by)).collect();
                    Kind::Sum(terms, -constant)
                }
            };
            return Some(Node {
                kind,
                range: self.range(from),
            });
        }
        self.primary()
    }

    fn primary(&mut self) -> Option<Node> {
        let from = self.at;
        if self.eat("(") {
            let mut inner = self.expression()?;
            if !self.eat(")") {
                return None;
            }
            inner.range = self.range(from);
            return Some(inner);
        }
        let kind = if self.eat("true") {
            Kind::Bool(true)
        } else if self.eat("false") {
            Kind::Bool(false)
        } else if self.eat("null") {
            Kind::Null
        } else {
            let (token, _) = self.tokens.get(self.at)?;
            let kind = match token {
                Token::Number(text) => Kind::Number(text.clone()),
                Token::Text(text) => Kind::Text(text.clone()),
                Token::Name(name) => Kind::Name(name.clone()),
                Token::Sign(_) => return None,
            };
            self.at += 1;
            match kind {
                Kind::Name(name) if self.eat("(") => {
                    let mut arguments = vec![self.expression()?];
                    while self.eat(",") {
                        arguments.push(self.expression()?);
                    }
                    if !self.eat(")") {
                        return None;
                    }
                    Kind::Call(name, arguments)
                }
                kind => kind,
            }
        };
        Some(Node {
            kind,
            range: self.range(from),
        })
    }
}

/// The node as a sum of names with factors.
fn linear(node: &Node) -> Option<(Vec<(String, f64)>, f64)> {
    match &node.kind {
        Kind::Number(text) => Some((Vec::new(), number(text)?)),
        Kind::Name(name) => Some((vec![(name.clone(), 1.0)], 0.0)),
        Kind::Sum(terms, constant) => Some((terms.clone(), *constant)),
        _ => None,
    }
}

/// Reads conditions, and keeps what it does not understand as text.
pub(super) struct Reader<'a> {
    source: &'a str,
    scope: &'a Scope,
    /// The parts that were kept as text.
    pub(super) not_understood: Vec<String>,
}

fn not(condition: Condition) -> Condition {
    match condition {
        Condition::SetMembership {
            attribute,
            values,
            negated,
        } => Condition::SetMembership {
            attribute,
            values,
            negated: !negated,
        },
        Condition::Pattern {
            attribute,
            pattern,
            negated,
        } => Condition::Pattern {
            attribute,
            pattern,
            negated: !negated,
        },
        other => Condition::Not(Box::new(other)),
    }
}

/// `a, b, c` as `a op (b op c)`.
fn join(
    mut parts: Vec<Condition>,
    kind: fn(Box<Condition>, Box<Condition>) -> Condition,
) -> Option<Condition> {
    if parts.len() > MAX_CONDITION_DEPTH {
        return None;
    }
    let last = parts.pop()?;
    Some(
        parts
            .into_iter()
            .rev()
            .fold(last, |right, left| kind(Box::new(left), Box::new(right))),
    )
}

/// The condition of an input with the test `cell`; `None` when the cell
/// allows everything. The second result is what was kept as text.
pub(super) fn read_cell(
    expression: &str,
    cell: &str,
    scope: &Scope,
) -> (Option<Condition>, Vec<String>) {
    let cell = cell.trim();
    if cell.is_empty() || cell == "-" {
        return (None, Vec::new());
    }
    // One text, so that the parts of both have their places in it.
    let source = format!("{expression} in ({cell})");
    let mut reader = Reader {
        source: &source,
        scope,
        not_understood: Vec::new(),
    };
    let read = || {
        let left = tokenize(expression, scope)?;
        let mut parser = Parser {
            tokens: &left,
            at: 0,
            depth: 0,
        };
        let left_node = parser.expression().filter(|_| parser.at == left.len())?;
        let shift = expression.len() + " in (".len();
        let mut tokens = tokenize(cell, scope)?;
        for (_, range) in &mut tokens {
            *range = range.start + shift..range.end + shift;
        }
        let mut parser = Parser {
            tokens: &tokens,
            at: 0,
            depth: 0,
        };
        let tests = parser.tests().filter(|_| parser.at == tokens.len())?;
        Some((left_node, tests))
    };
    let condition = read().and_then(|(left, tests)| reader.tests(&left, &tests));
    match condition.filter(|c| c.check_nesting().is_ok()) {
        Some(condition) => (Some(condition), reader.not_understood),
        None => (
            Some(Condition::custom(source.as_str())),
            vec![source.clone()],
        ),
    }
}

/// The condition that a FEEL expression of the type boolean says.
pub(super) fn read_expression(source: &str, scope: &Scope) -> (Condition, Vec<String>) {
    let source = source.trim();
    let mut reader = Reader {
        source,
        scope,
        not_understood: Vec::new(),
    };
    let node = tokenize(source, scope).and_then(|tokens| {
        let mut parser = Parser {
            tokens: &tokens,
            at: 0,
            depth: 0,
        };
        parser.expression().filter(|_| parser.at == tokens.len())
    });
    let condition = node.and_then(|node| reader.condition(&node));
    match condition.filter(|c| c.check_nesting().is_ok()) {
        Some(condition) => (condition, reader.not_understood),
        None => (Condition::custom(source), vec![source.to_string()]),
    }
}

impl Reader<'_> {
    /// `node`, or its text when it is not understood.
    fn part(&mut self, node: &Node) -> Condition {
        self.condition(node).unwrap_or_else(|| {
            let text = self.source.get(node.range.clone()).unwrap_or_default();
            self.not_understood.push(text.to_string());
            Condition::custom(text)
        })
    }

    fn condition(&mut self, node: &Node) -> Option<Condition> {
        match &node.kind {
            Kind::Name(name) => Some(match self.scope.described.get(name) {
                Some(text) => Condition::custom(text.as_str()),
                None => Condition::attribute_equals(name.as_str(), "true"),
            }),
            Kind::Any(parts) => {
                let parts = parts.iter().map(|p| self.part(p)).collect();
                join(parts, Condition::Or)
            }
            Kind::All(parts) => {
                let parts = parts.iter().map(|p| self.part(p)).collect();
                join(parts, Condition::And)
            }
            Kind::Call(name, arguments) => match (name.as_str(), arguments.as_slice()) {
                ("not", [inner]) => {
                    let inner = self.part(inner);
                    Some(not(inner))
                }
                ("matches", [value, pattern]) => match (&value.kind, &pattern.kind) {
                    (Kind::Name(attribute), Kind::Text(pattern)) => Some(Condition::Pattern {
                        attribute: attribute.clone(),
                        pattern: pattern.clone(),
                        negated: false,
                    }),
                    _ => None,
                },
                _ => None,
            },
            Kind::Compare(operator, left, right) => self.compare(left, *operator, right),
            Kind::In(left, tests) => {
                // `x in ("a")` is a set of one value.
                self.set(left, tests).or_else(|| self.tests(left, tests))
            }
            _ => None,
        }
    }

    fn set(&self, left: &Node, tests: &[Test]) -> Option<Condition> {
        let Kind::Name(attribute) = &left.kind else {
            return None;
        };
        let value = |test: &Test| match test {
            Test::Compare(ComparisonOp::Equal, node) => match &node.kind {
                Kind::Text(text) => Some(text.clone()),
                _ => None,
            },
            _ => None,
        };
        Some(Condition::SetMembership {
            attribute: attribute.clone(),
            values: tests.iter().map(value).collect::<Option<_>>()?,
            negated: false,
        })
    }

    /// `left` with alternative tests.
    fn tests(&mut self, left: &Node, tests: &[Test]) -> Option<Condition> {
        if tests.len() > 1
            && let Some(set) = self.set(left, tests)
        {
            return Some(set);
        }
        let mut parts = Vec::new();
        for test in tests {
            parts.push(match test {
                Test::Not(tests) => {
                    if let [Test::Compare(ComparisonOp::Equal, value)] = tests.as_slice() {
                        parts.push(self.compare(left, ComparisonOp::NotEqual, value)?);
                        continue;
                    }
                    let inner = self.tests(left, tests)?;
                    not(inner)
                }
                Test::Compare(operator, value) => self.compare(left, *operator, value)?,
                Test::Range(range) => {
                    let (low, from, high, to) = &**range;
                    if let (Some(start), Some(end)) = (day(low), day(high)) {
                        let closed = *from == ComparisonOp::GreaterOrEqual
                            && *to == ComparisonOp::LessOrEqual
                            && is_evaluation_date(left);
                        closed.then_some(Condition::DateRange {
                            start: Some(start),
                            end: Some(end),
                        })?
                    } else {
                        let low = self.compare(left, *from, low)?;
                        let high = self.compare(left, *to, high)?;
                        Condition::And(Box::new(low), Box::new(high))
                    }
                }
            });
        }
        join(parts, Condition::Or)
    }

    fn compare(&mut self, left: &Node, operator: ComparisonOp, right: &Node) -> Option<Condition> {
        let equality = match operator {
            ComparisonOp::Equal => Some(true),
            ComparisonOp::NotEqual => Some(false),
            _ => None,
        };
        let or_not = |condition: Condition| {
            equality.map(|equal| if equal { condition } else { not(condition) })
        };
        match (&left.kind, &right.kind) {
            (Kind::Name(name), Kind::Text(text)) => {
                or_not(Condition::attribute_equals(name.as_str(), text.as_str()))
            }
            (Kind::Name(name), Kind::Null) => {
                // `x = null`: there is no such attribute.
                let has = Condition::has_attribute(name.as_str());
                equality.map(|equal| if equal { not(has) } else { has })
            }
            (Kind::Name(name), Kind::Bool(value)) if !self.scope.described.contains_key(name) => {
                or_not(Condition::attribute_equals(
                    name.as_str(),
                    value.to_string(),
                ))
            }
            (_, Kind::Bool(value)) => {
                let condition = self.condition(left)?;
                let equal = equality? == *value;
                Some(if equal { condition } else { not(condition) })
            }
            // `18 <= age`
            (
                Kind::Number(_) | Kind::Text(_) | Kind::Null | Kind::Bool(_),
                Kind::Name(_) | Kind::Sum(..),
            ) => {
                let turned = match operator {
                    ComparisonOp::GreaterThan => ComparisonOp::LessThan,
                    ComparisonOp::GreaterOrEqual => ComparisonOp::LessOrEqual,
                    ComparisonOp::LessThan => ComparisonOp::GreaterThan,
                    ComparisonOp::LessOrEqual => ComparisonOp::GreaterOrEqual,
                    same => same,
                };
                self.compare(right, turned, left)
            }
            (Kind::Name(name), Kind::Call(function, arguments)) => {
                let argument = match arguments.as_slice() {
                    [node] => match &node.kind {
                        Kind::Text(text) => text,
                        _ => return None,
                    },
                    _ => return None,
                };
                if function == "duration" && (name == ELAPSED_PERIOD || name == "duration") {
                    let (value, unit) = duration(argument)?;
                    return Some(Condition::Duration {
                        operator,
                        value,
                        unit,
                    });
                }
                let day = day(right).filter(|_| name == EVALUATION_DATE)?;
                let (start, end) = match operator {
                    ComparisonOp::GreaterOrEqual => (Some(day), None),
                    ComparisonOp::LessOrEqual => (None, Some(day)),
                    ComparisonOp::Equal => (Some(day), Some(day)),
                    _ => return None,
                };
                Some(Condition::DateRange { start, end })
            }
            (_, Kind::Number(text)) => {
                if let Kind::Name(name) = &left.kind {
                    if let Some(condition) = numeric(name, operator, text) {
                        return Some(condition);
                    }
                    if let Some(context) = name.strip_prefix(PERCENTAGE_OF)
                        && let Ok(value) = text.parse()
                    {
                        return Some(Condition::Percentage {
                            operator,
                            value,
                            context: context.to_string(),
                        });
                    }
                }
                let (attributes, constant) = linear(left)?;
                if attributes.is_empty() || constant != 0.0 {
                    return None;
                }
                Some(Condition::Threshold {
                    attributes,
                    operator,
                    value: number(text)?,
                })
            }
            _ => None,
        }
    }
}

fn is_evaluation_date(node: &Node) -> bool {
    matches!(&node.kind, Kind::Name(name) if name == EVALUATION_DATE)
}

/// The day of `date("2026-04-01")`.
fn day(node: &Node) -> Option<NaiveDate> {
    match &node.kind {
        Kind::Call(name, arguments) if name == "date" => match arguments.as_slice() {
            [node] => match &node.kind {
                Kind::Text(text) => NaiveDate::parse_from_str(text, "%Y-%m-%d").ok(),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

/// `P5Y`: a duration with one component.
fn duration(text: &str) -> Option<(u32, DurationUnit)> {
    let text = text.strip_prefix('P')?;
    let unit = match text.chars().next_back()? {
        'D' => DurationUnit::Days,
        'M' => DurationUnit::Months,
        'Y' => DurationUnit::Years,
        _ => return None,
    };
    let digits = text.get(..text.len() - 1)?;
    let plain = digits.bytes().all(|b| b.is_ascii_digit());
    Some((digits.parse().ok().filter(|_| plain)?, unit))
}
