//! The MQTT client handle and its subscriptions.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};

use super::codec::{MAX_REMAINING, Packet, Publish};
use super::connection::{BrokerInfo, MqttConnection};
use super::driver;
use super::error::MqttError;
use super::options::{DEFAULT_V311_MAX_OUTBOUND_PACKET_SIZE, MqttClientBuilder, Settings};
use super::topic::{check_filter, check_topic};
use super::types::{
    MqttMessage, ProtocolVersion, PublishOptions, QoS, ReasonCode, SubscribeOptions,
};
use crate::error::{NetError, TimeoutScope};

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What the driver puts into a subscription's queue.
#[derive(Debug)]
pub(crate) enum Item {
    Message(MqttMessage),
    Reconnected { session_present: bool },
}

/// A subscription as the driver sees it.
pub(crate) struct LocalSub {
    pub(crate) id: u64,
    pub(crate) filter: String,
    pub(crate) options: u8,
    pub(crate) sender: mpsc::Sender<Item>,
    pub(crate) dropped: Arc<AtomicU64>,
    /// The broker granted this subscription (its `SUBACK` arrived), so a
    /// new connection without a session subscribes it again. A
    /// subscription whose first `SUBSCRIBE` is still pending is sent by
    /// its own command instead (sending it from both places made the
    /// broker deliver retained messages twice).
    pub(crate) confirmed: bool,
}

/// A command for the driver.
pub(crate) enum Cmd {
    Publish {
        publish: Box<Publish>,
        done: oneshot::Sender<Result<(), NetError>>,
    },
    Subscribe {
        /// The local subscriptions, one per filter, in the same order.
        ids: Vec<u64>,
        filters: Vec<(String, u8)>,
        done: oneshot::Sender<Result<Vec<u8>, NetError>>,
    },
    Unsubscribe {
        filters: Vec<String>,
        done: Option<oneshot::Sender<Result<(), NetError>>>,
    },
    Disconnect {
        code: u8,
        done: oneshot::Sender<()>,
    },
}

/// State shared by the handles and the driver.
pub(crate) struct Shared {
    pub(crate) settings: Settings,
    pub(crate) info: Mutex<BrokerInfo>,
    pub(crate) client_id: Mutex<String>,
    pub(crate) subs: Mutex<Vec<LocalSub>>,
    pub(crate) next_sub: AtomicU64,
    pub(crate) closed: AtomicBool,
    pub(crate) messages_in: AtomicU64,
    pub(crate) messages_out: AtomicU64,
    pub(crate) dropped: AtomicU64,
    pub(crate) unrouted: AtomicU64,
    pub(crate) reconnects: AtomicU64,
}

/// Counters of a client.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct MqttStats {
    messages_in: u64,
    messages_out: u64,
    dropped: u64,
    unrouted: u64,
    reconnects: u64,
}

impl MqttStats {
    /// Messages received.
    pub fn messages_in(&self) -> u64 {
        self.messages_in
    }

    /// Messages published (QoS 0 written, QoS 1 / 2 acknowledged).
    pub fn messages_out(&self) -> u64 {
        self.messages_out
    }

    /// QoS 0 messages dropped because a subscription's queue was full.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Messages received that matched no subscription of this client, and
    /// were therefore acknowledged and discarded. A resumed session's
    /// queued messages arrive right after connecting; subscriptions made
    /// afterwards with [`MqttClient::subscribe`] can miss them, which
    /// [`MqttClientBuilder::connect_with_subscriptions`] avoids.
    pub fn unrouted(&self) -> u64 {
        self.unrouted
    }

    /// Successful reconnections.
    pub fn reconnects(&self) -> u64 {
        self.reconnects
    }
}

