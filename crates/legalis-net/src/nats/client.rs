//! The NATS client handle: publishing, subscribing, requests, flushing.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};

use super::connection::NatsConnection;
use super::driver;
use super::error::NatsError;
use super::headers::Headers;
use super::message::Message;
use super::options::{NatsClientBuilder, Settings};
use super::proto::{ServerInfo, check_queue, check_subject, encode_pub};
use super::subscription::{Item, Subscription};
use crate::error::{NetError, TimeoutScope};

/// Server errors remembered for [`NatsClient::flush`].
const ERROR_LOG: usize = 16;

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A command for the connection driver.
pub(crate) enum Cmd {
    /// Write an encoded operation.
    Write {
        bytes: Vec<u8>,
        done: oneshot::Sender<Result<(), NetError>>,
    },
    /// Send `SUB` for a registered subscription (unless the current
    /// connection already has it).
    Subscribe {
        sid: u64,
        done: oneshot::Sender<Result<(), NetError>>,
    },
    /// Send `UNSUB`.
    Unsubscribe { sid: u64 },
    /// `PING`, answered when the `PONG` arrives.
    Flush {
        done: oneshot::Sender<Result<(), NetError>>,
    },
    /// Close the connection.
    Close { done: oneshot::Sender<()> },
}

/// A registered subscription.
pub(crate) struct SubEntry {
    pub(crate) subject: String,
    pub(crate) queue: Option<String>,
    pub(crate) sender: mpsc::Sender<Item>,
    pub(crate) dropped: Arc<AtomicU64>,
    /// The connection epoch on which `SUB` was last sent.
    pub(crate) epoch: u64,
}

/// Recent `-ERR` replies that did not end the connection.
#[derive(Default)]
pub(crate) struct ErrorLog {
    pub(crate) seq: u64,
    pub(crate) recent: VecDeque<(u64, NatsError)>,
    /// The sequence number up to which a completed flush has reported (or
    /// had the chance to report) errors; the next flush reports anything
    /// after it, even if it arrived before that flush began.
    pub(crate) flushed: u64,
}

impl ErrorLog {
    pub(crate) fn push(&mut self, error: NatsError) {
        self.seq += 1;
        if self.recent.len() >= ERROR_LOG {
            self.recent.pop_front();
        }
        self.recent.push_back((self.seq, error));
    }

    /// The first error recorded after `seq`.
    pub(crate) fn since(&self, seq: u64) -> Option<NatsError> {
        self.recent
            .iter()
            .find(|(s, _)| *s > seq)
            .map(|(_, e)| e.clone())
    }

    /// The outcome of a flush that started when the log had reached
    /// `start`: the first error not yet reported by an earlier flush, and
    /// everything up to now counts as reported from here on.
    pub(crate) fn complete_flush(&mut self, start: u64) -> Option<NatsError> {
        let error = self.since(start);
        self.flushed = self.flushed.max(self.seq);
        error
    }
}

/// Counters of a client.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct NatsStats {
    /// Messages received.
    messages_in: u64,
    /// Messages published.
    messages_out: u64,
    /// Messages dropped because a subscription's queue was full.
    dropped: u64,
    /// Successful reconnections.
    reconnects: u64,
}

impl NatsStats {
    /// Messages received.
    pub fn messages_in(&self) -> u64 {
        self.messages_in
    }

    /// Messages published.
    pub fn messages_out(&self) -> u64 {
        self.messages_out
    }

    /// Messages dropped because a subscription's queue was full.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Successful reconnections.
    pub fn reconnects(&self) -> u64 {
        self.reconnects
    }
}

