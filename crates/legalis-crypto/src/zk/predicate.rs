//! Predicates over named attributes: what a statute asks of a person.

use std::fmt;

use super::value::{
    AttributeValue, MAX_SET_SIZE, canonical_set, decode_attribute_name, encode_attribute_name,
    validate_attribute_name,
};
use crate::codec::Reader;
use crate::error::{CryptoError, Result};

/// Largest number of nodes (conditions and connectives) in one predicate.
pub const MAX_PREDICATE_NODES: usize = 256;
/// Deepest nesting of connectives in one predicate.
pub const MAX_PREDICATE_DEPTH: usize = 16;

const WHAT: &str = "zk predicate";

const TAG_COMPARE: u8 = 0x01;
const TAG_BETWEEN: u8 = 0x02;
const TAG_IN: u8 = 0x03;
const TAG_NOT_IN: u8 = 0x04;
const TAG_COMPARE_ATTRIBUTES: u8 = 0x05;
const TAG_KNOWS: u8 = 0x06;
const TAG_AND: u8 = 0x10;
const TAG_OR: u8 = 0x11;
const TAG_NOT: u8 = 0x12;

/// A comparison operator.
///
/// # Example
///
/// ```
/// use legalis_crypto::zk::Comparison;
///
/// assert_eq!(Comparison::GreaterOrEqual.to_string(), ">=");
/// assert_eq!(Comparison::GreaterOrEqual.negated(), Comparison::Less);
/// assert_eq!(Comparison::GreaterOrEqual.reversed(), Comparison::LessOrEqual);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Comparison {
    /// `=`
    Equal,
    /// `!=`
    NotEqual,
    /// `<`
    Less,
    /// `<=`
    LessOrEqual,
    /// `>`
    Greater,
    /// `>=`
    GreaterOrEqual,
}

impl Comparison {
    /// The operator that holds exactly when this one does not.
    #[must_use]
    pub const fn negated(self) -> Self {
        match self {
            Self::Equal => Self::NotEqual,
            Self::NotEqual => Self::Equal,
            Self::Less => Self::GreaterOrEqual,
            Self::LessOrEqual => Self::Greater,
            Self::Greater => Self::LessOrEqual,
            Self::GreaterOrEqual => Self::Less,
        }
    }

    /// The operator with its two sides exchanged (`a < b` is `b > a`).
    #[must_use]
    pub const fn reversed(self) -> Self {
        match self {
            Self::Equal => Self::Equal,
            Self::NotEqual => Self::NotEqual,
            Self::Less => Self::Greater,
            Self::LessOrEqual => Self::GreaterOrEqual,
            Self::Greater => Self::Less,
            Self::GreaterOrEqual => Self::LessOrEqual,
        }
    }

    /// `true` for `<`, `<=`, `>`, `>=`.
    pub(crate) const fn is_ordering(self) -> bool {
        !matches!(self, Self::Equal | Self::NotEqual)
    }

    const fn code(self) -> u8 {
        match self {
            Self::Equal => 1,
            Self::NotEqual => 2,
            Self::Less => 3,
            Self::LessOrEqual => 4,
            Self::Greater => 5,
            Self::GreaterOrEqual => 6,
        }
    }

    fn from_code(code: u8) -> Result<Self> {
        Ok(match code {
            1 => Self::Equal,
            2 => Self::NotEqual,
            3 => Self::Less,
            4 => Self::LessOrEqual,
            5 => Self::Greater,
            6 => Self::GreaterOrEqual,
            other => {
                return Err(CryptoError::malformed(
                    WHAT,
                    format!("unknown comparison operator {other}"),
                ));
            }
        })
    }
}

impl fmt::Display for Comparison {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Equal => "=",
            Self::NotEqual => "!=",
            Self::Less => "<",
            Self::LessOrEqual => "<=",
            Self::Greater => ">",
            Self::GreaterOrEqual => ">=",
        })
    }
}

