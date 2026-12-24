//! SIMD-accelerated condition evaluation for high-performance batch processing.
//!
//! Comparisons of a batch of ages (`u32`) or incomes (`u64`) with a
//! threshold run on SIMD vectors of the Pure Rust `wide` crate: eight `u32`
//! or four `u64` lanes per operation (on x86-64 SSE2 by default and AVX2
//! when the build enables that target feature, NEON on AArch64, SIMD128 on
//! WebAssembly with `simd128`, plain arrays elsewhere), with a scalar
//! loop for the tail of a batch that does not fill a vector. Each vector
//! comparison yields a lane mask that is packed into bits of a
//! [`PackedMask`]; `AND` / `OR` / `NOT` of packed masks run on four `u64`
//! words (256 bits) per instruction, and counting uses population count.
//! No speed-up figure is claimed here: none has been measured for this
//! release.
//!
//! [`SimdEvaluator::vectorized_and`], [`SimdEvaluator::vectorized_or`] and
//! [`SimdEvaluator::vectorized_not`] work element by element on `bool`
//! slices (plain loops); convert to a [`PackedMask`] for the SIMD path.
//!
//! ## Example
//!
//! ```
//! use legalis_core::simd_eval::{SimdEvaluator, BatchEvaluationContext};
//! use legalis_core::{Condition, ComparisonOp};
//!
//! // Create entities with ages
//! let ages = vec![17, 18, 25, 30, 16];
//! let incomes = vec![30000, 45000, 60000, 35000, 25000];
//!
//! // Create batch context
//! let context = BatchEvaluationContext::new(ages, incomes);
//!
//! // Adults with an income below 50 000.
//! let condition = Condition::age(ComparisonOp::GreaterOrEqual, 18)
//!     .and(Condition::income(ComparisonOp::LessThan, 50_000));
//!
//! let evaluator = SimdEvaluator::new();
//! let results = evaluator.try_evaluate_batch(&context, &condition)?;
//! assert_eq!(results, vec![false, true, false, true, false]);
//! # Ok::<(), legalis_core::simd_eval::SimdError>(())
//! ```

use crate::{ComparisonOp, Condition};
use wide::{u32x8, u64x4};

/// Batch evaluation context holding entity data for SIMD processing.
///
/// This structure organizes entity attributes into contiguous arrays
/// that can be efficiently processed using SIMD instructions.
#[derive(Debug, Clone)]
pub struct BatchEvaluationContext {
    /// Ages of entities in the batch
    pub ages: Vec<u32>,
    /// Incomes of entities in the batch
    pub incomes: Vec<u64>,
    /// Custom numeric attributes (key -> array of values)
    pub numeric_attrs: std::collections::HashMap<String, Vec<f64>>,
}

impl BatchEvaluationContext {
    /// Creates a new batch evaluation context.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::simd_eval::BatchEvaluationContext;
    ///
    /// let ages = vec![18, 25, 30];
    /// let incomes = vec![40000, 50000, 60000];
    /// let context = BatchEvaluationContext::new(ages, incomes);
    ///
    /// assert_eq!(context.len(), 3);
    /// ```
    ///
    /// # Panics
    ///
    /// When the columns differ in length; see [`Self::try_new`].
    pub fn new(ages: Vec<u32>, incomes: Vec<u64>) -> Self {
        assert_eq!(
            ages.len(),
            incomes.len(),
            "Ages and incomes must have same length"
        );
        Self {
            ages,
            incomes,
            numeric_attrs: std::collections::HashMap::new(),
        }
    }

    /// [`Self::new`] without the panic.
    ///
    /// # Errors
    ///
    /// [`SimdError::LengthMismatch`] when the columns differ in length.
    pub fn try_new(ages: Vec<u32>, incomes: Vec<u64>) -> Result<Self, SimdError> {
        if ages.len() != incomes.len() {
            return Err(SimdError::LengthMismatch {
                expected: ages.len(),
                actual: incomes.len(),
            });
        }
        Ok(Self {
            ages,
            incomes,
            numeric_attrs: std::collections::HashMap::new(),
        })
    }

    /// [`Self::with_numeric_attr`] without the panic.
    ///
    /// # Errors
    ///
    /// [`SimdError::LengthMismatch`] when `values` does not match the batch.
    pub fn try_with_numeric_attr(
        mut self,
        key: String,
        values: Vec<f64>,
    ) -> Result<Self, SimdError> {
        if values.len() != self.ages.len() {
            return Err(SimdError::LengthMismatch {
                expected: self.ages.len(),
                actual: values.len(),
            });
        }
        self.numeric_attrs.insert(key, values);
        Ok(self)
    }

