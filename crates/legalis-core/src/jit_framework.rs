//! JIT (Just-In-Time) compilation framework for hot evaluation paths.
//!
//! This module provides a trait-based framework for JIT compilation of frequently
//! evaluated conditions. The framework is designed to be backend-agnostic and can
//! be integrated with various JIT engines (Cranelift, LLVM, etc.).
//!
//! ## Features
//!
//! - **Hot Path Detection**: Automatically identifies frequently evaluated conditions
//! - **Compilation Cache**: Caches compiled code for reuse
//! - **Backend Abstraction**: Trait-based design for pluggable JIT backends
//! - **Fallback Support**: Gracefully falls back to interpretation when JIT is unavailable
//!
//! ## Example
//!
//! ```
//! use legalis_core::jit_framework::{JitCompiler, HotPathTracker};
//! use legalis_core::{Condition, ComparisonOp};
//!
//! let mut tracker = HotPathTracker::new(100); // Compile after 100 evaluations
//!
//! let condition = Condition::Age {
//!     operator: ComparisonOp::GreaterOrEqual,
//!     value: 18,
//! };
//!
//! // Track evaluations
//! for _ in 0..150 {
//!     tracker.record_evaluation(&condition);
//! }
//!
//! // Check if condition is hot
//! assert!(tracker.is_hot(&condition));
//! ```

pub mod tape;

use crate::{Condition, EvaluationContext, EvaluationError};
use std::collections::HashMap;
pub use tape::{CompiledCondition, Instruction};

/// Why a condition could not be compiled.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JitError {
    /// The condition is nested deeper than evaluation accepts.
    #[error("condition nested deeper than {max_depth} levels")]
    TooDeep {
        /// The nesting limit.
        max_depth: usize,
    },
}

/// Trait for JIT compilation backends.
///
/// Implementors can provide custom JIT compilation logic using
/// their preferred JIT engine (Cranelift, LLVM, etc.). The crate itself
/// contains no native code generator: without a backend, or when the backend
/// does not execute, [`JitCompiler`] runs its own instruction tape
/// ([`CompiledCondition`]).
pub trait JitBackend: Send + Sync {
    /// Compiles a condition to native code.
    ///
    /// Returns a handle to the compiled code, or None if compilation failed.
    fn compile_condition(&mut self, condition: &Condition) -> Option<CompiledCode>;

    /// Returns the name of the JIT backend.
    fn backend_name(&self) -> &str;

    /// Returns whether the backend supports the given condition type.
    fn supports_condition(&self, condition: &Condition) -> bool;

    /// Runs code this backend produced. `None` means this backend cannot
    /// execute `code`; the caller then runs its own tape. The default
    /// executes nothing.
    fn execute(
        &self,
        code: &CompiledCode,
        context: &dyn EvaluationContext,
    ) -> Option<Result<bool, EvaluationError>> {
        let _ = (code, context);
        None
    }
}

/// Compiled code representation.
///
/// This is an opaque handle to compiled code. The actual implementation
/// depends on the JIT backend being used.
#[derive(Debug, Clone)]
pub struct CompiledCode {
    /// Unique identifier for the compiled code
    pub id: u64,
    /// Estimated cost, in the unit the producer defines (the instruction
    /// tape of this crate reports its number of instructions)
    pub estimated_cost: u64,
    /// Backend-specific data (opaque)
    #[allow(dead_code)]
    backend_data: Vec<u8>,
}

impl CompiledCode {
    /// Creates a new compiled code handle.
    pub fn new(id: u64, estimated_cost: u64) -> Self {
        Self {
            id,
            estimated_cost,
            backend_data: Vec::new(),
        }
    }

    /// Returns the compilation ID.
    pub fn id(&self) -> u64 {
        self.id
    }
}

