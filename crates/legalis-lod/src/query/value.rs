//! Literal values: numbers, comparison, order.

use oxixml_model::{Literal, NamedNodeRef, Term, vocab::xsd};
use oxixml_xsd::{Boolean, Date, DateTime, Decimal, Double, Float, Integer};
use std::cmp::Ordering;
use std::str::FromStr;

/// The integer types derived from `xsd:integer`.
const DERIVED_INTEGERS: [NamedNodeRef<'static>; 12] = [
    xsd::BYTE,
    xsd::SHORT,
    xsd::INT,
    xsd::LONG,
    xsd::UNSIGNED_BYTE,
    xsd::UNSIGNED_SHORT,
    xsd::UNSIGNED_INT,
    xsd::UNSIGNED_LONG,
    xsd::POSITIVE_INTEGER,
    xsd::NEGATIVE_INTEGER,
    xsd::NON_POSITIVE_INTEGER,
    xsd::NON_NEGATIVE_INTEGER,
];

#[derive(Debug, Clone, Copy)]
pub(super) enum Number {
    Integer(Integer),
    Decimal(Decimal),
    Float(Float),
    Double(Double),
}

/// Two numbers brought to one type.
enum Pair {
    Integer(Integer, Integer),
    Decimal(Decimal, Decimal),
    Float(Float, Float),
    Double(Double, Double),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Arithmetic {
    Add,
    Subtract,
    Multiply,
    Divide,
}

impl Number {
    pub(super) fn of(literal: &Literal) -> Option<Self> {
        let datatype = literal.datatype();
        let text = literal.value();
        if datatype == xsd::INTEGER || DERIVED_INTEGERS.contains(&datatype) {
            Integer::from_str(text).ok().map(Self::Integer)
        } else if datatype == xsd::DECIMAL {
            Decimal::from_str(text).ok().map(Self::Decimal)
        } else if datatype == xsd::FLOAT {
            Float::from_str(text).ok().map(Self::Float)
        } else if datatype == xsd::DOUBLE {
            Double::from_str(text).ok().map(Self::Double)
        } else {
            None
        }
    }

    pub(super) fn of_term(term: &Term) -> Option<Self> {
        match term {
            Term::Literal(literal) => Self::of(literal),
            _ => None,
        }
    }

    pub(super) fn to_term(self) -> Term {
        match self {
            Self::Integer(v) => Literal::new_typed_literal(v.to_string(), xsd::INTEGER),
            Self::Decimal(v) => Literal::new_typed_literal(v.to_string(), xsd::DECIMAL),
            Self::Float(v) => Literal::new_typed_literal(v.to_string(), xsd::FLOAT),
            Self::Double(v) => Literal::new_typed_literal(v.to_string(), xsd::DOUBLE),
        }
        .into()
    }

    fn double(self) -> Double {
        match self {
            Self::Integer(v) => v.into(),
            Self::Decimal(v) => v.into(),
            Self::Float(v) => v.into(),
            Self::Double(v) => v,
        }
    }

    fn float(self) -> Float {
        match self {
            Self::Integer(v) => v.into(),
            Self::Decimal(v) => v.into(),
            Self::Float(v) => v,
            Self::Double(v) => v.into(),
        }
    }

    fn exact(self) -> Option<Decimal> {
        match self {
            Self::Integer(v) => Some(v.into()),
            Self::Decimal(v) => Some(v),
            Self::Float(_) | Self::Double(_) => None,
        }
    }

    fn pair(self, other: Self) -> Pair {
        match (self, other) {
            (Self::Integer(a), Self::Integer(b)) => Pair::Integer(a, b),
            (Self::Double(_), _) | (_, Self::Double(_)) => {
                Pair::Double(self.double(), other.double())
            }
            (Self::Float(_), _) | (_, Self::Float(_)) => Pair::Float(self.float(), other.float()),
            (a, b) => match (a.exact(), b.exact()) {
                (Some(a), Some(b)) => Pair::Decimal(a, b),
                _ => Pair::Double(a.double(), b.double()),
            },
        }
    }

    pub(super) fn compare(self, other: Self) -> Option<Ordering> {
        match self.pair(other) {
            Pair::Integer(a, b) => a.partial_cmp(&b),
            Pair::Decimal(a, b) => a.partial_cmp(&b),
            Pair::Float(a, b) => a.partial_cmp(&b),
            Pair::Double(a, b) => a.partial_cmp(&b),
        }
    }

