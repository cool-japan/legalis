//! Reading typed values back out of the texts of a [`crate::Change`].
//!
//! [`crate::diff`] writes the old and the new value of a condition, an
//! exception or an effect in Rust's `Debug` notation. A [`crate::StatuteDiff`]
//! may come from a file or from another process, so the typed values are not
//! at hand any more when it is analysed. [`read`] recovers them: it parses the
//! notation, builds the value, writes that again and accepts it only when the
//! two agree. A text in any other form is "not readable", never a guess.

use serde::de::DeserializeOwned;
use serde_json::{Map, Number, Value};
use std::fmt::Debug;

/// Longest text that is read.
const MAX_TEXT: usize = 1 << 20;
/// Deepest nesting of brackets that is read. A condition within the nesting
/// limit of legalis-core needs at most two levels for each of its own.
const MAX_DEPTH: usize = 256;

/// The value that `text` is the `Debug` text of.
pub(crate) fn read<T: DeserializeOwned + Debug>(text: &str) -> Option<T> {
    let tree = parse(text)?;
    let value: T = match serde_json::from_value(tree.clone()) {
        Ok(value) => value,
        // The name of a struct is in the notation but not in its JSON; the
        // name of an enum variant is in both.
        Err(_) => match &tree {
            Value::Object(fields) if fields.len() == 1 => {
                serde_json::from_value(fields.values().next()?.clone()).ok()?
            }
            _ => return None,
        },
    };
    // The order of the entries of a map is not fixed, so trees are compared.
    (parse(&format!("{value:?}"))? == tree).then_some(value)
}

fn parse(text: &str) -> Option<Value> {
    if text.len() > MAX_TEXT {
        return None;
    }
    let mut parser = Parser { rest: text };
    let value = parser.value(0)?;
    parser.rest.trim().is_empty().then_some(value)
}

struct Parser<'a> {
    rest: &'a str,
}

impl Parser<'_> {
    fn eat(&mut self, token: char) -> bool {
        self.rest = self.rest.trim_start();
        match self.rest.strip_prefix(token) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        if depth > MAX_DEPTH {
            return None;
        }
        self.rest = self.rest.trim_start();
        match self.rest.chars().next()? {
            '"' => self.string().map(Value::String),
            '[' => self.items('[', ']', depth).map(Value::Array),
            '(' => self.items('(', ')', depth).map(Value::Array),
            '{' => self.entries(depth).map(Value::Object),
            _ => self.word(depth),
        }
    }

    fn items(&mut self, open: char, close: char, depth: usize) -> Option<Vec<Value>> {
        let mut items = Vec::new();
        if !self.eat(open) {
            return None;
        }
        while !self.eat(close) {
            if !items.is_empty() && !self.eat(',') {
                return None;
            }
            items.push(self.value(depth + 1)?);
        }
        Some(items)
    }

    /// The fields of a struct or the entries of a map with text keys.
    fn entries(&mut self, depth: usize) -> Option<Map<String, Value>> {
        let mut entries = Map::new();
        if !self.eat('{') {
            return None;
        }
        while !self.eat('}') {
            if !entries.is_empty() && !self.eat(',') {
                return None;
            }
            self.rest = self.rest.trim_start();
            let key = if self.rest.starts_with('"') {
                self.string()?
            } else {
                self.bare()?.to_string()
            };
            if !self.eat(':') {
                return None;
            }
            let value = self.value(depth + 1)?;
            if entries.insert(key, value).is_some() {
                return None;
            }
        }
        Some(entries)
    }

    fn bare(&mut self) -> Option<&str> {
        let end = self
            .rest
            .find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '+' | '.'))
            .unwrap_or(self.rest.len());
        let (word, rest) = self.rest.split_at(end);
        self.rest = rest;
        (!word.is_empty()).then_some(word)
    }

    fn word(&mut self, depth: usize) -> Option<Value> {
        let word = self.bare()?.to_string();
        if word.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
            return Some(number(&word));
        }
        if self.rest.starts_with('(') {
            let mut items = self.items('(', ')', depth)?;
            let content = if items.len() == 1 {
                items.pop()?
            } else {
                Value::Array(items)
            };
            return Some(if word == "Some" {
                content
            } else {
                tagged(word, content)
            });
        }
        if self.rest.starts_with(" {") {
            let fields = self.entries(depth)?;
            return Some(tagged(word, Value::Object(fields)));
        }
        Some(match word.as_str() {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            "None" => Value::Null,
            _ => Value::String(word),
        })
    }

    fn string(&mut self) -> Option<String> {
        let mut out = String::new();
        let mut chars = self.rest.strip_prefix('"')?.chars();
        loop {
            match chars.next()? {
                '"' => break,
                '\\' => out.push(match chars.next()? {
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    '0' => '\0',
                    same @ ('"' | '\\' | '\'') => same,
                    'u' => {
                        if chars.next()? != '{' {
                            return None;
                        }
                        let (hex, rest) = chars.as_str().split_once('}')?;
                        if hex.len() > 6 {
                            return None;
                        }
                        chars = rest.chars();
                        char::from_u32(u32::from_str_radix(hex, 16).ok()?)?
                    }
                    _ => return None,
                }),
                c => out.push(c),
            }
        }
        self.rest = chars.as_str();
        Some(out)
    }
}

