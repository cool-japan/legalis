//! Back ends for the part of a diff that compares elements with each other.
//!
//! Comparing many statutes spends its time on one question: which
//! preconditions of a pair are equal? A [`ComputeBackend`] answers it with
//! equality classes. The changes, the impact and their order are derived from
//! the classes by the code [`crate::diff`] uses, so every back end that
//! answers correctly gives the same diffs, and [`diff_batch`] checks every
//! equality it was told before it relies on it. An equality that a back end does
//! not report is not noticed: the diff then shows a change that is none.
//!
//! [`CpuBackend`] is the implementation of this crate. A GPU needs a device
//! driver, which is not Pure Rust: [`backend`] refuses the request with
//! [`ServiceError::Unsupported`] instead of computing on the CPU under the
//! name of a GPU. An application with a driver implements [`ComputeBackend`]
//! and passes it to [`diff_batch`] or attaches it to a
//! [`crate::gpu::GpuDiffEngine`].
//!
//! ```
//! use legalis_core::{Effect, EffectType, Statute};
//! use legalis_diff::compute::{ComputeTarget, backend, diff_batch};
//!
//! let old = Statute::new("s", "Old", Effect::new(EffectType::Grant, "x"));
//! let mut new = old.clone();
//! new.title = "New".to_string();
//!
//! let cpu = backend(ComputeTarget::Cpu)?;
//! let diffs = diff_batch(cpu.as_ref(), &[(&old, &new)])?;
//! assert_eq!(diffs[0].changes.len(), 1);
//!
//! let gpu = backend(ComputeTarget::Gpu);
//! assert!(gpu.is_err_and(|err| err.is_unsupported()));
//! # Ok::<(), legalis_diff::service_error::ServiceError>(())
//! ```

use crate::alignment::classes_of;
use crate::service_error::{ServiceError, ServiceResult};
use crate::{DiffError, StatuteDiff};
use legalis_core::{Condition, Statute};
use rayon::prelude::*;
use std::panic::{RefUnwindSafe, UnwindSafe};

/// Two lists of preconditions: the old one and the new one.
pub type PreconditionPair<'a> = (&'a [Condition], &'a [Condition]);

/// Where the comparisons run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ComputeTarget {
    /// The processor, on all cores.
    Cpu,
    /// A graphics processor.
    Gpu,
}

/// Compares preconditions.
pub trait ComputeBackend: Send + Sync + UnwindSafe + RefUnwindSafe {
    /// The device the work runs on, for reports.
    fn device(&self) -> String;

