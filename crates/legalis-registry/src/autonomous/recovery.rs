//! Carrying out the recovery actions of [`super::SelfHealingManager`].
//!
//! A [`RecoveryExecutor`] performs a [`super::RecoveryAction`] on the
//! platform that runs a node. [`CommandRecoveryExecutor`] runs one
//! operator-configured program per action (a process supervisor such as
//! `systemctl restart legalis-registry@{node_id}`, `supervisorctl`, or
//! `kubectl rollout restart deployment/...`), with a deadline, and treats
//! exit status 0 as success. Without an executor the manager executes
//! nothing and says so ([`crate::ServiceError::NotConfigured`]).

use std::fmt;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{HealableNode, RecoveryAction};
use crate::error::{ServiceError, ServiceResult};
use crate::sync_util::lock;

/// Default deadline of one recovery command.
pub const DEFAULT_RECOVERY_TIMEOUT: Duration = Duration::from_secs(120);
/// Bytes of a command's output kept in an outcome.
pub const MAX_RECOVERY_OUTPUT: usize = 4096;

/// Performs recovery actions on the platform that runs the nodes.
pub trait RecoveryExecutor: Send + Sync + fmt::Debug {
    /// Performs `action` for `node`; returns a description of what was
    /// done.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] when nothing is configured for the
    /// action; any failure of the platform otherwise.
    fn execute(&self, node: &HealableNode, action: &RecoveryAction) -> ServiceResult<String>;
}

/// What happened when a recovery action was carried out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct RecoveryOutcome {
    /// The node.
    pub node_id: Uuid,
    /// The action.
    pub action: RecoveryAction,
    /// When the action was started.
    pub started_at: DateTime<Utc>,
    /// Whether the executor reported success.
    pub succeeded: bool,
    /// The executor's description of what it did, or the error.
    pub detail: String,
}

impl RecoveryOutcome {
    pub(super) fn new(
        node_id: Uuid,
        action: RecoveryAction,
        started_at: DateTime<Utc>,
        result: ServiceResult<String>,
    ) -> Self {
        let (succeeded, detail) = match result {
            Ok(detail) => (true, detail),
            Err(err) => (false, err.to_string()),
        };
        Self {
            node_id,
            action,
            started_at,
            succeeded,
            detail,
        }
    }
}

/// A program and its arguments; `{node_id}` in an argument is replaced by
/// the node's id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryCommand {
    program: String,
    args: Vec<String>,
}

impl RecoveryCommand {
    /// `program` with `args`. The program is run directly (no shell).
    pub fn new<I, S>(program: impl Into<String>, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
        }
    }
}

/// Runs one configured program per recovery action.
#[derive(Debug, Clone)]
pub struct CommandRecoveryExecutor {
    soft_restart: Option<RecoveryCommand>,
    hard_restart: Option<RecoveryCommand>,
    failover: Option<RecoveryCommand>,
    timeout: Duration,
}

impl Default for CommandRecoveryExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandRecoveryExecutor {
    /// An executor with no commands (every action is not configured).
    #[must_use]
    pub fn new() -> Self {
        Self {
            soft_restart: None,
            hard_restart: None,
            failover: None,
            timeout: DEFAULT_RECOVERY_TIMEOUT,
        }
    }

    /// The command of [`RecoveryAction::SoftRestart`].
    #[must_use]
    pub fn soft_restart(mut self, command: RecoveryCommand) -> Self {
        self.soft_restart = Some(command);
        self
    }

    /// The command of [`RecoveryAction::HardRestart`].
    #[must_use]
    pub fn hard_restart(mut self, command: RecoveryCommand) -> Self {
        self.hard_restart = Some(command);
        self
    }

    /// The command of [`RecoveryAction::Failover`].
    #[must_use]
    pub fn failover(mut self, command: RecoveryCommand) -> Self {
        self.failover = Some(command);
        self
    }

