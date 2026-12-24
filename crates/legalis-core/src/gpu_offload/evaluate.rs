//! Batch evaluation through a [`GpuBackend`], with the CPU path that is used
//! when no device is attached.

use super::{GpuBackend, GpuBatchData, GpuBatchEvaluator, GpuError};
use crate::backend::BackendError;
use crate::{Condition, DurationUnit, EvaluationContext, RegionType, RelationshipType};

/// Errors of [`GpuBatchEvaluator::evaluate_batch`] and
/// [`GpuBatchEvaluator::evaluate_batch_on_gpu`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GpuEvalError {
    /// No GPU back end is attached (or it reports no device). This crate
    /// cannot drive a GPU driver itself; see the module documentation.
    #[error(transparent)]
    Backend(#[from] BackendError),
    /// The back end failed.
    #[error("GPU back end failed: {0}")]
    Gpu(GpuError),
    /// The back end returned a result of the wrong length.
    #[error("GPU back end returned {got} results for a batch of {expected}")]
    ResultLength {
        /// Entities in the batch.
        expected: usize,
        /// Results returned.
        got: usize,
    },
    /// The condition uses facts that a [`GpuBatchData`] does not carry
    /// (anything but age and income), so it cannot be decided per entity.
    #[error("condition cannot be evaluated over a batch of ages and incomes: {0}")]
    UnsupportedCondition(String),
    /// The batch is malformed (lengths disagree).
    #[error("invalid batch: {0}")]
    InvalidBatch(String),
}

/// A monotonic nanosecond counter for the timing statistics.
pub trait Stopwatch: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe {
    /// Nanoseconds since an arbitrary fixed origin; never decreases.
    fn now_ns(&self) -> u64;
}

/// [`Stopwatch`] over [`std::time::Instant`].
#[derive(Debug, Clone, Copy)]
pub struct MonotonicStopwatch {
    origin: std::time::Instant,
}

impl MonotonicStopwatch {
    /// A stopwatch whose origin is now.
    pub fn new() -> Self {
        Self {
            origin: std::time::Instant::now(),
        }
    }
}

impl Default for MonotonicStopwatch {
    fn default() -> Self {
        Self::new()
    }
}

impl Stopwatch for MonotonicStopwatch {
    fn now_ns(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }
}

/// The deepest nesting the batch paths accept.
const MAX_BATCH_CONDITION_DEPTH: usize = crate::MAX_CONDITION_DEPTH;

/// Checks that `condition` only uses age and income, the facts of a batch.
pub(super) fn check_batch_condition(
    condition: &Condition,
    depth: usize,
) -> Result<(), GpuEvalError> {
    if depth > MAX_BATCH_CONDITION_DEPTH {
        return Err(GpuEvalError::UnsupportedCondition(format!(
            "nesting deeper than {}",
            MAX_BATCH_CONDITION_DEPTH
        )));
    }
    match condition {
        Condition::Age { .. } | Condition::Income { .. } => Ok(()),
        Condition::And(a, b) | Condition::Or(a, b) => {
            check_batch_condition(a, depth + 1)?;
            check_batch_condition(b, depth + 1)
        }
        Condition::Not(a) => check_batch_condition(a, depth + 1),
        other => Err(GpuEvalError::UnsupportedCondition(format!(
            "{} (a batch carries only ages and incomes; its attributes have no names)",
            kind_name(other)
        ))),
    }
}

fn kind_name(c: &Condition) -> String {
    let debug = format!("{c:?}");
    debug
        .split(|ch: char| !ch.is_alphanumeric())
        .next()
        .unwrap_or("condition")
        .to_string()
}

/// One entity of a batch as an [`EvaluationContext`]: age and income only.
struct EntityRow {
    age: u32,
    income: u64,
}

impl EvaluationContext for EntityRow {
    fn get_attribute(&self, _key: &str) -> Option<String> {
        None
    }
    fn get_age(&self) -> Option<u32> {
        Some(self.age)
    }
    fn get_income(&self) -> Option<u64> {
        Some(self.income)
    }
    fn get_current_date(&self) -> Option<chrono::NaiveDate> {
        None
    }
    fn check_geographic(&self, _region_type: RegionType, _region_id: &str) -> bool {
        false
    }
    fn check_relationship(
        &self,
        _relationship_type: RelationshipType,
        _target_id: Option<&str>,
    ) -> bool {
        false
    }
    fn get_residency_months(&self) -> Option<u32> {
        None
    }
    fn get_duration(&self, _unit: DurationUnit) -> Option<u32> {
        None
    }
    fn get_percentage(&self, _context: &str) -> Option<u32> {
        None
    }
    fn evaluate_formula(&self, _formula: &str) -> Option<f64> {
        None
    }
}

/// Evaluates `condition` for every entity with [`Condition::evaluate`].
pub(super) fn evaluate_on_cpu(
    condition: &Condition,
    data: &GpuBatchData,
) -> Result<Vec<bool>, GpuEvalError> {
    check_batch_condition(condition, 0)?;
    data.ages
        .iter()
        .zip(&data.incomes)
        .map(|(&age, &income)| {
            condition
                .evaluate(&EntityRow { age, income })
                .map_err(|e| GpuEvalError::UnsupportedCondition(e.to_string()))
        })
        .collect()
}