    /// Adds a custom numeric attribute array.
    ///
    /// # Panics
    ///
    /// When `values` does not match the batch size; see
    /// [`Self::try_with_numeric_attr`].
    pub fn with_numeric_attr(mut self, key: String, values: Vec<f64>) -> Self {
        assert_eq!(
            values.len(),
            self.ages.len(),
            "Attribute array must match batch size"
        );
        self.numeric_attrs.insert(key, values);
        self
    }

    /// Returns the number of entities in the batch.
    pub fn len(&self) -> usize {
        self.ages.len()
    }

    /// Returns true if the batch is empty.
    pub fn is_empty(&self) -> bool {
        self.ages.is_empty()
    }
}

/// SIMD-accelerated evaluator for batch condition evaluation (see the
/// [module documentation](self) for what runs on SIMD vectors).
#[derive(Debug, Clone)]
pub struct SimdEvaluator {
    /// Reserved: whether the `parallel` feature is on (not used by the
    /// evaluation, which runs on one thread).
    #[allow(dead_code)]
    use_parallel: bool,
}

impl SimdEvaluator {
    /// Creates a new SIMD evaluator with default settings.
    pub fn new() -> Self {
        Self {
            use_parallel: cfg!(feature = "parallel"),
        }
    }

    /// Evaluates an age condition across a batch of entities.
    ///
    /// A condition that is not `Age` gives an empty vector (no answer);
    /// [`Self::try_evaluate_batch`] reports why instead.
    ///
    /// # Example
    ///
    /// ```
    /// # #![allow(deprecated)]
    /// use legalis_core::simd_eval::{SimdEvaluator, BatchEvaluationContext};
    /// use legalis_core::{Condition, ComparisonOp};
    ///
    /// let context = BatchEvaluationContext::new(vec![17, 18, 25, 30], vec![0, 0, 0, 0]);
    /// let condition = Condition::age(ComparisonOp::GreaterOrEqual, 18);
    /// let results = SimdEvaluator::new().evaluate_batch_age(&context, &condition);
    /// assert_eq!(results, vec![false, true, true, true]);
    /// ```
    #[deprecated(
        since = "0.1.7",
        note = "use try_evaluate_batch: a condition that is not Age gives an empty vector here"
    )]
    pub fn evaluate_batch_age(
        &self,
        context: &BatchEvaluationContext,
        condition: &Condition,
    ) -> Vec<bool> {
        if let Condition::Age { operator, value } = condition {
            self.compare_u32_batch(&context.ages, *operator, *value)
        } else {
            Vec::new()
        }
    }

    /// Evaluates an income condition across a batch of entities.
    ///
    /// A condition that is not `Income` gives an empty vector (no answer);
    /// [`Self::try_evaluate_batch`] reports why instead.
    ///
    /// # Example
    ///
    /// ```
    /// # #![allow(deprecated)]
    /// use legalis_core::simd_eval::{SimdEvaluator, BatchEvaluationContext};
    /// use legalis_core::{Condition, ComparisonOp};
    ///
    /// let context = BatchEvaluationContext::new(vec![25, 30, 35], vec![40000, 50000, 60000]);
    /// let condition = Condition::income(ComparisonOp::LessThan, 50000);
    /// let results = SimdEvaluator::new().evaluate_batch_income(&context, &condition);
    /// assert_eq!(results, vec![true, false, false]);
    /// ```
    #[deprecated(
        since = "0.1.7",
        note = "use try_evaluate_batch: a condition that is not Income gives an empty vector here"
    )]
    pub fn evaluate_batch_income(
        &self,
        context: &BatchEvaluationContext,
        condition: &Condition,
    ) -> Vec<bool> {
        if let Condition::Income { operator, value } = condition {
            self.compare_u64_batch(&context.incomes, *operator, *value)
        } else {
            Vec::new()
        }
    }

    /// Evaluates `condition` for every entity of the batch on the SIMD path.
    ///
    /// Supported: `Age` and `Income` comparisons and `And` / `Or` / `Not`
    /// of supported conditions (every entity of a batch has an age and an
    /// income, so nothing is undecided).
    ///
    /// ```
    /// use legalis_core::simd_eval::{SimdEvaluator, BatchEvaluationContext, SimdError};
    /// use legalis_core::{Condition, ComparisonOp};
    ///
    /// let context = BatchEvaluationContext::new(vec![17, 40], vec![10, 90_000]);
    /// let evaluator = SimdEvaluator::new();
    /// let minors = Condition::Not(Box::new(Condition::age(ComparisonOp::GreaterOrEqual, 18)));
    /// assert_eq!(evaluator.try_evaluate_batch(&context, &minors)?, vec![true, false]);
    /// assert!(matches!(
    ///     evaluator.try_evaluate_batch(&context, &Condition::has_attribute("x")),
    ///     Err(SimdError::UnsupportedCondition(_))
    /// ));
    /// # Ok::<(), SimdError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`SimdError::UnsupportedCondition`] for any other condition kind;
    /// [`SimdError::LengthMismatch`] when the context's age and income
    /// columns differ in length.
    pub fn try_evaluate_batch(
        &self,
        context: &BatchEvaluationContext,
        condition: &Condition,
    ) -> Result<Vec<bool>, SimdError> {
        Ok(self.try_evaluate_batch_mask(context, condition)?.to_bools())
    }

    /// [`Self::try_evaluate_batch`] as a packed bit mask.
    ///
    /// # Errors
    ///
    /// As [`Self::try_evaluate_batch`].
    pub fn try_evaluate_batch_mask(
        &self,
        context: &BatchEvaluationContext,
        condition: &Condition,
    ) -> Result<PackedMask, SimdError> {
        if context.ages.len() != context.incomes.len() {
            return Err(SimdError::LengthMismatch {
                expected: context.ages.len(),
                actual: context.incomes.len(),
            });
        }
        self.mask_of(context, condition, 0)
    }

    fn mask_of(
        &self,
        context: &BatchEvaluationContext,
        condition: &Condition,
        depth: usize,
    ) -> Result<PackedMask, SimdError> {
        const MAX_DEPTH: usize = crate::MAX_CONDITION_DEPTH;
        if depth > MAX_DEPTH {
            return Err(SimdError::UnsupportedCondition(format!(
                "nesting deeper than {MAX_DEPTH}"
            )));
        }
        match condition {
            Condition::Age { operator, value } => {
                Ok(compare_u32_mask(&context.ages, *operator, *value))
            }
            Condition::Income { operator, value } => {
                Ok(compare_u64_mask(&context.incomes, *operator, *value))
            }
            Condition::And(a, b) => {
                self.mask_of(context, a, depth + 1)?
                    .and(&self.mask_of(context, b, depth + 1)?)
            }
            Condition::Or(a, b) => {
                self.mask_of(context, a, depth + 1)?
                    .or(&self.mask_of(context, b, depth + 1)?)
            }
            Condition::Not(a) => Ok(self.mask_of(context, a, depth + 1)?.not()),
            other => Err(SimdError::UnsupportedCondition(other.to_string())),
        }
    }

    /// Compares every value with `threshold` on `u32x8` vectors.
    fn compare_u32_batch(
        &self,
        values: &[u32],
        operator: ComparisonOp,
        threshold: u32,
    ) -> Vec<bool> {
        compare_u32_mask(values, operator, threshold).to_bools()
    }

    /// Compares every value with `threshold` on `u64x4` vectors.
    fn compare_u64_batch(
        &self,
        values: &[u64],
        operator: ComparisonOp,
        threshold: u64,
    ) -> Vec<bool> {
        compare_u64_mask(values, operator, threshold).to_bools()
    }

    /// Performs vectorized AND operation on boolean arrays.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::simd_eval::SimdEvaluator;
    ///
    /// let evaluator = SimdEvaluator::new();
    /// let a = vec![true, true, false, false];
    /// let b = vec![true, false, true, false];
    /// let result = evaluator.vectorized_and(&a, &b);
    ///
    /// assert_eq!(result, vec![true, false, false, false]);
    /// ```
    ///
    /// # Panics
    ///
    /// When the slices differ in length; see [`Self::try_vectorized_and`].
    pub fn vectorized_and(&self, a: &[bool], b: &[bool]) -> Vec<bool> {
        assert_eq!(a.len(), b.len(), "Arrays must have same length");
        a.iter().zip(b.iter()).map(|(&x, &y)| x && y).collect()
    }

    /// Performs vectorized OR operation on boolean arrays.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::simd_eval::SimdEvaluator;
    ///
    /// let evaluator = SimdEvaluator::new();
    /// let a = vec![true, true, false, false];
    /// let b = vec![true, false, true, false];
    /// let result = evaluator.vectorized_or(&a, &b);
    ///
    /// assert_eq!(result, vec![true, true, true, false]);
    /// ```
    ///
    /// # Panics
    ///
    /// When the slices differ in length; see [`Self::try_vectorized_or`].
    pub fn vectorized_or(&self, a: &[bool], b: &[bool]) -> Vec<bool> {
        assert_eq!(a.len(), b.len(), "Arrays must have same length");
        a.iter().zip(b.iter()).map(|(&x, &y)| x || y).collect()
    }

    /// [`Self::vectorized_and`] without the panic.
    ///
    /// # Errors
    ///
    /// [`SimdError::LengthMismatch`] when the slices differ in length.
    pub fn try_vectorized_and(&self, a: &[bool], b: &[bool]) -> Result<Vec<bool>, SimdError> {
        if a.len() != b.len() {
            return Err(SimdError::LengthMismatch {
                expected: a.len(),
                actual: b.len(),
            });
        }
        Ok(a.iter().zip(b).map(|(&x, &y)| x && y).collect())
    }

    /// [`Self::vectorized_or`] without the panic.
    ///
    /// # Errors
    ///
    /// [`SimdError::LengthMismatch`] when the slices differ in length.
    pub fn try_vectorized_or(&self, a: &[bool], b: &[bool]) -> Result<Vec<bool>, SimdError> {
        if a.len() != b.len() {
            return Err(SimdError::LengthMismatch {
                expected: a.len(),
                actual: b.len(),
            });
        }
        Ok(a.iter().zip(b).map(|(&x, &y)| x || y).collect())
    }

    /// Performs vectorized NOT operation on a boolean array.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::simd_eval::SimdEvaluator;
    ///
    /// let evaluator = SimdEvaluator::new();
    /// let a = vec![true, false, true, false];
    /// let result = evaluator.vectorized_not(&a);
    ///
    /// assert_eq!(result, vec![false, true, false, true]);
    /// ```
    pub fn vectorized_not(&self, a: &[bool]) -> Vec<bool> {
        a.iter().map(|&x| !x).collect()
    }

    /// Counts the number of true values in a boolean array (a plain loop;
    /// [`PackedMask::count_ones`] counts packed bits).
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::simd_eval::SimdEvaluator;
    ///
    /// let evaluator = SimdEvaluator::new();
    /// let results = vec![true, false, true, true, false];
    /// let count = evaluator.count_satisfied(&results);
    ///
    /// assert_eq!(count, 3);
    /// ```
    pub fn count_satisfied(&self, results: &[bool]) -> usize {
        results.iter().filter(|&&x| x).count()
    }

    /// Computes the satisfaction rate (percentage of true values).
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::simd_eval::SimdEvaluator;
    ///
    /// let evaluator = SimdEvaluator::new();
    /// let results = vec![true, false, true, true];
    /// let rate = evaluator.satisfaction_rate(&results);
    ///
    /// assert!((rate - 0.75).abs() < 0.001);
    /// ```
    pub fn satisfaction_rate(&self, results: &[bool]) -> f64 {
        if results.is_empty() {
            return 0.0;
        }
        self.count_satisfied(results) as f64 / results.len() as f64
    }
}