/// An MQTT 3.1.1 / 5.0 client: one connection, owned by a background
/// task, with keep-alive, reconnection and session resumption.
///
/// Clones share the connection. A Tokio runtime is required.
///
/// # Delivery
///
/// * QoS 0: [`Self::publish`] returns once the packet is written.
/// * QoS 1: it returns at `PUBACK`. After a reconnect the message is sent
///   again (with DUP when the session was resumed, as a new message when
///   it was not): at least once.
/// * QoS 2: it returns at `PUBCOMP`. After a reconnect that resumes the
///   session, the client continues the exchange (`PUBLISH` with DUP, or
///   `PUBREL`); when the broker lost the session, a QoS 2 message already
///   sent fails with [`MqttError::SessionLost`] instead of risking a
///   second delivery.
///
/// When the wait for a QoS 1 / 2 acknowledgement times out, the message
/// stays in the session and is still sent, also when it was still queued
/// behind a full inflight window or a reconnection; the timeout only ends
/// the wait. The exception is a message that fails for good: refused by
/// the broker, [`MqttError::SessionLost`], [`MqttError::SendFailed`] or
/// [`MqttError::Closed`] (the caller that gave up does not see these). A
/// QoS 0 message whose caller gave up before it could be written is
/// discarded (at most once). Session state lives in memory: it does not
/// survive the process.
///
/// A message from the broker that matches no subscription of this client
/// is acknowledged and discarded (counted in [`MqttStats::unrouted`]). A
/// resumed session's queued messages arrive right after connecting: give
/// the subscriptions to [`MqttClientBuilder::connect_with_subscriptions`]
/// so that they exist before the first message is read.
///
/// A QoS 1 / 2 publish that the broker answers by closing the connection
/// (an MQTT 3.1.1 broker does this for a packet above its size limit)
/// would be re-sent on every reconnection. Consecutive losses with
/// publishes outstanding and no acknowledgement in between lengthen the
/// reconnect backoff, and after five of them (or the reconnect policy's
/// attempts, if fewer) the first such publish fails with
/// [`MqttError::SendFailed`] and leaves the session.
///
/// ```
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use legalis_net::mqtt::{MqttClient, QoS};
/// use legalis_net::test_util::mqtt::MockMqttBroker;
///
/// let broker = MockMqttBroker::start()?;
/// let mqtt = MqttClient::connect_url(&broker.url()).await?;
/// let mut sensors = mqtt.subscribe("twins/+/temperature", QoS::AtLeastOnce).await?;
/// mqtt.publish("twins/7/temperature", b"21.5", QoS::AtLeastOnce).await?;
/// let message = sensors.next().await.ok_or("closed")?;
/// assert_eq!(message.payload(), b"21.5");
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct MqttClient {
    pub(crate) shared: Arc<Shared>,
    pub(crate) commands: mpsc::UnboundedSender<Cmd>,
}

impl fmt::Debug for MqttClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MqttClient")
            .field("target", &self.shared.settings.target)
            .field("version", &self.shared.settings.version)
            .field("client_id", &*lock(&self.shared.client_id))
            .finish_non_exhaustive()
    }
}

impl MqttClient {
    /// Start configuring a client for `host:port` (usually
    /// [`super::DEFAULT_PORT`], or [`super::DEFAULT_TLS_PORT`] with TLS).
    pub fn builder(host: impl Into<String>, port: u16) -> MqttClientBuilder {
        MqttClientBuilder::new(host.into(), port)
    }

