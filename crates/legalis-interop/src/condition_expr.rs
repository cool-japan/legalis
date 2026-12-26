//! Conditions as text: one tokenizer, one parser and one writer for the
//! `field operator value` expressions with AND, OR and NOT that several of
//! the text formats use (L4, and the rule bodies of other importers).
//!
//! # Grammar
//!
//! ```text
//! or    = and { OR and }              OR   or  ||
//! and   = not { AND not }             AND  or  &&
//! not   = NOT not | '(' or ')' | atom NOT  or  !
//! atom  = field IS [NOT] value        =  ==  !=  ≠
//!       | field (> | >= | < | <= | ≥ | ≤) number
//!       | field [NOT] IN '{' value, ... '}'
//!       | field EXISTS
//!       | field                       a flag: the attribute equals "true"
//!       | TRUE | FALSE
//! ```
//!
//! Keywords are matched without regard to ASCII case. Text in `"..."` or
//! `` `...` `` is one word that is never a keyword (escapes `\"`, `` \` ``,
//! `\\`, `\n`). Positions are byte offsets of whole characters, so any text
//! can be read.
//!
//! # What is never done
//!
//! * A condition is never dropped. An atom that has the shape of none of the
//!   above becomes [`Condition::Custom`] with its text (the evaluators answer
//!   "cannot decide" for it) and is listed in [`Parsed::not_understood`].
//! * Text that is not an expression at all (a missing operand, an unclosed
//!   parenthesis) is an [`InteropError::ParseError`].
//! * Nesting beyond [`MAX_CONDITION_DEPTH`] is an error. The parser recurses
//!   only on parentheses and NOT, and stops at that limit; a long flat list
//!   of ANDs is not nested and is built balanced when it has to be.

use crate::{InteropError, InteropResult};
use legalis_core::{ComparisonOp, Condition, DurationUnit, MAX_CONDITION_DEPTH};

/// What a token is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A word: anything without white space, quotes and the symbols below.
    Word,
    /// `"..."` or `` `...` ``.
    Quoted,
    Open,
    Close,
    BraceOpen,
    BraceClose,
    /// `,` between white space or braces, not inside a word.
    Comma,
    Compare(ComparisonOp),
    And,
    Or,
    Not,
}

/// A token with its byte range in the source.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Token {
    pub(crate) kind: Kind,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

impl Token {
    /// The source text of the token.
    pub(crate) fn raw<'a>(&self, source: &'a str) -> &'a str {
        source.get(self.start..self.end).unwrap_or_default()
    }

    /// Whether the token is the keyword `word` (never a quoted word).
    pub(crate) fn is(&self, source: &str, word: &str) -> bool {
        self.kind == Kind::Word && self.raw(source).eq_ignore_ascii_case(word)
    }

    /// The text the token stands for: quotes removed, escapes resolved.
    pub(crate) fn text(&self, source: &str) -> String {
        let raw = self.raw(source);
        if self.kind == Kind::Quoted {
            unquote(raw)
        } else {
            raw.to_string()
        }
    }
}

fn unquote(raw: &str) -> String {
    let mut chars = raw.chars();
    chars.next();
    chars.next_back();
    let mut text = String::with_capacity(raw.len());
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('n') => text.push('\n'),
                Some('r') => text.push('\r'),
                // `\u{20}`; without a number in braces it is a `u`.
                Some('u') => {
                    let rest = chars.as_str();
                    let code = rest
                        .strip_prefix('{')
                        .and_then(|r| r.split_once('}'))
                        .filter(|(hex, _)| hex.len() <= 6);
                    let read = code.and_then(|(hex, after)| {
                        let c = u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)?;
                        Some((c, after))
                    });
                    match read {
                        Some((c, after)) => {
                            text.push(c);
                            chars = after.chars();
                        }
                        None => text.push('u'),
                    }
                }
                Some(other) => text.push(other),
                None => {}
            },
            other => text.push(other),
        }
    }
    text
}

