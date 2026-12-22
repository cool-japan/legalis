//! An MQTT 3.1.1 / 5.0 mock broker (feature `test-util` with `mqtt`) with
//! real sessions, so code that uses an MQTT client can be tested without a
//! broker.
//!
//! Supported: `CONNECT` (both versions; clean start, session expiry,
//! assigned client ids, session take-over, user name and password),
//! `PUBLISH` at QoS 0, 1 and 2 in both directions with the full
//! acknowledgement flows, persistent sessions (subscriptions, queued
//! messages for offline clients, messages in flight re-sent with DUP on
//! resumption), `SUBSCRIBE` / `UNSUBSCRIBE` with wildcards, shared
//! subscriptions, no-local, retain-as-published and retain handling,
//! retained messages, wills (on a lost connection or MQTT 5 `DISCONNECT`
//! 0x04), keep-alive enforcement, `PINGREQ`, maximum packet size, maximum
//! QoS, retain availability, receive maximum, and TLS.
//!
//! Faults can be injected: acknowledgements withheld and the connection
//! dropped ([`MockMqttBroker::drop_next_acks`]), acknowledgements held
//! on an open connection ([`MockMqttBroker::hold_acks`]), every session forgotten
//! ([`MockMqttBroker::forget_sessions`]), every connection reset
//! ([`MockMqttBroker::kill_connections`]), and `PINGREQ` left unanswered
//! ([`MockMqttBroker::ignore_pings`]).
//!
//! ```
//! # #[tokio::main(flavor = "multi_thread", worker_threads = 2)]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use std::time::Duration;
//! use legalis_net::mqtt::{MqttClient, QoS};
//! use legalis_net::test_util::mqtt::{AckKind, MockMqttBroker};
//!
//! let broker = MockMqttBroker::start()?;
//! let mqtt = MqttClient::builder("127.0.0.1", broker.port())
//!     .client_id("sensor-1")
//!     .clean_start(false)
//!     .session_expiry(Duration::from_secs(60))
//!     .connect()
//!     .await?;
//! // The first PUBACK is lost with the connection; the client resumes the
//! // session and sends the message again with DUP set.
//! broker.drop_next_acks(AckKind::PubAck, 1);
//! mqtt.publish("sensors/1", b"21.5", QoS::AtLeastOnce).await?;
//! let received = broker.received();
//! assert_eq!(received.len(), 2);
//! assert!(received[1].dup());
//! # Ok(())
//! # }
//! ```
//!
//! The broker reuses the client's packet codec (`crate::mqtt`), so codec
//! bugs that are symmetric would not show here; interoperability with
//! Eclipse Mosquitto is tested separately.

mod session;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use zeroize::Zeroizing;

use super::TestPki;
use super::io::{ServerThread, accept_loop, bind_local, wait_until};
use crate::error::NetError;
use crate::mqtt::{CodecPacket, CodecProperties, CodecPublish, CodecVersion, QoS, topic_matches};

/// A connection is closed after this long without traffic (when the
/// client set no keep-alive).
const IDLE_LIMIT: Duration = Duration::from_secs(60);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Which acknowledgement [`MockMqttBroker::drop_next_acks`] withholds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AckKind {
    /// `PUBACK` to a QoS 1 publish.
    PubAck,
    /// `PUBREC` to a QoS 2 publish.
    PubRec,
    /// `PUBCOMP` to a `PUBREL`.
    PubComp,
}

/// A `CONNECT` the broker received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedConnect {
    pub(crate) client_id: String,
    pub(crate) version: u8,
    pub(crate) clean_start: bool,
    pub(crate) keep_alive: u16,
    pub(crate) session_expiry: Option<u32>,
    pub(crate) username: Option<String>,
    pub(crate) has_password: bool,
    pub(crate) will_topic: Option<String>,
    pub(crate) session_present: bool,
}

impl RecordedConnect {
    /// The client id sent (empty if the broker assigned one).
    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    /// 4 for 3.1.1, 5 for 5.0.
    pub fn protocol_level(&self) -> u8 {
        self.version
    }

    /// The clean-start flag.
    pub fn clean_start(&self) -> bool {
        self.clean_start
    }

    /// The keep-alive in seconds.
    pub fn keep_alive(&self) -> u16 {
        self.keep_alive
    }

