//! Runs the asynchronous clients for the synchronous `KeyBackend` trait.
//!
//! The key stores own a small Tokio runtime (two worker threads). A
//! synchronous call spawns its future there and waits for the result with a
//! deadline, so it works from plain threads and from inside any other
//! runtime (current-thread or multi-thread) without `block_on` panics. The
//! calling thread is blocked while it waits; async code should use the
//! asynchronous clients, or call the store from `spawn_blocking`.

use std::future::Future;
use std::sync::mpsc;
use std::time::Duration;

use legalis_crypto::CryptoError;

/// The default deadline of one synchronous call.
pub(crate) const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(120);

pub(crate) struct Bridge {
    runtime: Option<tokio::runtime::Runtime>,
    timeout: Duration,
    /// The backend name reported in [`CryptoError::Remote`].
    service: &'static str,
}

impl std::fmt::Debug for Bridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bridge")
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl Bridge {
    pub(crate) fn new(timeout: Duration, service: &'static str) -> Result<Self, CryptoError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("legalis-net-kms")
            .enable_all()
            .build()
            .map_err(|e| CryptoError::Io {
                context: "starting the key-management runtime",
                kind: e.kind(),
            })?;
        Ok(Self {
            runtime: Some(runtime),
            timeout,
            service,
        })
    }

    /// Runs `future` on the store's runtime and waits for it, at most the
    /// call timeout. A call that times out is abandoned (its request may
    /// already have reached the service): a [`CryptoError::Remote`] with
    /// [`legalis_crypto::RemoteFailure::OutcomeUnknown`].
    pub(crate) fn run<F, T>(&self, future: F) -> Result<T, CryptoError>
    where
        F: Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        let Some(runtime) = &self.runtime else {
            return Err(CryptoError::Internal {
                context: "key-management runtime stopped",
            });
        };
        let (tx, rx) = mpsc::sync_channel(1);
        let handle = runtime.spawn(async move {
            let _ = tx.send(future.await);
        });
        match rx.recv_timeout(self.timeout) {
            Ok(value) => Ok(value),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                handle.abort();
                Err(CryptoError::remote(
                    legalis_crypto::RemoteFailure::OutcomeUnknown,
                    self.service,
                ))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(CryptoError::Internal {
                context: "key-management task ended without a result",
            }),
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        // `shutdown_background` never blocks, so dropping a store inside an
        // async context does not panic.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}