/// State shared by the handles and the driver.
pub(crate) struct Shared {
    pub(crate) settings: Settings,
    pub(crate) info: Mutex<ServerInfo>,
    pub(crate) subs: Mutex<HashMap<u64, SubEntry>>,
    pub(crate) requests: Mutex<HashMap<String, oneshot::Sender<Message>>>,
    pub(crate) mux: tokio::sync::Mutex<Option<String>>,
    pub(crate) mux_sid: AtomicU64,
    pub(crate) next_sid: AtomicU64,
    pub(crate) closed: AtomicBool,
    pub(crate) errors: Mutex<ErrorLog>,
    pub(crate) messages_in: AtomicU64,
    pub(crate) messages_out: AtomicU64,
    pub(crate) dropped: AtomicU64,
    pub(crate) reconnects: AtomicU64,
}

/// A cheap handle to the driver.
#[derive(Clone)]
pub(crate) struct Handle {
    pub(crate) shared: Arc<Shared>,
    pub(crate) commands: mpsc::UnboundedSender<Cmd>,
}

impl Handle {
    /// Remove a subscription and send `UNSUB` (from `Drop`, so it cannot
    /// wait).
    pub(crate) fn unsubscribe(&self, sid: u64) {
        lock(&self.shared.subs).remove(&sid);
        let _ = self.commands.send(Cmd::Unsubscribe { sid });
    }

    /// Send `command` and wait for its completion within `limit`.
    pub(crate) async fn run(
        &self,
        what: &str,
        limit: Duration,
        command: impl FnOnce(oneshot::Sender<Result<(), NetError>>) -> Cmd,
    ) -> Result<(), NetError> {
        if self.shared.closed.load(Ordering::SeqCst) {
            return Err(NatsError::Closed.into());
        }
        let (done, wait) = oneshot::channel();
        self.commands
            .send(command(done))
            .map_err(|_| NetError::from(NatsError::Closed))?;
        match tokio::time::timeout(limit, wait).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(NatsError::Closed.into()),
            Err(_) => Err(NetError::Timeout {
                target: format!("{} ({what})", self.shared.settings.target),
                scope: TimeoutScope::Operation,
                after: limit,
            }),
        }
    }

    /// A random token of 22 base-62 characters from the injected source.
    pub(crate) fn token(&self) -> Result<String, NetError> {
        const DIGITS: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
        let mut out = String::with_capacity(22);
        while out.len() < 22 {
            let mut value =
                self.shared
                    .settings
                    .random
                    .next_u64()
                    .ok_or_else(|| NetError::Crypto {
                        reason: "the random source failed".into(),
                    })?;
            for _ in 0..10 {
                if out.len() == 22 {
                    break;
                }
                out.push(char::from(DIGITS[usize::try_from(value % 62).unwrap_or(0)]));
                value /= 62;
            }
        }
        Ok(out)
    }
}

/// A NATS client: one connection, owned by a background task, with
/// automatic reconnection and resubscription.
///
/// Clones share the connection. The connection stays open while the
/// client, a clone or a [`Subscription`] exists, or until
/// [`Self::close`]. A Tokio runtime is required: the connection is driven
/// by a task spawned on it.
///
/// # Delivery
///
/// Core NATS delivers at most once. [`Self::publish`] returns when the
/// message has been written to the connection; [`Self::flush`] returns
/// when the server has processed everything written before it, and fails
/// with the server's refusal if one arrived meanwhile (a permissions
/// violation). Neither says that a subscriber received the message:
/// messages published while nobody is subscribed, or while a subscriber
/// reconnects, are lost. Use [`super::jetstream`] for at-least-once
/// delivery.
///
/// ```
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use legalis_net::nats::NatsClient;
/// use legalis_net::test_util::nats::MockNatsServer;
///
/// let server = MockNatsServer::start()?;
/// let nats = NatsClient::connect_url(&server.url()).await?;
/// let mut sub = nats.subscribe("statutes.>").await?;
/// nats.publish("statutes.enacted", b"{\"id\":1}").await?;
/// let message = sub.next().await.ok_or("closed")?;
/// assert_eq!(message.subject(), "statutes.enacted");
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct NatsClient {
    pub(crate) handle: Handle,
}

impl fmt::Debug for NatsClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NatsClient")
            .field("target", &self.handle.shared.settings.target)
            .field("auth", &self.handle.shared.settings.auth)
            .finish_non_exhaustive()
    }
}