    /// The MQTT 5 session expiry, if sent.
    pub fn session_expiry(&self) -> Option<u32> {
        self.session_expiry
    }

    /// The user name, if sent.
    pub fn username(&self) -> Option<&str> {
        self.username.as_deref()
    }

    /// Whether a password was sent (its value is not recorded).
    pub fn has_password(&self) -> bool {
        self.has_password
    }

    /// The will topic, if a will was sent.
    pub fn will_topic(&self) -> Option<&str> {
        self.will_topic.as_deref()
    }

    /// Whether the broker answered with a resumed session.
    pub fn session_present(&self) -> bool {
        self.session_present
    }
}

/// A `PUBLISH` the broker received from a client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedPublish {
    pub(crate) client_id: String,
    pub(crate) topic: String,
    pub(crate) payload: Vec<u8>,
    pub(crate) qos: QoS,
    pub(crate) retain: bool,
    pub(crate) dup: bool,
    pub(crate) packet_id: u16,
}

impl ReceivedPublish {
    /// The publishing client.
    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    /// The topic.
    pub fn topic(&self) -> &str {
        &self.topic
    }

    /// The payload.
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// The QoS.
    pub fn qos(&self) -> QoS {
        self.qos
    }

    /// The retain flag.
    pub fn retain(&self) -> bool {
        self.retain
    }

    /// The DUP flag.
    pub fn dup(&self) -> bool {
        self.dup
    }

    /// The packet identifier (0 for QoS 0).
    pub fn packet_id(&self) -> u16 {
        self.packet_id
    }
}

/// Configures a [`MockMqttBroker`].
#[derive(Default)]
pub struct MockMqttBrokerBuilder {
    users: Vec<(String, Zeroizing<Vec<u8>>)>,
    tls: Option<Arc<rustls::ServerConfig>>,
    tls_error: Option<NetError>,
    max_packet_size: Option<u32>,
    maximum_qos: Option<QoS>,
    retain_unavailable: bool,
    receive_maximum: Option<u16>,
    server_keep_alive: Option<u16>,
    v311_only: bool,
}

impl fmt::Debug for MockMqttBrokerBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockMqttBrokerBuilder")
            .field("users", &self.users.len())
            .field("tls", &self.tls.is_some())
            .finish_non_exhaustive()
    }
}

impl MockMqttBrokerBuilder {
    /// Require a user name and password; call again for more users.
    pub fn user(mut self, name: &str, password: &[u8]) -> Self {
        self.users
            .push((name.to_string(), Zeroizing::new(password.to_vec())));
        self
    }

    /// Serve MQTT over TLS with the server certificate of `pki`.
    pub fn tls(mut self, pki: &TestPki) -> Self {
        match pki.server_config(&[]) {
            Ok(config) => self.tls = Some(config),
            Err(e) => self.tls_error = Some(e),
        }
        self
    }

    /// Refuse packets larger than `bytes` (announced to MQTT 5 clients).
    pub fn max_packet_size(mut self, bytes: u32) -> Self {
        self.max_packet_size = Some(bytes);
        self
    }

    /// The highest QoS accepted (announced to MQTT 5 clients; grants are
    /// capped for both versions).
    pub fn maximum_qos(mut self, qos: QoS) -> Self {
        self.maximum_qos = Some(qos);
        self
    }

    /// Refuse retained messages (announced to MQTT 5 clients).
    pub fn without_retain(mut self) -> Self {
        self.retain_unavailable = true;
        self
    }

    /// Announce a Receive Maximum to MQTT 5 clients.
    pub fn receive_maximum(mut self, count: u16) -> Self {
        self.receive_maximum = Some(count);
        self
    }

    /// Impose a keep-alive on MQTT 5 clients (Server Keep Alive).
    pub fn server_keep_alive(mut self, seconds: u16) -> Self {
        self.server_keep_alive = Some(seconds);
        self
    }

    /// Refuse MQTT 5 with "unsupported protocol version".
    pub fn v311_only(mut self) -> Self {
        self.v311_only = true;
        self
    }

