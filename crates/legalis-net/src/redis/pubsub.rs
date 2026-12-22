//! Pub/sub: a subscriber connection that yields messages as events.

use std::collections::{BTreeSet, VecDeque};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use super::client::{Inner, wait_timeout};
use super::codec::encode_command;
use super::connection::Connection;
use super::error::RedisError;
use super::value::Value;
use crate::error::NetError;

/// Default interval after which an idle subscriber sends `PING`.
pub const DEFAULT_PING_INTERVAL: Duration = Duration::from_secs(30);
/// Default number of events held while a subscription change waits for its
/// confirmation.
pub const DEFAULT_QUEUE_LIMIT: usize = 10_000;

/// A message received on a subscribed channel or pattern.
#[derive(Clone, PartialEq, Eq)]
pub struct PubSubMessage {
    channel: Vec<u8>,
    pattern: Option<Vec<u8>>,
    payload: Vec<u8>,
}

impl fmt::Debug for PubSubMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PubSubMessage")
            .field("channel", &String::from_utf8_lossy(&self.channel))
            .field(
                "pattern",
                &self.pattern.as_deref().map(String::from_utf8_lossy),
            )
            .field("payload_len", &self.payload.len())
            .finish()
    }
}

impl PubSubMessage {
    /// The channel it was published to.
    pub fn channel(&self) -> &[u8] {
        &self.channel
    }

    /// The pattern that matched, for `PSUBSCRIBE` subscriptions.
    pub fn pattern(&self) -> Option<&[u8]> {
        self.pattern.as_deref()
    }

    /// The message.
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// Consume the message into its payload.
    pub fn into_payload(self) -> Vec<u8> {
        self.payload
    }
}

/// What [`Subscriber::next`] yields.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PubSubEvent {
    /// A message.
    Message(PubSubMessage),
    /// The connection was lost and a new one subscribed again to every
    /// channel and pattern. Messages published in between were **not**
    /// received: Redis pub/sub keeps nothing for absent subscribers.
    Reconnected {
        /// Connection attempts it took.
        attempts: u32,
    },
    /// Messages were discarded because more than the queue limit arrived
    /// while a subscription change waited for its confirmation.
    Dropped {
        /// How many.
        count: u64,
    },
}

/// A subscriber connection (`SUBSCRIBE` / `PSUBSCRIBE`).
///
/// It has its own connection, opened by the first subscription. After a
/// connection failure, [`Subscriber::next`] reconnects under the client's
/// retry policy, subscribes again to everything, and reports the gap as
/// [`PubSubEvent::Reconnected`]. An idle connection is probed with `PING`
/// every [`DEFAULT_PING_INTERVAL`]; one without an answer by the next
/// probe is replaced.
///
/// ```
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use legalis_net::redis::{PubSubEvent, RedisClient};
/// use legalis_net::test_util::resp::MockRedisServer;
///
/// let server = MockRedisServer::start()?;
/// let redis = RedisClient::from_url(&server.url())?;
/// let mut subscriber = redis.subscriber();
/// subscriber.subscribe(&["statutes"]).await?;
/// assert_eq!(redis.publish("statutes", b"amended").await?, 1);
/// match subscriber.next().await? {
///     PubSubEvent::Message(m) => assert_eq!(m.payload(), b"amended"),
///     other => return Err(format!("unexpected {other:?}").into()),
/// }
/// # Ok(())
/// # }
/// ```
pub struct Subscriber {
    inner: Arc<Inner>,
    conn: Option<Connection>,
    channels: BTreeSet<Vec<u8>>,
    patterns: BTreeSet<Vec<u8>>,
    queue: VecDeque<PubSubEvent>,
    queue_limit: usize,
    dropped: u64,
    ping_interval: Duration,
    ping_outstanding: bool,
}

impl fmt::Debug for Subscriber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Subscriber")
            .field("target", &self.inner.settings.target)
            .field("channels", &self.channels.len())
            .field("patterns", &self.patterns.len())
            .field("connected", &self.conn.is_some())
            .finish_non_exhaustive()
    }
}

/// A subscription confirmation or a message, decoded from a frame.
enum Frame {
    Confirm { kind: String },
    Event(PubSubEvent),
    Pong,
}

fn decode_frame(value: Value, target: &str) -> Result<Frame, NetError> {
    let items = match value {
        Value::Array(items) | Value::Push(items) => items,
        Value::Simple(s) if s.eq_ignore_ascii_case("PONG") => return Ok(Frame::Pong),
        Value::Error(e) => return Err(RedisError::Server(e).into()),
        other => {
            return Err(NetError::protocol(format!(
                "unexpected {} from {target} on a subscriber connection",
                other.kind_name()
            )));
        }
    };
    let kind = items
        .first()
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let bytes = |i: usize| items.get(i).and_then(Value::as_bytes).map(<[u8]>::to_vec);
    let malformed = || NetError::protocol(format!("malformed {kind:?} frame from {target}"));
    match kind.as_str() {
        "message" if items.len() == 3 => Ok(Frame::Event(PubSubEvent::Message(PubSubMessage {
            channel: bytes(1).ok_or_else(malformed)?,
            pattern: None,
            payload: bytes(2).ok_or_else(malformed)?,
        }))),
        "pmessage" if items.len() == 4 => Ok(Frame::Event(PubSubEvent::Message(PubSubMessage {
            pattern: Some(bytes(1).ok_or_else(malformed)?),
            channel: bytes(2).ok_or_else(malformed)?,
            payload: bytes(3).ok_or_else(malformed)?,
        }))),
        "subscribe" | "unsubscribe" | "psubscribe" | "punsubscribe" if items.len() == 3 => {
            Ok(Frame::Confirm { kind })
        }
        "pong" => Ok(Frame::Pong),
        _ => Err(malformed()),
    }
}

