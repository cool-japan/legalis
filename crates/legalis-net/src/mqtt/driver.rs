//! The task that owns an MQTT connection: it keeps the session state
//! (publishes in flight, inbound QoS 2 identifiers, subscriptions), writes
//! what the handles ask for, dispatches messages with back-pressure,
//! sends keep-alive `PINGREQ`s, and reconnects and resumes the session.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

use super::client::{Cmd, Item, Shared, lock};
use super::codec::{
    self, Ack, Disconnect, Packet, Properties, Publish, Subscribe, Unsubscribe, Version,
};
use super::connection::{MqttConnection, READ_CHUNK, closed, connack_retryable, protocol_error};
use super::error::MqttError;
use super::topic::{check_topic, matches};
use super::types::{MessageProperties, MqttMessage, ProtocolVersion, QoS, ReasonCode};
use crate::error::{NetError, TransportKind};
use crate::stream::transport;

/// Commands held while reconnecting, beyond which new ones fail.
const MAX_HELD: usize = 100_000;

/// Consecutive connection losses, each while publishes were outstanding
/// and without any acknowledgement, after which the publish at the head of
/// the session is given up (capped further by the reconnect policy's
/// attempts). A broker that cannot accept a message (an MQTT 3.1.1 broker
/// closing on a packet above its limit) would otherwise make every
/// reconnection re-send it and lose the connection again, for ever.
const MAX_STALLED_LOSSES: u32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// QoS 1, waiting for PUBACK.
    Ack,
    /// QoS 2, waiting for PUBREC.
    Rec,
    /// QoS 2, PUBREL sent, waiting for PUBCOMP.
    Comp,
}

struct Outgoing {
    publish: Publish,
    stage: Stage,
    sent: bool,
    /// Given up (the caller got [`MqttError::SendFailed`]) but kept until
    /// `PUBCOMP` frees its packet identifier: a QoS 2 message the broker
    /// may hold in its inbound state.
    abandoned: bool,
    done: Option<oneshot::Sender<Result<(), NetError>>>,
}

enum Waiter {
    /// A `SUBSCRIBE`: the caller to answer (none for a resubscription) and
    /// the local subscriptions it subscribes for the first time, in filter
    /// order, to mark confirmed when the broker grants them.
    Subscribe(Option<oneshot::Sender<Result<Vec<u8>, NetError>>>, Vec<u64>),
    Unsubscribe(Option<oneshot::Sender<Result<(), NetError>>>),
}

/// A QoS 1 / 2 message waiting for room in full subscription queues; its
/// acknowledgement is sent when every queue took it.
struct Blocked {
    message: MqttMessage,
    targets: VecDeque<mpsc::Sender<Item>>,
    ack: Option<Packet>,
}

/// Session state that outlives a connection.
struct Session {
    next_id: u16,
    order: VecDeque<u16>,
    outgoing: HashMap<u16, Outgoing>,
    queued: VecDeque<(Publish, oneshot::Sender<Result<(), NetError>>)>,
    inbound_qos2: HashSet<u16>,
    waiters: HashMap<u16, Waiter>,
    held: VecDeque<Cmd>,
    /// An outgoing publish advanced (acknowledged, released or finished)
    /// on the current connection.
    progress: bool,
}

impl Session {
    fn allocate(&mut self) -> Option<u16> {
        for _ in 0..u16::MAX {
            self.next_id = self.next_id.checked_add(1).unwrap_or(1);
            let id = self.next_id;
            if !self.outgoing.contains_key(&id) && !self.waiters.contains_key(&id) {
                return Some(id);
            }
        }
        None
    }
}

enum Stop {
    Closed(Option<oneshot::Sender<()>>),
    Lost(NetError),
}

struct Conn<'a> {
    shared: &'a Shared,
    stream: &'a mut crate::stream::Stream,
    buf: &'a mut Vec<u8>,
    version: Version,
}

impl Conn<'_> {
    async fn write(&mut self, packet: &Packet) -> Result<(), NetError> {
        let target = &self.shared.settings.target;
        let bytes = packet.encode(self.version);
        let limit = self.shared.settings.timeouts.handshake_timeout();
        let result = tokio::time::timeout(limit, async {
            self.stream.write_all(&bytes).await?;
            self.stream.flush().await
        })
        .await;
        match result {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(transport(target, TransportKind::Io, e)),
            Err(_) => Err(transport(
                target,
                TransportKind::Io,
                std::io::Error::new(std::io::ErrorKind::TimedOut, "write stalled"),
            )),
        }
    }
}