/// The structure of a predicate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Node {
    Compare {
        attribute: String,
        op: Comparison,
        value: AttributeValue,
    },
    Between {
        attribute: String,
        low: AttributeValue,
        high: AttributeValue,
    },
    In {
        attribute: String,
        set: Vec<AttributeValue>,
    },
    NotIn {
        attribute: String,
        set: Vec<AttributeValue>,
    },
    CompareAttributes {
        left: String,
        op: Comparison,
        right: String,
    },
    Knows {
        attribute: String,
    },
    And(Vec<Predicate>),
    Or(Vec<Predicate>),
    Not(Box<Predicate>),
    Unsupported {
        construct: String,
    },
}

/// A condition on committed attributes, referred to by name.
///
/// | Constructor | Condition | Kinds |
/// |---|---|---|
/// | [`equals`](Self::equals), [`not_equals`](Self::not_equals) | attribute `=` / `!=` a public value | all |
/// | [`less_than`](Self::less_than), [`at_most`](Self::at_most), [`greater_than`](Self::greater_than), [`at_least`](Self::at_least) | attribute `<`, `<=`, `>`, `>=` a public value | integers, amounts, dates |
/// | [`between`](Self::between) | `low <= attribute <= high` | integers, amounts, dates |
/// | [`is_in`](Self::is_in), [`not_in`](Self::not_in) | attribute is / is not one of a public set | all |
/// | [`compare_attributes`](Self::compare_attributes) | one attribute against another | `=`, `!=`: all; order: integers, amounts, dates |
/// | [`knows`](Self::knows) | the prover knows the attribute's value | all |
/// | [`and`](Self::and), [`all`](Self::all), [`or`](Self::or), [`any`](Self::any), [`negate`](Self::negate) | connectives | |
///
/// Text and booleans have no order: a predicate that orders them is
/// refused with [`CryptoError::Unsupported`]. So is anything else these
/// proofs cannot express (pattern matching, arithmetic between attributes,
/// probabilistic or fuzzy conditions): build it with
/// [`unsupported`](Self::unsupported) to carry the name of the construct
/// into the error. General-purpose proof systems that could express such
/// conditions (Groth16, PLONK, STARKs) are not provided by this crate.
///
/// A predicate is checked when it is put into a
/// [`Statement`](super::Statement), not when it is built.
///
/// # Example
///
/// ```
/// use legalis_crypto::zk::Predicate;
///
/// // "An adult who lives in Japan or earns less than 3,000,000."
/// let predicate = Predicate::at_least("age", 18u64).and(
///     Predicate::equals("country", "JP").or(Predicate::less_than("income", 3_000_000u64)),
/// );
/// assert_eq!(
///     predicate.to_string(),
///     "age >= 18 and (country = \"JP\" or income < 3000000)"
/// );
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Predicate {
    pub(crate) node: Node,
}

impl Predicate {
    fn new(node: Node) -> Self {
        Self { node }
    }

    /// `attribute <op> value`.
    pub fn compare(
        attribute: impl Into<String>,
        op: Comparison,
        value: impl Into<AttributeValue>,
    ) -> Self {
        Self::new(Node::Compare {
            attribute: attribute.into(),
            op,
            value: value.into(),
        })
    }

    /// `attribute = value`.
    pub fn equals(attribute: impl Into<String>, value: impl Into<AttributeValue>) -> Self {
        Self::compare(attribute, Comparison::Equal, value)
    }

    /// `attribute != value`.
    pub fn not_equals(attribute: impl Into<String>, value: impl Into<AttributeValue>) -> Self {
        Self::compare(attribute, Comparison::NotEqual, value)
    }

    /// `attribute < value`.
    pub fn less_than(attribute: impl Into<String>, value: impl Into<AttributeValue>) -> Self {
        Self::compare(attribute, Comparison::Less, value)
    }

    /// `attribute <= value`.
    pub fn at_most(attribute: impl Into<String>, value: impl Into<AttributeValue>) -> Self {
        Self::compare(attribute, Comparison::LessOrEqual, value)
    }

    /// `attribute > value`.
    pub fn greater_than(attribute: impl Into<String>, value: impl Into<AttributeValue>) -> Self {
        Self::compare(attribute, Comparison::Greater, value)
    }

    /// `attribute >= value`.
    pub fn at_least(attribute: impl Into<String>, value: impl Into<AttributeValue>) -> Self {
        Self::compare(attribute, Comparison::GreaterOrEqual, value)
    }