impl Subscriber {
    pub(crate) fn new(inner: Arc<Inner>) -> Self {
        Self {
            inner,
            conn: None,
            channels: BTreeSet::new(),
            patterns: BTreeSet::new(),
            queue: VecDeque::new(),
            queue_limit: DEFAULT_QUEUE_LIMIT,
            dropped: 0,
            ping_interval: DEFAULT_PING_INTERVAL,
            ping_outstanding: false,
        }
    }

    /// The idle interval after which `PING` probes the connection
    /// (default [`DEFAULT_PING_INTERVAL`]).
    pub fn ping_interval(mut self, interval: Duration) -> Self {
        self.ping_interval = interval.max(Duration::from_millis(1));
        self
    }

    /// Events held while a subscription change waits for its confirmation
    /// (default [`DEFAULT_QUEUE_LIMIT`]); more are counted in
    /// [`PubSubEvent::Dropped`].
    pub fn queue_limit(mut self, limit: usize) -> Self {
        self.queue_limit = limit.max(1);
        self
    }

    /// The subscribed channels.
    pub fn channels(&self) -> impl Iterator<Item = &[u8]> {
        self.channels.iter().map(Vec::as_slice)
    }

    /// The subscribed patterns.
    pub fn patterns(&self) -> impl Iterator<Item = &[u8]> {
        self.patterns.iter().map(Vec::as_slice)
    }

    fn enqueue(&mut self, event: PubSubEvent) {
        if self.queue.len() >= self.queue_limit {
            self.dropped += 1;
        } else {
            self.queue.push_back(event);
        }
    }

    /// Send a subscription command and wait for one confirmation per
    /// argument, queueing messages that arrive in between.
    async fn change(&mut self, verb: &str, names: &[Vec<u8>]) -> Result<(), NetError> {
        // The connection is taken out while the command is in flight: if
        // this future is dropped half-way, it is gone rather than left
        // with half a command written.
        let mut conn = match self.conn.take() {
            Some(conn) => conn,
            None => Connection::open(&self.inner.settings).await?,
        };
        let target = self.inner.settings.target.clone();
        let limit = self.inner.settings.timeouts.operation_timeout();
        let expected = verb.to_ascii_lowercase();
        let mut args = vec![verb.as_bytes().to_vec()];
        args.extend(names.iter().cloned());
        let mut request = Vec::new();
        encode_command(&args, &mut request);
        let result = tokio::time::timeout(limit, async {
            conn.write(&request, &target).await?;
            let mut confirmed = 0;
            let mut held = Vec::new();
            while confirmed < names.len() {
                let frame = conn.read_frame(&target).await?;
                match decode_frame(frame, &target)? {
                    Frame::Confirm { kind } if kind == expected => confirmed += 1,
                    Frame::Confirm { .. } | Frame::Pong => {}
                    Frame::Event(event) => held.push(event),
                }
            }
            Ok(held)
        })
        .await;
        match result {
            Ok(Ok(held)) => {
                self.conn = Some(conn);
                for event in held {
                    self.enqueue(event);
                }
                Ok(())
            }
            Ok(Err(e)) => Err(e),
            Err(_) => Err(wait_timeout(&target, verb, limit)),
        }
    }

    fn names<C: AsRef<[u8]>>(names: &[C]) -> Result<Vec<Vec<u8>>, NetError> {
        if names.is_empty() {
            return Err(RedisError::invalid("no channel or pattern given").into());
        }
        let mut out: Vec<Vec<u8>> = Vec::new();
        for name in names {
            let name = name.as_ref().to_vec();
            if !out.contains(&name) {
                out.push(name);
            }
        }
        Ok(out)
    }

    /// Subscribe to `channels`, waiting for the server's confirmation.
    ///
    /// # Errors
    ///
    /// [`RedisError::InvalidRequest`] for an empty list; connection and
    /// handshake errors as for [`super::RedisClient::call`];
    /// [`NetError::Timeout`] when the confirmation does not arrive within
    /// the operation timeout.
    pub async fn subscribe<C: AsRef<[u8]>>(&mut self, channels: &[C]) -> Result<(), NetError> {
        let names = Self::names(channels)?;
        self.change("SUBSCRIBE", &names).await?;
        self.channels.extend(names);
        Ok(())
    }

