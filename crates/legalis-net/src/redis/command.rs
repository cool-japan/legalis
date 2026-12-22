//! Commands and pipelines.

use std::fmt;
use std::time::Duration;

/// Commands whose reply does not change when they are sent twice. Only
/// these (and commands marked with [`Command::idempotent`]) are sent again
/// after a connection broke before their reply arrived.
const READ_ONLY: &[&str] = &[
    "GET",
    "MGET",
    "STRLEN",
    "GETRANGE",
    "EXISTS",
    "TTL",
    "PTTL",
    "EXPIRETIME",
    "TYPE",
    "SCAN",
    "HGET",
    "HMGET",
    "HGETALL",
    "HLEN",
    "HEXISTS",
    "HKEYS",
    "HVALS",
    "HSCAN",
    "LRANGE",
    "LLEN",
    "LINDEX",
    "SMEMBERS",
    "SISMEMBER",
    "SCARD",
    "SSCAN",
    "ZRANGE",
    "ZSCORE",
    "ZCARD",
    "ZSCAN",
    "PING",
    "ECHO",
    "DBSIZE",
    "TIME",
    "INFO",
];

/// One Redis command: a name and binary-safe arguments.
///
/// Arguments are sent as RESP bulk strings, so no argument can inject a
/// second command. `Debug` shows the command name and the number of
/// arguments, never their content (they may be passwords or cached data).
///
/// ```
/// use std::time::Duration;
/// use legalis_net::redis::Command;
///
/// let cmd = Command::new("SET").arg("statute:1").arg(b"{...}").arg("EX").arg_int(60);
/// assert_eq!(cmd.name(), "SET");
/// assert!(!cmd.is_idempotent());
/// assert!(Command::new("get").arg("k").is_idempotent(), "read-only commands are");
/// let cmd = cmd.idempotent().timeout(Duration::from_millis(200));
/// assert!(cmd.is_idempotent());
/// assert!(!format!("{cmd:?}").contains("statute"));
/// ```
#[derive(Clone)]
pub struct Command {
    args: Vec<Vec<u8>>,
    idempotent: bool,
    timeout: Option<Duration>,
}

impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Command")
            .field("name", &self.name())
            .field("arguments", &self.args.len().saturating_sub(1))
            .field("idempotent", &self.idempotent)
            .finish_non_exhaustive()
    }
}

impl Command {
    /// A command named `name` (case-insensitive on the server). Read-only
    /// commands (`GET`, `MGET`, `EXISTS`, `TTL`, `SCAN`, `HGET`,
    /// `HGETALL`, `PING`, ...) are idempotent from the start.
    pub fn new(name: &str) -> Self {
        let upper = name.to_ascii_uppercase();
        Self {
            idempotent: READ_ONLY.contains(&upper.as_str()),
            args: vec![name.as_bytes().to_vec()],
            timeout: None,
        }
    }

    /// Append a binary-safe argument.
    pub fn arg(mut self, value: impl AsRef<[u8]>) -> Self {
        self.args.push(value.as_ref().to_vec());
        self
    }

    /// Append several arguments.
    pub fn args<I, A>(mut self, values: I) -> Self
    where
        I: IntoIterator<Item = A>,
        A: AsRef<[u8]>,
    {
        self.args
            .extend(values.into_iter().map(|a| a.as_ref().to_vec()));
        self
    }

    /// Append a signed integer argument in decimal.
    pub fn arg_int(self, value: i64) -> Self {
        self.arg(value.to_string())
    }

    /// Append an unsigned integer argument in decimal.
    pub fn arg_uint(self, value: u64) -> Self {
        self.arg(value.to_string())
    }

    /// Declare that sending this command twice has the same effect and
    /// reply as sending it once, so it may be sent again on a new
    /// connection when the old one broke before the reply arrived.
    pub fn idempotent(mut self) -> Self {
        self.idempotent = true;
        self
    }

    /// The deadline for the whole call, replacing the client's operation
    /// timeout: waiting for the connection, connecting and the handshake,
    /// sending the command, reading its reply, and every retry.
    pub fn timeout(mut self, limit: Duration) -> Self {
        self.timeout = Some(limit);
        self
    }

    /// The command name as given.
    pub fn name(&self) -> &str {
        self.args
            .first()
            .and_then(|n| std::str::from_utf8(n).ok())
            .unwrap_or("?")
    }

    /// Whether the command may be sent again after a lost reply.
    pub fn is_idempotent(&self) -> bool {
        self.idempotent
    }

    /// The per-command deadline, if set.
    pub fn timeout_value(&self) -> Option<Duration> {
        self.timeout
    }

    pub(crate) fn parts(&self) -> &[Vec<u8>] {
        &self.args
    }

    pub(crate) fn upper_name(&self) -> String {
        self.name().to_ascii_uppercase()
    }
}

/// Several commands sent together and answered in order (one round trip).
///
/// A pipeline is sent again after a broken connection only when every
/// command in it is idempotent. An error reply to one command is reported
/// for that command alone (see [`super::RedisClient::pipeline`]). It is
/// not a transaction: other clients' commands may run in between; wrap the
/// commands in `MULTI` / `EXEC` for atomicity.
///
/// ```
/// use legalis_net::redis::{Command, Pipeline};
///
/// let p = Pipeline::new()
///     .add(Command::new("INCR").arg("hits"))
///     .add(Command::new("GET").arg("hits"));
/// assert_eq!(p.len(), 2);
/// assert!(!p.is_idempotent());
/// ```
#[derive(Debug, Clone, Default)]
pub struct Pipeline {
    commands: Vec<Command>,
    timeout: Option<Duration>,
}

impl Pipeline {
    /// An empty pipeline.
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a command.
    #[allow(clippy::should_implement_trait)]
    pub fn add(mut self, command: Command) -> Self {
        self.commands.push(command);
        self
    }

    /// Append a command in place.
    pub fn push(&mut self, command: Command) {
        self.commands.push(command);
    }

    /// The deadline for the whole call, replacing the client's operation
    /// timeout: waiting for the connection, connecting and the handshake,
    /// sending all commands, reading all replies, and every retry.
    pub fn timeout(mut self, limit: Duration) -> Self {
        self.timeout = Some(limit);
        self
    }

    /// Number of commands.
    pub fn len(&self) -> usize {
        self.commands.len()
    }

    /// Whether the pipeline has no command.
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// Whether every command may be sent again.
    pub fn is_idempotent(&self) -> bool {
        self.commands.iter().all(Command::is_idempotent)
    }

    pub(crate) fn commands(&self) -> &[Command] {
        &self.commands
    }

    pub(crate) fn timeout_value(&self) -> Option<Duration> {
        self.timeout
    }
}