    /// `low <= attribute <= high`, both ends included. With `low > high`
    /// the condition can never hold.
    pub fn between(
        attribute: impl Into<String>,
        low: impl Into<AttributeValue>,
        high: impl Into<AttributeValue>,
    ) -> Self {
        Self::new(Node::Between {
            attribute: attribute.into(),
            low: low.into(),
            high: high.into(),
        })
    }

    /// The attribute is one of `values` (1 to
    /// [`MAX_SET_SIZE`](super::MAX_SET_SIZE) values of one kind; order and
    /// duplicates do not matter). The proof does not show which one.
    pub fn is_in<V: Into<AttributeValue>>(
        attribute: impl Into<String>,
        values: impl IntoIterator<Item = V>,
    ) -> Self {
        Self::new(Node::In {
            attribute: attribute.into(),
            set: values.into_iter().map(Into::into).collect(),
        })
    }

    /// The attribute is none of `values`.
    pub fn not_in<V: Into<AttributeValue>>(
        attribute: impl Into<String>,
        values: impl IntoIterator<Item = V>,
    ) -> Self {
        Self::new(Node::NotIn {
            attribute: attribute.into(),
            set: values.into_iter().map(Into::into).collect(),
        })
    }

    /// `left <op> right` for two committed attributes of the same kind.
    pub fn compare_attributes(
        left: impl Into<String>,
        op: Comparison,
        right: impl Into<String>,
    ) -> Self {
        Self::new(Node::CompareAttributes {
            left: left.into(),
            op,
            right: right.into(),
        })
    }

    /// The prover knows the value of the attribute (and the blinding
    /// factor of its commitment). Proves possession, reveals nothing.
    pub fn knows(attribute: impl Into<String>) -> Self {
        Self::new(Node::Knows {
            attribute: attribute.into(),
        })
    }

    /// Every one of `predicates` holds.
    pub fn all(predicates: impl IntoIterator<Item = Predicate>) -> Self {
        Self::new(Node::And(predicates.into_iter().collect()))
    }

    /// At least one of `predicates` holds. The proof does not show which.
    pub fn any(predicates: impl IntoIterator<Item = Predicate>) -> Self {
        Self::new(Node::Or(predicates.into_iter().collect()))
    }

    /// `self` and `other`. Chains stay flat: `a.and(b).and(c)` is one
    /// conjunction of three.
    #[must_use]
    pub fn and(self, other: Predicate) -> Self {
        match self.node {
            Node::And(mut children) => {
                children.push(other);
                Self::new(Node::And(children))
            }
            node => Self::new(Node::And(vec![Self::new(node), other])),
        }
    }

    /// `self` or `other`. Chains stay flat.
    #[must_use]
    pub fn or(self, other: Predicate) -> Self {
        match self.node {
            Node::Or(mut children) => {
                children.push(other);
                Self::new(Node::Or(children))
            }
            node => Self::new(Node::Or(vec![Self::new(node), other])),
        }
    }

    /// Not `self`. Negation is pushed down to the conditions when the
    /// proof is made (`not (a and b)` is proven as `not a or not b`,
    /// `not (x >= 18)` as `x < 18`), so everything but [`knows`](Self::knows)
    /// can be negated.
    #[must_use]
    pub fn negate(self) -> Self {
        Self::new(Node::Not(Box::new(self)))
    }

    /// A condition this module cannot prove, named so that the error says
    /// which. A statement that contains it is refused with
    /// [`CryptoError::Unsupported`].
    pub fn unsupported(construct: impl Into<String>) -> Self {
        Self::new(Node::Unsupported {
            construct: construct.into(),
        })
    }

    /// Number of nodes and depth of the tree, refusing trees over the
    /// limits (without recursing past the depth limit).
    fn measure(&self, depth: usize, nodes: &mut usize) -> Result<()> {
        if depth > MAX_PREDICATE_DEPTH {
            return Err(CryptoError::limit(format!(
                "a predicate nested deeper than {MAX_PREDICATE_DEPTH} levels"
            )));
        }
        *nodes += 1;
        if *nodes > MAX_PREDICATE_NODES {
            return Err(CryptoError::limit(format!(
                "a predicate of more than {MAX_PREDICATE_NODES} conditions and connectives"
            )));
        }
        match &self.node {
            Node::And(children) | Node::Or(children) => children
                .iter()
                .try_for_each(|child| child.measure(depth + 1, nodes)),
            Node::Not(child) => child.measure(depth + 1, nodes),
            _ => Ok(()),
        }
    }