    /// Subscribe to glob-style `patterns` (`news.*`).
    ///
    /// # Errors
    ///
    /// As [`Self::subscribe`].
    pub async fn psubscribe<C: AsRef<[u8]>>(&mut self, patterns: &[C]) -> Result<(), NetError> {
        let names = Self::names(patterns)?;
        self.change("PSUBSCRIBE", &names).await?;
        self.patterns.extend(names);
        Ok(())
    }

    /// Stop receiving `channels`.
    ///
    /// # Errors
    ///
    /// As [`Self::subscribe`].
    pub async fn unsubscribe<C: AsRef<[u8]>>(&mut self, channels: &[C]) -> Result<(), NetError> {
        let names = Self::names(channels)?;
        if self.conn.is_some() {
            self.change("UNSUBSCRIBE", &names).await?;
        }
        for name in &names {
            self.channels.remove(name);
        }
        Ok(())
    }

    /// Stop receiving `patterns`.
    ///
    /// # Errors
    ///
    /// As [`Self::subscribe`].
    pub async fn punsubscribe<C: AsRef<[u8]>>(&mut self, patterns: &[C]) -> Result<(), NetError> {
        let names = Self::names(patterns)?;
        if self.conn.is_some() {
            self.change("PUNSUBSCRIBE", &names).await?;
        }
        for name in &names {
            self.patterns.remove(name);
        }
        Ok(())
    }

    /// Open a new connection and subscribe to everything again, under the
    /// retry policy.
    async fn reconnect(&mut self) -> Result<u32, NetError> {
        let policy = self.inner.retry.clone();
        let clock = Arc::clone(&self.inner.clock);
        let mut attempt: u32 = 1;
        loop {
            self.conn = None;
            let channels: Vec<Vec<u8>> = self.channels.iter().cloned().collect();
            let patterns: Vec<Vec<u8>> = self.patterns.iter().cloned().collect();
            let mut result = Ok(());
            if !channels.is_empty() {
                result = self.change("SUBSCRIBE", &channels).await;
            }
            if result.is_ok() && !patterns.is_empty() {
                result = self.change("PSUBSCRIBE", &patterns).await;
            }
            match result {
                Ok(()) => return Ok(attempt),
                Err(e) if attempt >= policy.max_attempts_value() => {
                    return Err(if attempt > 1 {
                        NetError::RetryExhausted {
                            attempts: attempt,
                            last: Box::new(e),
                        }
                    } else {
                        e
                    });
                }
                Err(e) => {
                    tracing::debug!(
                        server = %self.inner.settings.target,
                        attempt,
                        error = %e,
                        "subscriber reconnect failed"
                    );
                    let pause = policy.backoff_delay(attempt, self.inner.random.as_ref());
                    clock.sleep(pause).await;
                    attempt += 1;
                }
            }
        }
    }

    /// The next event: a message, or a report of a reconnect or of
    /// dropped messages.
    ///
    /// # Errors
    ///
    /// [`RedisError::InvalidRequest`] when nothing is subscribed (the call
    /// would otherwise wait forever); the last connection error when a
    /// reconnect failed under the retry policy (the next call tries
    /// again); [`NetError::Protocol`] for frames that are not pub/sub
    /// frames (the connection is replaced on the next call).
    pub async fn next(&mut self) -> Result<PubSubEvent, NetError> {
        if self.dropped > 0 {
            let count = std::mem::take(&mut self.dropped);
            return Ok(PubSubEvent::Dropped { count });
        }
        if let Some(event) = self.queue.pop_front() {
            return Ok(event);
        }
        if self.channels.is_empty() && self.patterns.is_empty() {
            return Err(RedisError::invalid("the subscriber has no subscription").into());
        }
        let target = self.inner.settings.target.clone();
        loop {
            if self.conn.is_none() {
                let attempts = self.reconnect().await?;
                self.ping_outstanding = false;
                return Ok(PubSubEvent::Reconnected { attempts });
            }
            let Some(conn) = self.conn.as_mut() else {
                continue;
            };
            match tokio::time::timeout(self.ping_interval, conn.read_frame(&target)).await {
                Ok(Ok(frame)) => {
                    self.ping_outstanding = false;
                    match decode_frame(frame, &target) {
                        Ok(Frame::Event(event)) => return Ok(event),
                        Ok(Frame::Confirm { .. } | Frame::Pong) => {}
                        Err(e) => {
                            self.conn = None;
                            return Err(e);
                        }
                    }
                }
                Ok(Err(e)) => {
                    tracing::debug!(server = %target, error = %e, "subscriber connection lost");
                    self.conn = None;
                }
                Err(_) if self.ping_outstanding => {
                    tracing::debug!(server = %target, "subscriber connection unresponsive");
                    self.conn = None;
                }
                Err(_) => {
                    let mut ping = Vec::new();
                    encode_command(&[b"PING".to_vec()], &mut ping);
                    // Taken out during the write, as in `change`.
                    let Some(mut conn) = self.conn.take() else {
                        continue;
                    };
                    let sent =
                        tokio::time::timeout(self.ping_interval, conn.write(&ping, &target)).await;
                    if matches!(sent, Ok(Ok(()))) {
                        self.conn = Some(conn);
                        self.ping_outstanding = true;
                    }
                }
            }
        }
    }
}