    /// Bind `127.0.0.1:0` and start serving.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if binding fails; TLS configuration errors.
    pub fn start(self) -> Result<MockMqttBroker, NetError> {
        if let Some(e) = self.tls_error {
            return Err(e);
        }
        let (listener, addr) = bind_local()?;
        let shared = Arc::new(Shared {
            config: Config {
                users: self.users,
                tls: self.tls,
                max_packet_size: self.max_packet_size,
                maximum_qos: self.maximum_qos.unwrap_or(QoS::ExactlyOnce),
                retain_available: !self.retain_unavailable,
                receive_maximum: self.receive_maximum,
                server_keep_alive: self.server_keep_alive,
                v311_only: self.v311_only,
            },
            state: Mutex::new(State::default()),
            next_conn: AtomicU64::new(1),
            next_assigned: AtomicU64::new(1),
            connections: AtomicUsize::new(0),
            kill_epoch: AtomicU64::new(0),
            ignore_pings: AtomicBool::new(false),
            hold_acks: AtomicBool::new(false),
            drop_acks: Mutex::new(None),
            connects: Mutex::new(Vec::new()),
            received: Mutex::new(Vec::new()),
            failures: Mutex::new(Vec::new()),
            tls_groups: Mutex::new(Vec::new()),
        });
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread = {
            let shared = Arc::clone(&shared);
            let flag = Arc::clone(&shutdown);
            ServerThread::spawn("legalis-net-mock-mqtt", Arc::clone(&shutdown), move || {
                let conn_flag = Arc::clone(&flag);
                accept_loop(&listener, &flag, move |tcp| {
                    shared.connections.fetch_add(1, Ordering::SeqCst);
                    session::serve(tcp, &shared, &conn_flag);
                });
            })?
        };
        Ok(MockMqttBroker {
            addr,
            shared,
            _thread: thread,
        })
    }
}

struct Config {
    users: Vec<(String, Zeroizing<Vec<u8>>)>,
    tls: Option<Arc<rustls::ServerConfig>>,
    max_packet_size: Option<u32>,
    maximum_qos: QoS,
    retain_available: bool,
    receive_maximum: Option<u16>,
    server_keep_alive: Option<u16>,
    v311_only: bool,
}

/// A message on its way to a client.
#[derive(Clone)]
struct Outbound {
    publish: CodecPublish,
    /// PUBREC received, PUBREL sent (QoS 2).
    released: bool,
}

/// A client session, kept across connections when persistent.
struct ClientSession {
    version: CodecVersion,
    persistent: bool,
    connection: Option<u64>,
    subs: BTreeMap<String, u8>,
    inflight: BTreeMap<u16, Outbound>,
    queued: VecDeque<CodecPublish>,
    inbound_qos2: HashSet<u16>,
    next_id: u16,
}

impl ClientSession {
    fn new(version: CodecVersion, persistent: bool) -> Self {
        Self {
            version,
            persistent,
            connection: None,
            subs: BTreeMap::new(),
            inflight: BTreeMap::new(),
            queued: VecDeque::new(),
            inbound_qos2: HashSet::new(),
            next_id: 0,
        }
    }

    fn allocate(&mut self) -> u16 {
        loop {
            self.next_id = self.next_id.checked_add(1).unwrap_or(1);
            if !self.inflight.contains_key(&self.next_id) {
                return self.next_id;
            }
        }
    }
}

#[derive(Default)]
struct State {
    sessions: HashMap<String, ClientSession>,
    outboxes: HashMap<u64, (String, Sender<Vec<u8>>)>,
    retained: BTreeMap<String, CodecPublish>,
    share_turn: u64,
}

impl State {
    /// Send (or queue) `publish` to `client`'s session at `qos`.
    fn deliver(&mut self, client: &str, mut publish: CodecPublish) {
        let Some(session) = self.sessions.get_mut(client) else {
            return;
        };
        let version = session.version;
        if publish.qos != QoS::AtMostOnce {
            publish.packet_id = session.allocate();
        } else {
            publish.packet_id = 0;
        }
        publish.dup = false;
        let outbox = session
            .connection
            .and_then(|id| self.outboxes.get(&id).map(|(_, s)| s.clone()));
        match outbox {
            Some(outbox) => {
                if publish.qos != QoS::AtMostOnce {
                    session.inflight.insert(
                        publish.packet_id,
                        Outbound {
                            publish: publish.clone(),
                            released: false,
                        },
                    );
                }
                let _ = outbox.send(CodecPacket::Publish(publish).encode(version));
            }
            None if session.persistent && publish.qos != QoS::AtMostOnce => {
                session.queued.push_back(publish);
            }
            None => {}
        }
    }