/// Tracks hot evaluation paths to identify compilation candidates.
///
/// Conditions are identified by the SHA-256 digest of their full canonical
/// form ([`crate::digest::condition_digest`], first 8 bytes): two conditions
/// that differ in any field, whatever their variant, are counted apart.
///
/// # Example
///
/// ```
/// use legalis_core::jit_framework::HotPathTracker;
/// use legalis_core::{Condition, ComparisonOp};
///
/// let mut tracker = HotPathTracker::new(50);
///
/// let condition = Condition::Age {
///     operator: ComparisonOp::GreaterOrEqual,
///     value: 21,
/// };
///
/// for i in 0..60 {
///     tracker.record_evaluation(&condition);
///     if i >= 50 {
///         assert!(tracker.is_hot(&condition));
///     }
/// }
/// ```
#[derive(Debug, Clone)]
pub struct HotPathTracker {
    /// Evaluation counts per condition
    eval_counts: HashMap<u64, u64>,
    /// Threshold for considering a path "hot"
    hot_threshold: u64,
    /// Total evaluations
    total_evaluations: u64,
}

impl HotPathTracker {
    /// Creates a new hot path tracker.
    ///
    /// # Arguments
    ///
    /// * `hot_threshold` - Number of evaluations before a path is considered hot
    pub fn new(hot_threshold: u64) -> Self {
        Self {
            eval_counts: HashMap::new(),
            hot_threshold,
            total_evaluations: 0,
        }
    }

    /// Records an evaluation of a condition.
    pub fn record_evaluation(&mut self, condition: &Condition) {
        let hash = Self::hash_condition(condition);
        let count = self.eval_counts.entry(hash).or_insert(0);
        *count = count.saturating_add(1);
        self.total_evaluations = self.total_evaluations.saturating_add(1);
    }

    /// Checks if a condition is a hot path.
    pub fn is_hot(&self, condition: &Condition) -> bool {
        let hash = Self::hash_condition(condition);
        self.eval_counts.get(&hash).copied().unwrap_or(0) >= self.hot_threshold
    }

    /// Returns the evaluation count for a condition.
    pub fn eval_count(&self, condition: &Condition) -> u64 {
        let hash = Self::hash_condition(condition);
        self.eval_counts.get(&hash).copied().unwrap_or(0)
    }

    /// Returns the total number of evaluations tracked.
    pub fn total_evaluations(&self) -> u64 {
        self.total_evaluations
    }

    /// Returns all hot paths.
    pub fn hot_paths(&self) -> Vec<u64> {
        self.eval_counts
            .iter()
            .filter(|(_, count)| **count >= self.hot_threshold)
            .map(|(hash, _)| *hash)
            .collect()
    }

    /// Resets all tracking data.
    pub fn reset(&mut self) {
        self.eval_counts.clear();
        self.total_evaluations = 0;
    }

    /// The identifier of a condition: the first 8 bytes (big endian) of its
    /// canonical SHA-256 digest. If the canonical form cannot be computed
    /// (which no `Condition` is known to cause), the digest of its `Debug`
    /// text is used, which is also structural.
    fn hash_condition(condition: &Condition) -> u64 {
        let first_eight = |bytes: &[u8]| {
            let mut out = [0u8; 8];
            for (slot, byte) in out.iter_mut().zip(bytes) {
                *slot = *byte;
            }
            u64::from_be_bytes(out)
        };
        match crate::digest::condition_digest(condition) {
            Ok(digest) => first_eight(digest.as_bytes()),
            Err(_) => {
                let text = format!("{condition:?}");
                first_eight(legalis_crypto::hash::sha256(text.as_bytes()).as_bytes())
            }
        }
    }
}

/// An entry of the compiled cache.
struct CompiledEntry {
    tape: CompiledCondition,
    /// Handle returned by the backend, when one compiled the condition.
    native: Option<CompiledCode>,
}

/// JIT compiler that manages hot path compilation and caching.
///
/// A condition that has been evaluated through [`Self::evaluate`] (or
/// [`Self::record_evaluation`]) at least the tracker's threshold number of
/// times is compiled; later evaluations run the compiled form. Without a
/// backend that executes, the compiled form is the instruction tape of
/// [`CompiledCondition`], whose results are those of
/// [`Condition::evaluate`].
///
/// # Example
///
/// ```
/// use legalis_core::jit_framework::{JitCompiler, HotPathTracker};
///
/// let tracker = HotPathTracker::new(100);
/// let compiler = JitCompiler::new(tracker);
///
/// assert_eq!(compiler.compilation_count(), 0);
/// ```
pub struct JitCompiler {
    /// Hot path tracker
    tracker: HotPathTracker,
    /// Compiled code cache
    compiled_cache: HashMap<u64, CompiledEntry>,
    /// JIT backend (optional)
    backend: Option<Box<dyn JitBackend>>,
    /// Statistics
    compilation_count: u64,
    cache_hits: u64,
    cache_misses: u64,
    compilation_time_ns: u64,
}