/// What `text` stands for when it is one quoted word and nothing else.
pub(crate) fn unquoted(text: &str) -> Option<String> {
    let mark = text.chars().next().filter(|c| matches!(c, '"' | '`'))?;
    (closing(text, 0, mark)? + 1 == text.len()).then(|| unquote(text))
}

/// `text` as one quoted word, with `quote` being `"` or `` ` ``. White space
/// that a document format may join or trim, and control characters, are
/// written as escapes.
pub(crate) fn quoted(text: &str, quote: char) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    let mut chars = text.chars().peekable();
    let mut after_space = true;
    while let Some(c) = chars.next() {
        let lone_space = c == ' ' && !after_space && chars.peek().is_some_and(|&n| n != ' ');
        after_space = c.is_whitespace();
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\\' => out.push_str("\\\\"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c.is_whitespace() || c.is_control()) && !lone_space => {
                out.push_str(&format!("\\u{{{:x}}}", u32::from(c)));
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// `text` with everything inside quotation marks, and with `brackets` inside
/// `[...]`, replaced by `_`: every other character keeps its byte position.
/// A mark that is not closed is a character like any other.
pub(crate) fn masked(text: &str, brackets: bool) -> String {
    let mut out = String::with_capacity(text.len());
    // The marks that had no end once have none later either.
    let mut open_ended = [false; 3];
    let mut at = 0;
    while let Some(c) = text.get(at..).and_then(|rest| rest.chars().next()) {
        let kind = match c {
            '"' => 0,
            '`' => 1,
            '[' if brackets => 2,
            _ => 3,
        };
        let end = if open_ended.get(kind).is_some_and(|open| !open) {
            let end = closing(text, at, c);
            if end.is_none()
                && let Some(open) = open_ended.get_mut(kind)
            {
                *open = true;
            }
            end
        } else {
            None
        };
        match end {
            Some(end) => {
                out.push(c);
                out.extend(std::iter::repeat_n('_', end - at - 1));
                out.push(if c == '[' { ']' } else { c });
                at = end + 1;
            }
            None => {
                out.push(c);
                at += c.len_utf8();
            }
        }
    }
    out
}

/// Where the quotation or the bracket that `mark` opens at `start` ends.
pub(crate) fn closing(text: &str, start: usize, mark: char) -> Option<usize> {
    let mut quote = (mark != '[').then_some(mark);
    let mut depth = usize::from(mark == '[');
    let mut chars = text.get(start + 1..)?.char_indices();
    while let Some((at, c)) = chars.next() {
        match quote {
            Some(_) if c == '\\' => {
                chars.next();
            }
            Some(q) if c == q => {
                quote = None;
                if depth == 0 {
                    return Some(start + 1 + at);
                }
            }
            Some(_) => {}
            None => match c {
                '"' | '`' => quote = Some(c),
                '[' => depth += 1,
                ']' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(start + 1 + at);
                    }
                }
                _ => {}
            },
        }
    }
    None
}

fn error(message: impl std::fmt::Display) -> InteropError {
    InteropError::ParseError(message.to_string())
}

/// At most 60 characters of `text` on one line, for messages.
pub(crate) fn excerpt(text: &str) -> String {
    const MAX: usize = 60;
    let line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= MAX {
        line
    } else {
        line.chars().take(MAX).chain("...".chars()).collect()
    }
}