    /// A builder from `mqtt://[user[:password]@]host[:port][?client_id=..]`
    /// (`mqtts://` for TLS with the default [`crate::TlsOptions`]).
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidUrl`] (redacted) for another scheme, a missing
    /// host, a path, or an unknown query parameter.
    pub fn builder_from_url(url: &str) -> Result<MqttClientBuilder, NetError> {
        MqttClientBuilder::from_url(url)
    }

    /// [`Self::builder_from_url`] then [`MqttClientBuilder::connect`].
    ///
    /// # Errors
    ///
    /// As both.
    pub async fn connect_url(url: &str) -> Result<Self, NetError> {
        Self::builder_from_url(url)?.connect().await
    }

    async fn start(
        settings: Settings,
        initial: &[(&str, SubscribeOptions)],
    ) -> Result<(Self, Vec<MqttSubscription>), NetError> {
        for (filter, _) in initial {
            Self::check_subscription(settings.version, filter)?;
        }
        let connection =
            MqttConnection::open(&settings, &settings.client_id, settings.clean_start).await?;
        let client_id = connection
            .info
            .assigned_client_id
            .clone()
            .unwrap_or_else(|| settings.client_id.clone());
        let shared = Arc::new(Shared {
            info: Mutex::new(connection.info.clone()),
            client_id: Mutex::new(client_id),
            settings,
            subs: Mutex::new(Vec::new()),
            next_sub: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            messages_in: AtomicU64::new(0),
            messages_out: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            unrouted: AtomicU64::new(0),
            reconnects: AtomicU64::new(0),
        });
        let (commands, receiver) = mpsc::unbounded_channel();
        let client = Self { shared, commands };
        // Registered before the driver reads anything, so the messages a
        // resumed session sends right after CONNACK find them.
        let mut subscriptions = Vec::with_capacity(initial.len());
        let mut filters = Vec::with_capacity(initial.len());
        let mut ids = Vec::with_capacity(initial.len());
        for (filter, options) in initial {
            let (subscription, entry) = client.register(filter, *options);
            ids.push(subscription.id);
            subscriptions.push(subscription);
            filters.push(entry);
        }
        tokio::spawn(driver::run(
            Arc::clone(&client.shared),
            connection,
            receiver,
        ));
        if !filters.is_empty() {
            let (done, wait) = oneshot::channel();
            let codes = client
                .wait("subscribe", Cmd::Subscribe { ids, filters, done }, wait)
                .await;
            let codes = match codes {
                Ok(codes) => codes,
                Err(e) => {
                    drop(subscriptions);
                    client.disconnect().await;
                    return Err(e);
                }
            };
            for (i, subscription) in subscriptions.iter_mut().enumerate() {
                let code = codes.get(i).copied().unwrap_or(0x80);
                match QoS::from_bits(code) {
                    Some(granted) => subscription.granted = granted,
                    None => {
                        let filter = subscription.filter.clone();
                        drop(subscriptions);
                        client.disconnect().await;
                        return Err(MqttError::SubscriptionRefused {
                            filter,
                            code: ReasonCode::new(code),
                        }
                        .into());
                    }
                }
            }
        }
        Ok((client, subscriptions))
    }

    /// Check a filter before anything is sent.
    fn check_subscription(version: ProtocolVersion, filter: &str) -> Result<(), NetError> {
        check_filter(filter).map_err(MqttError::invalid)?;
        if version == ProtocolVersion::V311 && filter.starts_with("$share/") {
            return Err(MqttError::invalid("shared subscriptions need MQTT 5").into());
        }
        Ok(())
    }

    /// Create the local side of a subscription (its queue), returning the
    /// filter entry of the `SUBSCRIBE` to send.
    fn register(
        &self,
        filter: &str,
        options: SubscribeOptions,
    ) -> (MqttSubscription, (String, u8)) {
        let byte = options.byte(self.shared.settings.version);
        let id = self.shared.next_sub.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = mpsc::channel(self.shared.settings.subscription_capacity);
        let dropped = Arc::new(AtomicU64::new(0));
        lock(&self.shared.subs).push(LocalSub {
            id,
            filter: filter.to_string(),
            options: byte,
            sender,
            dropped: Arc::clone(&dropped),
            confirmed: false,
        });
        let subscription = MqttSubscription {
            id,
            filter: filter.to_string(),
            granted: options.qos_value(),
            receiver,
            dropped,
            dropped_total: 0,
            client: self.clone(),
            active: true,
        };
        (subscription, (filter.to_string(), byte))
    }

    /// What the broker announced on the latest connection.
    pub fn broker_info(&self) -> BrokerInfo {
        lock(&self.shared.info).clone()
    }

    /// The client id in use (assigned by the broker if it chose one).
    pub fn client_id(&self) -> String {
        lock(&self.shared.client_id).clone()
    }

    /// The broker as `mqtt://host:port` or `mqtts://host:port`.
    pub fn target(&self) -> &str {
        &self.shared.settings.target
    }

    /// Counters since the client was created.
    pub fn stats(&self) -> MqttStats {
        let s = &self.shared;
        MqttStats {
            messages_in: s.messages_in.load(Ordering::SeqCst),
            messages_out: s.messages_out.load(Ordering::SeqCst),
            dropped: s.dropped.load(Ordering::SeqCst),
            unrouted: s.unrouted.load(Ordering::SeqCst),
            reconnects: s.reconnects.load(Ordering::SeqCst),
        }
    }

