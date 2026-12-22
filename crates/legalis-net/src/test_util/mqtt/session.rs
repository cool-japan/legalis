//! One connection of the MQTT mock broker.

use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use super::{AckKind, ClientSession, IDLE_LIMIT, ReceivedPublish, RecordedConnect, Shared, lock};
use crate::mqtt::{
    CodecAck, CodecConnAck, CodecDisconnect, CodecPacket, CodecProperties, CodecPublish,
    CodecSubAck, CodecUnsubAck, CodecVersion, QoS, check_topic_filter, check_topic_name,
    codec_decode, topic_matches,
};
use crate::test_util::duplex::{Duplex, Pump};
use crate::test_util::io::Conn;

/// Largest packet accepted when no limit is configured.
const DEFAULT_LIMIT: usize = 64 * 1024 * 1024;

struct Session<'a> {
    shared: &'a Shared,
    client_id: String,
    version: CodecVersion,
    will: Option<CodecPublish>,
    keep_alive: Option<Duration>,
    out: Sender<Vec<u8>>,
}

enum Next {
    Continue,
    /// Close without sending anything more; publish the will.
    Drop,
    /// The client disconnected; publish the will only if asked.
    Disconnected {
        will: bool,
    },
}

impl Session<'_> {
    fn send(&self, packet: &CodecPacket) {
        let _ = self.out.send(packet.encode(self.version));
    }

    fn disconnect(&self, code: u8) {
        if self.version == CodecVersion::V5 {
            self.send(&CodecPacket::Disconnect(CodecDisconnect {
                code,
                properties: CodecProperties::default(),
            }));
        }
    }

    fn handle(&mut self, packet: CodecPacket) -> Next {
        let shared = self.shared;
        match packet {
            CodecPacket::Publish(p) => {
                if check_topic_name(&p.topic).is_err() || p.properties.topic_alias.is_some() {
                    self.disconnect(0x90);
                    return Next::Drop;
                }
                if p.qos > shared.config.maximum_qos {
                    self.disconnect(0x9B);
                    return Next::Drop;
                }
                if p.retain && !shared.config.retain_available {
                    self.disconnect(0x9A);
                    return Next::Drop;
                }
                lock(&shared.received).push(ReceivedPublish {
                    client_id: self.client_id.clone(),
                    topic: p.topic.clone(),
                    payload: p.payload.clone(),
                    qos: p.qos,
                    retain: p.retain,
                    dup: p.dup,
                    packet_id: p.packet_id,
                });
                match p.qos {
                    QoS::AtMostOnce => shared.publish_application(Some(&self.client_id), &p),
                    QoS::AtLeastOnce => {
                        shared.publish_application(Some(&self.client_id), &p);
                        if shared.take_drop(AckKind::PubAck) {
                            return Next::Drop;
                        }
                        if shared.hold_acks.load(Ordering::SeqCst) {
                            return Next::Continue;
                        }
                        self.send(&CodecPacket::PubAck(CodecAck::new(p.packet_id)));
                    }
                    _ => {
                        let first = lock(&shared.state)
                            .sessions
                            .get_mut(&self.client_id)
                            .is_some_and(|s| s.inbound_qos2.insert(p.packet_id));
                        if first {
                            shared.publish_application(Some(&self.client_id), &p);
                        }
                        if shared.take_drop(AckKind::PubRec) {
                            return Next::Drop;
                        }
                        if shared.hold_acks.load(Ordering::SeqCst) {
                            return Next::Continue;
                        }
                        self.send(&CodecPacket::PubRec(CodecAck::new(p.packet_id)));
                    }
                }
            }
            CodecPacket::PubRel(a) => {
                if let Some(s) = lock(&shared.state).sessions.get_mut(&self.client_id) {
                    s.inbound_qos2.remove(&a.packet_id);
                }
                if shared.take_drop(AckKind::PubComp) {
                    return Next::Drop;
                }
                self.send(&CodecPacket::PubComp(CodecAck::new(a.packet_id)));
            }
            CodecPacket::PubAck(a) | CodecPacket::PubComp(a) => {
                if let Some(s) = lock(&shared.state).sessions.get_mut(&self.client_id) {
                    s.inflight.remove(&a.packet_id);
                }
            }
            CodecPacket::PubRec(a) => {
                if let Some(s) = lock(&shared.state).sessions.get_mut(&self.client_id)
                    && let Some(o) = s.inflight.get_mut(&a.packet_id)
                {
                    o.released = true;
                }
                self.send(&CodecPacket::PubRel(CodecAck::new(a.packet_id)));
            }
            CodecPacket::Subscribe(s) => {
                let mut codes = Vec::new();
                let mut retained = Vec::new();
                {
                    let mut state = lock(&shared.state);
                    let retained_store: Vec<CodecPublish> =
                        state.retained.values().cloned().collect();
                    let Some(session) = state.sessions.get_mut(&self.client_id) else {
                        return Next::Drop;
                    };
                    for (filter, options) in &s.filters {
                        if check_topic_filter(filter).is_err() {
                            codes.push(if self.version == CodecVersion::V5 {
                                0x8F
                            } else {
                                0x80
                            });
                            continue;
                        }
                        let granted = (options & 3).min(shared.config.maximum_qos.bits());
                        let stored = (options & !3) | granted;
                        let existed = session.subs.insert(filter.clone(), stored).is_some();
                        codes.push(granted);
                        let handling = (options >> 4) & 3;
                        let send_retained = !filter.starts_with("$share/")
                            && (handling == 0 || (handling == 1 && !existed));
                        if send_retained {
                            for r in retained_store
                                .iter()
                                .filter(|r| topic_matches(filter, &r.topic))
                            {
                                let mut m = r.clone();
                                m.qos = m
                                    .qos
                                    .min(QoS::from_bits(granted).unwrap_or(QoS::AtMostOnce));
                                m.retain = true;
                                retained.push(m);
                            }
                        }
                    }
                }
                self.send(&CodecPacket::SubAck(CodecSubAck {
                    packet_id: s.packet_id,
                    properties: CodecProperties::default(),
                    codes,
                }));
                let mut state = lock(&shared.state);
                for m in retained {
                    state.deliver(&self.client_id, m);
                }
            }
            CodecPacket::Unsubscribe(u) => {
                let mut codes = Vec::new();
                if let Some(s) = lock(&shared.state).sessions.get_mut(&self.client_id) {
                    for filter in &u.filters {
                        codes.push(if s.subs.remove(filter).is_some() {
                            0x00
                        } else {
                            0x11
                        });
                    }
                }
                self.send(&CodecPacket::UnsubAck(CodecUnsubAck {
                    packet_id: u.packet_id,
                    properties: CodecProperties::default(),
                    codes: if self.version == CodecVersion::V5 {
                        codes
                    } else {
                        Vec::new()
                    },
                }));
            }
            CodecPacket::PingReq => {
                if !shared.ignore_pings.load(Ordering::SeqCst) {
                    self.send(&CodecPacket::PingResp);
                }
            }
            CodecPacket::Disconnect(d) => {
                return Next::Disconnected {
                    will: d.code == 0x04,
                };
            }
            _ => {
                lock(&shared.failures).push("unexpected packet from a client".into());
                self.disconnect(0x82);
                return Next::Drop;
            }
        }
        Next::Continue
    }
}