/// Splits `source` into tokens.
///
/// # Errors
///
/// A quotation mark that is not closed.
pub(crate) fn tokenize(source: &str) -> InteropResult<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut chars = source.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        if c.is_whitespace() {
            continue;
        }
        let next = chars.peek().map(|&(_, n)| n);
        let two = |kind| Some((kind, true));
        let one = |kind| Some((kind, false));
        let symbol = match (c, next) {
            ('(', _) => one(Kind::Open),
            (')', _) => one(Kind::Close),
            ('{', _) => one(Kind::BraceOpen),
            ('}', _) => one(Kind::BraceClose),
            (',', _) => one(Kind::Comma),
            ('>', Some('=')) => two(Kind::Compare(ComparisonOp::GreaterOrEqual)),
            ('<', Some('=')) => two(Kind::Compare(ComparisonOp::LessOrEqual)),
            ('=', Some('=')) => two(Kind::Compare(ComparisonOp::Equal)),
            ('!', Some('=')) => two(Kind::Compare(ComparisonOp::NotEqual)),
            ('&', Some('&')) => two(Kind::And),
            ('|', Some('|')) => two(Kind::Or),
            ('≥', _) => one(Kind::Compare(ComparisonOp::GreaterOrEqual)),
            ('≤', _) => one(Kind::Compare(ComparisonOp::LessOrEqual)),
            ('≠', _) => one(Kind::Compare(ComparisonOp::NotEqual)),
            ('>', _) => one(Kind::Compare(ComparisonOp::GreaterThan)),
            ('<', _) => one(Kind::Compare(ComparisonOp::LessThan)),
            ('=', _) => one(Kind::Compare(ComparisonOp::Equal)),
            ('!', _) => one(Kind::Not),
            _ => None,
        };
        let mut end = start + c.len_utf8();
        let kind = if let Some((kind, both)) = symbol {
            if both && let Some((at, second)) = chars.next() {
                end = at + second.len_utf8();
            }
            kind
        } else if c == '"' || c == '`' {
            let mut closed = false;
            while let Some((at, d)) = chars.next() {
                end = at + d.len_utf8();
                if d == '\\' {
                    chars.next();
                } else if d == c {
                    closed = true;
                    break;
                }
            }
            if !closed {
                return Err(error(format!(
                    "a quotation mark is not closed: {}",
                    excerpt(source.get(start..).unwrap_or_default())
                )));
            }
            Kind::Quoted
        } else {
            while let Some(&(at, d)) = chars.peek() {
                let ends = d.is_whitespace()
                    || "(){}<>=≥≤≠\"`".contains(d)
                    // A comma inside a number or a word belongs to it.
                    || (matches!(d, ',' | '!' | '&' | '|') && {
                        let after = source.get(at + 1..).and_then(|r| r.chars().next());
                        match d {
                            ',' => after.is_none_or(|a| a.is_whitespace() || a == '}'),
                            '!' => after == Some('='),
                            other => after == Some(other),
                        }
                    });
                if ends {
                    break;
                }
                end = at + d.len_utf8();
                chars.next();
            }
            Kind::Word
        };
        let mut token = Token { kind, start, end };
        for (word, keyword) in [("and", Kind::And), ("or", Kind::Or), ("not", Kind::Not)] {
            if token.is(source, word) {
                token.kind = keyword;
            }
        }
        tokens.push(token);
    }
    Ok(tokens)
}

/// The result of [`parse`].
#[derive(Debug)]
pub(crate) struct Parsed {
    /// The condition; `None` for one that always holds (`TRUE`).
    pub(crate) condition: Option<Condition>,
    /// The atoms that were kept as [`Condition::Custom`], as written.
    pub(crate) not_understood: Vec<String>,
}

/// A condition while constants are still being folded.
enum Node {
    Constant(bool),
    Condition(Condition),
}

/// Reads one expression.
///
/// # Errors
///
/// [`InteropError::ParseError`] for text that is not an expression and for
/// nesting beyond [`MAX_CONDITION_DEPTH`].
pub(crate) fn parse(source: &str) -> InteropResult<Parsed> {
    parse_tokens(source, &tokenize(source)?)
}