impl NatsClient {
    /// Start configuring a client for `host:port` (usually
    /// [`super::DEFAULT_PORT`]).
    pub fn builder(host: impl Into<String>, port: u16) -> NatsClientBuilder {
        NatsClientBuilder::new(host.into(), port)
    }

    /// A builder from `nats://[user:password@|token@]host[:port]`
    /// (`tls://` for TLS with the default [`crate::TlsOptions`]).
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidUrl`] (redacted) for another scheme, a missing
    /// host, or a path or query.
    pub fn builder_from_url(url: &str) -> Result<NatsClientBuilder, NetError> {
        NatsClientBuilder::from_url(url)
    }

    /// [`Self::builder_from_url`] then [`NatsClientBuilder::connect`].
    ///
    /// # Errors
    ///
    /// As both.
    pub async fn connect_url(url: &str) -> Result<Self, NetError> {
        Self::builder_from_url(url)?.connect().await
    }

    pub(crate) async fn start(settings: Settings) -> Result<Self, NetError> {
        let connection = NatsConnection::open(&settings).await?;
        let shared = Arc::new(Shared {
            info: Mutex::new(connection.info.clone()),
            settings,
            subs: Mutex::new(HashMap::new()),
            requests: Mutex::new(HashMap::new()),
            mux: tokio::sync::Mutex::new(None),
            mux_sid: AtomicU64::new(0),
            next_sid: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            errors: Mutex::new(ErrorLog::default()),
            messages_in: AtomicU64::new(0),
            messages_out: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            reconnects: AtomicU64::new(0),
        });
        let (commands, receiver) = mpsc::unbounded_channel();
        tokio::spawn(driver::run(Arc::clone(&shared), connection, receiver));
        Ok(Self {
            handle: Handle { shared, commands },
        })
    }

    /// The server's latest `INFO`.
    pub fn server_info(&self) -> ServerInfo {
        lock(&self.handle.shared.info).clone()
    }

    /// The server as `nats://host:port` or `tls://host:port`.
    pub fn target(&self) -> &str {
        &self.handle.shared.settings.target
    }

    /// Counters since the client was created.
    pub fn stats(&self) -> NatsStats {
        let s = &self.handle.shared;
        NatsStats {
            messages_in: s.messages_in.load(Ordering::SeqCst),
            messages_out: s.messages_out.load(Ordering::SeqCst),
            dropped: s.dropped.load(Ordering::SeqCst),
            reconnects: s.reconnects.load(Ordering::SeqCst),
        }
    }

    /// Whether the client is closed (by [`Self::close`], or because
    /// reconnection gave up).
    pub fn is_closed(&self) -> bool {
        self.handle.shared.closed.load(Ordering::SeqCst)
    }