    /// For every pair, the equality class of each element of the old list
    /// followed by those of the new list: the position (in that joined list)
    /// of the first element equal to it.
    ///
    /// # Errors
    ///
    /// Whatever keeps the device from answering. A back end must not answer
    /// from another device than the one it names.
    fn equality_classes(&self, pairs: &[PreconditionPair<'_>]) -> ServiceResult<Vec<Vec<u32>>>;
}

/// Compares on the processor, on all cores.
#[derive(Debug, Clone, Copy, Default)]
pub struct CpuBackend;

impl ComputeBackend for CpuBackend {
    fn device(&self) -> String {
        "cpu".to_string()
    }

    fn equality_classes(&self, pairs: &[PreconditionPair<'_>]) -> ServiceResult<Vec<Vec<u32>>> {
        Ok(pairs
            .par_iter()
            .map(|(old, new)| classes_of(old, new))
            .collect())
    }
}

/// The back end of this build for a target.
///
/// # Errors
///
/// [`ServiceError::Unsupported`] for [`ComputeTarget::Gpu`].
pub fn backend(target: ComputeTarget) -> ServiceResult<Box<dyn ComputeBackend>> {
    match target {
        ComputeTarget::Cpu => Ok(Box::new(CpuBackend)),
        ComputeTarget::Gpu => Err(ServiceError::unsupported(
            "a GPU needs a device driver that is not Pure Rust; implement \
             legalis_diff::compute::ComputeBackend for it, or use ComputeTarget::Cpu",
        )),
    }
}

/// Computes the diffs of many pairs, in the order of the pairs.
///
/// # Errors
///
/// - [`DiffError::IdMismatch`] (in [`ServiceError::Diff`]) for the first pair
///   whose ids differ; no diff is computed then.
/// - The error of the back end.
/// - [`ServiceError::Integrity`] when the back end answers for a different
///   number of elements, or calls two elements equal that are not.
pub fn diff_batch(
    backend: &dyn ComputeBackend,
    pairs: &[(&Statute, &Statute)],
) -> ServiceResult<Vec<StatuteDiff>> {
    if let Some((old, new)) = pairs.iter().find(|(old, new)| old.id != new.id) {
        return Err(DiffError::IdMismatch(old.id.clone(), new.id.clone()).into());
    }
    let lists: Vec<PreconditionPair<'_>> = pairs
        .iter()
        .map(|(old, new)| (old.preconditions.as_slice(), new.preconditions.as_slice()))
        .collect();
    let classes = backend.equality_classes(&lists)?;
    if classes.len() != pairs.len() {
        return Err(ServiceError::Integrity(format!(
            "{} answered for {} pairs instead of {}",
            backend.device(),
            classes.len(),
            pairs.len()
        )));
    }
    pairs
        .par_iter()
        .zip(&classes)
        .zip(&lists)
        .map(|(((old, new), classes), list)| {
            check(*list, classes).map_err(|reason| {
                ServiceError::Integrity(format!("{}: {reason}", backend.device()))
            })?;
            Ok(crate::diff_with(old, new, Some(classes)))
        })
        .collect()
}

fn check((old, new): PreconditionPair<'_>, classes: &[u32]) -> Result<(), String> {
    if classes.len() != old.len() + new.len() {
        return Err(format!(
            "{} classes for {} preconditions",
            classes.len(),
            old.len() + new.len()
        ));
    }
    let item = |at: usize| old.get(at).or_else(|| new.get(at - old.len()));
    for (at, class) in classes.iter().enumerate() {
        let first = *class as usize;
        // An element is in its own class even when it is not equal to itself
        // (it contains a NaN).
        if first != at && (first > at || item(first) != item(at)) {
            return Err(format!("preconditions {first} and {at} are not equal"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, Effect, EffectType};

    fn statute(ages: &[u32]) -> Statute {
        let mut statute = Statute::new("s", "S", Effect::new(EffectType::Grant, "x"));
        statute.preconditions = ages
            .iter()
            .map(|value| Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: *value,
            })
            .collect();
        statute
    }

    struct Fixed(Vec<Vec<u32>>);

    impl ComputeBackend for Fixed {
        fn device(&self) -> String {
            "fixed".to_string()
        }
        fn equality_classes(&self, _: &[PreconditionPair<'_>]) -> ServiceResult<Vec<Vec<u32>>> {
            Ok(self.0.clone())
        }
    }

    #[test]
    fn a_batch_equals_the_single_diffs() {
        let statutes: Vec<_> = (0..40u32)
            .map(|i| (statute(&[i, 7, 9]), statute(&[7, i + 1, 9, 9])))
            .collect();
        let pairs: Vec<_> = statutes.iter().map(|(a, b)| (a, b)).collect();
        let batch = diff_batch(&CpuBackend, &pairs).expect("batch");
        for ((old, new), got) in statutes.iter().zip(&batch) {
            let single = crate::diff(old, new).expect("single");
            assert_eq!(
                serde_json::to_value(&single).expect("json"),
                serde_json::to_value(got).expect("json")
            );
        }
    }

    #[test]
    fn a_wrong_answer_of_a_back_end_is_refused() {
        let (old, new) = (statute(&[1]), statute(&[2]));
        for answer in [
            vec![],
            vec![vec![0]],
            vec![vec![0, 0]],
            vec![vec![1, 1]],
            vec![vec![0, 9]],
        ] {
            let result = diff_batch(&Fixed(answer), &[(&old, &new)]);
            assert!(matches!(result, Err(ServiceError::Integrity(_))));
        }
        assert!(diff_batch(&Fixed(vec![vec![0, 1]]), &[(&old, &new)]).is_ok());
    }

    #[test]
    fn mismatched_ids_are_refused() {
        let old = statute(&[1]);
        let mut new = old.clone();
        new.id = "other".into();
        assert!(diff_batch(&CpuBackend, &[(&old, &new)]).is_err());
    }
}