/// [`parse`] on some tokens of `source`.
///
/// # Errors
///
/// As [`parse`].
pub(crate) fn parse_tokens(source: &str, tokens: &[Token]) -> InteropResult<Parsed> {
    let mut parser = Parser {
        source,
        tokens,
        at: 0,
        not_understood: Vec::new(),
    };
    let node = parser.or(0)?;
    if let Some(token) = parser.tokens.get(parser.at) {
        return Err(error(format!(
            "unexpected '{}' in the condition '{}'",
            excerpt(token.raw(source)),
            excerpt(span(source, tokens))
        )));
    }
    let condition = match node {
        Node::Constant(true) => None,
        Node::Constant(false) => {
            // There is no condition that never holds in the model.
            parser.not_understood.push("FALSE".to_string());
            Some(Condition::custom("FALSE"))
        }
        Node::Condition(condition) => Some(condition),
    };
    if let Some(condition) = &condition {
        condition
            .check_nesting()
            .map_err(|e| error(format!("the condition is nested too deeply: {e}")))?;
    }
    Ok(Parsed {
        condition,
        not_understood: parser.not_understood,
    })
}

/// The source text covered by `tokens`.
pub(crate) fn span<'a>(source: &'a str, tokens: &[Token]) -> &'a str {
    match (tokens.first(), tokens.last()) {
        (Some(first), Some(last)) => source.get(first.start..last.end).unwrap_or_default(),
        _ => "",
    }
}

struct Parser<'a> {
    source: &'a str,
    tokens: &'a [Token],
    at: usize,
    not_understood: Vec<String>,
}

impl Parser<'_> {
    fn eat(&mut self, kind: Kind) -> bool {
        let found = self.tokens.get(self.at).is_some_and(|t| t.kind == kind);
        self.at += usize::from(found);
        found
    }

    fn or(&mut self, depth: usize) -> InteropResult<Node> {
        self.chain(depth, Kind::Or, Self::and)
    }

    fn and(&mut self, depth: usize) -> InteropResult<Node> {
        self.chain(depth, Kind::And, Self::not)
    }

    /// `operand { operator operand }`.
    fn chain(
        &mut self,
        depth: usize,
        operator: Kind,
        operand: fn(&mut Self, usize) -> InteropResult<Node>,
    ) -> InteropResult<Node> {
        // The constant that decides the whole chain.
        let absorbing = operator == Kind::Or;
        let mut decided = false;
        let mut operands = Vec::new();
        loop {
            match operand(self, depth)? {
                Node::Constant(value) => decided |= value == absorbing,
                Node::Condition(condition) => operands.push(condition),
            }
            if !self.eat(operator) {
                break;
            }
        }
        if decided {
            return Ok(Node::Constant(absorbing));
        }
        let join = if absorbing {
            |a, b| Condition::Or(Box::new(a), Box::new(b))
        } else {
            |a, b| Condition::And(Box::new(a), Box::new(b))
        };
        Ok(match combine(operands, join) {
            Some(condition) => Node::Condition(condition),
            None => Node::Constant(!absorbing),
        })
    }

    fn not(&mut self, depth: usize) -> InteropResult<Node> {
        if depth > MAX_CONDITION_DEPTH {
            return Err(error(format!(
                "the condition is nested more than {MAX_CONDITION_DEPTH} levels deep"
            )));
        }
        if self.eat(Kind::Not) {
            return Ok(match self.not(depth + 1)? {
                Node::Constant(value) => Node::Constant(!value),
                Node::Condition(c) => Node::Condition(Condition::Not(Box::new(c))),
            });
        }
        if self.eat(Kind::Open) {
            let inner = self.or(depth + 1)?;
            if !self.eat(Kind::Close) {
                return Err(error(format!(
                    "a parenthesis is not closed in the condition '{}'",
                    excerpt(span(self.source, self.tokens))
                )));
            }
            return Ok(inner);
        }
        self.atom()
    }

    fn atom(&mut self) -> InteropResult<Node> {
        let start = self.at;
        let mut open = 0usize;
        while let Some(token) = self.tokens.get(self.at) {
            match token.kind {
                Kind::Open => open += 1,
                Kind::Close if open == 0 => break,
                Kind::Close => open -= 1,
                Kind::And | Kind::Or if open == 0 => break,
                // `x IS NOT y` and `x NOT IN {...}`; any other NOT belongs
                // to an atom that is not understood.
                _ => {}
            }
            self.at += 1;
        }
        let tokens = self.tokens.get(start..self.at).unwrap_or_default();
        if tokens.is_empty() {
            return Err(error(format!(
                "a condition is missing in '{}'",
                excerpt(span(self.source, self.tokens))
            )));
        }
        if let [token] = tokens {
            for (word, value) in [("true", true), ("false", false)] {
                if token.is(self.source, word) {
                    return Ok(Node::Constant(value));
                }
            }
        }
        if open == 0
            && let Some(condition) = read_atom(self.source, tokens)
        {
            return Ok(Node::Condition(condition));
        }
        if open > 0 {
            return Err(error(format!(
                "a parenthesis is not closed in the condition '{}'",
                excerpt(span(self.source, self.tokens))
            )));
        }
        let text = match tokens {
            [token] => token.text(self.source),
            _ => span(self.source, tokens).to_string(),
        };
        self.not_understood.push(text.clone());
        Ok(Node::Condition(Condition::custom(text)))
    }
}