    /// `None` on overflow and on an exact division by zero.
    pub(super) fn arithmetic(self, operation: Arithmetic, other: Self) -> Option<Self> {
        use Arithmetic::{Add, Divide, Multiply, Subtract};
        Some(match self.pair(other) {
            Pair::Integer(a, b) => match operation {
                Add => Self::Integer(a.checked_add(b)?),
                Subtract => Self::Integer(a.checked_sub(b)?),
                Multiply => Self::Integer(a.checked_mul(b)?),
                Divide => Self::Decimal(Decimal::from(a).checked_div(b)?),
            },
            Pair::Decimal(a, b) => Self::Decimal(match operation {
                Add => a.checked_add(b)?,
                Subtract => a.checked_sub(b)?,
                Multiply => a.checked_mul(b)?,
                Divide => a.checked_div(b)?,
            }),
            Pair::Float(a, b) => Self::Float(match operation {
                Add => a + b,
                Subtract => a - b,
                Multiply => a * b,
                Divide => a / b,
            }),
            Pair::Double(a, b) => Self::Double(match operation {
                Add => a + b,
                Subtract => a - b,
                Multiply => a * b,
                Divide => a / b,
            }),
        })
    }

    pub(super) fn negate(self) -> Option<Self> {
        Some(match self {
            Self::Integer(v) => Self::Integer(v.checked_neg()?),
            Self::Decimal(v) => Self::Decimal(v.checked_neg()?),
            Self::Float(v) => Self::Float(-v),
            Self::Double(v) => Self::Double(-v),
        })
    }

    pub(super) fn round(self, how: Rounding) -> Option<Self> {
        Some(match (self, how) {
            (Self::Integer(v), Rounding::Absolute) => Self::Integer(v.checked_abs()?),
            (Self::Integer(v), _) => Self::Integer(v),
            (Self::Decimal(v), Rounding::Absolute) => Self::Decimal(v.checked_abs()?),
            (Self::Decimal(v), Rounding::Nearest) => Self::Decimal(v.checked_round()?),
            (Self::Decimal(v), Rounding::Up) => Self::Decimal(v.checked_ceil()?),
            (Self::Decimal(v), Rounding::Down) => Self::Decimal(v.checked_floor()?),
            (Self::Float(v), Rounding::Absolute) => Self::Float(v.abs()),
            (Self::Float(v), Rounding::Nearest) => Self::Float(v.round()),
            (Self::Float(v), Rounding::Up) => Self::Float(v.ceil()),
            (Self::Float(v), Rounding::Down) => Self::Float(v.floor()),
            (Self::Double(v), Rounding::Absolute) => Self::Double(v.abs()),
            (Self::Double(v), Rounding::Nearest) => Self::Double(v.round()),
            (Self::Double(v), Rounding::Up) => Self::Double(v.ceil()),
            (Self::Double(v), Rounding::Down) => Self::Double(v.floor()),
        })
    }