fn inflight_limit(shared: &Shared) -> usize {
    let broker = lock(&shared.info).receive_maximum;
    usize::from(shared.settings.max_inflight.min(broker))
}

/// Admit queued QoS 1 / 2 publishes while there is room, and send them.
async fn fill(conn: &mut Conn<'_>, session: &mut Session) -> Result<(), NetError> {
    let limit = inflight_limit(conn.shared);
    while session.outgoing.len() < limit {
        // A QoS 1 / 2 message is sent even when its caller stopped waiting:
        // a timeout only ends the wait (see `MqttClient`'s delivery notes).
        let Some((mut publish, done)) = session.queued.pop_front() else {
            break;
        };
        let Some(id) = session.allocate() else {
            session.queued.push_front((publish, done));
            break;
        };
        publish.packet_id = id;
        let stage = if publish.qos == QoS::AtLeastOnce {
            Stage::Ack
        } else {
            Stage::Rec
        };
        let packet = Packet::Publish(publish.clone());
        session.order.push_back(id);
        session.outgoing.insert(
            id,
            Outgoing {
                publish,
                stage,
                sent: false,
                abandoned: false,
                done: Some(done),
            },
        );
        conn.write(&packet).await?;
        if let Some(o) = session.outgoing.get_mut(&id) {
            o.sent = true;
        }
    }
    Ok(())
}

fn finish_outgoing(shared: &Shared, session: &mut Session, id: u16, result: Result<(), NetError>) {
    if let Some(mut o) = session.outgoing.remove(&id) {
        session.progress = true;
        session.order.retain(|x| *x != id);
        if result.is_ok() && !o.abandoned {
            shared.messages_out.fetch_add(1, Ordering::SeqCst);
        }
        if let Some(done) = o.done.take() {
            let _ = done.send(result);
        }
    }
}

fn refused(code: u8, properties: &Properties) -> NetError {
    let code = ReasonCode::new(code);
    MqttError::PublishRefused {
        code,
        reason: properties
            .reason_string
            .clone()
            .unwrap_or_else(|| code.name().to_string()),
    }
    .into()
}

/// Deliver to every matching subscription. QoS 0 is dropped (and counted)
/// where a queue is full; QoS 1 / 2 returns the full queues to wait for.
fn dispatch(shared: &Shared, message: &MqttMessage) -> VecDeque<mpsc::Sender<Item>> {
    shared.messages_in.fetch_add(1, Ordering::SeqCst);
    let mut blocked = VecDeque::new();
    let subs = lock(&shared.subs);
    let mut routed = false;
    for sub in subs.iter().filter(|s| matches(&s.filter, &message.topic)) {
        routed = true;
        match sub.sender.try_send(Item::Message(message.clone())) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                if message.qos == QoS::AtMostOnce {
                    sub.dropped.fetch_add(1, Ordering::SeqCst);
                    shared.dropped.fetch_add(1, Ordering::SeqCst);
                } else {
                    blocked.push_back(sub.sender.clone());
                }
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {}
        }
    }
    if !routed {
        shared.unrouted.fetch_add(1, Ordering::SeqCst);
    }
    blocked
}