    /// Whether the client is closed.
    pub fn is_closed(&self) -> bool {
        self.shared.closed.load(Ordering::SeqCst)
    }

    async fn wait<T>(
        &self,
        what: &str,
        command: Cmd,
        wait: oneshot::Receiver<Result<T, NetError>>,
    ) -> Result<T, NetError> {
        if self.is_closed() {
            return Err(MqttError::Closed.into());
        }
        self.commands
            .send(command)
            .map_err(|_| NetError::from(MqttError::Closed))?;
        let limit = self.shared.settings.timeouts.operation_timeout();
        match tokio::time::timeout(limit, wait).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(MqttError::Closed.into()),
            Err(_) => Err(NetError::Timeout {
                target: format!("{} ({what})", self.shared.settings.target),
                scope: TimeoutScope::Operation,
                after: limit,
            }),
        }
    }

    /// Publish `payload` to `topic` with `qos`, not retained.
    ///
    /// # Errors
    ///
    /// As [`Self::publish_with`].
    pub async fn publish(
        &self,
        topic: &str,
        payload: impl AsRef<[u8]>,
        qos: QoS,
    ) -> Result<(), NetError> {
        self.publish_with(topic, payload, PublishOptions::new(qos))
            .await
    }

    /// Publish with options.
    ///
    /// # Errors
    ///
    /// [`MqttError::InvalidRequest`] for an invalid topic or property;
    /// [`MqttError::NotSupportedByBroker`] for a QoS above the broker's
    /// maximum or a retained message it does not accept;
    /// [`MqttError::PacketTooLarge`] (above the broker's announced limit
    /// or [`MqttClientBuilder::max_outbound_packet_size`]);
    /// [`MqttError::PublishRefused`]; [`MqttError::SessionLost`] (QoS 2);
    /// [`MqttError::SendFailed`] when the connection was lost repeatedly
    /// while the message was being sent; [`MqttError::Closed`];
    /// [`NetError::Timeout`] when unacknowledged in time (the message
    /// stays in the session).
    pub async fn publish_with(
        &self,
        topic: &str,
        payload: impl AsRef<[u8]>,
        options: PublishOptions,
    ) -> Result<(), NetError> {
        check_topic(topic).map_err(MqttError::invalid)?;
        let v5 = self.shared.settings.version == ProtocolVersion::V5;
        if options
            .properties
            .fields()
            .iter()
            .any(|f| f.len() > usize::from(u16::MAX))
        {
            return Err(MqttError::invalid("a property longer than 65,535 bytes").into());
        }
        let info = self.broker_info();
        if options.qos > info.maximum_qos {
            return Err(MqttError::NotSupportedByBroker {
                what: format!(
                    "{:?} (the broker's maximum is {:?})",
                    options.qos, info.maximum_qos
                ),
            }
            .into());
        }
        if options.retain && !info.retain_available {
            return Err(MqttError::NotSupportedByBroker {
                what: "retained messages".into(),
            }
            .into());
        }
        let publish = Publish {
            dup: false,
            qos: options.qos,
            retain: options.retain,
            topic: topic.to_string(),
            packet_id: if options.qos == QoS::AtMostOnce { 0 } else { 1 },
            properties: if v5 {
                options.properties.to_codec()
            } else {
                Default::default()
            },
            payload: payload.as_ref().to_vec(),
        };
        let size = Packet::Publish(publish.clone())
            .encode(self.shared.settings.version.codec())
            .len();
        let size = u64::try_from(size).unwrap_or(u64::MAX);
        let own = match (self.shared.settings.max_outbound_packet_size, v5) {
            (Some(own), _) => u64::from(own),
            (None, false) => u64::from(DEFAULT_V311_MAX_OUTBOUND_PACKET_SIZE),
            (None, true) => u64::from(MAX_REMAINING),
        };
        let limit = info
            .maximum_packet_size
            .map_or(u64::from(MAX_REMAINING), u64::from)
            .min(u64::from(MAX_REMAINING))
            .min(own);
        if size > limit {
            return Err(MqttError::PacketTooLarge { size, limit }.into());
        }
        let (done, wait) = oneshot::channel();
        self.wait(
            "publish",
            Cmd::Publish {
                publish: Box::new(publish),
                done,
            },
            wait,
        )
        .await
    }

    /// Subscribe to `filter` (`+` one level, `#` the rest;
    /// `$share/<group>/<filter>` shares messages among a group) with
    /// maximum QoS `qos`.
    ///
    /// # Errors
    ///
    /// As [`Self::subscribe_with`].
    pub async fn subscribe(&self, filter: &str, qos: QoS) -> Result<MqttSubscription, NetError> {
        self.subscribe_with(filter, SubscribeOptions::new(qos))
            .await
    }

    /// Subscribe with options.
    ///
    /// # Errors
    ///
    /// [`MqttError::InvalidRequest`] for an invalid filter;
    /// [`MqttError::SubscriptionRefused`]; [`MqttError::Disconnected`];
    /// [`MqttError::Closed`]; [`NetError::Timeout`].
    pub async fn subscribe_with(
        &self,
        filter: &str,
        options: SubscribeOptions,
    ) -> Result<MqttSubscription, NetError> {
        Self::check_subscription(self.shared.settings.version, filter)?;
        let (mut subscription, entry) = self.register(filter, options);
        let (done, wait) = oneshot::channel();
        let command = Cmd::Subscribe {
            ids: vec![subscription.id],
            filters: vec![entry],
            done,
        };
        let codes = self.wait("subscribe", command, wait).await?;
        let code = codes.first().copied().unwrap_or(0x80);
        let Some(granted) = QoS::from_bits(code) else {
            return Err(MqttError::SubscriptionRefused {
                filter: filter.to_string(),
                code: ReasonCode::new(code),
            }
            .into());
        };
        subscription.granted = granted;
        Ok(subscription)
    }

    fn release(&self, id: u64) {
        let filter = {
            let mut subs = lock(&self.shared.subs);
            let Some(index) = subs.iter().position(|s| s.id == id) else {
                return;
            };
            let removed = subs.remove(index);
            // Another subscription of this client still uses the filter.
            if subs.iter().any(|s| s.filter == removed.filter) {
                return;
            }
            removed.filter
        };
        let _ = self.commands.send(Cmd::Unsubscribe {
            filters: vec![filter],
            done: None,
        });
    }

    /// Disconnect normally (`DISCONNECT` 0x00): the broker discards the
    /// will. Subscriptions end; pending operations fail with
    /// [`MqttError::Closed`].
    pub async fn disconnect(&self) {
        self.disconnect_with(ReasonCode::NORMAL).await;
    }

    /// Disconnect with a reason code; MQTT 5
    /// [`ReasonCode::WITH_WILL`] asks the broker to publish the will.
    /// MQTT 3.1.1 sends no reason code (and the will is discarded).
    pub async fn disconnect_with(&self, code: ReasonCode) {
        let (done, wait) = oneshot::channel();
        if self
            .commands
            .send(Cmd::Disconnect {
                code: code.value(),
                done,
            })
            .is_ok()
        {
            let _ = tokio::time::timeout(Duration::from_secs(5), wait).await;
        }
    }
}