impl Default for SimdEvaluator {
    fn default() -> Self {
        Self::new()
    }
}

/// Why a batch could not be evaluated on the SIMD path.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SimdError {
    /// A condition kind the batch evaluator does not evaluate.
    #[error("condition not supported by the batch evaluator: {0}")]
    UnsupportedCondition(String),
    /// Two columns or masks of different lengths.
    #[error("length mismatch: expected {expected}, found {actual}")]
    LengthMismatch {
        /// The length of the first operand.
        expected: usize,
        /// The length of the other.
        actual: usize,
    },
}

/// A batch of booleans packed into bits (bit `i % 64` of word `i / 64`),
/// combined with SIMD instructions four words at a time. Bits past `len`
/// are always zero.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PackedMask {
    words: Vec<u64>,
    len: usize,
}

impl PackedMask {
    /// A mask of `len` false values.
    #[must_use]
    pub fn zeros(len: usize) -> Self {
        Self {
            words: vec![0; len.div_ceil(64)],
            len,
        }
    }

    /// Packs a `bool` slice.
    #[must_use]
    pub fn from_bools(values: &[bool]) -> Self {
        let mut mask = Self::zeros(values.len());
        for (i, &v) in values.iter().enumerate() {
            if v {
                mask.words[i / 64] |= 1 << (i % 64);
            }
        }
        mask
    }