/// Handle one packet from the broker; `Some(blocked)` when a delivery waits.
async fn incoming(
    conn: &mut Conn<'_>,
    session: &mut Session,
    packet: Packet,
    ping_outstanding: &mut bool,
) -> Result<Option<Blocked>, NetError> {
    let shared = conn.shared;
    let target = shared.settings.target.clone();
    match packet {
        Packet::Publish(p) => {
            if p.properties.topic_alias.is_some() {
                return Err(protocol_error(
                    &target,
                    "a topic alias, though none was allowed",
                ));
            }
            check_topic(&p.topic).map_err(|r| protocol_error(&target, &r))?;
            let message = MqttMessage {
                topic: p.topic,
                payload: p.payload,
                qos: p.qos,
                retain: p.retain,
                dup: p.dup,
                properties: MessageProperties::from_codec(&p.properties),
                subscription_ids: p.properties.subscription_ids,
            };
            let ack = match p.qos {
                QoS::AtMostOnce => None,
                QoS::AtLeastOnce => Some(Packet::PubAck(Ack::new(p.packet_id))),
                QoS::ExactlyOnce => {
                    let ack = Packet::PubRec(Ack::new(p.packet_id));
                    if !session.inbound_qos2.insert(p.packet_id) {
                        // A redelivery of a message already delivered.
                        conn.write(&ack).await?;
                        return Ok(None);
                    }
                    Some(ack)
                }
            };
            let targets = dispatch(shared, &message);
            if !targets.is_empty() {
                return Ok(Some(Blocked {
                    message,
                    targets,
                    ack,
                }));
            }
            if let Some(ack) = ack {
                conn.write(&ack).await?;
            }
        }
        Packet::PubAck(a) => {
            if session
                .outgoing
                .get(&a.packet_id)
                .is_some_and(|o| o.stage == Stage::Ack)
            {
                let result = if a.code >= 0x80 {
                    Err(refused(a.code, &a.properties))
                } else {
                    Ok(())
                };
                finish_outgoing(shared, session, a.packet_id, result);
                fill(conn, session).await?;
            }
        }
        Packet::PubRec(a) => {
            let stage = session.outgoing.get(&a.packet_id).map(|o| o.stage);
            match stage {
                Some(Stage::Rec) if a.code >= 0x80 => {
                    finish_outgoing(
                        shared,
                        session,
                        a.packet_id,
                        Err(refused(a.code, &a.properties)),
                    );
                    fill(conn, session).await?;
                }
                Some(Stage::Rec | Stage::Comp) => {
                    if let Some(o) = session.outgoing.get_mut(&a.packet_id) {
                        if o.stage == Stage::Rec {
                            session.progress = true;
                        }
                        o.stage = Stage::Comp;
                    }
                    conn.write(&Packet::PubRel(Ack::new(a.packet_id))).await?;
                }
                _ => {}
            }
        }
        Packet::PubRel(a) => {
            let known = session.inbound_qos2.remove(&a.packet_id);
            let code = if known || conn.version == Version::V311 {
                0
            } else {
                0x92
            };
            conn.write(&Packet::PubComp(Ack::with_code(a.packet_id, code)))
                .await?;
        }
        Packet::PubComp(a) => {
            if session
                .outgoing
                .get(&a.packet_id)
                .is_some_and(|o| o.stage == Stage::Comp)
            {
                finish_outgoing(shared, session, a.packet_id, Ok(()));
                fill(conn, session).await?;
            }
        }
        Packet::SubAck(s) => {
            if let Some(Waiter::Subscribe(done, ids)) = session.waiters.remove(&s.packet_id) {
                confirm(conn.shared, &ids, &s.codes);
                match done {
                    Some(done) => {
                        let _ = done.send(Ok(s.codes));
                    }
                    None => {
                        if s.codes.iter().any(|c| *c >= 0x80) {
                            tracing::warn!(server = %target, "the broker refused a resubscription after reconnecting");
                        }
                    }
                }
            }
        }
        Packet::UnsubAck(u) => {
            if let Some(Waiter::Unsubscribe(Some(done))) = session.waiters.remove(&u.packet_id) {
                let _ = done.send(Ok(()));
            }
        }
        Packet::PingResp => *ping_outstanding = false,
        Packet::Disconnect(d) => {
            let code = ReasonCode::new(d.code);
            return Err(MqttError::ServerDisconnected {
                code,
                reason: d
                    .properties
                    .reason_string
                    .unwrap_or_else(|| code.name().to_string()),
            }
            .into());
        }
        Packet::Auth { .. } => {
            return Err(protocol_error(
                &target,
                "AUTH without enhanced authentication",
            ));
        }
        other => {
            let name = format!("{other:?}");
            let name = name
                .split(['(', ' '])
                .next()
                .unwrap_or("packet")
                .to_string();
            return Err(protocol_error(
                &target,
                &format!("unexpected {name} from the broker"),
            ));
        }
    }
    Ok(None)
}