/// Joins `operands` to the right (`a AND (b AND c)`), as 0.1.6 did; a list
/// too long for that is joined as a balanced tree.
fn combine(
    operands: Vec<Condition>,
    join: impl Fn(Condition, Condition) -> Condition + Copy,
) -> Option<Condition> {
    const LONGEST_CHAIN: usize = 16;
    if operands.len() <= LONGEST_CHAIN {
        return operands
            .into_iter()
            .rev()
            .reduce(|right, left| join(left, right));
    }
    let mut level = operands;
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        let mut pairs = level.into_iter();
        while let Some(left) = pairs.next() {
            next.push(match pairs.next() {
                Some(right) => join(left, right),
                None => left,
            });
        }
        level = next;
    }
    level.pop()
}

/// The words of `tokens` as a name or value, or `None` when there are none
/// or a symbol is among them. Quoted words lose their quotes.
fn words(source: &str, tokens: &[Token]) -> Option<String> {
    if tokens.is_empty() {
        return None;
    }
    let mut out = String::new();
    for token in tokens {
        if !matches!(token.kind, Kind::Word | Kind::Quoted) {
            return None;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&token.text(source));
    }
    Some(out)
}

fn attribute(key: String, value: String) -> Condition {
    Condition::AttributeEquals { key, value }
}

fn read_atom(source: &str, tokens: &[Token]) -> Option<Condition> {
    if let Some(at) = tokens
        .iter()
        .position(|t| matches!(t.kind, Kind::Compare(_)) || t.is(source, "is"))
    {
        let field = tokens.get(..at)?;
        let mut value = tokens.get(at + 1..)?;
        let mut operator = match tokens.get(at)?.kind {
            Kind::Compare(operator) => operator,
            _ => ComparisonOp::Equal,
        };
        if operator == ComparisonOp::Equal
            && let Some((first, rest)) = value.split_first()
            && first.kind == Kind::Not
        {
            operator = ComparisonOp::NotEqual;
            value = rest;
        }
        return comparison(source, field, operator, value);
    }
    if let Some(at) = tokens.iter().position(|t| t.kind == Kind::BraceOpen) {
        return membership(source, tokens.get(..at)?, tokens.get(at + 1..)?);
    }
    match tokens {
        [key, exists] if exists.is(source, "exists") => Some(Condition::HasAttribute {
            key: words(source, std::slice::from_ref(key))?,
        }),
        // A bare word is a flag; a quoted one is somebody's sentence.
        [flag] if flag.kind == Kind::Word => {
            Some(attribute(flag.raw(source).to_string(), "true".into()))
        }
        _ => None,
    }
}