    /// Validates the predicate and returns its canonical form (sets sorted
    /// and without duplicates).
    pub(crate) fn canonical(&self) -> Result<Self> {
        self.measure(1, &mut 0)?;
        self.canonical_node()
    }

    fn canonical_node(&self) -> Result<Self> {
        let ordered = |value: &AttributeValue| -> Result<()> {
            if value.kind().is_ordered() {
                Ok(())
            } else {
                Err(CryptoError::unsupported(format!(
                    "an ordering comparison on a {} value",
                    value.kind()
                )))
            }
        };
        Ok(Self::new(match &self.node {
            Node::Compare {
                attribute,
                op,
                value,
            } => {
                validate_attribute_name(attribute)?;
                value.validate()?;
                if op.is_ordering() {
                    ordered(value)?;
                }
                self.node.clone()
            }
            Node::Between {
                attribute,
                low,
                high,
            } => {
                validate_attribute_name(attribute)?;
                low.validate()?;
                high.validate()?;
                ordered(low)?;
                ordered(high)?;
                if low.kind() != high.kind() {
                    return Err(CryptoError::malformed(
                        WHAT,
                        format!(
                            "the two ends of an interval must be of one kind, found {} and {}",
                            low.kind(),
                            high.kind()
                        ),
                    ));
                }
                self.node.clone()
            }
            Node::In { attribute, set } => {
                validate_attribute_name(attribute)?;
                Node::In {
                    attribute: attribute.clone(),
                    set: canonical_set(set)?,
                }
            }
            Node::NotIn { attribute, set } => {
                validate_attribute_name(attribute)?;
                Node::NotIn {
                    attribute: attribute.clone(),
                    set: canonical_set(set)?,
                }
            }
            Node::CompareAttributes { left, right, .. } => {
                validate_attribute_name(left)?;
                validate_attribute_name(right)?;
                self.node.clone()
            }
            Node::Knows { attribute } => {
                validate_attribute_name(attribute)?;
                self.node.clone()
            }
            Node::And(children) | Node::Or(children) => {
                if children.is_empty() {
                    return Err(CryptoError::malformed(
                        WHAT,
                        "a conjunction or disjunction needs at least one condition",
                    ));
                }
                let children = children
                    .iter()
                    .map(Self::canonical_node)
                    .collect::<Result<Vec<_>>>()?;
                if matches!(self.node, Node::And(_)) {
                    Node::And(children)
                } else {
                    Node::Or(children)
                }
            }
            Node::Not(child) => {
                let child = child.canonical_node()?;
                if child.contains_knowledge() {
                    return Err(CryptoError::unsupported(
                        "the negation of a proof of knowledge (nobody can prove not knowing a value)",
                    ));
                }
                Node::Not(Box::new(child))
            }
            Node::Unsupported { construct } => {
                return Err(CryptoError::unsupported(format!(
                    "{construct} (not expressible as a proof about committed attributes)"
                )));
            }
        }))
    }

    /// `true` when a `knows` condition occurs anywhere in the tree.
    fn contains_knowledge(&self) -> bool {
        match &self.node {
            Node::Knows { .. } => true,
            Node::And(children) | Node::Or(children) => {
                children.iter().any(Self::contains_knowledge)
            }
            Node::Not(child) => child.contains_knowledge(),
            _ => false,
        }
    }

