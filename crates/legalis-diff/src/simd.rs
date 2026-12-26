//! Comparing and searching bytes with vector instructions.
//!
//! The byte functions work on 32 bytes at a time, and the comparison of
//! preconditions on four 64-bit tags at a time, with the vectors of the crate
//! `wide`: SSE2 or AVX2 on x86-64, NEON on AArch64, `simd128` on WebAssembly,
//! as far as the target of the build has them, and plain arrays elsewhere.
//! Their answers do not depend on that.
//!
//! No speed is promised here. For equality the standard library calls `memcmp`,
//! which has vector code of its own; measure before you replace `==`.
//! [`simd_hash_statute`] is the content digest of legalis-core and has its name
//! from 0.1.6 only.
//!
//! # Examples
//!
//! ```
//! use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
//! use legalis_diff::simd::{simd_compare_preconditions, simd_hash_statute};
//!
//! let statute1 = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"))
//!     .with_precondition(Condition::Age {
//!         operator: ComparisonOp::GreaterOrEqual,
//!         value: 18,
//!     });
//! let mut statute2 = statute1.clone();
//!
//! assert!(simd_compare_preconditions(&statute1.preconditions, &statute2.preconditions));
//! assert_eq!(simd_hash_statute(&statute1), simd_hash_statute(&statute2));
//!
//! statute2.jurisdiction = Some("JP".to_string());
//! assert_ne!(simd_hash_statute(&statute1), simd_hash_statute(&statute2));
//! ```

use crate::hashing::sha256_words;
use crate::{DiffError, DiffResult};
use legalis_core::{ComparisonOp, Condition, Statute};
use wide::{u8x32, u64x4};

/// Bytes in a vector.
const LANES: usize = 32;

fn vector(bytes: &[u8; LANES]) -> u8x32 {
    u8x32::from(*bytes)
}

/// Compares two precondition lists.
///
/// Four conditions at a time are first compared by a tag, a number made of the
/// kind of the condition and its operator and value or the length of its text.
/// Conditions with equal tags are then compared in full, so the answer is the
/// one of `a == b`.
///
/// # Examples
///
/// ```
/// use legalis_core::{Condition, ComparisonOp};
/// use legalis_diff::simd::simd_compare_preconditions;
///
/// let adult = |value| Condition::Age { operator: ComparisonOp::GreaterOrEqual, value };
///
/// assert!(simd_compare_preconditions(&[adult(18)], &[adult(18)]));
/// assert!(!simd_compare_preconditions(&[adult(18)], &[adult(21)]));
/// ```
pub fn simd_compare_preconditions(a: &[Condition], b: &[Condition]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let tags = |conditions: &[Condition]| {
        let mut tags = [0; 4];
        for (tag, condition) in tags.iter_mut().zip(conditions) {
            *tag = condition_tag(condition);
        }
        u64x4::from(tags)
    };
    let all = u64x4::splat(u64::MAX);
    // All tags first: they tell different lists apart without following a
    // pointer.
    a.chunks(4)
        .zip(b.chunks(4))
        .all(|(a, b)| tags(a).simd_eq(tags(b)) == all)
        && a == b
}

/// A number that is equal for equal conditions.
fn condition_tag(condition: &Condition) -> u64 {
    let of = |kind: u64, operator: &ComparisonOp, value: u64| {
        let operator = match operator {
            ComparisonOp::Equal => 0,
            ComparisonOp::NotEqual => 1,
            ComparisonOp::GreaterThan => 2,
            ComparisonOp::GreaterOrEqual => 3,
            ComparisonOp::LessThan => 4,
            ComparisonOp::LessOrEqual => 5,
        };
        // The multiplier spreads small values over all bits (Fibonacci hashing).
        (value ^ (operator << 56) ^ (kind << 59)).wrapping_mul(0x9E37_79B9_7F4A_7C15)
    };
    let text = |kind, length: usize| of(kind, &ComparisonOp::Equal, length as u64);
    match condition {
        Condition::Age { operator, value } => of(1, operator, u64::from(*value)),
        Condition::Income { operator, value } => of(2, operator, *value),
        Condition::ResidencyDuration { operator, months } => of(3, operator, u64::from(*months)),
        Condition::HasAttribute { key } => text(4, key.len()),
        Condition::AttributeEquals { key, value } => text(5, key.len() ^ (value.len() << 20)),
        Condition::Custom { description } => text(6, description.len()),
        // No tag of its own: these are told apart by the full comparison.
        _ => 0,
    }
}

