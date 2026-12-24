//! The serde (de)serialization of the operands of a condition, bounded by
//! [`MAX_CONDITION_DEPTH`].
//!
//! Serde walks a value with the call stack, one or more frames per level,
//! so a serializer or deserializer meeting a deep tree would overflow the
//! stack. The operand fields of [`Condition`] (`And`, `Or`, `Not`,
//! `Probabilistic`, `Composite`) are (de)serialized through these
//! functions, which count the levels of the current thread and answer a
//! serde error at a level deeper than the limit. The wire format is that of
//! the derived implementation: an operand is the condition itself, the
//! weighted operands of a `Composite` are a sequence of `[weight,
//! condition]` pairs.

use super::MAX_CONDITION_DEPTH;
use crate::Condition;
use serde::de::Error as _;
use serde::ser::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::cell::Cell;

thread_local! {
    /// The number of operand levels being (de)serialized on this thread.
    static LEVEL: Cell<usize> = const { Cell::new(0) };
}

/// One operand level; leaving it (also by an error) restores the count.
struct Level;

impl Level {
    /// Enters one level, or `None` when that level would be deeper than
    /// the limit.
    fn enter() -> Option<Self> {
        LEVEL.with(|level| {
            let current = level.get();
            if current >= MAX_CONDITION_DEPTH {
                None
            } else {
                level.set(current + 1);
                Some(Self)
            }
        })
    }
}

impl Drop for Level {
    fn drop(&mut self) {
        LEVEL.with(|level| level.set(level.get().saturating_sub(1)));
    }
}

fn too_deep() -> String {
    format!("condition nested deeper than {MAX_CONDITION_DEPTH} levels")
}

/// An operand being serialized.
struct Operand<'a>(&'a Condition);

impl Serialize for Operand<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Some(_level) = Level::enter() else {
            return Err(S::Error::custom(too_deep()));
        };
        self.0.serialize(serializer)
    }
}

/// An operand being deserialized.
struct OwnedOperand(Box<Condition>);

impl<'de> Deserialize<'de> for OwnedOperand {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let Some(_level) = Level::enter() else {
            return Err(D::Error::custom(too_deep()));
        };
        Condition::deserialize(deserializer).map(|c| Self(Box::new(c)))
    }
}

/// Serializes one operand (`And`, `Or`, `Not`, `Probabilistic`).
pub(crate) fn serialize_operand<S, T>(operand: &T, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
    T: std::ops::Deref<Target = Condition>,
{
    Operand(operand).serialize(serializer)
}

/// Deserializes one operand (`And`, `Or`, `Not`, `Probabilistic`).
pub(crate) fn deserialize_operand<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Box<Condition>, D::Error> {
    OwnedOperand::deserialize(deserializer).map(|o| o.0)
}

/// Serializes the weighted operands of a `Composite`.
pub(crate) fn serialize_weighted<S: Serializer>(
    operands: &[(f64, Box<Condition>)],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(operands.iter().map(|(w, c)| (w, Operand(c))))
}

/// Deserializes the weighted operands of a `Composite`.
pub(crate) fn deserialize_weighted<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<(f64, Box<Condition>)>, D::Error> {
    let pairs = Vec::<(f64, OwnedOperand)>::deserialize(deserializer)?;
    Ok(pairs.into_iter().map(|(w, o)| (w, o.0)).collect())
}
