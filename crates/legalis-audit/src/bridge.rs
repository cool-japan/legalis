//! A dedicated worker thread that runs asynchronous operations for the
//! synchronous APIs of this crate.
//!
//! [`crate::storage::AuditStorage`] and most integration entry points are
//! synchronous, whereas the database drivers and network clients underneath
//! are asynchronous. Calling `Runtime::block_on` on the caller's thread
//! panics inside a Tokio context ("Cannot start a runtime from within a
//! runtime"), and `block_in_place` panics outside one and on a
//! current-thread runtime. A [`Worker`] instead owns one OS thread with its
//! own current-thread runtime and a state value that lives only on that
//! thread (a database connection, a client). Callers send it jobs over a
//! channel and wait for the answer:
//!
//! * [`Worker::call`] blocks the calling thread (never a runtime) until the
//!   job is done. It works from plain threads and from inside async code of
//!   any runtime flavour; inside async code it occupies the calling worker
//!   thread for the duration, so use it from `spawn_blocking` for long jobs.
//! * [`Worker::call_async`] awaits the answer without blocking.
//!
//! Jobs run one at a time in submission order, which serialises every use
//! of the state. Background tasks that the state spawns (a PostgreSQL
//! connection driver) run on the worker's runtime between and during jobs,
//! so they never depend on the caller's runtime being driven.
//!
//! Dropping the worker closes the channel; the thread finishes the jobs
//! already queued, drops the state on its own thread and exits, and the drop
//! waits for it.

use crate::{AuditError, AuditResult};
use std::future::Future;
use std::pin::Pin;
use std::thread::JoinHandle;

/// A future borrowing the worker's state.
pub(crate) type StateFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

type Job<S> = Box<dyn for<'a> FnOnce(&'a S) -> StateFuture<'a, ()> + Send>;

/// One OS thread with a current-thread runtime and a state value.
pub(crate) struct Worker<S: 'static> {
    name: String,
    sender: Option<tokio::sync::mpsc::UnboundedSender<Job<S>>>,
    thread: Option<JoinHandle<()>>,
}