    /// Kills a command still running after `timeout` and reports a
    /// failure (default [`DEFAULT_RECOVERY_TIMEOUT`]).
    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn run(&self, command: &RecoveryCommand, node_id: Uuid) -> ServiceResult<String> {
        let node = node_id.to_string();
        let args: Vec<String> = command
            .args
            .iter()
            .map(|a| a.replace("{node_id}", &node))
            .collect();
        let mut child = Command::new(&command.program)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                ServiceError::not_configured(format!(
                    "recovery program {:?} could not be started: {e}",
                    command.program
                ))
            })?;
        // Read both streams while the program runs, so that a full pipe
        // cannot stall it; keep the first bytes and discard the rest. A
        // reader reports when its stream ended; a daemon started by the
        // program may keep a stream open, so the output is collected only
        // until the deadline.
        let (done, finished) = std::sync::mpsc::channel::<()>();
        let buffers: Vec<Arc<Mutex<Vec<u8>>>> = [
            child
                .stdout
                .take()
                .map(|s| Box::new(s) as Box<dyn Read + Send>),
            child
                .stderr
                .take()
                .map(|s| Box::new(s) as Box<dyn Read + Send>),
        ]
        .into_iter()
        .flatten()
        .map(|mut stream| {
            let buffer = Arc::new(Mutex::new(Vec::new()));
            let kept = Arc::clone(&buffer);
            let done = done.clone();
            std::thread::spawn(move || {
                let mut chunk = [0_u8; 1024];
                loop {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let mut kept = lock(&kept);
                            let room = MAX_RECOVERY_OUTPUT.saturating_sub(kept.len());
                            kept.extend_from_slice(&chunk[..n.min(room)]);
                        }
                    }
                }
                let _ = done.send(());
            });
            buffer
        })
        .collect();
        drop(done);
        // No deadline when it lies beyond what the clock can represent.
        let deadline = Instant::now().checked_add(self.timeout);
        let waited = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) if deadline.is_some_and(|at| Instant::now() >= at) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(ServiceError::OutcomeUnknown(format!(
                        "recovery program {:?} still running after {:?}; killed",
                        command.program, self.timeout
                    )));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(ServiceError::Internal(format!(
                        "waiting for recovery program {:?}: {e}",
                        command.program
                    )));
                }
            }
        };
        let status = waited?;
        for _ in 0..buffers.len() {
            let remaining = deadline.map_or(DEFAULT_RECOVERY_TIMEOUT, |at| {
                at.saturating_duration_since(Instant::now())
            });
            if finished.recv_timeout(remaining).is_err() {
                break;
            }
        }
        let mut output = String::new();
        for buffer in &buffers {
            let bytes = lock(buffer).clone();
            let text = String::from_utf8_lossy(&bytes);
            let text = text.trim();
            if !text.is_empty() {
                if !output.is_empty() {
                    output.push(' ');
                }
                output.push_str(text);
            }
        }
        let output: String = output.chars().take(MAX_RECOVERY_OUTPUT).collect();
        if status.success() {
            Ok(format!("{} exited 0: {output}", command.program))
        } else {
            Err(ServiceError::Refused(format!(
                "{} failed ({status}): {output}",
                command.program
            )))
        }
    }
}

impl RecoveryExecutor for CommandRecoveryExecutor {
    fn execute(&self, node: &HealableNode, action: &RecoveryAction) -> ServiceResult<String> {
        let command = match action {
            RecoveryAction::SoftRestart => self.soft_restart.as_ref(),
            RecoveryAction::HardRestart => self.hard_restart.as_ref(),
            RecoveryAction::Failover => self.failover.as_ref(),
            RecoveryAction::RequiresManualIntervention => {
                return Err(ServiceError::Refused(
                    "manual intervention required; nothing is executed".into(),
                ));
            }
        };
        let command = command.ok_or_else(|| {
            ServiceError::not_configured(format!("recovery command for {action:?}"))
        })?;
        self.run(command, node.node_id)
    }
}