fn comparison(
    source: &str,
    field: &[Token],
    operator: ComparisonOp,
    value: &[Token],
) -> Option<Condition> {
    let key = words(source, field)?;
    let plain = value.iter().all(|t| t.kind == Kind::Word);
    let text = words(source, value)?;
    let ordered = !matches!(operator, ComparisonOp::Equal | ComparisonOp::NotEqual);
    // A quoted value is text even when it looks like a number, and a quoted
    // field is an attribute even when it is called `age`.
    if plain && field.iter().all(|t| t.kind == Kind::Word) {
        if let Some(condition) = numeric(&key, operator, &text) {
            return Some(condition);
        }
        if let Some(percent) = text.strip_suffix('%')
            && let Ok(value) = percent.trim_end().parse()
        {
            return Some(Condition::Percentage {
                operator,
                value,
                context: key,
            });
        }
    }
    if ordered {
        if !plain {
            return None;
        }
        return Some(Condition::Threshold {
            attributes: vec![(key, 1.0)],
            operator,
            value: number(&text)?,
        });
    }
    let equals = attribute(key, text);
    Some(if operator == ComparisonOp::Equal {
        equals
    } else {
        Condition::Not(Box::new(equals))
    })
}

/// The fields that have a condition of their own in the model. A qualified
/// name (`input.age`) names the same field; `wage` and `vehicle_age` do not.
pub(crate) fn numeric(key: &str, operator: ComparisonOp, text: &str) -> Option<Condition> {
    let name = key.rsplit('.').next().unwrap_or(key).to_ascii_lowercase();
    let integer = || without_separators(text)?.parse::<u64>().ok();
    match name.as_str() {
        "age" => Some(Condition::Age {
            operator,
            value: integer()?.try_into().ok()?,
        }),
        "income" => Some(Condition::Income {
            operator,
            value: integer()?,
        }),
        "residency_months" => Some(Condition::ResidencyDuration {
            operator,
            months: integer()?.try_into().ok()?,
        }),
        "duration" => {
            let (value, unit) = text.split_once(' ')?;
            let unit = match unit.to_ascii_lowercase().as_str() {
                "day" | "days" => DurationUnit::Days,
                "week" | "weeks" => DurationUnit::Weeks,
                "month" | "months" => DurationUnit::Months,
                "year" | "years" => DurationUnit::Years,
                _ => return None,
            };
            Some(Condition::Duration {
                operator,
                value: value.parse().ok()?,
                unit,
            })
        }
        _ => None,
    }
}

/// `text` without thousands separators, if it has them in the right places.
fn without_separators(text: &str) -> Option<String> {
    if !text.contains(',') {
        return Some(text.to_string());
    }
    let whole = text.split('.').next().unwrap_or(text);
    let mut groups = whole.trim_start_matches('-').split(',');
    let first = groups.next()?.len();
    ((1..=3).contains(&first) && groups.all(|g| g.len() == 3)).then(|| text.replace(',', ""))
}

/// A decimal number that `f64` holds as the shortest text for it.
pub(crate) fn number(text: &str) -> Option<f64> {
    let text = without_separators(text)?;
    let digits = text.trim_start_matches('-');
    if !digits.starts_with(|c: char| c.is_ascii_digit())
        || !digits.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    {
        return None;
    }
    let value: f64 = text.parse().ok()?;
    // More digits than an f64 keeps would silently move the threshold.
    let significant = digits.replace('.', "");
    let exact = significant.trim_start_matches('0').len() <= 15
        || (text == value.to_string() && value.is_finite());
    exact.then_some(value)
}

/// `field [NOT] IN { a, b }`, with `values` starting after the brace.
fn membership(source: &str, before: &[Token], values: &[Token]) -> Option<Condition> {
    let (keyword, field) = before.split_last()?;
    if !keyword.is(source, "in") {
        return None;
    }
    let (field, negated) = match field.split_last() {
        Some((last, rest)) if last.kind == Kind::Not => (rest, true),
        _ => (field, false),
    };
    let (close, values) = values.split_last()?;
    if close.kind != Kind::BraceClose {
        return None;
    }
    Some(Condition::SetMembership {
        attribute: words(source, field)?,
        values: set_values(source, values)?,
        negated,
    })
}