/// Carry out one command on a live connection.
async fn command(
    conn: &mut Conn<'_>,
    session: &mut Session,
    cmd: Cmd,
) -> Result<Option<Stop>, NetError> {
    match cmd {
        Cmd::Publish { publish, done } => {
            if publish.qos == QoS::AtMostOnce {
                if done.is_closed() {
                    // At most once: a QoS 0 message whose caller gave up
                    // before it could be written is discarded.
                    return Ok(None);
                }
                let result = conn.write(&Packet::Publish(*publish)).await;
                if result.is_ok() {
                    conn.shared.messages_out.fetch_add(1, Ordering::SeqCst);
                }
                let failed = result.is_err();
                let _ = done.send(result.map_err(|_| {
                    MqttError::Disconnected {
                        operation: "publish".into(),
                    }
                    .into()
                }));
                if failed {
                    return Err(closed(&conn.shared.settings.target));
                }
            } else {
                session.queued.push_back((*publish, done));
                fill(conn, session).await?;
            }
        }
        Cmd::Subscribe { ids, filters, done } => {
            let Some(id) = session.allocate() else {
                let _ = done.send(Err(MqttError::invalid("no free packet identifier").into()));
                return Ok(None);
            };
            session
                .waiters
                .insert(id, Waiter::Subscribe(Some(done), ids));
            conn.write(&Packet::Subscribe(Subscribe {
                packet_id: id,
                properties: Properties::default(),
                filters,
            }))
            .await?;
        }
        Cmd::Unsubscribe { filters, done } => {
            let Some(id) = session.allocate() else {
                if let Some(done) = done {
                    let _ = done.send(Err(MqttError::invalid("no free packet identifier").into()));
                }
                return Ok(None);
            };
            session.waiters.insert(id, Waiter::Unsubscribe(done));
            conn.write(&Packet::Unsubscribe(Unsubscribe {
                packet_id: id,
                properties: Properties::default(),
                filters,
            }))
            .await?;
        }
        Cmd::Disconnect { code, done } => {
            let _ = conn
                .write(&Packet::Disconnect(Disconnect {
                    code,
                    properties: Properties::default(),
                }))
                .await;
            return Ok(Some(Stop::Closed(Some(done))));
        }
    }
    Ok(None)
}

/// Mark the subscriptions `ids` that the broker granted (`codes` in the
/// same order; a code of 0x80 or more is a refusal).
fn confirm(shared: &Shared, ids: &[u64], codes: &[u8]) {
    if ids.is_empty() {
        return;
    }
    let mut subs = lock(&shared.subs);
    for (id, code) in ids.iter().zip(codes) {
        if *code < 0x80
            && let Some(sub) = subs.iter_mut().find(|s| s.id == *id)
        {
            sub.confirmed = true;
        }
    }
}

/// Bring a new connection up to date with the session.
async fn resume(
    conn: &mut Conn<'_>,
    session: &mut Session,
    session_present: bool,
) -> Result<(), NetError> {
    let shared = conn.shared;
    if session_present {
        for id in session.order.clone() {
            let Some(o) = session.outgoing.get_mut(&id) else {
                continue;
            };
            let packet = match o.stage {
                Stage::Comp => Packet::PubRel(Ack::new(id)),
                Stage::Ack | Stage::Rec => {
                    let mut p = o.publish.clone();
                    p.dup = o.sent;
                    Packet::Publish(p)
                }
            };
            o.sent = true;
            conn.write(&packet).await?;
        }
    } else {
        // The broker has no session: QoS 1 goes out again (at least once);
        // a QoS 2 message already sent cannot be completed exactly once.
        for id in session.order.clone() {
            let Some(o) = session.outgoing.get(&id) else {
                continue;
            };
            if o.publish.qos == QoS::ExactlyOnce && o.sent {
                finish_outgoing(shared, session, id, Err(MqttError::SessionLost.into()));
                continue;
            }
            let mut p = o.publish.clone();
            p.dup = false;
            conn.write(&Packet::Publish(p)).await?;
            if let Some(o) = session.outgoing.get_mut(&id) {
                o.sent = true;
                o.stage = if o.publish.qos == QoS::AtLeastOnce {
                    Stage::Ack
                } else {
                    Stage::Rec
                };
            }
        }
        session.inbound_qos2.clear();
        {
            // Only granted subscriptions: one whose first `SUBSCRIBE` is
            // still pending (held while reconnecting, or not yet sent on
            // the first connection) goes out with its own command.
            let filters: Vec<(String, u8)> = {
                let subs = lock(&shared.subs);
                let mut seen = HashSet::new();
                subs.iter()
                    .filter(|s| s.confirmed && seen.insert(s.filter.clone()))
                    .map(|s| (s.filter.clone(), s.options))
                    .collect()
            };
            if !filters.is_empty()
                && let Some(id) = session.allocate()
            {
                session
                    .waiters
                    .insert(id, Waiter::Subscribe(None, Vec::new()));
                conn.write(&Packet::Subscribe(Subscribe {
                    packet_id: id,
                    properties: Properties::default(),
                    filters,
                }))
                .await?;
            }
        }
    }
    fill(conn, session).await
}