impl MqttClientBuilder {
    /// Connect and start the connection task.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] for an empty host;
    /// [`MqttError::AuthRequiresTls`]; [`MqttError::InvalidRequest`];
    /// [`MqttError::ConnectionRefused`]; transport, TLS and timeout errors
    /// of the first connection (it is not retried).
    pub async fn connect(self) -> Result<MqttClient, NetError> {
        Ok(MqttClient::start(self.settings()?, &[]).await?.0)
    }

    /// Connect and subscribe to `subscriptions` (filter and options) in
    /// one `SUBSCRIBE`, returning the subscriptions in the same order.
    ///
    /// The subscriptions exist before the client reads anything from the
    /// broker. Use this with a persistent session
    /// ([`Self::clean_start`]`(false)`): the broker sends the messages it
    /// queued while the client was away right after `CONNACK`, and a
    /// subscription made afterwards with [`MqttClient::subscribe`] can
    /// miss them (they are acknowledged, discarded and counted in
    /// [`MqttStats::unrouted`]).
    ///
    /// ```
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use legalis_net::mqtt::{MqttClient, QoS, SubscribeOptions};
    /// use legalis_net::test_util::mqtt::MockMqttBroker;
    ///
    /// let broker = MockMqttBroker::start()?;
    /// let (mqtt, mut subs) = MqttClient::builder("127.0.0.1", broker.port())
    ///     .client_id("twin-sync")
    ///     .clean_start(false)
    ///     .session_expiry(std::time::Duration::from_secs(3600))
    ///     .connect_with_subscriptions(&[("twins/#", SubscribeOptions::new(QoS::AtLeastOnce))])
    ///     .await?;
    /// mqtt.publish("twins/7", b"on", QoS::AtLeastOnce).await?;
    /// assert_eq!(subs[0].next().await.ok_or("closed")?.payload(), b"on");
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// As [`Self::connect`] and [`MqttClient::subscribe_with`]; on a
    /// subscription error the client is disconnected.
    pub async fn connect_with_subscriptions(
        self,
        subscriptions: &[(&str, SubscribeOptions)],
    ) -> Result<(MqttClient, Vec<MqttSubscription>), NetError> {
        MqttClient::start(self.settings()?, subscriptions).await
    }
}

