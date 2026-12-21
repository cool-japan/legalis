//! Shared limit state: wall-clock deadline, memory and output trips.
//!
//! Once a limit trips it stays tripped ("sticky"): the instruction hook
//! raises again on every tick, and the sandbox's `pcall` / `xpcall` /
//! `coroutine.resume` / `coroutine.close` wrappers re-raise after the
//! protected call returns, so a script cannot swallow a limit error and
//! keep running.

use crate::protocol::ErrorKind;
use mlua::{HookTriggers, Lua, Value, VmState};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

/// Instructions between two deadline checks.
const HOOK_INTERVAL: u32 = 1_000;

const NONE: u8 = 0;
const TIMEOUT: u8 = 1;
const MEMORY: u8 = 2;
const OUTPUT: u8 = 3;

/// Error raised into Lua when a limit trips.
#[derive(Debug, Clone)]
pub(crate) struct LimitExceeded {
    pub(crate) kind: ErrorKind,
    pub(crate) message: String,
}

impl fmt::Display for LimitExceeded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for LimitExceeded {}

/// Limits of one run, shared between the hook and host functions.
#[derive(Debug)]
pub(crate) struct LimitState {
    deadline: Instant,
    timeout_ms: u64,
    memory_bytes: u64,
    max_output_bytes: u64,
    tripped: AtomicU8,
}

impl LimitState {
    /// Start the clock now. `None` when the deadline is not representable.
    pub(crate) fn start(
        start: Instant,
        timeout_ms: u64,
        memory_bytes: u64,
        max_output_bytes: u64,
    ) -> Option<Arc<Self>> {
        let deadline = start.checked_add(Duration::from_millis(timeout_ms))?;
        Some(Arc::new(Self {
            deadline,
            timeout_ms,
            memory_bytes,
            max_output_bytes,
            tripped: AtomicU8::new(NONE),
        }))
    }

    pub(crate) fn memory_bytes(&self) -> u64 {
        self.memory_bytes
    }

    pub(crate) fn max_output_bytes(&self) -> u64 {
        self.max_output_bytes
    }

    /// Record a trip; the first trip wins.
    pub(crate) fn trip(&self, kind: ErrorKind) {
        let code = match kind {
            ErrorKind::Timeout => TIMEOUT,
            ErrorKind::MemoryLimit => MEMORY,
            ErrorKind::OutputLimit => OUTPUT,
            _ => return,
        };
        let _ = self
            .tripped
            .compare_exchange(NONE, code, Ordering::SeqCst, Ordering::SeqCst);
    }

    /// The tripped limit, if any.
    pub(crate) fn tripped(&self) -> Option<ErrorKind> {
        match self.tripped.load(Ordering::SeqCst) {
            TIMEOUT => Some(ErrorKind::Timeout),
            MEMORY => Some(ErrorKind::MemoryLimit),
            OUTPUT => Some(ErrorKind::OutputLimit),
            _ => None,
        }
    }

    /// Human-readable message for a limit kind.
    pub(crate) fn message(&self, kind: ErrorKind) -> String {
        match kind {
            ErrorKind::Timeout => format!(
                "script exceeded the wall-clock timeout of {} ms",
                self.timeout_ms
            ),
            ErrorKind::MemoryLimit => format!(
                "script exceeded the memory limit of {} bytes",
                self.memory_bytes
            ),
            ErrorKind::OutputLimit => format!(
                "script output exceeded the cap of {} bytes",
                self.max_output_bytes
            ),
            other => other.to_string(),
        }
    }

    /// Trip `kind` and build the Lua error to raise.
    pub(crate) fn raise(&self, kind: ErrorKind) -> mlua::Error {
        self.trip(kind);
        let kind = self.tripped().unwrap_or(kind);
        mlua::Error::external(LimitExceeded {
            kind,
            message: self.message(kind),
        })
    }

    /// Check the deadline and sticky trips.
    pub(crate) fn check(&self) -> mlua::Result<()> {
        if let Some(kind) = self.tripped() {
            return Err(self.raise(kind));
        }
        if Instant::now() >= self.deadline {
            return Err(self.raise(ErrorKind::Timeout));
        }
        Ok(())
    }

    /// Install the instruction-count hook on every thread of `lua`.
    ///
    /// A *global* hook is required: coroutines created from Lua copy the
    /// parent's hook procedure, and mlua's per-thread hook procedure removes
    /// itself in threads it does not know about, which would let a
    /// coroutine run forever.
    pub(crate) fn install_hook(self: &Arc<Self>, lua: &Lua) -> mlua::Result<()> {
        let state = Arc::clone(self);
        lua.set_global_hook(
            HookTriggers::new().every_nth_instruction(HOOK_INTERVAL),
            move |_lua, _debug| {
                state.check()?;
                Ok(VmState::Continue)
            },
        )
    }

    /// Host function used by the protected-call wrappers: re-raise sticky
    /// trips and turn a swallowed out-of-memory error into a memory trip.
    pub(crate) fn guard_function(self: &Arc<Self>, lua: &Lua) -> mlua::Result<mlua::Function> {
        let state = Arc::clone(self);
        lua.create_function(move |_lua, (ok, err): (bool, Value)| {
            if !ok && is_memory_error_value(&err) {
                return Err(state.raise(ErrorKind::MemoryLimit));
            }
            if let Some(kind) = state.tripped() {
                return Err(state.raise(kind));
            }
            Ok(())
        })
    }
}

/// `true` when a caught Lua error value is an out-of-memory error.
fn is_memory_error_value(value: &Value) -> bool {
    match value {
        Value::String(s) => s.as_bytes().as_ref() == b"not enough memory",
        Value::Error(error) => is_memory_error(error),
        _ => false,
    }
}

/// `true` when an mlua error (or its cause) is an out-of-memory error.
pub(crate) fn is_memory_error(error: &mlua::Error) -> bool {
    matches!(root_cause(error), mlua::Error::MemoryError(_))
}

/// Unwrap callback and context layers.
pub(crate) fn root_cause(error: &mlua::Error) -> &mlua::Error {
    let mut current = error;
    loop {
        match current {
            mlua::Error::CallbackError { cause, .. } => current = cause,
            mlua::Error::WithContext { cause, .. } => current = cause,
            other => return other,
        }
    }
}