/// Handle complete packets in the buffer until one blocks.
async fn drain(
    conn: &mut Conn<'_>,
    session: &mut Session,
    ping_outstanding: &mut bool,
    max_packet: usize,
) -> Result<Option<Blocked>, NetError> {
    loop {
        let (packet, used) = match codec::decode(conn.buf, conn.version, max_packet) {
            Ok(Some(found)) => found,
            Ok(None) => return Ok(None),
            Err(reason) => return Err(protocol_error(&conn.shared.settings.target, &reason)),
        };
        conn.buf.drain(..used);
        if let Some(blocked) = incoming(conn, session, packet, ping_outstanding).await? {
            return Ok(Some(blocked));
        }
    }
}

async fn serve(
    shared: &Shared,
    connection: &mut MqttConnection,
    commands: &mut mpsc::UnboundedReceiver<Cmd>,
    session: &mut Session,
) -> Stop {
    let version = shared.settings.version.codec();
    let target = shared.settings.target.clone();
    let max_packet = usize::try_from(shared.settings.max_packet_size).unwrap_or(usize::MAX);
    let keep_alive = connection
        .info
        .server_keep_alive()
        .unwrap_or(shared.settings.keep_alive);
    let session_present = connection.info.session_present;
    let mut conn = Conn {
        shared,
        stream: &mut connection.stream,
        buf: &mut connection.buf,
        version,
    };
    let mut ping_outstanding = false;
    let result: Result<Stop, NetError> = async {
        resume(&mut conn, session, session_present).await?;
        while let Some(cmd) = session.held.pop_front() {
            if let Some(stop) = command(&mut conn, session, cmd).await? {
                return Ok(stop);
            }
        }
        let mut blocked = drain(&mut conn, session, &mut ping_outstanding, max_packet).await?;
        let period = if keep_alive.is_zero() { Duration::from_secs(3600 * 24) } else { keep_alive };
        let mut ticker = tokio::time::interval(period);
        // No catch-up ticks: one right after a PINGREQ would wrongly report
        // a missing PINGRESP.
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ticker.tick().await;
        let mut chunk = vec![0_u8; READ_CHUNK];
        loop {
            if let Some(b) = &mut blocked {
                let Some(sender) = b.targets.front().cloned() else {
                    let ack = b.ack.take();
                    if let Some(ack) = ack {
                        conn.write(&ack).await?;
                    }
                    blocked = drain(&mut conn, session, &mut ping_outstanding, max_packet).await?;
                    continue;
                };
                tokio::select! {
                    permit = sender.reserve() => {
                        if let Ok(permit) = permit {
                            permit.send(Item::Message(b.message.clone()));
                        }
                        b.targets.pop_front();
                    }
                    cmd = commands.recv() => {
                        let Some(cmd) = cmd else { return Ok(Stop::Closed(None)) };
                        if let Some(stop) = command(&mut conn, session, cmd).await? {
                            return Ok(stop);
                        }
                    }
                    _ = ticker.tick(), if !keep_alive.is_zero() => {
                        if ping_outstanding {
                            return Err(transport(&target, TransportKind::Io, std::io::Error::new(std::io::ErrorKind::TimedOut, "keep-alive: PINGRESP missing")));
                        }
                        conn.write(&Packet::PingReq).await?;
                        ping_outstanding = true;
                    }
                }
                continue;
            }
            tokio::select! {
                read = conn.stream.read(&mut chunk) => {
                    let n = read.map_err(|e| transport(&target, TransportKind::Io, e))?;
                    if n == 0 {
                        return Err(closed(&target));
                    }
                    conn.buf.extend_from_slice(&chunk[..n]);
                    blocked = drain(&mut conn, session, &mut ping_outstanding, max_packet).await?;
                }
                cmd = commands.recv() => {
                    let Some(cmd) = cmd else { return Ok(Stop::Closed(None)) };
                    if let Some(stop) = command(&mut conn, session, cmd).await? {
                        return Ok(stop);
                    }
                }
                _ = ticker.tick(), if !keep_alive.is_zero() => {
                    if ping_outstanding {
                        return Err(transport(&target, TransportKind::Io, std::io::Error::new(std::io::ErrorKind::TimedOut, "keep-alive: PINGRESP missing")));
                    }
                    conn.write(&Packet::PingReq).await?;
                    ping_outstanding = true;
                }
            }
        }
    }
    .await;
    // Subscribe / unsubscribe waiters cannot be answered any more.
    for (_, waiter) in session.waiters.drain() {
        match waiter {
            Waiter::Subscribe(Some(done), _) => {
                let _ = done.send(Err(MqttError::Disconnected {
                    operation: "subscribe".into(),
                }
                .into()));
            }
            Waiter::Unsubscribe(Some(done)) => {
                let _ = done.send(Err(MqttError::Disconnected {
                    operation: "unsubscribe".into(),
                }
                .into()));
            }
            _ => {}
        }
    }
    match result {
        Ok(stop) => stop,
        Err(e) => Stop::Lost(e),
    }
}

