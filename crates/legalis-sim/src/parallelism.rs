//! Host parallelism helper.
//!
//! One place that answers "how many CPU threads should a parallel step use by
//! default", using only the standard library.

use std::num::NonZeroUsize;

/// Default number of worker threads: the host's available parallelism, or 1
/// when the platform cannot report it.
pub(crate) fn available_cpus() -> usize {
    std::thread::available_parallelism()
        .map(NonZeroUsize::get)
        .unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn available_cpus_is_at_least_one() {
        assert!(available_cpus() >= 1);
    }

    #[test]
    fn available_cpus_matches_std_when_known() {
        if let Ok(n) = std::thread::available_parallelism() {
            assert_eq!(available_cpus(), n.get());
        }
    }
}