/// The first 64 bits of the content digest of a statute
/// ([`legalis_core::digest::statute_digest`], SHA-256 over every field).
///
/// It is the same on every machine and with every compiler. The hash of 0.1.6
/// was not, and left out some of the fields: values stored by 0.1.6 do not
/// match. For a key that must not collide, use
/// [`statute_content_digest`](crate::digests::statute_content_digest), the
/// whole digest.
///
/// Should legalis-core ever find no canonical form for a statute, its `Debug`
/// text is hashed, which is not promised to stay the same;
/// [`try_hash_statute`] is an error then.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::simd::simd_hash_statute;
///
/// let statute = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
/// assert_eq!(simd_hash_statute(&statute), simd_hash_statute(&statute.clone()));
/// ```
pub fn simd_hash_statute(statute: &Statute) -> u64 {
    try_hash_statute(statute).unwrap_or_else(|_| {
        let [word, ..] = sha256_words(&[crate::fields::statute_text(statute).as_bytes()]);
        word
    })
}

/// As [`simd_hash_statute`], only for statutes with a canonical form.
///
/// # Errors
///
/// [`DiffError::SerializationError`] when the statute has none.
pub fn try_hash_statute(statute: &Statute) -> DiffResult<u64> {
    let digest = legalis_core::digest::statute_digest(statute)
        .map_err(|err| DiffError::SerializationError(err.to_string()))?;
    Ok(digest
        .as_ref()
        .iter()
        .take(8)
        .fold(0, |word, byte| (word << 8) | u64::from(*byte)))
}

/// Compares two strings, 32 bytes at a time.
///
/// # Examples
///
/// ```
/// use legalis_diff::simd::simd_string_compare;
///
/// assert!(simd_string_compare("hello", "hello"));
/// assert!(!simd_string_compare("hello", "world"));
/// ```
pub fn simd_string_compare(a: &str, b: &str) -> bool {
    simd_bytes_equal(a.as_bytes(), b.as_bytes())
}

/// Compares two byte strings, 32 bytes at a time.
///
/// It stops at the first difference: do not compare secrets with it.
///
/// # Examples
///
/// ```
/// use legalis_diff::simd::simd_bytes_equal;
///
/// let a = b"hello world";
/// let b = b"hello world";
/// assert!(simd_bytes_equal(a, b));
/// ```
pub fn simd_bytes_equal(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let ((a, a_rest), (b, b_rest)) = (a.as_chunks::<LANES>(), b.as_chunks::<LANES>());
    a.iter()
        .zip(b)
        .all(|(a, b)| vector(a).simd_eq(vector(b)).to_bitmask() == u32::MAX)
        && a_rest == b_rest
}

/// The number of bytes in which two byte strings differ, 32 bytes at a time.
/// Bytes that only the longer one has count as different.
///
/// # Examples
///
/// ```
/// use legalis_diff::simd::simd_hamming_distance;
///
/// let a = b"hello";
/// let b = b"hallo";
/// let distance = simd_hamming_distance(a, b);
/// assert_eq!(distance, 1);
/// ```
pub fn simd_hamming_distance(a: &[u8], b: &[u8]) -> usize {
    let common = a.len().min(b.len());
    let beyond = a.len().max(b.len()) - common;
    let (a, a_rest) = a[..common].as_chunks::<LANES>();
    let (b, b_rest) = b[..common].as_chunks::<LANES>();
    let in_vectors: usize = a
        .iter()
        .zip(b)
        .map(|(a, b)| vector(a).simd_eq(vector(b)).to_bitmask().count_zeros() as usize)
        .sum();
    let in_rest = a_rest.iter().zip(b_rest).filter(|(a, b)| a != b).count();
    in_vectors + in_rest + beyond
}