    /// Collects the attribute names the predicate refers to.
    pub(crate) fn collect_names<'a>(&'a self, out: &mut Vec<&'a str>) {
        match &self.node {
            Node::Compare { attribute, .. }
            | Node::Between { attribute, .. }
            | Node::In { attribute, .. }
            | Node::NotIn { attribute, .. }
            | Node::Knows { attribute } => out.push(attribute),
            Node::CompareAttributes { left, right, .. } => {
                out.push(left);
                out.push(right);
            }
            Node::And(children) | Node::Or(children) => {
                children.iter().for_each(|child| child.collect_names(out));
            }
            Node::Not(child) => child.collect_names(out),
            Node::Unsupported { .. } => {}
        }
    }

    /// Appends the canonical encoding of a canonical predicate.
    ///
    /// | Tag | Node | Body |
    /// |---|---|---|
    /// | `0x01` | comparison with a value | name, operator (1 byte), value |
    /// | `0x02` | interval | name, low value, high value |
    /// | `0x03` / `0x04` | in / not in a set | name, `u16` count, values in canonical order |
    /// | `0x05` | comparison of two attributes | name, operator, name |
    /// | `0x06` | knowledge | name |
    /// | `0x10` / `0x11` | and / or | `u16` count, children |
    /// | `0x12` | not | child |
    ///
    /// Names carry a one-byte length; values use the encoding of
    /// [`AttributeValue`].
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        let count = |n: usize| {
            u16::try_from(n).map_err(|_| CryptoError::limit("a predicate with too many children"))
        };
        match &self.node {
            Node::Compare {
                attribute,
                op,
                value,
            } => {
                out.push(TAG_COMPARE);
                encode_attribute_name(out, attribute)?;
                out.push(op.code());
                value.encode(out)?;
            }
            Node::Between {
                attribute,
                low,
                high,
            } => {
                out.push(TAG_BETWEEN);
                encode_attribute_name(out, attribute)?;
                low.encode(out)?;
                high.encode(out)?;
            }
            Node::In { attribute, set } | Node::NotIn { attribute, set } => {
                out.push(if matches!(self.node, Node::In { .. }) {
                    TAG_IN
                } else {
                    TAG_NOT_IN
                });
                encode_attribute_name(out, attribute)?;
                out.extend_from_slice(&count(set.len())?.to_be_bytes());
                for value in set {
                    value.encode(out)?;
                }
            }
            Node::CompareAttributes { left, op, right } => {
                out.push(TAG_COMPARE_ATTRIBUTES);
                encode_attribute_name(out, left)?;
                out.push(op.code());
                encode_attribute_name(out, right)?;
            }
            Node::Knows { attribute } => {
                out.push(TAG_KNOWS);
                encode_attribute_name(out, attribute)?;
            }
            Node::And(children) | Node::Or(children) => {
                out.push(if matches!(self.node, Node::And(_)) {
                    TAG_AND
                } else {
                    TAG_OR
                });
                out.extend_from_slice(&count(children.len())?.to_be_bytes());
                for child in children {
                    child.encode(out)?;
                }
            }
            Node::Not(child) => {
                out.push(TAG_NOT);
                child.encode(out)?;
            }
            Node::Unsupported { construct } => {
                return Err(CryptoError::unsupported(construct.clone()));
            }
        }
        Ok(())
    }

    /// Reads a canonical encoding. The result is validated like a
    /// predicate built by hand, and must already be in canonical form.
    pub(crate) fn decode(r: &mut Reader<'_>) -> Result<Self> {
        let predicate = Self::decode_node(r, 1, &mut 0)?;
        let canonical = predicate.canonical()?;
        if canonical != predicate {
            return Err(CryptoError::malformed(
                WHAT,
                "a set is not sorted or holds a value twice",
            ));
        }
        Ok(predicate)
    }

    fn decode_node(r: &mut Reader<'_>, depth: usize, nodes: &mut usize) -> Result<Self> {
        if depth > MAX_PREDICATE_DEPTH {
            return Err(CryptoError::malformed(WHAT, "nested too deeply"));
        }
        *nodes += 1;
        if *nodes > MAX_PREDICATE_NODES {
            return Err(CryptoError::malformed(WHAT, "too many nodes"));
        }
        let tag = r.u8()?;
        Ok(Self::new(match tag {
            TAG_COMPARE => Node::Compare {
                attribute: decode_attribute_name(r)?,
                op: Comparison::from_code(r.u8()?)?,
                value: AttributeValue::decode(r)?,
            },
            TAG_BETWEEN => Node::Between {
                attribute: decode_attribute_name(r)?,
                low: AttributeValue::decode(r)?,
                high: AttributeValue::decode(r)?,
            },
            TAG_IN | TAG_NOT_IN => {
                let attribute = decode_attribute_name(r)?;
                let count = usize::from(r.u16()?);
                if count == 0 || count > MAX_SET_SIZE {
                    return Err(CryptoError::malformed(
                        WHAT,
                        format!("a set of {count} values, expected 1..={MAX_SET_SIZE}"),
                    ));
                }
                let mut set = Vec::with_capacity(count);
                for _ in 0..count {
                    set.push(AttributeValue::decode(r)?);
                }
                if tag == TAG_IN {
                    Node::In { attribute, set }
                } else {
                    Node::NotIn { attribute, set }
                }
            }
            TAG_COMPARE_ATTRIBUTES => Node::CompareAttributes {
                left: decode_attribute_name(r)?,
                op: Comparison::from_code(r.u8()?)?,
                right: decode_attribute_name(r)?,
            },
            TAG_KNOWS => Node::Knows {
                attribute: decode_attribute_name(r)?,
            },
            TAG_AND | TAG_OR => {
                let count = usize::from(r.u16()?);
                if count == 0 || count > MAX_PREDICATE_NODES {
                    return Err(CryptoError::malformed(
                        WHAT,
                        format!("a connective with {count} children"),
                    ));
                }
                let mut children = Vec::with_capacity(count);
                for _ in 0..count {
                    children.push(Self::decode_node(r, depth + 1, nodes)?);
                }
                if tag == TAG_AND {
                    Node::And(children)
                } else {
                    Node::Or(children)
                }
            }
            TAG_NOT => Node::Not(Box::new(Self::decode_node(r, depth + 1, nodes)?)),
            other => {
                return Err(CryptoError::malformed(
                    WHAT,
                    format!("unknown node tag {other:#04x}"),
                ));
            }
        }))
    }

    /// Writes the predicate; `nested` adds parentheses around connectives.
    fn write(&self, f: &mut fmt::Formatter<'_>, nested: bool) -> fmt::Result {
        let list = |f: &mut fmt::Formatter<'_>, children: &[Predicate], word: &str| {
            if nested {
                f.write_str("(")?;
            }
            for (i, child) in children.iter().enumerate() {
                if i > 0 {
                    write!(f, " {word} ")?;
                }
                child.write(f, true)?;
            }
            if nested {
                f.write_str(")")?;
            }
            Ok(())
        };
        let set_list = |f: &mut fmt::Formatter<'_>, set: &[AttributeValue]| {
            f.write_str("{")?;
            for (i, value) in set.iter().enumerate() {
                if i > 0 {
                    f.write_str(", ")?;
                }
                write!(f, "{value}")?;
            }
            f.write_str("}")
        };
        match &self.node {
            Node::Compare {
                attribute,
                op,
                value,
            } => write!(f, "{attribute} {op} {value}"),
            Node::Between {
                attribute,
                low,
                high,
            } => write!(f, "{attribute} between {low} and {high}"),
            Node::In { attribute, set } => {
                write!(f, "{attribute} in ")?;
                set_list(f, set)
            }
            Node::NotIn { attribute, set } => {
                write!(f, "{attribute} not in ")?;
                set_list(f, set)
            }
            Node::CompareAttributes { left, op, right } => write!(f, "{left} {op} {right}"),
            Node::Knows { attribute } => write!(f, "knows {attribute}"),
            Node::And(children) => list(f, children, "and"),
            Node::Or(children) => list(f, children, "or"),
            Node::Not(child) => {
                f.write_str("not (")?;
                child.write(f, false)?;
                f.write_str(")")
            }
            Node::Unsupported { construct } => write!(f, "unsupported({construct})"),
        }
    }
}

