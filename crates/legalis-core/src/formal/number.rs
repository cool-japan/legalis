//! The exact numbers of the formal reading.
//!
//! Every number inside a specification is an [`Int`] - a mathematical
//! integer, never a rounded one. Floating-point numbers of the source
//! statute appear only as [`Real`]: recorded bit for bit, never computed
//! with by a consumer of the specification.
//!
//! ```
//! use legalis_core::formal::Int;
//!
//! let n = Int::new(18_446_744_073_709_551_615); // u64::MAX fits
//! assert_eq!(n.to_string(), "18446744073709551615");
//! assert_eq!(Int::from(18u32).get(), 18);
//! ```

use std::fmt;

/// An exact integer of the formal reading (coefficients, constants, bounds
/// and values).
///
/// Serialized as a decimal string, so that no JSON reader rounds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Int(i128);

impl Int {
    /// Zero.
    pub const ZERO: Self = Self(0);

    /// The integer `value`.
    #[must_use]
    pub const fn new(value: i128) -> Self {
        Self(value)
    }

    /// The value.
    #[must_use]
    pub const fn get(self) -> i128 {
        self.0
    }
}

impl fmt::Display for Int {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

macro_rules! int_from {
    ($($t:ty),*) => {$(
        impl From<$t> for Int {
            fn from(v: $t) -> Self {
                Self(i128::from(v))
            }
        }
    )*};
}
int_from!(i128, i64, i32, u64, u32, u8);

#[cfg(feature = "serde")]
impl serde::Serialize for Int {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&self.0)
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for Int {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl serde::de::Visitor<'_> for V {
            type Value = Int;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an integer written as a decimal string")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Int, E> {
                v.parse::<i128>().map(Int).map_err(E::custom)
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Int, E> {
                Ok(Int(i128::from(v)))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Int, E> {
                Ok(Int(i128::from(v)))
            }
        }
        deserializer.deserialize_any(V)
    }
}

/// A floating-point number of the source statute, kept bit for bit.
///
/// Two values are equal when their bits are; the specification never
/// calculates with a `Real`. Lowering has already turned every comparison
/// on it into statements about integers by running the evaluator's own
/// comparison. Serialized as the 64 bits in a decimal string (every value,
/// including NaN and the infinities, survives).
#[derive(Debug, Clone, Copy)]
pub struct Real(f64);

impl Real {
    /// The number `value`.
    #[must_use]
    pub const fn new(value: f64) -> Self {
        Self(value)
    }

    /// The value.
    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }
}

impl PartialEq for Real {
    fn eq(&self, other: &Self) -> bool {
        self.0.to_bits() == other.0.to_bits()
    }
}
impl Eq for Real {}
impl std::hash::Hash for Real {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.to_bits().hash(state);
    }
}
impl PartialOrd for Real {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Real {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

impl fmt::Display for Real {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for Real {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&self.0.to_bits())
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for Real {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let bits = <String as serde::Deserialize>::deserialize(deserializer)?;
        bits.parse::<u64>()
            .map(|b| Self(f64::from_bits(b)))
            .map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reals_are_compared_by_bits() {
        assert_eq!(Real::new(f64::NAN), Real::new(f64::NAN));
        assert_ne!(Real::new(0.0), Real::new(-0.0));
        assert!(Real::new(-1.0) < Real::new(1.0));
    }

    #[cfg(feature = "serde")]
    #[test]
    fn numbers_survive_json() {
        for v in [i128::MIN, -1, 0, i128::from(u64::MAX), i128::MAX] {
            let text = serde_json::to_string(&Int::new(v)).expect("serializes");
            assert_eq!(
                serde_json::from_str::<Int>(&text).expect("parses"),
                Int::new(v)
            );
        }
        for v in [f64::NAN, f64::INFINITY, -0.0, 0.1, f64::MAX] {
            let text = serde_json::to_string(&Real::new(v)).expect("serializes");
            assert_eq!(
                serde_json::from_str::<Real>(&text).expect("parses"),
                Real::new(v)
            );
        }
    }
}