/// The position of the first occurrence of a pattern; `None` also for an empty
/// pattern.
///
/// Each step looks at 32 positions at once for the first and the last byte of
/// the pattern, and compares the whole pattern where both are found (the
/// "generic SIMD" algorithm of W. Muła, "SIMD-friendly algorithms for substring
/// searching", 2016). A text made to match in both bytes everywhere takes time
/// proportional to the product of the lengths.
///
/// # Examples
///
/// ```
/// use legalis_diff::simd::simd_find_pattern;
///
/// let data = b"hello world";
/// assert_eq!(simd_find_pattern(data, b"world"), Some(6));
/// assert_eq!(simd_find_pattern(data, b"law"), None);
/// ```
pub fn simd_find_pattern(data: &[u8], pattern: &[u8]) -> Option<usize> {
    let (&first, &last) = (pattern.first()?, pattern.last()?);
    // The number of positions at which the pattern can start.
    let positions = (data.len() + 1).checked_sub(pattern.len())?;
    // The bytes that would be the first and the last one of the pattern.
    let (firsts, firsts_rest) = data[..positions].as_chunks::<LANES>();
    let (lasts, _) = data[pattern.len() - 1..].as_chunks::<LANES>();
    let found = |at: usize| data[at..at + pattern.len()] == *pattern;
    let (first, last) = (u8x32::splat(first), u8x32::splat(last));
    for (block, (firsts, lasts)) in firsts.iter().zip(lasts).enumerate() {
        let both = vector(firsts).simd_eq(first) & vector(lasts).simd_eq(last);
        let mut candidates = both.to_bitmask();
        while candidates != 0 {
            let at = block * LANES + candidates.trailing_zeros() as usize;
            if found(at) {
                return Some(at);
            }
            candidates &= candidates - 1;
        }
    }
    (positions - firsts_rest.len()..positions).find(|&at| found(at))
}

/// Whether to use vectors, and from what size on.
///
/// The functions of this module take no configuration. This is a value for
/// callers that choose between them and code of their own, through
/// [`SimdConfig::applies_to`].
#[derive(Debug, Clone, Copy)]
pub struct SimdConfig {
    /// Whether to use SIMD optimizations
    pub enabled: bool,
    /// The smallest input, in bytes, for which vectors are wanted
    pub chunk_size: usize,
}

impl Default for SimdConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            chunk_size: 16,
        }
    }
}

impl SimdConfig {
    /// Create a new SIMD configuration.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::simd::SimdConfig;
    ///
    /// let config = SimdConfig::new(true, 32);
    /// assert!(config.enabled);
    /// assert_eq!(config.chunk_size, 32);
    /// ```
    pub fn new(enabled: bool, chunk_size: usize) -> Self {
        Self {
            enabled,
            chunk_size,
        }
    }