impl fmt::Display for Predicate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write(f, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(predicate: &Predicate) -> Predicate {
        let canonical = predicate.canonical().unwrap();
        let mut bytes = Vec::new();
        canonical.encode(&mut bytes).unwrap();
        let mut r = Reader::new("test", &bytes);
        let decoded = Predicate::decode(&mut r).unwrap();
        r.finish().unwrap();
        assert_eq!(decoded, canonical);
        // Every truncation is refused.
        for cut in 0..bytes.len() {
            let mut r = Reader::new("test", &bytes[..cut]);
            assert!(Predicate::decode(&mut r).is_err(), "cut {cut}");
        }
        decoded
    }

    #[test]
    fn every_node_round_trips() {
        let all = Predicate::all([
            Predicate::equals("a", 1u64),
            Predicate::not_equals("b", -1i64),
            Predicate::less_than("c", AttributeValue::Date(5)),
            Predicate::at_most(
                "d",
                AttributeValue::Amount {
                    minor_units: 5,
                    scale: 2,
                },
            ),
            Predicate::greater_than("e", 9u64),
            Predicate::at_least("f", 9u64),
            Predicate::between("g", 1u64, 2u64),
            Predicate::is_in("h", ["x", "y"]),
            Predicate::not_in("i", [true]),
            Predicate::compare_attributes("j", Comparison::LessOrEqual, "k"),
            Predicate::knows("l"),
            Predicate::any([
                Predicate::equals("m", "v"),
                Predicate::equals("m", "w").negate(),
            ]),
        ]);
        let decoded = round_trip(&all);
        let mut names = Vec::new();
        decoded.collect_names(&mut names);
        assert_eq!(names.len(), 14);
        assert_eq!(names[..3], ["a", "b", "c"]);
    }

    #[test]
    fn sets_are_stored_in_canonical_order() {
        let a = Predicate::is_in("s", ["b", "a", "c", "a"])
            .canonical()
            .unwrap();
        let b = Predicate::is_in("s", ["c", "b", "a"]).canonical().unwrap();
        assert_eq!(a, b);
        // An encoding with an unsorted or repeated set is not canonical.
        for values in [["b", "a"], ["a", "a"]] {
            let mut bytes = vec![TAG_IN];
            encode_attribute_name(&mut bytes, "s").unwrap();
            bytes.extend_from_slice(&2u16.to_be_bytes());
            for v in values {
                AttributeValue::from(v).encode(&mut bytes).unwrap();
            }
            let error = Predicate::decode(&mut Reader::new("test", &bytes)).unwrap_err();
            assert!(error.is_malformed(), "{error}");
        }
    }

    #[test]
    fn decoding_is_strict() {
        let decode = |bytes: &[u8]| Predicate::decode(&mut Reader::new("test", bytes));
        assert!(decode(&[]).is_err());
        assert!(decode(&[0x00]).unwrap_err().is_malformed());
        assert!(decode(&[0x7f]).unwrap_err().is_malformed());
        // Unknown operator.
        let mut bytes = vec![TAG_COMPARE, 1, b'a', 9];
        AttributeValue::from(1u64).encode(&mut bytes).unwrap();
        assert!(decode(&bytes).unwrap_err().is_malformed());
        // Empty connectives and sets.
        assert!(decode(&[TAG_AND, 0, 0]).unwrap_err().is_malformed());
        assert!(decode(&[TAG_OR, 0, 0]).unwrap_err().is_malformed());
        assert!(decode(&[TAG_IN, 1, b'a', 0, 0]).unwrap_err().is_malformed());
        // A count far larger than the input is refused before allocation.
        assert!(decode(&[TAG_AND, 0xff, 0xff]).is_err());
        assert!(decode(&[TAG_IN, 1, b'a', 0xff, 0xff]).is_err());
        // Nesting beyond the limit, without recursion beyond it.
        let deep = vec![TAG_NOT; 10_000];
        assert!(decode(&deep).unwrap_err().is_malformed());
        // An ordering on text, written by hand.
        let mut bytes = vec![TAG_COMPARE, 1, b'a', 3];
        AttributeValue::from("x").encode(&mut bytes).unwrap();
        assert!(decode(&bytes).unwrap_err().is_unsupported());
    }

    #[test]
    fn chains_stay_flat() {
        let p = Predicate::knows("a")
            .and(Predicate::knows("b"))
            .and(Predicate::knows("c"));
        assert!(matches!(&p.node, Node::And(children) if children.len() == 3));
        let p = Predicate::knows("a")
            .or(Predicate::knows("b"))
            .or(Predicate::knows("c"));
        assert!(matches!(&p.node, Node::Or(children) if children.len() == 3));
        let p = Predicate::knows("a")
            .or(Predicate::knows("b"))
            .and(Predicate::knows("c"));
        assert_eq!(p.to_string(), "(knows a or knows b) and knows c");
    }
}