    /// Route an application message to every matching subscription.
    fn route(&mut self, from: Option<&str>, publish: &CodecPublish) {
        let mut targets: Vec<(String, u8)> = Vec::new();
        let mut shared_groups: BTreeMap<(String, String), Vec<(String, u8)>> = BTreeMap::new();
        for (client, session) in &self.sessions {
            let mut best: Option<u8> = None;
            for (filter, options) in &session.subs {
                if !topic_matches(filter, &publish.topic) {
                    continue;
                }
                if options & 0x04 != 0 && Some(client.as_str()) == from {
                    continue;
                }
                if let Some(rest) = filter.strip_prefix("$share/") {
                    let group = rest.split('/').next().unwrap_or_default().to_string();
                    shared_groups
                        .entry((group, filter.clone()))
                        .or_default()
                        .push((client.clone(), *options));
                    continue;
                }
                best = Some(best.map_or(*options, |b| {
                    if (*options & 3) > (b & 3) {
                        *options
                    } else {
                        b
                    }
                }));
            }
            if let Some(options) = best {
                targets.push((client.clone(), options));
            }
        }
        for members in shared_groups.values_mut() {
            members.sort();
            self.share_turn += 1;
            let index = usize::try_from(self.share_turn).unwrap_or(0) % members.len();
            targets.push(members[index].clone());
        }
        for (client, options) in targets {
            let granted = QoS::from_bits(options & 3).unwrap_or(QoS::AtMostOnce);
            let mut out = publish.clone();
            out.qos = out.qos.min(granted);
            // Retain as published (MQTT 5), else cleared on live delivery.
            out.retain = publish.retain && options & 0x08 != 0;
            out.properties.subscription_ids.clear();
            out.properties.topic_alias = None;
            self.deliver(&client, out);
        }
    }
}

struct Shared {
    config: Config,
    state: Mutex<State>,
    next_conn: AtomicU64,
    next_assigned: AtomicU64,
    connections: AtomicUsize,
    kill_epoch: AtomicU64,
    ignore_pings: AtomicBool,
    hold_acks: AtomicBool,
    drop_acks: Mutex<Option<(AckKind, usize)>>,
    connects: Mutex<Vec<RecordedConnect>>,
    received: Mutex<Vec<ReceivedPublish>>,
    failures: Mutex<Vec<String>>,
    tls_groups: Mutex<Vec<String>>,
}

impl Shared {
    /// Whether to withhold this acknowledgement (and drop the connection).
    fn take_drop(&self, kind: AckKind) -> bool {
        let mut slot = lock(&self.drop_acks);
        match slot.as_mut() {
            Some((k, n)) if *k == kind && *n > 0 => {
                *n -= 1;
                if *n == 0 {
                    *slot = None;
                }
                true
            }
            _ => false,
        }
    }

    fn publish_application(&self, from: Option<&str>, publish: &CodecPublish) {
        let mut state = lock(&self.state);
        if publish.retain {
            if publish.payload.is_empty() {
                state.retained.remove(&publish.topic);
            } else {
                let mut kept = publish.clone();
                kept.dup = false;
                state.retained.insert(publish.topic.clone(), kept);
            }
        }
        state.route(from, publish);
    }
}

/// A running MQTT mock broker; stops when dropped.
pub struct MockMqttBroker {
    addr: SocketAddr,
    shared: Arc<Shared>,
    _thread: ServerThread,
}

impl fmt::Debug for MockMqttBroker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockMqttBroker")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

impl MockMqttBroker {
    /// Start a broker with default settings (no authentication, no TLS).
    ///
    /// # Errors
    ///
    /// As [`MockMqttBrokerBuilder::start`].
    pub fn start() -> Result<Self, NetError> {
        Self::builder().start()
    }

    /// Configure a broker.
    pub fn builder() -> MockMqttBrokerBuilder {
        MockMqttBrokerBuilder::default()
    }

    /// The listening address.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The listening port.
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// `mqtt://127.0.0.1:<port>` (`mqtts://` with TLS).
    pub fn url(&self) -> String {
        let scheme = if self.shared.config.tls.is_some() {
            "mqtts"
        } else {
            "mqtt"
        };
        format!("{scheme}://127.0.0.1:{}", self.addr.port())
    }