impl JitCompiler {
    /// Creates a new JIT compiler.
    pub fn new(tracker: HotPathTracker) -> Self {
        Self {
            tracker,
            compiled_cache: HashMap::new(),
            backend: None,
            compilation_count: 0,
            cache_hits: 0,
            cache_misses: 0,
            compilation_time_ns: 0,
        }
    }

    /// Sets the JIT backend. Conditions it supports are also handed to it
    /// for compilation; if it executes code ([`JitBackend::execute`]) its
    /// answers are used, otherwise the instruction tape runs.
    pub fn with_backend(mut self, backend: Box<dyn JitBackend>) -> Self {
        self.backend = Some(backend);
        self
    }

    /// Records an evaluation and potentially triggers compilation.
    pub fn record_evaluation(&mut self, condition: &Condition) {
        self.tracker.record_evaluation(condition);

        if self.tracker.is_hot(condition) && !self.is_compiled(condition) {
            // A condition that cannot be compiled keeps being interpreted.
            let _ = self.try_compile(condition);
        }
    }

    /// Evaluates `condition` in `context`, counting the evaluation. A
    /// compiled condition runs its compiled form (a cache hit); otherwise
    /// the condition is interpreted (a cache miss), and compiled when this
    /// evaluation makes it hot. The result is that of
    /// [`Condition::evaluate`].
    ///
    /// # Errors
    ///
    /// The errors of `Condition::evaluate`.
    pub fn evaluate<C: EvaluationContext>(
        &mut self,
        condition: &Condition,
        context: &C,
    ) -> Result<bool, EvaluationError> {
        let key = HotPathTracker::hash_condition(condition);
        let was_compiled = self.compiled_cache.contains_key(&key);
        self.record_evaluation(condition);
        if was_compiled {
            self.cache_hits = self.cache_hits.saturating_add(1);
        } else {
            self.cache_misses = self.cache_misses.saturating_add(1);
        }
        match self.compiled_cache.get(&key) {
            Some(entry) => {
                if let (Some(backend), Some(code)) = (&self.backend, &entry.native)
                    && let Some(result) =
                        backend.execute(code, &crate::applicability::Unsized::new(context))
                {
                    return result;
                }
                entry.tape.evaluate(context)
            }
            None => condition.evaluate(context),
        }
    }

    /// Checks if a condition has been compiled.
    pub fn is_compiled(&self, condition: &Condition) -> bool {
        let hash = HotPathTracker::hash_condition(condition);
        self.compiled_cache.contains_key(&hash)
    }

    /// The handle the backend returned for a compiled condition, if a
    /// backend compiled it.
    pub fn native_code(&self, condition: &Condition) -> Option<&CompiledCode> {
        let hash = HotPathTracker::hash_condition(condition);
        self.compiled_cache
            .get(&hash)
            .and_then(|e| e.native.as_ref())
    }

    /// Compiles `condition` now (if it is not compiled yet) and caches it.
    ///
    /// # Errors
    ///
    /// [`JitError::TooDeep`]; the cache is unchanged.
    pub fn try_compile(&mut self, condition: &Condition) -> Result<(), JitError> {
        let hash = HotPathTracker::hash_condition(condition);
        if self.compiled_cache.contains_key(&hash) {
            return Ok(());
        }
        let started = std::time::Instant::now();
        let tape = CompiledCondition::compile(condition)?;
        let native = match self.backend.as_mut() {
            Some(backend) if backend.supports_condition(condition) => {
                backend.compile_condition(condition)
            }
            _ => None,
        };
        self.compiled_cache
            .insert(hash, CompiledEntry { tape, native });
        self.compilation_count = self.compilation_count.saturating_add(1);
        let elapsed = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.compilation_time_ns = self.compilation_time_ns.saturating_add(elapsed);
        Ok(())
    }

    /// Returns the number of compiled conditions.
    pub fn compilation_count(&self) -> u64 {
        self.compilation_count
    }