/// Reconnect under the policy; `Err` when it gave up or the client closed.
/// `stalled` consecutive losses without progress lengthen the backoff as
/// if that many attempts had already failed.
async fn reconnect(
    shared: &Shared,
    commands: &mut mpsc::UnboundedReceiver<Cmd>,
    session: &mut Session,
    stalled: u32,
) -> Result<MqttConnection, Option<oneshot::Sender<()>>> {
    let policy = &shared.settings.reconnect;
    let clean = match shared.settings.version {
        ProtocolVersion::V311 => shared.settings.clean_start,
        ProtocolVersion::V5 => false,
    };
    let mut attempt: u32 = 1;
    loop {
        if attempt > policy.max_attempts_value() {
            tracing::warn!(server = %shared.settings.target, "MQTT reconnection gave up");
            return Err(None);
        }
        let pause = policy.backoff_delay(
            attempt.saturating_add(stalled),
            shared.settings.random.as_ref(),
        );
        let sleep = shared.settings.clock.sleep(pause);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                () = &mut sleep => break,
                cmd = commands.recv() => match cmd {
                    None => return Err(None),
                    Some(Cmd::Disconnect { done, .. }) => return Err(Some(done)),
                    Some(Cmd::Publish { publish, done })
                        if publish.qos != QoS::AtMostOnce && session.queued.len() < MAX_HELD =>
                    {
                        session.queued.push_back((*publish, done));
                    }
                    Some(other) if session.held.len() < MAX_HELD => session.held.push_back(other),
                    Some(Cmd::Publish { done, .. }) => {
                        let _ = done.send(Err(MqttError::Disconnected { operation: "reconnection".into() }.into()));
                    }
                    Some(Cmd::Subscribe { done, .. }) => {
                        let _ = done.send(Err(MqttError::Disconnected { operation: "reconnection".into() }.into()));
                    }
                    Some(Cmd::Unsubscribe { .. }) => {}
                },
            }
        }
        let client_id = lock(&shared.client_id).clone();
        match MqttConnection::open(&shared.settings, &client_id, clean).await {
            Ok(conn) => return Ok(conn),
            Err(e) if !connack_retryable(&e) => {
                tracing::warn!(server = %shared.settings.target, error = %e, "MQTT broker refused the reconnection");
                return Err(None);
            }
            Err(e) => {
                tracing::debug!(server = %shared.settings.target, attempt, error = %e, "MQTT reconnect failed");
                attempt += 1;
            }
        }
    }
}

