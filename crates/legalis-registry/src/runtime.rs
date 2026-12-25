//! Running legalis-net's async clients from the synchronous APIs of this
//! crate.
//!
//! Most of this crate is synchronous (0.1.6 API), while every network client
//! of legalis-net is async. Creating a Tokio runtime and calling `block_on`
//! on the caller's thread panics when the caller is itself inside a runtime.
//! [`block_on_dedicated`] avoids that: it runs the future on a new OS thread
//! with its own current-thread runtime and waits for it, so it works from
//! plain threads and from inside an async task alike.
//!
//! Waiting blocks the calling thread for the whole operation. Async callers
//! should use the `async` sibling of an operation where one exists; the
//! bridge exists so that an old synchronous entry point can do the real
//! work instead of pretending.

use std::future::Future;

use crate::error::{ServiceError, ServiceResult};

/// Runs `future` to completion on a dedicated thread with its own
/// current-thread Tokio runtime (I/O and timers enabled) and returns its
/// output.
///
/// # Errors
///
/// [`ServiceError::Internal`] when the thread or the runtime cannot be
/// created, or when the future panicked (the panic is contained on the
/// dedicated thread).
pub fn block_on_dedicated<F, T>(future: F) -> ServiceResult<T>
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let handle = std::thread::Builder::new()
        .name("legalis-registry-io".to_string())
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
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
}

/// As [`block_on_dedicated`], for a future that borrows from the caller (a
/// client, a signing key): the dedicated thread is a scoped thread, so the
/// future needs to be `Send` but not `'static`.
///
/// # Errors
///
/// As [`block_on_dedicated`].
pub fn block_on_scoped<F, T>(future: F) -> ServiceResult<T>
where
    F: Future<Output = T> + Send,
    T: Send,
{
    std::thread::scope(|scope| {
        let handle = std::thread::Builder::new()
            .name("legalis-registry-io".to_string())
            .spawn_scoped(scope, move || {
                tokio::runtime::Builder::new_current_thread()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_futures_may_borrow() {
        let text = String::from("borrowed");
        let value = block_on_scoped(async { text.len() });
        assert_eq!(value.ok(), Some(8));
        let result = block_on_scoped(async { if text.is_empty() { 0 } else { panic!("boom") } });
        assert!(matches!(result, Err(ServiceError::Internal(_))));
    }

    #[test]
    fn runs_from_a_plain_thread() {
        let value = block_on_dedicated(async { 40 + 2 });
        assert_eq!(value.ok(), Some(42));
    }

    #[tokio::test]
    async fn runs_from_inside_a_runtime_without_panicking() {
        let value = block_on_dedicated(async {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            7
        });
        assert_eq!(value.ok(), Some(7));
    }

    #[test]
    fn a_panic_becomes_an_error() {
        let result = block_on_dedicated(async {
            if true {
                panic!("boom");
            }
        });
        assert!(matches!(result, Err(ServiceError::Internal(_))));
    }
}