    /// Returns the number of [`Self::evaluate`] calls that ran compiled code.
    pub fn cache_hits(&self) -> u64 {
        self.cache_hits
    }

    /// Statistics of this compiler: compilations, evaluations that ran
    /// compiled code (hits) and that interpreted (misses), and the time spent
    /// compiling, measured with the monotonic clock.
    pub fn stats(&self) -> JitStats {
        JitStats {
            compilations: self.compilation_count,
            cache_hits: self.cache_hits,
            cache_misses: self.cache_misses,
            compilation_time_ns: self.compilation_time_ns,
        }
    }

    /// Returns the hot path tracker.
    pub fn tracker(&self) -> &HotPathTracker {
        &self.tracker
    }

    /// Clears all compiled code.
    pub fn clear_cache(&mut self) {
        self.compiled_cache.clear();
    }
}

/// Statistics for JIT compilation.
#[derive(Debug, Clone, Default)]
pub struct JitStats {
    /// Number of compilations performed
    pub compilations: u64,
    /// Number of cache hits
    pub cache_hits: u64,
    /// Number of cache misses
    pub cache_misses: u64,
    /// Total compilation time in nanoseconds
    pub compilation_time_ns: u64,
}

impl JitStats {
    /// Creates new JIT statistics.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the cache hit rate (0.0 to 1.0).
    pub fn hit_rate(&self) -> f64 {
        let total = self.cache_hits + self.cache_misses;
        if total == 0 {
            0.0
        } else {
            self.cache_hits as f64 / total as f64
        }
    }

    /// Returns the average compilation time in nanoseconds.
    pub fn avg_compilation_time(&self) -> f64 {
        if self.compilations == 0 {
            0.0
        } else {
            self.compilation_time_ns as f64 / self.compilations as f64
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ComparisonOp;

    #[test]
    fn test_hot_path_tracker() {
        let mut tracker = HotPathTracker::new(50);

        let condition = Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 21,
        };

        assert!(!tracker.is_hot(&condition));

        for _ in 0..60 {
            tracker.record_evaluation(&condition);
        }

        assert!(tracker.is_hot(&condition));
        assert_eq!(tracker.eval_count(&condition), 60);
    }

    #[test]
    fn test_hot_paths() {
        let mut tracker = HotPathTracker::new(10);

        let cond1 = Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        };
        let cond2 = Condition::Income {
            operator: ComparisonOp::LessThan,
            value: 50000,
        };

        for _ in 0..15 {
            tracker.record_evaluation(&cond1);
        }

        for _ in 0..5 {
            tracker.record_evaluation(&cond2);
        }

        let hot = tracker.hot_paths();
        assert_eq!(hot.len(), 1); // Only cond1 is hot
    }

    #[test]
    fn test_jit_compiler() {
        let tracker = HotPathTracker::new(100);
        let mut compiler = JitCompiler::new(tracker);

        let condition = Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        };

        assert_eq!(compiler.compilation_count(), 0);

        for _ in 0..150 {
            compiler.record_evaluation(&condition);
        }

        assert!(compiler.is_compiled(&condition));
        assert_eq!(compiler.compilation_count(), 1);
    }

    #[test]
    fn test_tracker_reset() {
        let mut tracker = HotPathTracker::new(10);

        let condition = Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        };

        for _ in 0..20 {
            tracker.record_evaluation(&condition);
        }

        assert!(tracker.is_hot(&condition));

        tracker.reset();
        assert!(!tracker.is_hot(&condition));
        assert_eq!(tracker.total_evaluations(), 0);
    }

    #[test]
    fn test_jit_stats() {
        let mut stats = JitStats::new();
        stats.compilations = 10;
        stats.cache_hits = 80;
        stats.cache_misses = 20;
        stats.compilation_time_ns = 1000000;

        assert_eq!(stats.hit_rate(), 0.8);
        assert_eq!(stats.avg_compilation_time(), 100000.0);
    }

    #[test]
    fn test_compiled_code() {
        let code = CompiledCode::new(12345, 50);
        assert_eq!(code.id(), 12345);
        assert_eq!(code.estimated_cost, 50);
    }
}

#[cfg(test)]
mod behaviour_tests;