    /// A new unique subject under the inbox prefix, for replies.
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] when the random source fails.
    pub fn new_inbox(&self) -> Result<String, NetError> {
        Ok(format!(
            "{}.{}",
            self.handle.shared.settings.inbox_prefix,
            self.handle.token()?
        ))
    }

    fn check_message(
        &self,
        headers: Option<&Headers>,
        payload: &[u8],
    ) -> Result<Option<Vec<u8>>, NetError> {
        let info = self.server_info();
        let block = match headers {
            Some(h) => {
                if !info.headers {
                    return Err(NatsError::HeadersUnsupported.into());
                }
                h.validate().map_err(NatsError::invalid)?;
                Some(h.encode())
            }
            None => None,
        };
        let size = block.as_ref().map_or(0, Vec::len) + payload.len();
        let size = u64::try_from(size).unwrap_or(u64::MAX);
        if info.max_payload > 0 && size > info.max_payload {
            return Err(NatsError::PayloadTooLarge {
                size,
                limit: info.max_payload,
            }
            .into());
        }
        Ok(block)
    }

    /// Publish `payload` to `subject`.
    ///
    /// # Errors
    ///
    /// [`NatsError::InvalidRequest`] for a subject with wildcards,
    /// whitespace or empty tokens; [`NatsError::PayloadTooLarge`];
    /// [`NatsError::Closed`]; [`NetError::Timeout`] when the connection is
    /// down for longer than the request timeout (the message is then not
    /// sent).
    pub async fn publish(&self, subject: &str, payload: impl AsRef<[u8]>) -> Result<(), NetError> {
        self.publish_with(subject, None, None, payload).await
    }

    /// Publish with an optional reply subject and headers.
    ///
    /// # Errors
    ///
    /// As [`Self::publish`]; [`NatsError::HeadersUnsupported`] when the
    /// server does not support headers; [`NatsError::InvalidRequest`] for
    /// header names or values that would break the header block.
    pub async fn publish_with(
        &self,
        subject: &str,
        reply: Option<&str>,
        headers: Option<&Headers>,
        payload: impl AsRef<[u8]>,
    ) -> Result<(), NetError> {
        check_subject(subject, false).map_err(NatsError::invalid)?;
        if let Some(reply) = reply {
            check_subject(reply, false).map_err(NatsError::invalid)?;
        }
        let payload = payload.as_ref();
        let block = self.check_message(headers, payload)?;
        let bytes = encode_pub(subject, reply, block.as_deref(), payload);
        let limit = self.handle.shared.settings.timeouts.request_timeout();
        self.handle
            .run("publish", limit, |done| Cmd::Write { bytes, done })
            .await?;
        self.handle
            .shared
            .messages_out
            .fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn add_subscription(
        &self,
        subject: &str,
        queue: Option<&str>,
    ) -> Result<Subscription, NetError> {
        check_subject(subject, true).map_err(NatsError::invalid)?;
        if let Some(queue) = queue {
            check_queue(queue).map_err(NatsError::invalid)?;
        }
        let shared = &self.handle.shared;
        let sid = shared.next_sid.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = mpsc::channel(shared.settings.subscription_capacity);
        let dropped = Arc::new(AtomicU64::new(0));
        lock(&shared.subs).insert(
            sid,
            SubEntry {
                subject: subject.to_string(),
                queue: queue.map(str::to_string),
                sender,
                dropped: Arc::clone(&dropped),
                epoch: 0,
            },
        );
        let subscription = Subscription::new(
            sid,
            subject.to_string(),
            receiver,
            dropped,
            self.handle.clone(),
        );
        let limit = shared.settings.timeouts.request_timeout();
        self.handle
            .run("subscribe", limit, |done| Cmd::Subscribe { sid, done })
            .await?;
        Ok(subscription)
    }

    /// Subscribe to `subject` (`*` matches one token, `>` the rest).
    ///
    /// # Errors
    ///
    /// [`NatsError::InvalidRequest`] for an invalid subject;
    /// [`NatsError::Closed`]; [`NetError::Timeout`].
    pub async fn subscribe(&self, subject: &str) -> Result<Subscription, NetError> {
        self.add_subscription(subject, None).await
    }

    /// Subscribe in queue group `queue`: each message goes to one member
    /// of the group.
    ///
    /// # Errors
    ///
    /// As [`Self::subscribe`].
    pub async fn queue_subscribe(
        &self,
        subject: &str,
        queue: &str,
    ) -> Result<Subscription, NetError> {
        self.add_subscription(subject, Some(queue)).await
    }

    /// Wait until the server has processed everything written before.
    ///
    /// # Errors
    ///
    /// A [`NatsError::PermissionViolation`] or other non-fatal server
    /// error that arrived since the previous flush completed (also one
    /// read before this flush began); [`NatsError::Disconnected`] if the
    /// connection was lost first; [`NetError::Timeout`].
    pub async fn flush(&self) -> Result<(), NetError> {
        let limit = self.handle.shared.settings.timeouts.request_timeout();
        self.handle
            .run("flush", limit, |done| Cmd::Flush { done })
            .await
    }

    async fn mux_prefix(&self) -> Result<String, NetError> {
        let shared = &self.handle.shared;
        let mut guard = shared.mux.lock().await;
        if let Some(prefix) = guard.as_ref() {
            return Ok(prefix.clone());
        }
        let prefix = self.new_inbox()?;
        let sid = shared.next_sid.fetch_add(1, Ordering::SeqCst);
        // Replies are routed by the driver; the queue is never used.
        let (sender, _unused) = mpsc::channel(1);
        lock(&shared.subs).insert(
            sid,
            SubEntry {
                subject: format!("{prefix}.*"),
                queue: None,
                sender,
                dropped: Arc::new(AtomicU64::new(0)),
                epoch: 0,
            },
        );
        shared.mux_sid.store(sid, Ordering::SeqCst);
        let limit = shared.settings.timeouts.request_timeout();
        self.handle
            .run("subscribe", limit, |done| Cmd::Subscribe { sid, done })
            .await?;
        *guard = Some(prefix.clone());
        Ok(prefix)
    }

    /// Send a request and wait for the first reply, within the request
    /// timeout.
    ///
    /// # Errors
    ///
    /// [`NatsError::NoResponders`] when nobody is subscribed (status 503);
    /// [`NetError::Timeout`]; [`NatsError::Disconnected`] when the
    /// connection was lost while waiting; the errors of
    /// [`Self::publish_with`].
    pub async fn request(
        &self,
        subject: &str,
        payload: impl AsRef<[u8]>,
    ) -> Result<Message, NetError> {
        let limit = self.handle.shared.settings.timeouts.request_timeout();
        self.request_with(subject, None, payload, limit).await
    }

    /// [`Self::request`] with headers and an explicit deadline.
    ///
    /// # Errors
    ///
    /// As [`Self::request`].
    pub async fn request_with(
        &self,
        subject: &str,
        headers: Option<&Headers>,
        payload: impl AsRef<[u8]>,
        timeout: Duration,
    ) -> Result<Message, NetError> {
        check_subject(subject, false).map_err(NatsError::invalid)?;
        let started = tokio::time::Instant::now();
        let prefix = self.mux_prefix().await?;
        let token = self.handle.token()?;
        let (sender, receiver) = oneshot::channel();
        let shared = &self.handle.shared;
        lock(&shared.requests).insert(token.clone(), sender);
        let reply = format!("{prefix}.{token}");
        let outcome = async {
            self.publish_with(subject, Some(&reply), headers, payload)
                .await?;
            let left = timeout.saturating_sub(started.elapsed());
            match tokio::time::timeout(left, receiver).await {
                Ok(Ok(message)) => Ok(message),
                Ok(Err(_)) => Err(NatsError::disconnected("request").into()),
                Err(_) => Err(NetError::Timeout {
                    target: format!("{} (request {subject})", shared.settings.target),
                    scope: TimeoutScope::Operation,
                    after: timeout,
                }),
            }
        }
        .await;
        lock(&shared.requests).remove(&token);
        let message = outcome?;
        if message.status() == Some(503) {
            return Err(NatsError::NoResponders {
                subject: subject.to_string(),
            }
            .into());
        }
        Ok(message)
    }

    /// Close the connection: pending requests fail, subscriptions end.
    pub async fn close(&self) {
        let (done, wait) = oneshot::channel();
        if self.handle.commands.send(Cmd::Close { done }).is_ok() {
            let _ = tokio::time::timeout(Duration::from_secs(5), wait).await;
        }
    }
}

impl NatsClientBuilder {
    /// Connect, authenticate and start the connection task.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] for an empty host;
    /// [`NatsError::AuthRequiresTls`], [`NatsError::TlsRequired`],
    /// [`NatsError::TlsUnavailable`], [`NatsError::NoNonce`],
    /// [`NatsError::AuthenticationFailed`]; transport, TLS and timeout
    /// errors of the first connection (it is not retried).
    pub async fn connect(self) -> Result<NatsClient, NetError> {
        NatsClient::start(self.settings()?).await
    }
}