/// Fail the first outgoing publish still being sent (a QoS 2 message whose
/// `PUBREC` arrived is with the broker already and is never given up).
///
/// A QoS 2 `PUBLISH` that was written may sit in the broker's inbound
/// state under its packet identifier even though no `PUBREC` came back.
/// Freeing the identifier would let a later message that reuses it be
/// taken for a duplicate and silently not delivered, so the entry is kept
/// and released with a (small) `PUBREL` instead; the identifier is freed
/// at `PUBCOMP`.
fn give_up_head(shared: &Shared, session: &mut Session, attempts: u32) {
    let head = session.order.iter().copied().find(|id| {
        session
            .outgoing
            .get(id)
            .is_some_and(|o| o.stage != Stage::Comp)
    });
    if let Some(id) = head {
        tracing::warn!(
            server = %shared.settings.target,
            attempts,
            "MQTT connection lost repeatedly while sending a publish; giving it up"
        );
        let error = || -> NetError { MqttError::SendFailed { attempts }.into() };
        match session.outgoing.get_mut(&id) {
            Some(o) if o.publish.qos == QoS::ExactlyOnce && o.sent => {
                o.abandoned = true;
                o.stage = Stage::Comp;
                if let Some(done) = o.done.take() {
                    let _ = done.send(Err(error()));
                }
            }
            _ => finish_outgoing(shared, session, id, Err(error())),
        }
    }
}

fn fail_all(session: &mut Session, commands: &mut mpsc::UnboundedReceiver<Cmd>) {
    let closed = || -> NetError { MqttError::Closed.into() };
    for (_, mut o) in session.outgoing.drain() {
        if let Some(done) = o.done.take() {
            let _ = done.send(Err(closed()));
        }
    }
    session.order.clear();
    for (_, done) in session.queued.drain(..) {
        let _ = done.send(Err(closed()));
    }
    commands.close();
    let mut rest: Vec<Cmd> = session.held.drain(..).collect();
    while let Ok(cmd) = commands.try_recv() {
        rest.push(cmd);
    }
    for cmd in rest {
        match cmd {
            Cmd::Publish { done, .. } => {
                let _ = done.send(Err(closed()));
            }
            Cmd::Subscribe { done, .. } => {
                let _ = done.send(Err(closed()));
            }
            Cmd::Unsubscribe {
                done: Some(done), ..
            } => {
                let _ = done.send(Err(closed()));
            }
            Cmd::Unsubscribe { done: None, .. } => {}
            Cmd::Disconnect { done, .. } => {
                let _ = done.send(());
            }
        }
    }
}

/// The driver task.
pub(crate) async fn run(
    shared: Arc<Shared>,
    mut connection: MqttConnection,
    mut commands: mpsc::UnboundedReceiver<Cmd>,
) {
    let mut session = Session {
        next_id: 0,
        order: VecDeque::new(),
        outgoing: HashMap::new(),
        queued: VecDeque::new(),
        inbound_qos2: HashSet::new(),
        waiters: HashMap::new(),
        held: VecDeque::new(),
        progress: false,
    };
    let stall_limit = MAX_STALLED_LOSSES.min(shared.settings.reconnect.max_attempts_value().max(1));
    let mut stalled: u32 = 0;
    let closer = loop {
        session.progress = false;
        match serve(&shared, &mut connection, &mut commands, &mut session).await {
            Stop::Closed(done) => {
                let _ = connection.stream.shutdown().await;
                break done;
            }
            Stop::Lost(error) => {
                tracing::debug!(server = %shared.settings.target, error = %error, "MQTT connection lost");
                if session.progress || session.order.is_empty() {
                    stalled = 0;
                } else {
                    stalled = stalled.saturating_add(1);
                    if stalled >= stall_limit {
                        give_up_head(&shared, &mut session, stalled);
                        stalled = 0;
                    }
                }
                match reconnect(&shared, &mut commands, &mut session, stalled).await {
                    Ok(new) => {
                        connection = new;
                        if let Some(id) = &connection.info.assigned_client_id {
                            *lock(&shared.client_id) = id.clone();
                        }
                        *lock(&shared.info) = connection.info.clone();
                        shared.reconnects.fetch_add(1, Ordering::SeqCst);
                        let session_present = connection.info.session_present;
                        for sub in lock(&shared.subs).iter() {
                            let _ = sub.sender.try_send(Item::Reconnected { session_present });
                        }
                    }
                    Err(done) => break done,
                }
            }
        }
    };
    shared.closed.store(true, Ordering::SeqCst);
    lock(&shared.subs).clear();
    fail_all(&mut session, &mut commands);
    if let Some(done) = closer {
        let _ = done.send(());
    }
}