    /// Unpacks into a `bool` vector.
    #[must_use]
    pub fn to_bools(&self) -> Vec<bool> {
        (0..self.len)
            .map(|i| self.words[i / 64] >> (i % 64) & 1 == 1)
            .collect()
    }

    /// Number of values.
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the mask holds no values.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The value at `index`, if in range.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<bool> {
        (index < self.len).then(|| self.words[index / 64] >> (index % 64) & 1 == 1)
    }

    /// Number of true values (population count).
    #[must_use]
    pub fn count_ones(&self) -> usize {
        self.words.iter().map(|w| w.count_ones() as usize).sum()
    }

    /// Element-wise AND.
    ///
    /// # Errors
    ///
    /// [`SimdError::LengthMismatch`] for masks of different lengths.
    pub fn and(&self, other: &Self) -> Result<Self, SimdError> {
        self.combine(other, |a, b| a & b)
    }

    /// Element-wise OR.
    ///
    /// # Errors
    ///
    /// [`SimdError::LengthMismatch`] for masks of different lengths.
    pub fn or(&self, other: &Self) -> Result<Self, SimdError> {
        self.combine(other, |a, b| a | b)
    }

    /// Element-wise NOT.
    #[must_use]
    pub fn not(&self) -> Self {
        let ones = u64x4::splat(u64::MAX);
        let mut words = Vec::with_capacity(self.words.len());
        let chunks = self.words.chunks_exact(4);
        let tail = chunks.remainder();
        for chunk in chunks {
            let v = u64x4::from(chunk);
            words.extend_from_slice(&(v ^ ones).to_array());
        }
        words.extend(tail.iter().map(|w| !w));
        let mut mask = Self {
            words,
            len: self.len,
        };
        mask.clear_tail();
        mask
    }