fn connack(
    version: CodecVersion,
    code: u8,
    session_present: bool,
    properties: CodecProperties,
) -> Vec<u8> {
    CodecPacket::ConnAck(CodecConnAck {
        session_present,
        code,
        properties,
    })
    .encode(version)
}

/// Read the `CONNECT`, authenticate, and set up the session. Returns the
/// session or `None` when the connection was refused.
fn accept<'a>(
    shared: &'a Shared,
    duplex: &mut Duplex,
    conn_id: u64,
    out: Sender<Vec<u8>>,
    shutdown: &AtomicBool,
) -> Option<Session<'a>> {
    let limit = shared.config.max_packet_size.map_or(DEFAULT_LIMIT, |n| {
        usize::try_from(n).unwrap_or(DEFAULT_LIMIT)
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    let connect = loop {
        match codec_decode(duplex.input(), CodecVersion::V5, limit) {
            Ok(Some((CodecPacket::Connect(c), used))) => {
                duplex.consume(used);
                break c;
            }
            Ok(Some(_)) | Err(_) => {
                lock(&shared.failures).push("the first packet is not a valid CONNECT".into());
                return None;
            }
            Ok(None) => {}
        }
        if Instant::now() > deadline || duplex.pump(shutdown) == Pump::Closed {
            return None;
        }
    };
    let version = connect.version;
    let refuse = |duplex: &mut Duplex, v5: u8, v3: u8, why: &str| {
        lock(&shared.failures).push(why.to_string());
        let code = if version == CodecVersion::V5 { v5 } else { v3 };
        let _ = duplex.write(&connack(version, code, false, CodecProperties::default()));
    };
    if version == CodecVersion::V5 && shared.config.v311_only {
        refuse(duplex, 0x84, 1, "MQTT 5 refused");
        return None;
    }
    if !shared.config.users.is_empty() {
        let ok = shared.config.users.iter().any(|(name, password)| {
            connect.username.as_deref() == Some(name.as_str())
                && connect.password.as_deref() == Some(password.as_slice())
        });
        if !ok {
            refuse(duplex, 0x86, 4, "bad user name or password");
            return None;
        }
    }
    let mut client_id = connect.client_id.clone();
    let mut properties = CodecProperties::default();
    if client_id.is_empty() {
        if version == CodecVersion::V311 && !connect.clean_start {
            refuse(duplex, 0x85, 2, "empty client id with a persistent session");
            return None;
        }
        client_id = format!(
            "mock-{}",
            shared.next_assigned.fetch_add(1, Ordering::SeqCst)
        );
        if version == CodecVersion::V5 {
            properties.assigned_client_id = Some(client_id.clone());
        }
    }
    let persistent = match version {
        CodecVersion::V311 => !connect.clean_start,
        CodecVersion::V5 => connect.properties.session_expiry.is_some_and(|e| e > 0),
    };
    let will = connect.will.as_ref().map(|w| CodecPublish {
        dup: false,
        qos: w.qos,
        retain: w.retain,
        topic: w.topic.clone(),
        packet_id: 0,
        properties: CodecProperties::default(),
        payload: w.payload.clone(),
    });
    if version == CodecVersion::V5 {
        if shared.config.maximum_qos < QoS::ExactlyOnce {
            properties.maximum_qos = Some(shared.config.maximum_qos.bits());
        }
        if !shared.config.retain_available {
            properties.retain_available = Some(false);
        }
        properties.maximum_packet_size = shared.config.max_packet_size;
        properties.receive_maximum = shared.config.receive_maximum;
        properties.server_keep_alive = shared.config.server_keep_alive;
    }
    let keep_alive = match (version, shared.config.server_keep_alive) {
        (CodecVersion::V5, Some(k)) => k,
        _ => connect.keep_alive,
    };
    // Take over or create the session, and collect what to re-send.
    let (session_present, resend) = {
        let mut state = lock(&shared.state);
        if let Some(old) = state.sessions.get(&client_id).and_then(|s| s.connection) {
            // Session take-over: the older connection is closed.
            state.outboxes.remove(&old);
        }
        let resume = !connect.clean_start && state.sessions.contains_key(&client_id);
        if !resume {
            state
                .sessions
                .insert(client_id.clone(), ClientSession::new(version, persistent));
        }
        state
            .outboxes
            .insert(conn_id, (client_id.clone(), out.clone()));
        let mut resend = Vec::new();
        if let Some(s) = state.sessions.get_mut(&client_id) {
            s.version = version;
            s.persistent = persistent;
            s.connection = Some(conn_id);
            for (id, o) in &s.inflight {
                resend.push(if o.released {
                    CodecPacket::PubRel(CodecAck::new(*id))
                } else {
                    let mut p = o.publish.clone();
                    p.dup = true;
                    CodecPacket::Publish(p)
                });
            }
            let queued: Vec<CodecPublish> = s.queued.drain(..).collect();
            for mut p in queued {
                p.packet_id = s.allocate();
                s.inflight.insert(
                    p.packet_id,
                    super::Outbound {
                        publish: p.clone(),
                        released: false,
                    },
                );
                resend.push(CodecPacket::Publish(p));
            }
        }
        (resume, resend)
    };
    lock(&shared.connects).push(RecordedConnect {
        client_id: connect.client_id.clone(),
        version: if version == CodecVersion::V5 { 5 } else { 4 },
        clean_start: connect.clean_start,
        keep_alive: connect.keep_alive,
        session_expiry: connect.properties.session_expiry,
        username: connect.username.clone(),
        has_password: connect.password.is_some(),
        will_topic: connect.will.as_ref().map(|w| w.topic.clone()),
        session_present,
    });
    if duplex
        .write(&connack(version, 0, session_present, properties))
        .is_err()
    {
        return None;
    }
    for packet in resend {
        let _ = out.send(packet.encode(version));
    }
    Some(Session {
        shared,
        client_id,
        version,
        will,
        keep_alive: (keep_alive > 0).then(|| Duration::from_secs(u64::from(keep_alive))),
        out,
    })
}

pub(super) fn serve(tcp: TcpStream, shared: &Shared, shutdown: &AtomicBool) {
    let Ok(mut conn) = Conn::new(tcp) else {
        return;
    };
    if let Some(tls) = &shared.config.tls {
        conn = match conn.into_tls(tls.clone()) {
            Ok(conn) => conn,
            Err(_) => return,
        };
        if conn.complete_handshake(shutdown).is_err() {
            lock(&shared.failures).push("TLS handshake failed".into());
            return;
        }
        if let Some(group) = conn.key_exchange_group() {
            lock(&shared.tls_groups).push(format!("{group:?}"));
        }
    }
    let conn_id = shared.next_conn.fetch_add(1, Ordering::SeqCst);
    let epoch = shared.kill_epoch.load(Ordering::SeqCst);
    let (sender, receiver) = mpsc::channel();
    let Ok(mut duplex) = Duplex::new(conn, receiver, IDLE_LIMIT) else {
        return;
    };
    let Some(mut session) = accept(shared, &mut duplex, conn_id, sender, shutdown) else {
        let _ = duplex.pump(shutdown);
        duplex.into_conn().finish();
        return;
    };
    let limit = shared.config.max_packet_size.map_or(DEFAULT_LIMIT, |n| {
        usize::try_from(n).unwrap_or(DEFAULT_LIMIT)
    });
    let mut last_packet = Instant::now();
    let mut reset = false;
    let mut publish_will = true;
    'conn: loop {
        let taken_over = !lock(&shared.state).outboxes.contains_key(&conn_id);
        if shared.kill_epoch.load(Ordering::SeqCst) != epoch || taken_over {
            reset = true;
            publish_will = !taken_over;
            break;
        }
        loop {
            let (packet, used) = match codec_decode(duplex.input(), session.version, limit) {
                Ok(Some(found)) => found,
                Ok(None) => break,
                Err(reason) => {
                    lock(&shared.failures).push(format!("protocol error: {reason}"));
                    let code = if reason.contains("exceeds the maximum") {
                        0x95
                    } else {
                        0x81
                    };
                    session.disconnect(code);
                    let _ = duplex.pump(shutdown);
                    break 'conn;
                }
            };
            duplex.consume(used);
            last_packet = Instant::now();
            match session.handle(packet) {
                Next::Continue => {}
                Next::Drop => {
                    let _ = duplex.pump(shutdown);
                    reset = true;
                    break 'conn;
                }
                Next::Disconnected { will } => {
                    publish_will = will;
                    break 'conn;
                }
            }
        }
        if let Some(keep_alive) = session.keep_alive
            && last_packet.elapsed() > keep_alive.mul_f32(1.5)
        {
            lock(&shared.failures).push("keep-alive expired".into());
            session.disconnect(0x8D);
            let _ = duplex.pump(shutdown);
            break;
        }
        if duplex.pump(shutdown) == Pump::Closed {
            break;
        }
    }
    {
        let mut state = lock(&shared.state);
        if state.outboxes.contains_key(&conn_id) {
            state.outboxes.remove(&conn_id);
            let persistent = state
                .sessions
                .get(&session.client_id)
                .is_some_and(|s| s.persistent);
            if persistent {
                if let Some(s) = state.sessions.get_mut(&session.client_id) {
                    s.connection = None;
                }
            } else {
                state.sessions.remove(&session.client_id);
            }
        }
    }
    if publish_will && let Some(will) = session.will.take() {
        shared.publish_application(Some(&session.client_id), &will);
    }
    let conn = duplex.into_conn();
    if reset {
        conn.reset();
    } else {
        conn.finish();
    }
}