    pub(super) fn is_true(self) -> bool {
        match self {
            Self::Integer(v) => v != Integer::from(0),
            Self::Decimal(v) => v != Decimal::from(0),
            Self::Float(v) => !v.is_nan() && f32::from(v) != 0.0,
            Self::Double(v) => !v.is_nan() && f64::from(v) != 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rounding {
    Absolute,
    Nearest,
    Up,
    Down,
}

/// The value of a literal of a type the engine can compare.
enum Value<'a> {
    Number(Number),
    Text(&'a str),
    Boolean(Boolean),
    DateTime(DateTime),
    Date(Date),
}

fn value(literal: &Literal) -> Option<Value<'_>> {
    if let Some(number) = Number::of(literal) {
        return Some(Value::Number(number));
    }
    let datatype = literal.datatype();
    let text = literal.value();
    if datatype == xsd::STRING {
        Some(Value::Text(text))
    } else if datatype == xsd::BOOLEAN {
        Boolean::from_str(text).ok().map(Value::Boolean)
    } else if datatype == xsd::DATE_TIME {
        DateTime::from_str(text).ok().map(Value::DateTime)
    } else if datatype == xsd::DATE {
        Date::from_str(text).ok().map(Value::Date)
    } else {
        None
    }
}

/// SPARQL `=`. `None` is a type error.
pub(super) fn equal(a: &Term, b: &Term) -> Option<bool> {
    let (Term::Literal(x), Term::Literal(y)) = (a, b) else {
        return Some(a == b);
    };
    match (value(x), value(y)) {
        (Some(Value::Number(a)), Some(Value::Number(b))) => {
            Some(a.compare(b) == Some(Ordering::Equal))
        }
        (Some(Value::Text(a)), Some(Value::Text(b))) => Some(a == b),
        (Some(Value::Boolean(a)), Some(Value::Boolean(b))) => Some(a == b),
        (Some(Value::DateTime(a)), Some(Value::DateTime(b))) => Some(a == b),
        (Some(Value::Date(a)), Some(Value::Date(b))) => Some(a == b),
        // Two different literals: they may still mean the same value,
        // except that a language tag is part of the value.
        _ if x == y => Some(true),
        _ if x.language().is_some() && y.language().is_some() => Some(false),
        _ => None,
    }
}

/// SPARQL `<`, `>` and so on. `None` is a type error; `Some(None)` means
/// that neither is smaller (as with NaN).
pub(super) fn compare(a: &Term, b: &Term) -> Option<Option<Ordering>> {
    let (Term::Literal(x), Term::Literal(y)) = (a, b) else {
        return None;
    };
    match (value(x)?, value(y)?) {
        (Value::Number(a), Value::Number(b)) => Some(a.compare(b)),
        (Value::Text(a), Value::Text(b)) => Some(Some(a.cmp(b))),
        (Value::Boolean(a), Value::Boolean(b)) => Some(Some(bool::from(a).cmp(&bool::from(b)))),
        (Value::DateTime(a), Value::DateTime(b)) => Some(a.partial_cmp(&b)),
        (Value::Date(a), Value::Date(b)) => Some(a.partial_cmp(&b)),
        _ => None,
    }
}

/// The order of `ORDER BY`, `MIN` and `MAX`: unbound, blank nodes, IRIs,
/// literals. It is total, as sorting requires: numbers are compared as
/// doubles and, where these are equal, exactly, with floating point after
/// exact numbers; literals of different kinds are ordered by kind.
pub(super) fn total_order(a: Option<&Term>, b: Option<&Term>) -> Ordering {
    fn rank(term: Option<&Term>) -> u8 {
        match term {
            None => 0,
            Some(Term::BlankNode(_)) => 1,
            Some(Term::NamedNode(_)) => 2,
            Some(Term::Literal(_)) => 3,
            #[allow(unreachable_patterns)]
            Some(_) => 4,
        }
    }
    match (a, b) {
        (Some(Term::BlankNode(a)), Some(Term::BlankNode(b))) => a.as_str().cmp(b.as_str()),
        (Some(Term::NamedNode(a)), Some(Term::NamedNode(b))) => a.as_str().cmp(b.as_str()),
        (Some(Term::Literal(a)), Some(Term::Literal(b))) => literal_order(a, b),
        _ => rank(a).cmp(&rank(b)),
    }
}

fn literal_order(a: &Literal, b: &Literal) -> Ordering {
    fn rank(value: &Option<Value<'_>>) -> u8 {
        match value {
            Some(Value::Number(_)) => 0,
            Some(Value::Boolean(_)) => 1,
            Some(Value::DateTime(_)) => 2,
            Some(Value::Date(_)) => 3,
            Some(Value::Text(_)) => 4,
            None => 5,
        }
    }
    let (x, y) = (value(a), value(b));
    match (&x, &y) {
        (Some(Value::Number(a)), Some(Value::Number(b))) => {
            let (p, q) = (f64::from(a.double()), f64::from(b.double()));
            // -0.0 and 0.0 are the same number.
            (p + 0.0)
                .total_cmp(&(q + 0.0))
                .then_with(|| match (a.exact(), b.exact()) {
                    (Some(a), Some(b)) => a.cmp(&b),
                    (a, b) => a.is_none().cmp(&b.is_none()),
                })
        }
        (Some(Value::Boolean(a)), Some(Value::Boolean(b))) => bool::from(*a).cmp(&bool::from(*b)),
        (Some(Value::DateTime(a)), Some(Value::DateTime(b))) => {
            a.partial_cmp(b).unwrap_or(Ordering::Equal)
        }
        (Some(Value::Date(a)), Some(Value::Date(b))) => a.partial_cmp(b).unwrap_or(Ordering::Equal),
        (Some(Value::Text(a)), Some(Value::Text(b))) => a.cmp(b),
        (None, None) => (a.value(), a.language(), a.datatype().as_str()).cmp(&(
            b.value(),
            b.language(),
            b.datatype().as_str(),
        )),
        _ => rank(&x).cmp(&rank(&y)),
    }
}