impl<S: 'static> Worker<S> {
    /// Starts the thread and creates the state on it with `init`, blocking
    /// the calling thread until the state exists.
    ///
    /// # Errors
    ///
    /// The error of `init`, or [`AuditError::StorageError`] when the thread
    /// or its runtime cannot be started.
    pub(crate) fn start<I, F>(name: &str, init: I) -> AuditResult<Self>
    where
        I: FnOnce() -> F + Send + 'static,
        F: Future<Output = AuditResult<S>> + 'static,
    {
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<AuditResult<()>>(1);
        let worker = Self::spawn(name, init, move |r| {
            let _ = ready_tx.send(r);
        })?;
        let ready = ready_rx.recv().map_err(|_| worker.stopped());
        worker.finish_start(ready)
    }

    /// [`Worker::start`] that awaits the state instead of blocking.
    ///
    /// # Errors
    ///
    /// As [`Worker::start`].
    #[cfg_attr(not(feature = "postgres"), allow(dead_code))]
    pub(crate) async fn start_async<I, F>(name: &str, init: I) -> AuditResult<Self>
    where
        I: FnOnce() -> F + Send + 'static,
        F: Future<Output = AuditResult<S>> + 'static,
    {
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<AuditResult<()>>();
        let worker = Self::spawn(name, init, move |r| {
            let _ = ready_tx.send(r);
        })?;
        let ready = ready_rx.await.map_err(|_| worker.stopped());
        worker.finish_start(ready)
    }

    fn finish_start(mut self, ready: AuditResult<AuditResult<()>>) -> AuditResult<Self> {
        match ready {
            Ok(Ok(())) => Ok(self),
            Ok(Err(e)) | Err(e) => {
                self.shutdown();
                Err(e)
            }
        }
    }

    fn spawn<I, F, R>(name: &str, init: I, ready: R) -> AuditResult<Self>
    where
        I: FnOnce() -> F + Send + 'static,
        F: Future<Output = AuditResult<S>> + 'static,
        R: FnOnce(AuditResult<()>) + Send + 'static,
    {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<Job<S>>();
        let thread_name = name.to_string();
        let thread = std::thread::Builder::new()
            .name(thread_name.clone())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        ready(Err(AuditError::StorageError(format!(
                            "{thread_name}: cannot build the worker runtime: {e}"
                        ))));
                        return;
                    }
                };
                runtime.block_on(async move {
                    let state = match init().await {
                        Ok(state) => {
                            ready(Ok(()));
                            state
                        }
                        Err(e) => {
                            ready(Err(e));
                            return;
                        }
                    };
                    while let Some(job) = receiver.recv().await {
                        job(&state).await;
                    }
                    drop(state);
                });
            })
            .map_err(|e| {
                AuditError::StorageError(format!("{name}: cannot start the worker thread: {e}"))
            })?;
        Ok(Self {
            name: name.to_string(),
            sender: Some(sender),
            thread: Some(thread),
        })
    }

    fn stopped(&self) -> AuditError {
        AuditError::StorageError(format!("{}: the worker thread has stopped", self.name))
    }

    fn submit(&self, job: Job<S>) -> AuditResult<()> {
        match &self.sender {
            Some(sender) => sender.send(job).map_err(|_| self.stopped()),
            None => Err(self.stopped()),
        }
    }

    /// Runs `op` on the worker and blocks the calling thread until it is
    /// done. Never blocks or enters a Tokio runtime of the caller.
    pub(crate) fn call<T, Op>(&self, op: Op) -> AuditResult<T>
    where
        T: Send + 'static,
        Op: for<'a> FnOnce(&'a S) -> StateFuture<'a, AuditResult<T>> + Send + 'static,
    {
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel::<AuditResult<T>>(1);
        self.submit(Box::new(move |state| {
            Box::pin(async move {
                let result = op(state).await;
                let _ = reply_tx.send(result);
            })
        }))?;
        reply_rx.recv().map_err(|_| self.stopped())?
    }

    /// Runs `op` on the worker and awaits the answer.
    #[cfg(any(test, feature = "net"))]
    pub(crate) async fn call_async<T, Op>(&self, op: Op) -> AuditResult<T>
    where
        T: Send + 'static,
        Op: for<'a> FnOnce(&'a S) -> StateFuture<'a, AuditResult<T>> + Send + 'static,
    {
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel::<AuditResult<T>>();
        self.submit(Box::new(move |state| {
            Box::pin(async move {
                let result = op(state).await;
                let _ = reply_tx.send(result);
            })
        }))?;
        reply_rx.await.map_err(|_| self.stopped())?
    }

    fn shutdown(&mut self) {
        self.sender = None;
        if let Some(thread) = self.thread.take() {
            // A panic on the worker thread has already been reported to the
            // caller as "stopped"; nothing is left to propagate here.
            let _ = thread.join();
        }
    }
}

impl<S: 'static> Drop for Worker<S> {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl<S: 'static> std::fmt::Debug for Worker<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Worker")
            .field("name", &self.name)
            .field("running", &self.sender.is_some())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn counter() -> Worker<Cell<u32>> {
        Worker::start("test-worker", || async { Ok(Cell::new(0)) }).expect("start")
    }

    fn bump(w: &Worker<Cell<u32>>) -> AuditResult<u32> {
        w.call(|c| {
            Box::pin(async move {
                c.set(c.get() + 1);
                Ok(c.get())
            })
        })
    }

    #[test]
    fn jobs_run_in_order_on_one_state() {
        let w = counter();
        assert_eq!(bump(&w).expect("1"), 1);
        assert_eq!(bump(&w).expect("2"), 2);
    }

    #[test]
    fn init_errors_are_returned() {
        let r: AuditResult<Worker<()>> = Worker::start("failing", || async {
            Err(AuditError::StorageError("no database".into()))
        });
        assert!(matches!(r, Err(AuditError::StorageError(m)) if m == "no database"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn blocking_call_inside_a_current_thread_runtime_does_not_panic() {
        let w = counter();
        assert_eq!(bump(&w).expect("call"), 1);
        let async_value = w
            .call_async(|c| Box::pin(async move { Ok(c.get() + 10) }))
            .await
            .expect("async");
        assert_eq!(async_value, 11);
        drop(w);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn blocking_call_inside_a_multi_thread_runtime_does_not_panic() {
        let w = counter();
        assert_eq!(bump(&w).expect("call"), 1);
        drop(w);
    }
}