pub(super) fn check_batch(data: &GpuBatchData) -> Result<(), GpuEvalError> {
    if data.ages.len() != data.incomes.len() || data.count != data.ages.len() {
        return Err(GpuEvalError::InvalidBatch(format!(
            "{} ages, {} incomes, count {}",
            data.ages.len(),
            data.incomes.len(),
            data.count
        )));
    }
    Ok(())
}

/// Whether a back-end error means "no usable device", after which the CPU
/// path is taken.
fn is_device_unusable(err: &GpuError) -> bool {
    matches!(
        err,
        GpuError::DeviceNotAvailable | GpuError::OutOfMemory | GpuError::UnsupportedOperation(_)
    )
}

impl GpuBatchEvaluator {
    /// Runs `condition` on the attached back end; `None` when the CPU path
    /// must be taken instead.
    fn try_backend(
        &mut self,
        condition: &Condition,
        data: &GpuBatchData,
    ) -> Option<Result<Vec<bool>, GpuEvalError>> {
        let backend: &mut Box<dyn GpuBackend> = self.backend.as_mut()?;
        if !backend.is_available() {
            return None;
        }
        let start = self.stopwatch.now_ns();
        let outcome = backend.evaluate_batch_gpu(condition, data);
        let elapsed = self.stopwatch.now_ns().saturating_sub(start);
        match outcome {
            Err(e) if is_device_unusable(&e) => None,
            Err(e) => Some(Err(GpuEvalError::Gpu(e))),
            Ok(results) => {
                self.stats.kernel_launches += 1;
                self.stats.gpu_time_ns = self.stats.gpu_time_ns.saturating_add(elapsed);
                self.stats.bytes_to_gpu = self
                    .stats
                    .bytes_to_gpu
                    .saturating_add(data.memory_size() as u64);
                if results.len() != data.len() {
                    return Some(Err(GpuEvalError::ResultLength {
                        expected: data.len(),
                        got: results.len(),
                    }));
                }
                self.stats.bytes_from_gpu = self
                    .stats
                    .bytes_from_gpu
                    .saturating_add((results.len() * std::mem::size_of::<bool>()) as u64);
                self.stats.total_evaluations += 1;
                Some(Ok(results))
            }
        }
    }

    /// Evaluates `condition` for every entity of `data`: on the attached
    /// GPU back end when it reports a device, otherwise (no back end, no
    /// device, out of memory, or an operation the back end does not
    /// support) on the CPU with [`Condition::evaluate`].
    ///
    /// The CPU path decides conditions over age and income (`Age`,
    /// `Income`, `And`, `Or`, `Not`); [`GpuBatchData::attributes`] has no
    /// attribute names, so attribute conditions are refused.
    ///
    /// Statistics: every successful call adds one to `total_evaluations`;
    /// a CPU call adds one to `cpu_fallbacks` and its time to
    /// `cpu_time_ns`; a GPU call adds one kernel launch, its time and the
    /// bytes of the batch and of the results.
    ///
    /// # Errors
    ///
    /// [`GpuEvalError::InvalidBatch`], [`GpuEvalError::UnsupportedCondition`]
    /// (CPU path), [`GpuEvalError::Gpu`] for other back-end failures and
    /// [`GpuEvalError::ResultLength`] when the back end returns a result of
    /// the wrong length (never passed on).
    pub fn evaluate_batch(
        &mut self,
        condition: &Condition,
        data: &GpuBatchData,
    ) -> Result<Vec<bool>, GpuEvalError> {
        check_batch(data)?;
        if let Some(outcome) = self.try_backend(condition, data) {
            return outcome;
        }
        let start = self.stopwatch.now_ns();
        let results = evaluate_on_cpu(condition, data)?;
        let elapsed = self.stopwatch.now_ns().saturating_sub(start);
        self.stats.cpu_fallbacks += 1;
        self.stats.total_evaluations += 1;
        self.stats.cpu_time_ns = self.stats.cpu_time_ns.saturating_add(elapsed);
        Ok(results)
    }

    /// Evaluates on the GPU back end only, without the CPU path.
    ///
    /// # Errors
    ///
    /// [`GpuEvalError::Backend`] with [`BackendError::Unsupported`] when no
    /// back end is attached or it reports no device: this Pure Rust crate
    /// cannot drive CUDA, OpenCL, Vulkan or WebGPU itself, and an
    /// application supplies a [`GpuBackend`] for that. Otherwise as
    /// [`GpuBatchEvaluator::evaluate_batch`].
    pub fn evaluate_batch_on_gpu(
        &mut self,
        condition: &Condition,
        data: &GpuBatchData,
    ) -> Result<Vec<bool>, GpuEvalError> {
        check_batch(data)?;
        match self.try_backend(condition, data) {
            Some(outcome) => outcome,
            None => Err(GpuEvalError::Backend(BackendError::unsupported(
                match &self.backend {
                    None => "GPU device: no GpuBackend attached (this crate drives no GPU driver)",
                    Some(_) => "GPU device: the attached GpuBackend reports no usable device",
                },
            ))),
        }
    }
}