    fn combine(&self, other: &Self, op: impl Fn(u64x4, u64x4) -> u64x4) -> Result<Self, SimdError> {
        if self.len != other.len {
            return Err(SimdError::LengthMismatch {
                expected: self.len,
                actual: other.len,
            });
        }
        let mut words = Vec::with_capacity(self.words.len());
        let a = self.words.chunks_exact(4);
        let b = other.words.chunks_exact(4);
        let (ta, tb) = (a.remainder(), b.remainder());
        for (x, y) in a.zip(b) {
            words.extend_from_slice(&op(u64x4::from(x), u64x4::from(y)).to_array());
        }
        for (x, y) in ta.iter().zip(tb) {
            let lane = op(u64x4::splat(*x), u64x4::splat(*y)).to_array();
            words.push(lane[0]);
        }
        Ok(Self {
            words,
            len: self.len,
        })
    }

    fn clear_tail(&mut self) {
        let used = self.len % 64;
        if used != 0
            && let Some(last) = self.words.last_mut()
        {
            *last &= (1u64 << used) - 1;
        }
    }

    /// Sets the bits of `bits` (one per lane, lane 0 lowest) for `lanes`
    /// values starting at `start`.
    fn put_lanes(&mut self, start: usize, bits: u32, lanes: usize) {
        for lane in 0..lanes {
            if bits >> lane & 1 == 1 {
                let i = start + lane;
                self.words[i / 64] |= 1 << (i % 64);
            }
        }
    }
}

/// `values[i] op threshold` for every `i`, eight lanes at a time.
fn compare_u32_mask(values: &[u32], operator: ComparisonOp, threshold: u32) -> PackedMask {
    let mut mask = PackedMask::zeros(values.len());
    let t = u32x8::splat(threshold);
    let chunks = values.chunks_exact(8);
    let tail = chunks.remainder();
    let mut start = 0;
    for chunk in chunks {
        let v = u32x8::from(chunk);
        let lanes = match operator {
            ComparisonOp::Equal => v.simd_eq(t),
            ComparisonOp::NotEqual => v.simd_ne(t),
            ComparisonOp::GreaterThan => v.simd_gt(t),
            ComparisonOp::GreaterOrEqual => v.simd_ge(t),
            ComparisonOp::LessThan => v.simd_lt(t),
            ComparisonOp::LessOrEqual => v.simd_le(t),
        };
        mask.put_lanes(start, lanes.to_bitmask(), 8);
        start += 8;
    }
    for (k, &v) in tail.iter().enumerate() {
        if operator.compare_u32(v, threshold) {
            mask.put_lanes(start + k, 1, 1);
        }
    }
    mask
}

