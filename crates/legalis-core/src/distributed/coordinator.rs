//! Scatter-gather over shards under one deadline.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::{CrossShardCoordinator, ShardId};

/// The outcome of [`CrossShardCoordinator::scatter_gather`]: every target
/// appears in exactly one of the three lists.
#[derive(Debug, Clone, PartialEq)]
pub struct ScatterGather<T> {
    /// The answers, in the order of the targets.
    pub responses: Vec<(ShardId, T)>,
    /// The targets whose query failed (returned an error, panicked, or
    /// could not be started), with the reason.
    pub failed: Vec<(ShardId, String)>,
    /// The targets that had not answered when the deadline passed.
    pub timed_out: Vec<ShardId>,
}

impl<T> ScatterGather<T> {
    /// Whether every target answered.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.failed.is_empty() && self.timed_out.is_empty()
    }
}

type Answer<T> = (usize, Result<Result<T, String>, String>);

impl CrossShardCoordinator {
    /// Runs one query per target, each on its own thread, and gathers the
    /// answers that arrive within [`CrossShardCoordinator::timeout`]
    /// milliseconds of the call.
    ///
    /// The call returns at the deadline at the latest, even when a query
    /// hangs: such a query is reported in `timed_out` and its thread is left
    /// to finish on its own (its answer is discarded), because a thread
    /// cannot be cancelled. A query that panics is reported in `failed`.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::distributed::{CrossShardCoordinator, ShardId};
    ///
    /// let coordinator = CrossShardCoordinator::with_timeout(1_000);
    /// let outcome = coordinator.scatter_gather(vec![
    ///     (ShardId::new(0), Box::new(|| Ok(2)) as Box<dyn FnOnce() -> Result<i32, String> + Send>),
    ///     (ShardId::new(1), Box::new(|| Err("shard down".to_string()))),
    /// ]);
    /// assert_eq!(outcome.responses, vec![(ShardId::new(0), 2)]);
    /// assert_eq!(outcome.failed, vec![(ShardId::new(1), "shard down".to_string())]);
    /// assert!(!outcome.is_complete());
    /// ```
    pub fn scatter_gather<T, F>(&self, targets: Vec<(ShardId, F)>) -> ScatterGather<T>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T, String> + Send + 'static,
    {
        let deadline = Instant::now() + Duration::from_millis(self.timeout());
        let (tx, rx) = mpsc::channel::<Answer<T>>();
        let mut ids = Vec::with_capacity(targets.len());
        let mut answers: Vec<Option<Result<T, String>>> = Vec::with_capacity(targets.len());
        for (index, (id, query)) in targets.into_iter().enumerate() {
            ids.push(id.clone());
            let tx = tx.clone();
            let spawned = std::thread::Builder::new()
                .name(format!("legalis-shard-{}", id.as_u32()))
                .spawn(move || {
                    let outcome = catch_unwind(AssertUnwindSafe(query))
                        .map_err(|_| "the shard query panicked".to_string());
                    // The coordinator may have returned already.
                    let _ = tx.send((index, outcome));
                });
            answers.push(match spawned {
                Ok(_) => None,
                Err(e) => Some(Err(format!("could not start the shard query: {e}"))),
            });
        }
        drop(tx);
        let mut waiting = answers.iter().filter(|a| a.is_none()).count();
        while waiting > 0 {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            match rx.recv_timeout(deadline - now) {
                Ok((index, outcome)) => {
                    if let Some(slot) = answers.get_mut(index)
                        && slot.is_none()
                    {
                        *slot = Some(outcome.and_then(|inner| inner));
                        waiting -= 1;
                    }
                }
                Err(_) => break,
            }
        }
        let mut result = ScatterGather {
            responses: Vec::new(),
            failed: Vec::new(),
            timed_out: Vec::new(),
        };
        for (id, answer) in ids.into_iter().zip(answers) {
            match answer {
                Some(Ok(value)) => result.responses.push((id, value)),
                Some(Err(reason)) => result.failed.push((id, reason)),
                None => result.timed_out.push(id),
            }
        }
        result
    }
}
