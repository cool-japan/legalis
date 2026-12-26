//! Driving the async clients of legalis-net from the synchronous API of this
//! crate, and reading the injected clock.
//!
//! Creating a Tokio runtime and calling `block_on` on the caller's thread
//! panics when the caller is itself inside a runtime. [`block_on_scoped`]
//! runs the future on a thread of its own with a current-thread runtime and
//! waits for it, so it works from plain threads and from async tasks alike.
//! It blocks the calling thread for the whole operation: async callers use
//! the `async` sibling of an operation where there is one.

use crate::service_error::{ServiceError, ServiceResult};
use legalis_core::clock::Clock;
use std::future::Future;
use std::sync::{Mutex, PoisonError};
use tokio::runtime::{Builder, Handle, Runtime};

/// Runs `future` to completion on a dedicated thread with its own
/// current-thread Tokio runtime. The future may borrow from the caller.
///
/// # Errors
///
/// [`ServiceError::Internal`] when the thread or the runtime cannot be
/// created, or when the future panicked.
pub fn block_on_scoped<F, T>(future: F) -> ServiceResult<T>
where
    F: Future<Output = T> + Send,
    T: Send,
{
    std::thread::scope(|scope| {
        let handle = std::thread::Builder::new()
            .name("legalis-diff-io".to_string())
            .spawn_scoped(scope, move || {
                Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map(|runtime| runtime.block_on(future))
            })
            .map_err(|err| ServiceError::Internal(format!("I/O thread could not start: {err}")))?;
        match handle.join() {
            Ok(Ok(output)) => Ok(output),
            Ok(Err(err)) => Err(ServiceError::Internal(format!(
                "I/O runtime could not start: {err}"
            ))),
            Err(_) => Err(ServiceError::Internal(
                "the I/O operation panicked on its dedicated thread".to_string(),
            )),
        }
    })
}

/// A clock of this workspace as one of legalis-net. Only the time of day comes
/// from it: waiting takes real time.
#[derive(Debug)]
pub(crate) struct NetClock(pub(crate) std::sync::Arc<dyn Clock>);

impl legalis_net::http::Clock for NetClock {
    fn now(&self) -> std::time::Instant {
        std::time::Instant::now()
    }

    fn wall_time(&self) -> std::time::SystemTime {
        self.0.now().into()
    }

    fn sleep(&self, duration: std::time::Duration) -> legalis_net::http::SleepFuture {
        Box::pin(tokio::time::sleep(duration))
    }
}

/// A client that keeps its connection between operations, with the runtime the
/// connection belongs to. Both are made by the first operation.
///
/// The operations can be called from plain threads and from async tasks; they
/// block the calling thread.
pub(crate) struct Connected<C>(Mutex<Option<Live<C>>>);

struct Live<C> {
    client: C,
    runtime: Option<Runtime>,
}

impl<C> Drop for Live<C> {
    fn drop(&mut self) {
        // Dropping a runtime inside an async task panics; this does not.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

impl<C> Default for Connected<C> {
    fn default() -> Self {
        Self(Mutex::new(None))
    }
}

impl<C: Clone> Connected<C> {
    /// Runs an operation with the client that `connect` makes if there is none
    /// yet.
    ///
    /// # Errors
    ///
    /// Those of `connect` and of the operation; [`ServiceError::Internal`] when
    /// the runtime cannot be created or the operation panicked.
    pub(crate) fn run<F, T>(
        &self,
        connect: impl FnOnce() -> ServiceResult<C>,
        operation: impl FnOnce(C) -> F,
    ) -> ServiceResult<T>
    where
        F: Future<Output = ServiceResult<T>> + Send + 'static,
        T: Send + 'static,
    {
        let (client, handle) = self.client(connect)?;
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        let operation = operation(client);
        handle.spawn(async move {
            // The receiver waits below.
            let _ = send.send(operation.await);
        });
        receive.recv().unwrap_or_else(|_| {
            Err(ServiceError::Internal(
                "the I/O operation panicked on its runtime".to_string(),
            ))
        })
    }

    fn client(&self, connect: impl FnOnce() -> ServiceResult<C>) -> ServiceResult<(C, Handle)> {
        let mut live = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(Live {
            client,
            runtime: Some(runtime),
        }) = live.as_ref()
        {
            return Ok((client.clone(), runtime.handle().clone()));
        }
        let client = connect()?;
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("legalis-diff-io")
            .enable_all()
            .build()
            .map_err(|err| ServiceError::Internal(format!("I/O runtime could not start: {err}")))?;
        let handle = runtime.handle().clone();
        *live = Some(Live {
            client: client.clone(),
            runtime: Some(runtime),
        });
        Ok((client, handle))
    }
}

/// The clock's Unix time in seconds; 0 for an instant before 1970.
#[must_use]
pub fn unix_seconds(clock: &dyn Clock) -> u64 {
    u64::try_from(clock.unix_seconds()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_borrowing_futures_from_anywhere() {
        let text = String::from("borrowed");
        assert_eq!(block_on_scoped(async { text.len() }).ok(), Some(8));
        let nested = block_on_scoped(async { block_on_scoped(async { 7 }).ok() });
        assert_eq!(nested.ok(), Some(Some(7)));
    }

    #[test]
    fn a_client_stays_connected_to_its_runtime() {
        let connected = Connected::<u32>::default();
        let failing = || Err(ServiceError::not_configured("server"));
        assert!(
            connected
                .run(failing, |n| async move { Ok(n) })
                .is_err_and(|err| err.is_not_configured())
        );
        assert_eq!(
            connected.run(|| Ok(1), |n| async move { Ok(n) }).ok(),
            Some(1)
        );
        // From inside another runtime, and with the first client.
        let inside = block_on_scoped(async {
            let answer = connected.run(|| Ok(2), |n| async move { Ok(n) }).ok();
            drop(connected);
            answer
        });
        assert_eq!(inside.ok(), Some(Some(1)));
    }

    #[test]
    fn a_panic_becomes_an_error() {
        let result = block_on_scoped(async {
            assert!(text_is_empty("x"), "boom");
        });
        assert!(matches!(result, Err(ServiceError::Internal(_))));
    }

    fn text_is_empty(text: &str) -> bool {
        text.is_empty()
    }
}