/// What [`MqttSubscription::next_event`] yields.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MqttEvent {
    /// A message.
    Message(MqttMessage),
    /// QoS 0 messages were discarded because the queue was full.
    Dropped {
        /// How many since the last report.
        count: u64,
    },
    /// The client reconnected. Without a resumed session, QoS 0 and
    /// unsubscribed-time messages were lost; with one, the broker sends
    /// what it queued.
    Reconnected {
        /// Whether the broker resumed the session.
        session_present: bool,
    },
}

/// A subscription: messages whose topic matches its filter, in a bounded
/// queue. Dropping it unsubscribes (unless another subscription of the
/// client uses the same filter).
pub struct MqttSubscription {
    id: u64,
    filter: String,
    granted: QoS,
    receiver: mpsc::Receiver<Item>,
    dropped: Arc<AtomicU64>,
    dropped_total: u64,
    client: MqttClient,
    active: bool,
}

impl fmt::Debug for MqttSubscription {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MqttSubscription")
            .field("filter", &self.filter)
            .field("granted", &self.granted)
            .finish_non_exhaustive()
    }
}

impl MqttSubscription {
    /// The topic filter.
    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// The QoS the broker granted.
    pub fn granted_qos(&self) -> QoS {
        self.granted
    }

    /// QoS 0 messages dropped so far.
    pub fn dropped(&self) -> u64 {
        self.dropped_total + self.dropped.load(Ordering::SeqCst)
    }

    /// The next message, drop report or reconnection; `None` once the
    /// client is closed or the subscription was unsubscribed.
    pub async fn next_event(&mut self) -> Option<MqttEvent> {
        let count = self.dropped.swap(0, Ordering::SeqCst);
        if count > 0 {
            self.dropped_total += count;
            return Some(MqttEvent::Dropped { count });
        }
        match self.receiver.recv().await? {
            Item::Message(m) => Some(MqttEvent::Message(m)),
            Item::Reconnected { session_present } => {
                Some(MqttEvent::Reconnected { session_present })
            }
        }
    }

    /// The next message, skipping the reports of [`Self::next_event`].
    pub async fn next(&mut self) -> Option<MqttMessage> {
        loop {
            match self.next_event().await? {
                MqttEvent::Message(m) => return Some(m),
                MqttEvent::Dropped { .. } | MqttEvent::Reconnected { .. } => {}
            }
        }
    }

    /// Unsubscribe and wait for the broker's acknowledgement.
    ///
    /// # Errors
    ///
    /// [`MqttError::Disconnected`], [`MqttError::Closed`],
    /// [`NetError::Timeout`].
    pub async fn unsubscribe(mut self) -> Result<(), NetError> {
        self.active = false;
        let filter = {
            let mut subs = lock(&self.client.shared.subs);
            subs.retain(|s| s.id != self.id);
            if subs.iter().any(|s| s.filter == self.filter) {
                return Ok(());
            }
            self.filter.clone()
        };
        let (done, wait) = oneshot::channel();
        let command = Cmd::Unsubscribe {
            filters: vec![filter],
            done: Some(done),
        };
        self.client.wait("unsubscribe", command, wait).await
    }
}

impl Drop for MqttSubscription {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            self.client.release(self.id);
        }
    }
}