/// The values between the braces. Here a comma separates also without a
/// space after it (`{a,b}`).
fn set_values(source: &str, tokens: &[Token]) -> Option<Vec<String>> {
    let mut values: Vec<String> = vec![String::new()];
    let mut add = |text: &str, starts_new: bool| {
        if starts_new {
            values.push(String::new());
        }
        if let Some(value) = values.last_mut() {
            if !value.is_empty() && !text.is_empty() {
                value.push(' ');
            }
            value.push_str(text);
        }
    };
    for token in tokens {
        match token.kind {
            Kind::Comma => add("", true),
            Kind::Quoted => add(&token.text(source), false),
            Kind::Word => {
                for (n, part) in token.raw(source).split(',').enumerate() {
                    add(part, n > 0);
                }
            }
            _ => return None,
        }
    }
    // An empty value has to be written `""`.
    let quoted_empty = tokens
        .iter()
        .any(|t| t.end - t.start == 2 && t.kind == Kind::Quoted);
    (quoted_empty || values.iter().all(|v| !v.is_empty())).then_some(values)
}

/// The result of [`write()`].
#[derive(Debug)]
pub(crate) struct Written {
    /// The expression; [`parse`] reads the same condition back.
    pub(crate) text: String,
    /// The conditions that were written as a quoted description only.
    pub(crate) as_text: Vec<String>,
}

/// Writes `condition` in the grammar of this module.
///
/// # Errors
///
/// [`InteropError::ConversionError`] for a condition nested deeper than
/// [`MAX_CONDITION_DEPTH`].
pub(crate) fn write(condition: &Condition) -> InteropResult<Written> {
    condition.check_nesting().map_err(|e| {
        InteropError::ConversionError(format!("the condition is nested too deeply: {e}"))
    })?;
    let mut written = Written {
        text: String::new(),
        as_text: Vec::new(),
    };
    write_into(condition, Level::Or, &mut written);
    Ok(written)
}

/// How tightly the surrounding operator binds.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Level {
    Or,
    And,
    Not,
}

/// Like [`write()`], as an operand of an operator that binds as `level`.
///
/// # Errors
///
/// As [`write()`].
pub(crate) fn write_operand(condition: &Condition, level: Level) -> InteropResult<Written> {
    let mut written = write(condition)?;
    let own = match condition {
        Condition::Or(..) => Level::Or,
        Condition::And(..) => Level::And,
        _ => Level::Not,
    };
    if own < level {
        written.text = format!("({})", written.text);
    }
    Ok(written)
}

fn write_into(condition: &Condition, level: Level, out: &mut Written) {
    let (own, word, left, right) = match condition {
        Condition::Or(left, right) => (Level::Or, " OR ", left, right),
        Condition::And(left, right) => (Level::And, " AND ", left, right),
        Condition::Not(inner) => {
            // `NOT x IS y` would be read the same way; the parentheses are
            // for the people who read the rule.
            let simple = matches!(**inner, Condition::HasAttribute { .. })
                || matches!(&**inner, Condition::AttributeEquals { value, .. } if value == "true");
            out.text.push_str(if simple { "NOT " } else { "NOT (" });
            write_into(inner, Level::Or, out);
            if !simple {
                out.text.push(')');
            }
            return;
        }
        atom => {
            write_atom(atom, out);
            return;
        }
    };
    let parentheses = own < level;
    if parentheses {
        out.text.push('(');
    }
    // The parser joins to the right, so a left operand with the same
    // operator needs parentheses to keep its place.
    let tighter = if own == Level::Or {
        Level::And
    } else {
        Level::Not
    };
    write_into(left, tighter, out);
    out.text.push_str(word);
    write_into(right, own, out);
    if parentheses {
        out.text.push(')');
    }
}