/// `values[i] op threshold` for every `i`, four lanes at a time.
fn compare_u64_mask(values: &[u64], operator: ComparisonOp, threshold: u64) -> PackedMask {
    let mut mask = PackedMask::zeros(values.len());
    let t = u64x4::splat(threshold);
    let chunks = values.chunks_exact(4);
    let tail = chunks.remainder();
    let mut start = 0;
    for chunk in chunks {
        let v = u64x4::from(chunk);
        let lanes = match operator {
            ComparisonOp::Equal => v.simd_eq(t),
            ComparisonOp::NotEqual => v.simd_ne(t),
            ComparisonOp::GreaterThan => v.simd_gt(t),
            ComparisonOp::GreaterOrEqual => v.simd_ge(t),
            ComparisonOp::LessThan => v.simd_lt(t),
            ComparisonOp::LessOrEqual => v.simd_le(t),
        };
        mask.put_lanes(start, lanes.to_bitmask(), 4);
        start += 4;
    }
    for (k, &v) in tail.iter().enumerate() {
        if operator.compare_u64(v, threshold) {
            mask.put_lanes(start + k, 1, 1);
        }
    }
    mask
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn test_batch_context_creation() {
        let context = BatchEvaluationContext::new(vec![18, 25, 30], vec![40000, 50000, 60000]);
        assert_eq!(context.len(), 3);
        assert!(!context.is_empty());
    }

    #[test]
    fn test_batch_age_evaluation() {
        let context = BatchEvaluationContext::new(vec![17, 18, 25, 30, 16], vec![0, 0, 0, 0, 0]);

        let condition = Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        };

        let evaluator = SimdEvaluator::new();
        let results = evaluator.try_evaluate_batch(&context, &condition);

        assert_eq!(results, Ok(vec![false, true, true, true, false]));
    }

    #[test]
    fn test_batch_income_evaluation() {
        let context = BatchEvaluationContext::new(vec![25, 30, 35], vec![40000, 50000, 60000]);

        let condition = Condition::Income {
            operator: ComparisonOp::LessThan,
            value: 50000,
        };

        let evaluator = SimdEvaluator::new();
        let results = evaluator.try_evaluate_batch(&context, &condition);

        assert_eq!(results, Ok(vec![true, false, false]));
    }

    #[test]
    fn test_vectorized_and() {
        let evaluator = SimdEvaluator::new();
        let a = vec![true, true, false, false];
        let b = vec![true, false, true, false];
        let result = evaluator.vectorized_and(&a, &b);
        assert_eq!(result, vec![true, false, false, false]);
    }

    #[test]
    fn test_vectorized_or() {
        let evaluator = SimdEvaluator::new();
        let a = vec![true, true, false, false];
        let b = vec![true, false, true, false];
        let result = evaluator.vectorized_or(&a, &b);
        assert_eq!(result, vec![true, true, true, false]);
    }

    #[test]
    fn test_vectorized_not() {
        let evaluator = SimdEvaluator::new();
        let a = vec![true, false, true, false];
        let result = evaluator.vectorized_not(&a);
        assert_eq!(result, vec![false, true, false, true]);
    }

    #[test]
    fn test_count_satisfied() {
        let evaluator = SimdEvaluator::new();
        let results = vec![true, false, true, true, false];
        assert_eq!(evaluator.count_satisfied(&results), 3);
    }

    #[test]
    fn test_satisfaction_rate() {
        let evaluator = SimdEvaluator::new();
        let results = vec![true, false, true, true];
        let rate = evaluator.satisfaction_rate(&results);
        assert!((rate - 0.75).abs() < 0.001);
    }

    fn ops() -> impl Strategy<Value = ComparisonOp> {
        prop::sample::select(vec![
            ComparisonOp::Equal,
            ComparisonOp::NotEqual,
            ComparisonOp::GreaterThan,
            ComparisonOp::GreaterOrEqual,
            ComparisonOp::LessThan,
            ComparisonOp::LessOrEqual,
        ])
    }

    /// Values near the threshold and at the ends of the range, where a
    /// signed comparison of unsigned lanes would go wrong.
    fn u32_values(t: u32) -> impl Strategy<Value = Vec<u32>> {
        prop::collection::vec(
            prop_oneof![
                any::<u32>(),
                Just(0u32),
                Just(u32::MAX),
                Just(1u32 << 31),
                Just(t),
                Just(t.wrapping_add(1)),
                Just(t.wrapping_sub(1)),
            ],
            0..70,
        )
    }

    fn u64_values(t: u64) -> impl Strategy<Value = Vec<u64>> {
        prop::collection::vec(
            prop_oneof![
                any::<u64>(),
                Just(0u64),
                Just(u64::MAX),
                Just(1u64 << 63),
                Just(t),
                Just(t.wrapping_add(1)),
                Just(t.wrapping_sub(1)),
            ],
            0..70,
        )
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        #[test]
        fn u32_lanes_agree_with_scalar(
            (t, values) in any::<u32>().prop_flat_map(|t| (Just(t), u32_values(t))),
            op in ops(),
        ) {
            let simd = compare_u32_mask(&values, op, t).to_bools();
            let scalar: Vec<bool> = values.iter().map(|&v| op.compare_u32(v, t)).collect();
            prop_assert_eq!(simd, scalar);
        }

        #[test]
        fn u64_lanes_agree_with_scalar(
            (t, values) in any::<u64>().prop_flat_map(|t| (Just(t), u64_values(t))),
            op in ops(),
        ) {
            let simd = compare_u64_mask(&values, op, t).to_bools();
            let scalar: Vec<bool> = values.iter().map(|&v| op.compare_u64(v, t)).collect();
            prop_assert_eq!(simd, scalar);
        }

        #[test]
        fn packed_boolean_operations_agree_with_scalar(
            pairs in prop::collection::vec(any::<(bool, bool)>(), 0..300),
        ) {
            let a: Vec<bool> = pairs.iter().map(|p| p.0).collect();
            let b: Vec<bool> = pairs.iter().map(|p| p.1).collect();
            let (pa, pb) = (PackedMask::from_bools(&a), PackedMask::from_bools(&b));
            let and: Vec<bool> = pairs.iter().map(|p| p.0 && p.1).collect();
            let or: Vec<bool> = pairs.iter().map(|p| p.0 || p.1).collect();
            let not: Vec<bool> = a.iter().map(|x| !x).collect();
            prop_assert_eq!(pa.and(&pb).map(|m| m.to_bools()), Ok(and));
            prop_assert_eq!(pa.or(&pb).map(|m| m.to_bools()), Ok(or));
            prop_assert_eq!(pa.not().to_bools(), not.clone());
            prop_assert_eq!(pa.not().count_ones(), not.iter().filter(|x| **x).count());
        }
    }

    #[test]
    fn unsupported_conditions_and_mismatched_lengths_are_errors() {
        let context = BatchEvaluationContext::new(vec![20, 30], vec![1, 2]);
        let evaluator = SimdEvaluator::new();
        // 0.1.6 answered all-false for a condition of another kind.
        assert!(matches!(
            evaluator.try_evaluate_batch(&context, &Condition::has_attribute("x")),
            Err(SimdError::UnsupportedCondition(_))
        ));
        let mut broken = context.clone();
        broken.incomes.push(3);
        assert!(matches!(
            evaluator.try_evaluate_batch(&broken, &Condition::age(ComparisonOp::Equal, 1)),
            Err(SimdError::LengthMismatch { .. })
        ));
        assert!(PackedMask::zeros(3).and(&PackedMask::zeros(4)).is_err());
    }

    #[test]
    #[allow(deprecated)]
    fn deprecated_entry_points_still_compare() {
        let context = BatchEvaluationContext::new(vec![17, 18], vec![5, 50]);
        let evaluator = SimdEvaluator::new();
        let age = Condition::age(ComparisonOp::GreaterOrEqual, 18);
        let income = Condition::income(ComparisonOp::GreaterThan, 10);
        assert_eq!(
            evaluator.evaluate_batch_age(&context, &age),
            vec![false, true]
        );
        assert_eq!(
            evaluator.evaluate_batch_income(&context, &income),
            vec![false, true]
        );
    }
}
