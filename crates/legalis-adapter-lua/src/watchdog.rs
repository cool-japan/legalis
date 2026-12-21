//! Hard backstop for the cooperative in-process timeout.
//!
//! The instruction hook cannot interrupt a single long C library call (for
//! example a pathological `string.find` pattern). The watchdog thread waits
//! until the deadline plus a grace period; if the run has not produced its
//! response by then, it writes a timeout response itself and ends the
//! process with the limit-exceeded exit code.

use legalis_adapter_lua::protocol::{ErrorInfo, ErrorKind, Response};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Extra time granted after the deadline before the process is ended.
const GRACE: Duration = Duration::from_millis(1_000);

pub(crate) struct Watchdog {
    done: mpsc::Sender<()>,
    emitted: Arc<Mutex<bool>>,
    thread: Option<JoinHandle<()>>,
}

impl Watchdog {
    /// Start the watchdog for a run with `timeout_ms`. `None` when the
    /// deadline is not representable (the run itself rejects such limits).
    pub(crate) fn arm(timeout_ms: u64) -> Option<Self> {
        let start = Instant::now();
        let limit = Duration::from_millis(timeout_ms).checked_add(GRACE)?;
        start.checked_add(limit)?;
        let (done, wait) = mpsc::channel::<()>();
        let emitted = Arc::new(Mutex::new(false));
        let flag = Arc::clone(&emitted);
        let thread = std::thread::Builder::new()
            .name("legalis-lua-watchdog".to_string())
            .spawn(move || {
                match wait.recv_timeout(limit) {
                    Err(RecvTimeoutError::Timeout) => {}
                    Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
                }
                let mut emitted = match flag.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
                if *emitted {
                    return;
                }
                *emitted = true;
                let elapsed = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
                let response = Response::failure(
                    ErrorInfo::new(
                        ErrorKind::Timeout,
                        format!(
                            "script exceeded the wall-clock timeout of {timeout_ms} ms (stopped by the watchdog inside a long-running library call)"
                        ),
                    ),
                    elapsed,
                );
                let code = crate::emit(&response);
                std::process::exit(code);
            })
            .ok()?;
        Some(Self {
            done,
            emitted,
            thread: Some(thread),
        })
    }

    /// Emit the response unless the watchdog already did, then stop it.
    pub(crate) fn finish(mut self, emit: impl FnOnce() -> i32) -> i32 {
        let code = {
            let mut emitted = match self.emitted.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            if *emitted {
                // The watchdog is ending the process; wait for it.
                drop(emitted);
                if let Some(thread) = self.thread.take() {
                    let _ = thread.join();
                }
                return legalis_adapter_lua::protocol::exit_code::LIMIT_EXCEEDED;
            }
            *emitted = true;
            emit()
        };
        let _ = self.done.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        code
    }
}