fn tagged(name: String, content: Value) -> Value {
    Value::Object(Map::from_iter([(name, content)]))
}

/// A number, or the text itself for what is written like one (a date).
fn number(word: &str) -> Value {
    if let Ok(n) = word.parse::<u64>() {
        return n.into();
    }
    if let Ok(n) = word.parse::<i64>() {
        return n.into();
    }
    match word.parse::<f64>().ok().and_then(Number::from_f64) {
        Some(n) => Value::Number(n),
        None => Value::String(word.to_string()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use chrono::NaiveDate;
    use legalis_core::{
        ComparisonOp, Condition, DurationUnit, Effect, EffectType, RegionType, RelationshipType,
        StatuteException,
    };
    use proptest::prelude::*;

    pub(crate) fn every_kind() -> Vec<Condition> {
        let text = "a \"b\" \\ \n\t\r\0\u{1b}\u{200b} 'c' { x: 1 }, [é法]".to_string();
        let age = Condition::age(ComparisonOp::GreaterOrEqual, u32::MAX);
        let operator = ComparisonOp::NotEqual;
        vec![
            age.clone(),
            Condition::income(ComparisonOp::LessThan, u64::MAX),
            Condition::HasAttribute { key: text.clone() },
            Condition::AttributeEquals {
                key: "None".into(),
                value: text.clone(),
            },
            Condition::DateRange {
                start: NaiveDate::from_ymd_opt(2024, 2, 29),
                end: None,
            },
            Condition::Geographic {
                region_type: RegionType::PostalCode,
                region_id: "100-0001".into(),
            },
            Condition::EntityRelationship {
                relationship_type: RelationshipType::ParentChild,
                target_entity_id: Some(text.clone()),
            },
            Condition::ResidencyDuration {
                operator,
                months: 0,
            },
            Condition::Duration {
                operator,
                value: 5,
                unit: DurationUnit::Weeks,
            },
            Condition::Percentage {
                operator,
                value: 25,
                context: String::new(),
            },
            Condition::SetMembership {
                attribute: "status".into(),
                values: vec!["a".into(), text.clone()],
                negated: true,
            },
            Condition::SetMembership {
                attribute: "status".into(),
                values: Vec::new(),
                negated: false,
            },
            Condition::Pattern {
                attribute: "x".into(),
                pattern: r"^\d+$".into(),
                negated: false,
            },
            Condition::Calculation {
                formula: "income * 0.2".into(),
                operator,
                value: -1e-9,
            },
            Condition::Threshold {
                attributes: vec![("a".into(), 1.0), ("b".into(), -0.5)],
                operator,
                value: 1e300,
            },
            Condition::Fuzzy {
                attribute: "x".into(),
                membership_points: vec![(0.0, 0.0), (1.0, 1.0)],
                min_membership: 0.5,
            },
            Condition::Temporal {
                base_value: 100.0,
                reference_time: -5,
                rate: 0.1,
                operator,
                target_value: 2.5,
            },
            Condition::Custom {
                description: text.clone(),
            },
            Condition::Composite {
                conditions: vec![(0.25, Box::new(age.clone()))],
                threshold: 0.25,
            },
            Condition::Probabilistic {
                condition: Box::new(age.clone()),
                probability: 0.9,
                threshold: 0.5,
            },
            Condition::And(
                Box::new(Condition::Not(Box::new(age.clone()))),
                Box::new(Condition::Or(Box::new(age.clone()), Box::new(age))),
            ),
        ]
    }

    #[test]
    fn every_kind_of_condition_is_read_back() {
        for condition in every_kind() {
            let text = format!("{condition:?}");
            assert_eq!(read::<Condition>(&text), Some(condition), "{text}");
        }
    }

    #[test]
    fn effects_and_exceptions_are_read_back() {
        let effect = Effect::new(EffectType::Obligation, "Pay \"100\"")
            .with_parameter("amount", "100")
            .with_parameter("currency", "EUR")
            .with_parameter("due", "{}");
        assert_eq!(read(&format!("{effect:?}")), Some(effect));
        for condition in every_kind() {
            let exception = StatuteException::new("e1", "Minor, or \"other\"", condition);
            assert_eq!(read(&format!("{exception:?}")), Some(exception));
        }
    }

    #[test]
    fn a_text_in_another_form_is_not_read() {
        for text in [
            "",
            "Age",
            "Age: GreaterOrEqual 18",
            "Age { operator: GreaterOrEqual, value: 18 } or so",
            "Age { operator: GreaterOrEqual, value: 18, value: 21 }",
            "Age { operator: GreaterOrEqual, value: 18, note: 1 }",
            "Age { operator: GreaterOrEqual }",
            "Age { operator: GreaterOrEqual, value: -18 }",
            "Age { operator: GreaterOrEqual, value: 4294967296 }",
            "Somebody { operator: GreaterOrEqual, value: 18 }",
            "HasAttribute { key: \"a }",
            "HasAttribute { key: \"\\u{110000}\" }",
        ] {
            assert_eq!(read::<Condition>(text), None, "{text}");
        }
        assert_eq!(read::<Condition>(&"Not(".repeat(100_000)), None);
        assert_eq!(read::<Condition>(&"[".repeat(100_000)), None);
    }

    #[test]
    fn nesting_up_to_the_limit_of_conditions_is_read() {
        let mut condition = Condition::age(ComparisonOp::Equal, 1);
        for _ in 0..legalis_core::MAX_CONDITION_DEPTH {
            condition = Condition::Not(Box::new(condition));
        }
        assert_eq!(read(&format!("{condition:?}")), Some(condition.clone()));
        let deeper = Condition::Not(Box::new(condition));
        assert_eq!(read::<Condition>(&format!("{deeper:?}")), None);
    }

    proptest! {
        /// Whatever happens to a text, what is read from it is what it says.
        #[test]
        fn a_changed_text_is_read_as_it_stands_or_not_at_all(
            which in 0usize..21,
            at in any::<prop::sample::Index>(),
            put in prop_oneof![Just(""), Just("\""), Just("{"), Just(")"), Just("9"), Just("\\"), Just("法")],
            cut in 0usize..4,
        ) {
            let text: Vec<char> = format!("{:?}", every_kind()[which]).chars().collect();
            let at = at.index(text.len());
            let end = (at + cut).min(text.len());
            let changed: String =
                text[..at].iter().copied().chain(put.chars()).chain(text[end..].iter().copied()).collect();
            if let Some(value) = read::<Condition>(&changed) {
                prop_assert_eq!(parse(&format!("{value:?}")), parse(&changed));
            }
        }
    }
}
