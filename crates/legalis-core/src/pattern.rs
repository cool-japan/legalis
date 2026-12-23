//! Regular expressions of [`crate::Condition::Pattern`].
//!
//! A `Pattern` condition holds when its regular expression matches
//! somewhere in the attribute value (unanchored search; use `^` and `$` to
//! anchor). The syntax is that of the Pure Rust `regex` crate (Perl-like,
//! Unicode-aware, no look-around or back-references), whose matching time
//! is linear in the length of the text, so a pattern from untrusted data
//! cannot cause catastrophic backtracking.
//!
//! Bounds on what is compiled: patterns longer than [`MAX_PATTERN_LEN`]
//! bytes, nesting deeper than [`MAX_NEST`] levels and compiled programs
//! larger than [`MAX_PROGRAM_BYTES`] are refused with an error, never
//! matched approximately. Compiled expressions are kept in a small
//! process-wide cache of [`CACHE_CAPACITY`] entries.
//!
//! A pattern without metacharacters (`regex::escape(p) == p`) matches
//! exactly where the text contains it as a substring, which is how 0.1.6
//! evaluated every pattern; patterns that use regular-expression syntax
//! now mean what the variant's documentation always said.
//!
//! ```
//! use legalis_core::pattern::is_match;
//! assert_eq!(is_match(r"^\d{3}-\d{4}$", "123-4567"), Ok(true));
//! assert_eq!(is_match(r"^\d{3}-\d{4}$", "x123-4567"), Ok(false));
//! assert!(is_match("(unclosed", "x").is_err());
//! ```

use regex::{Regex, RegexBuilder};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};

/// Longest pattern compiled, in bytes.
pub const MAX_PATTERN_LEN: usize = 1024;
/// Deepest nesting of groups and repetitions accepted.
pub const MAX_NEST: u32 = 64;
/// Largest compiled program (and lazy DFA cache) accepted, in bytes.
pub const MAX_PROGRAM_BYTES: usize = 1 << 20;
/// Number of compiled expressions kept.
pub const CACHE_CAPACITY: usize = 256;

#[derive(Default)]
struct Cache {
    map: HashMap<String, Arc<Regex>>,
    order: VecDeque<String>,
}

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Cache::default()))
}

/// Compiles `pattern` under the bounds of the module documentation.
///
/// # Errors
///
/// A description of why the pattern is refused.
pub(crate) fn compile(pattern: &str) -> Result<Arc<Regex>, String> {
    if pattern.len() > MAX_PATTERN_LEN {
        return Err(format!(
            "pattern is longer than {MAX_PATTERN_LEN} bytes ({} bytes)",
            pattern.len()
        ));
    }
    {
        // A poisoned lock only means another thread panicked while holding
        // it; the cache content is still a valid map.
        let guard = cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(re) = guard.map.get(pattern) {
            return Ok(Arc::clone(re));
        }
    }
    let re = RegexBuilder::new(pattern)
        .nest_limit(MAX_NEST)
        .size_limit(MAX_PROGRAM_BYTES)
        .dfa_size_limit(MAX_PROGRAM_BYTES)
        .build()
        .map_err(|e| e.to_string())?;
    let re = Arc::new(re);
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    if !guard.map.contains_key(pattern) {
        if guard.order.len() >= CACHE_CAPACITY
            && let Some(oldest) = guard.order.pop_front()
        {
            guard.map.remove(&oldest);
        }
        guard.order.push_back(pattern.to_string());
        guard.map.insert(pattern.to_string(), Arc::clone(&re));
    }
    Ok(re)
}

/// Whether `pattern` matches somewhere in `text`.
///
/// # Errors
///
/// A description of why the pattern is refused (too long, too deeply
/// nested, too large, or invalid syntax).
pub fn is_match(pattern: &str, text: &str) -> Result<bool, String> {
    Ok(compile(pattern)?.is_match(text))
}

/// Whether `pattern` has no regular-expression metacharacters, so that it
/// matches exactly the texts containing it.
#[must_use]
pub fn is_literal(pattern: &str) -> bool {
    regex::escape(pattern) == pattern
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchored_expressions_and_classes() {
        assert_eq!(is_match(r"^\d{3}-\d{4}$", "123-4567"), Ok(true));
        assert_eq!(is_match(r"^\d{3}-\d{4}$", "123-45678"), Ok(false));
        assert_eq!(is_match("^(JP|DE)-[0-9]+$", "DE-42"), Ok(true));
        assert_eq!(is_match("^(JP|DE)-[0-9]+$", "FR-42"), Ok(false));
        // Unanchored search, as substring search for literals.
        assert_eq!(is_match("li", "Berlin"), Ok(true));
        assert!(is_literal("li"));
        assert!(!is_literal("a.b"));
        // `.` is a metacharacter: 0.1.6's substring test said false here.
        assert_eq!(is_match("1.5", "1x5"), Ok(true));
    }

    #[test]
    fn refused_patterns() {
        assert!(is_match("(", "x").is_err());
        assert!(is_match(&"a".repeat(MAX_PATTERN_LEN + 1), "a").is_err());
        let deep = format!("{}a{}", "(".repeat(100), ")".repeat(100));
        assert!(is_match(&deep, "a").is_err());
        // A program far above the size limit.
        assert!(is_match(r"\w{1000}\w{1000}\w{1000}", "a").is_err());
    }

    #[test]
    fn the_cache_stays_bounded() {
        for i in 0..(CACHE_CAPACITY + 10) {
            assert_eq!(is_match(&format!("^x{i}$"), &format!("x{i}")), Ok(true));
        }
        let len = cache().lock().map(|c| c.map.len()).unwrap_or(usize::MAX);
        assert!(len <= CACHE_CAPACITY);
    }
}