    /// Connections accepted so far.
    pub fn connections(&self) -> usize {
        self.shared.connections.load(Ordering::SeqCst)
    }

    /// The `CONNECT` packets received (passwords not recorded).
    pub fn connects(&self) -> Vec<RecordedConnect> {
        lock(&self.shared.connects).clone()
    }

    /// Every `PUBLISH` received from clients, in order (duplicates
    /// included, with their DUP flag and packet identifier).
    pub fn received(&self) -> Vec<ReceivedPublish> {
        lock(&self.shared.received).clone()
    }

    /// Problems the broker noticed (refused connections, protocol errors).
    pub fn failures(&self) -> Vec<String> {
        lock(&self.shared.failures).clone()
    }

    /// The key-exchange groups of TLS connections, in order.
    pub fn tls_key_exchange_groups(&self) -> Vec<String> {
        lock(&self.shared.tls_groups).clone()
    }

    /// The retained message of `topic`, if any.
    pub fn retained(&self, topic: &str) -> Option<Vec<u8>> {
        lock(&self.shared.state)
            .retained
            .get(topic)
            .map(|p| p.payload.clone())
    }

    /// Sessions stored (connected or not).
    pub fn session_count(&self) -> usize {
        lock(&self.shared.state).sessions.len()
    }

    /// Subscriptions of `client_id`'s session.
    pub fn subscriptions(&self, client_id: &str) -> Vec<String> {
        lock(&self.shared.state)
            .sessions
            .get(client_id)
            .map(|s| s.subs.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Publish from the broker side to every matching subscription.
    pub fn publish(&self, topic: &str, payload: &[u8], qos: QoS, retain: bool) {
        let publish = CodecPublish {
            dup: false,
            qos,
            retain,
            topic: topic.to_string(),
            packet_id: 0,
            properties: CodecProperties::default(),
            payload: payload.to_vec(),
        };
        self.shared.publish_application(None, &publish);
    }

    /// Withhold the next `count` acknowledgements of `kind` and drop the
    /// connection each time (the message itself is processed).
    pub fn drop_next_acks(&self, kind: AckKind, count: usize) {
        *lock(&self.shared.drop_acks) = (count > 0).then_some((kind, count));
    }

    /// Forget every session (the next `CONNECT` gets no session) and
    /// reset every connection.
    pub fn forget_sessions(&self) {
        lock(&self.shared.state).sessions.clear();
        self.kill_connections();
    }

    /// Reset every open connection.
    pub fn kill_connections(&self) {
        self.shared.kill_epoch.fetch_add(1, Ordering::SeqCst);
    }

    /// Stop (or resume) acknowledging client publishes (`PUBACK` /
    /// `PUBREC`) while keeping the connection open.
    pub fn hold_acks(&self, hold: bool) {
        self.shared.hold_acks.store(hold, Ordering::SeqCst);
    }

    /// Stop (or resume) answering `PINGREQ`.
    pub fn ignore_pings(&self, ignore: bool) {
        self.shared.ignore_pings.store(ignore, Ordering::SeqCst);
    }

    /// Wait until at least `count` publishes were received.
    ///
    /// # Errors
    ///
    /// [`NetError::Timeout`] after `timeout`.
    pub fn wait_for_received(&self, count: usize, timeout: Duration) -> Result<(), NetError> {
        wait_until("mock MQTT publishes", timeout, || {
            (lock(&self.shared.received).len() >= count).then_some(())
        })
    }

    /// Wait until `client_id` is subscribed to `filter`.
    ///
    /// # Errors
    ///
    /// [`NetError::Timeout`] after `timeout`.
    pub fn wait_for_subscription(
        &self,
        client_id: &str,
        filter: &str,
        timeout: Duration,
    ) -> Result<(), NetError> {
        wait_until("mock MQTT subscription", timeout, || {
            self.subscriptions(client_id)
                .iter()
                .any(|f| f == filter)
                .then_some(())
        })
    }

    /// Wait until at least `count` connections were accepted.
    ///
    /// # Errors
    ///
    /// [`NetError::Timeout`] after `timeout`.
    pub fn wait_for_connections(&self, count: usize, timeout: Duration) -> Result<(), NetError> {
        wait_until("mock MQTT connections", timeout, || {
            (self.connections() >= count).then_some(())
        })
    }
}