fn operator_text(operator: ComparisonOp) -> &'static str {
    match operator {
        ComparisonOp::Equal => "IS",
        ComparisonOp::NotEqual => "IS NOT",
        ComparisonOp::GreaterThan => ">",
        ComparisonOp::GreaterOrEqual => ">=",
        ComparisonOp::LessThan => "<",
        ComparisonOp::LessOrEqual => "<=",
    }
}

const KEYWORDS: [&str; 22] = [
    "and", "or", "not", "is", "in", "exists", "true", "false", "when", "if", "then", "unless",
    "must", "may", "shall", "shant", "rule", "given", "within", "before", "after", "until",
];

/// Whether `text` can be written without quotes and read back as one word.
pub(crate) fn is_plain_word(text: &str) -> bool {
    tokenize(text).is_ok_and(
        |tokens| matches!(tokens.as_slice(), [t] if t.kind == Kind::Word && t.raw(text) == text),
    ) && !KEYWORDS.iter().any(|k| text.eq_ignore_ascii_case(k))
        && !text.starts_with(['#', '@', '|'])
        && !text.contains("//")
        && !text.contains("--")
}

fn name(text: &str) -> String {
    if is_plain_word(text) {
        text.to_string()
    } else {
        quoted(text, '`')
    }
}

fn value_text(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    if lower == "true" || lower == "false" || is_plain_word(text) {
        text.to_string()
    } else {
        quoted(text, '"')
    }
}

fn write_atom(atom: &Condition, out: &mut Written) {
    let text = match atom {
        Condition::Age { operator, value } => format!("age {} {value}", operator_text(*operator)),
        Condition::Income { operator, value } => {
            format!("income {} {value}", operator_text(*operator))
        }
        Condition::ResidencyDuration { operator, months } => {
            format!("residency_months {} {months}", operator_text(*operator))
        }
        Condition::Duration {
            operator,
            value,
            unit,
        } => format!("duration {} {value} {unit}", operator_text(*operator)),
        Condition::Percentage {
            operator,
            value,
            context,
        } if is_plain_word(context) => {
            format!("{context} {} {value}%", operator_text(*operator))
        }
        Condition::Threshold {
            attributes,
            operator,
            value,
        } if attributes.len() == 1
            && attributes.iter().all(|(key, factor)| {
                *factor == 1.0 && numeric(key, *operator, &value.to_string()).is_none()
            })
            && !matches!(operator, ComparisonOp::Equal | ComparisonOp::NotEqual)
            && number(&value.to_string()) == Some(*value) =>
        {
            let key = attributes.first().map_or("", |(key, _)| key.as_str());
            format!("{} {} {value}", name(key), operator_text(*operator))
        }
        Condition::AttributeEquals { key, value } => {
            let mut value_out = value_text(value);
            // `age IS 18` is the age, `x IS 5%` a percentage.
            if numeric(key, ComparisonOp::Equal, value).is_some() || value.ends_with('%') {
                value_out = quoted(value, '"');
            }
            format!("{} IS {value_out}", name(key))
        }
        Condition::HasAttribute { key } => format!("{} EXISTS", name(key)),
        Condition::SetMembership {
            attribute,
            values,
            negated,
        } if !values.is_empty() => {
            let values: Vec<String> = values
                .iter()
                .map(|v| {
                    if v.contains(',') {
                        quoted(v, '"')
                    } else {
                        value_text(v)
                    }
                })
                .collect();
            format!(
                "{} {}IN {{{}}}",
                name(attribute),
                if *negated { "NOT " } else { "" },
                values.join(", ")
            )
        }
        Condition::Custom { description } => quoted(description, '`'),
        other => {
            let text = other.to_string();
            out.as_text.push(text.clone());
            quoted(&text, '`')
        }
    };
    out.text.push_str(&text);
}

#[cfg(test)]
mod tests;