    /// Disable SIMD optimizations.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::simd::SimdConfig;
    ///
    /// let config = SimdConfig::disabled();
    /// assert!(!config.enabled);
    /// ```
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            chunk_size: 1,
        }
    }

    /// Whether vectors are wanted for an input of this many bytes.
    #[must_use]
    pub fn applies_to(&self, bytes: usize) -> bool {
        self.enabled && bytes >= self.chunk_size
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, Effect, EffectType};

    #[test]
    fn test_simd_compare_preconditions_equal() {
        let preconditions1 = vec![
            Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: 18,
            },
            Condition::Income {
                operator: ComparisonOp::LessOrEqual,
                value: 50000,
            },
        ];
        let preconditions2 = preconditions1.clone();

        assert!(simd_compare_preconditions(&preconditions1, &preconditions2));
    }

    #[test]
    fn test_simd_compare_preconditions_different() {
        let preconditions1 = vec![Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        }];
        let preconditions2 = vec![Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 21,
        }];

        assert!(!simd_compare_preconditions(
            &preconditions1,
            &preconditions2
        ));
    }

    #[test]
    fn test_simd_compare_preconditions_different_lengths() {
        let preconditions1 = vec![Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        }];
        let preconditions2 = vec![
            Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: 18,
            },
            Condition::Income {
                operator: ComparisonOp::LessOrEqual,
                value: 50000,
            },
        ];

        assert!(!simd_compare_preconditions(
            &preconditions1,
            &preconditions2
        ));
    }

    #[test]
    fn test_simd_hash_statute() {
        let statute1 = Statute::new(
            "law-123",
            "Test Statute",
            Effect::new(EffectType::Grant, "Benefit"),
        );
        let statute2 = statute1.clone();

        let hash1 = simd_hash_statute(&statute1);
        let hash2 = simd_hash_statute(&statute2);

        assert_eq!(hash1, hash2);
        assert_ne!(hash1, 0);
    }

    #[test]
    fn test_simd_hash_statute_different() {
        let statute1 = Statute::new(
            "law-123",
            "Test Statute",
            Effect::new(EffectType::Grant, "Benefit"),
        );
        let mut statute2 = statute1.clone();
        statute2.title = "Different Title".to_string();

        let hash1 = simd_hash_statute(&statute1);
        let hash2 = simd_hash_statute(&statute2);

        assert_ne!(hash1, hash2);
    }

    #[test]
    fn test_simd_string_compare() {
        assert!(simd_string_compare("hello", "hello"));
        assert!(!simd_string_compare("hello", "world"));
        assert!(!simd_string_compare("hello", "hello world"));
    }

    #[test]
    fn test_simd_string_compare_long() {
        let long_string1 = "This is a very long string that should trigger SIMD optimization";
        let long_string2 = long_string1;
        let long_string3 = "This is a different very long string for testing purposes";

        assert!(simd_string_compare(long_string1, long_string2));
        assert!(!simd_string_compare(long_string1, long_string3));
    }

    #[test]
    fn test_simd_bytes_equal() {
        let a = b"hello world";
        let b = b"hello world";
        let c = b"hello rust!";

        assert!(simd_bytes_equal(a, b));
        assert!(!simd_bytes_equal(a, c));
    }

    #[test]
    fn test_simd_hamming_distance() {
        assert_eq!(simd_hamming_distance(b"hello", b"hello"), 0);
        assert_eq!(simd_hamming_distance(b"hello", b"hallo"), 1);
        assert_eq!(simd_hamming_distance(b"hello", b"world"), 4);
        assert_eq!(simd_hamming_distance(b"hello", b"hi"), 4); // 'e'!='i' + 3 extra chars
    }

    #[test]
    fn test_simd_find_pattern() {
        let data = b"hello world, hello rust";
        assert_eq!(simd_find_pattern(data, b"world"), Some(6));
        assert_eq!(simd_find_pattern(data, b"rust"), Some(19));
        assert_eq!(simd_find_pattern(data, b"python"), None);
    }

    #[test]
    fn test_simd_config() {
        let config = SimdConfig::new(true, 32);
        assert!(config.enabled);
        assert_eq!(config.chunk_size, 32);

        let disabled = SimdConfig::disabled();
        assert!(!disabled.enabled);
    }

    #[test]
    fn test_simd_config_default() {
        let config = SimdConfig::default();
        assert!(config.enabled);
        assert_eq!(config.chunk_size, 16);
    }

    use crate::debug_text::tests::every_kind;
    use proptest::prelude::*;

    fn scalar_distance(a: &[u8], b: &[u8]) -> usize {
        a.iter().zip(b).filter(|(a, b)| a != b).count() + a.len().abs_diff(b.len())
    }

    fn scalar_find(data: &[u8], pattern: &[u8]) -> Option<usize> {
        if pattern.is_empty() {
            return None;
        }
        data.windows(pattern.len()).position(|at| at == pattern)
    }

    proptest! {
        #[test]
        fn the_vectors_agree_with_plain_loops(
            a in proptest::collection::vec(0_u8..3, 0..200),
            change in proptest::option::of((any::<usize>(), any::<u8>())),
            other in proptest::collection::vec(0_u8..3, 0..200),
            from in any::<usize>(), length in 0_usize..70,
        ) {
            let mut b = a.clone();
            if let Some((at, byte)) = change && !b.is_empty() {
                let at = at % b.len();
                b[at] = byte;
            }
            prop_assert_eq!(simd_bytes_equal(&a, &b), a == b);
            prop_assert_eq!(simd_hamming_distance(&a, &b), scalar_distance(&a, &b));
            prop_assert_eq!(simd_hamming_distance(&a, &other), scalar_distance(&a, &other));
            let from = from % (a.len() + 1);
            let pattern = &a[from..(from + length).min(a.len())];
            prop_assert_eq!(simd_find_pattern(&a, pattern), scalar_find(&a, pattern));
            prop_assert_eq!(simd_find_pattern(&other, pattern), scalar_find(&other, pattern));
        }

        #[test]
        fn conditions_are_compared_in_full(
            a in proptest::collection::vec(0_usize..19, 0..12),
            b in proptest::collection::vec(0_usize..19, 0..12),
        ) {
            let kinds = every_kind();
            let list = |of: &[usize]| of.iter().map(|&i| kinds[i].clone()).collect::<Vec<_>>();
            let (a, b) = (list(&a), list(&b));
            prop_assert_eq!(simd_compare_preconditions(&a, &b), a == b);
            prop_assert!(simd_compare_preconditions(&a, &a.clone()));
        }
    }

    #[test]
    fn a_pattern_across_two_vectors_is_found() {
        let mut data = vec![b'.'; 100];
        data[30..35].copy_from_slice(b"law-1");
        assert_eq!(simd_find_pattern(&data, b"law-1"), Some(30));
        assert_eq!(simd_find_pattern(&data[..34], b"law-1"), None);
        assert_eq!(simd_find_pattern(b"ab", b"abc"), None);
        assert_eq!(simd_find_pattern(b"ab", b""), None);
        // Bytes are counted, not bits.
        assert_eq!(simd_hamming_distance(&[0; 40], &[0xFF; 40]), 40);
    }

    #[test]
    fn equal_tags_do_not_make_equal_conditions() {
        let custom = |text: &str| vec![Condition::custom(text)];
        assert!(simd_compare_preconditions(&custom("ab"), &custom("ab")));
        assert!(!simd_compare_preconditions(&custom("ab"), &custom("cd")));
    }

    #[test]
    fn the_hash_is_the_same_everywhere() {
        let mut law = Statute::new("law", "Law", Effect::new(EffectType::Grant, "Benefit"));
        law.jurisdiction = Some("JP".to_string());
        // Computed with Python's hashlib from the documented construction of
        // `legalis_core::digest`: SHA-256 over the length-prefixed parts
        // "legalis-crypto/transcript/v1", "legalis/core/statute/v1", "jcs" and
        // {"effect":{"description":"Benefit","type":"Grant"},"id":"law",
        // "jurisdiction":"JP","title":"Law","version":1} (without the break).
        assert_eq!(simd_hash_statute(&law), 0xee23_dda3_4656_8966);
        assert_eq!(try_hash_statute(&law).ok(), Some(0xee23_dda3_4656_8966));
    }

    #[test]
    fn a_configuration_decides_by_size() {
        assert!(SimdConfig::default().applies_to(16));
        assert!(!SimdConfig::default().applies_to(15));
        assert!(!SimdConfig::disabled().applies_to(1000));
    }
}
