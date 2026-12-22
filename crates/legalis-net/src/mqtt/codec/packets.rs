//! MQTT control packets: encoding and strict decoding.

use super::properties::Properties;
use super::{Reader, Version, write_binary, write_string, write_u16, write_varint};
use crate::mqtt::types::QoS;

/// The will message of a `CONNECT`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LastWill {
    pub(crate) topic: String,
    pub(crate) payload: Vec<u8>,
    pub(crate) qos: QoS,
    pub(crate) retain: bool,
    pub(crate) properties: Properties,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Connect {
    pub(crate) version: Version,
    pub(crate) client_id: String,
    pub(crate) clean_start: bool,
    pub(crate) keep_alive: u16,
    pub(crate) will: Option<LastWill>,
    pub(crate) username: Option<String>,
    pub(crate) password: Option<Vec<u8>>,
    pub(crate) properties: Properties,
}

impl std::fmt::Debug for Connect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connect")
            .field("version", &self.version)
            .field("client_id", &self.client_id)
            .field("clean_start", &self.clean_start)
            .field("keep_alive", &self.keep_alive)
            .field("username", &self.username)
            .field(
                "password",
                &self.password.as_ref().map(|_| crate::redact::REDACTED),
            )
            .finish_non_exhaustive()
    }
}

impl Drop for Connect {
    fn drop(&mut self) {
        if let Some(p) = &mut self.password {
            zeroize::Zeroize::zeroize(p);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConnAck {
    pub(crate) session_present: bool,
    pub(crate) code: u8,
    pub(crate) properties: Properties,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Publish {
    pub(crate) dup: bool,
    pub(crate) qos: QoS,
    pub(crate) retain: bool,
    pub(crate) topic: String,
    pub(crate) packet_id: u16,
    pub(crate) properties: Properties,
    pub(crate) payload: Vec<u8>,
}

/// PUBACK, PUBREC, PUBREL and PUBCOMP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ack {
    pub(crate) packet_id: u16,
    pub(crate) code: u8,
    pub(crate) properties: Properties,
}

impl Ack {
    pub(crate) fn new(packet_id: u16) -> Self {
        Self {
            packet_id,
            code: 0,
            properties: Properties::default(),
        }
    }

    pub(crate) fn with_code(packet_id: u16, code: u8) -> Self {
        Self {
            packet_id,
            code,
            properties: Properties::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Subscribe {
    pub(crate) packet_id: u16,
    pub(crate) properties: Properties,
    /// Topic filter and the options byte (QoS in bits 0-1; v5: no local,
    /// retain as published, retain handling).
    pub(crate) filters: Vec<(String, u8)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SubAck {
    pub(crate) packet_id: u16,
    pub(crate) properties: Properties,
    pub(crate) codes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unsubscribe {
    pub(crate) packet_id: u16,
    pub(crate) properties: Properties,
    pub(crate) filters: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnsubAck {
    pub(crate) packet_id: u16,
    pub(crate) properties: Properties,
    /// v5 only; empty for 3.1.1.
    pub(crate) codes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Disconnect {
    pub(crate) code: u8,
    pub(crate) properties: Properties,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Packet {
    Connect(Box<Connect>),
    ConnAck(ConnAck),
    Publish(Publish),
    PubAck(Ack),
    PubRec(Ack),
    PubRel(Ack),
    PubComp(Ack),
    Subscribe(Subscribe),
    SubAck(SubAck),
    Unsubscribe(Unsubscribe),
    UnsubAck(UnsubAck),
    PingReq,
    PingResp,
    Disconnect(Disconnect),
    /// MQTT 5 enhanced authentication: decoded so it can be refused.
    Auth {
        code: u8,
    },
}

fn qos(bits: u8) -> Result<QoS, String> {
    match bits {
        0 => Ok(QoS::AtMostOnce),
        1 => Ok(QoS::AtLeastOnce),
        2 => Ok(QoS::ExactlyOnce),
        _ => Err("QoS 3 is malformed".into()),
    }
}

fn nonzero_id(r: &mut Reader<'_>) -> Result<u16, String> {
    match r.u16()? {
        0 => Err("packet identifier 0".into()),
        id => Ok(id),
    }
}

fn finish(r: &Reader<'_>, what: &str) -> Result<(), String> {
    if r.is_empty() {
        Ok(())
    } else {
        Err(format!("trailing bytes in {what}"))
    }
}

fn props(r: &mut Reader<'_>, version: Version) -> Result<Properties, String> {
    if version.is_v5() {
        Properties::decode(r)
    } else {
        Ok(Properties::default())
    }
}

fn decode_ack(body: &[u8], version: Version, what: &str) -> Result<Ack, String> {
    let mut r = Reader::new(body);
    let packet_id = nonzero_id(&mut r)?;
    let mut ack = Ack::new(packet_id);
    if version.is_v5() && !r.is_empty() {
        ack.code = r.u8()?;
        if !r.is_empty() {
            ack.properties = Properties::decode(&mut r)?;
        }
    }
    finish(&r, what)?;
    Ok(ack)
}

fn decode_connect(body: &[u8]) -> Result<Connect, String> {
    let mut r = Reader::new(body);
    if r.string()? != "MQTT" {
        return Err("protocol name is not MQTT".into());
    }
    let version = match r.u8()? {
        4 => Version::V311,
        5 => Version::V5,
        other => return Err(format!("unsupported protocol level {other}")),
    };
    let flags = r.u8()?;
    if flags & 0x01 != 0 {
        return Err("reserved connect flag set".into());
    }
    let will_flag = flags & 0x04 != 0;
    let will_qos = qos((flags >> 3) & 0x03)?;
    let will_retain = flags & 0x20 != 0;
    if !will_flag && (will_qos != QoS::AtMostOnce || will_retain) {
        return Err("will QoS or retain without a will".into());
    }
    let has_password = flags & 0x40 != 0;
    let has_username = flags & 0x80 != 0;
    if version == Version::V311 && has_password && !has_username {
        return Err("password without user name".into());
    }
    let keep_alive = r.u16()?;
    let properties = props(&mut r, version)?;
    let client_id = r.string()?;
    let will = if will_flag {
        let will_properties = props(&mut r, version)?;
        let topic = r.string()?;
        let payload = r.binary()?;
        Some(LastWill {
            topic,
            payload,
            qos: will_qos,
            retain: will_retain,
            properties: will_properties,
        })
    } else {
        None
    };
    let username = if has_username {
        Some(r.string()?)
    } else {
        None
    };
    let password = if has_password {
        Some(r.binary()?)
    } else {
        None
    };
    finish(&r, "CONNECT")?;
    Ok(Connect {
        version,
        client_id,
        clean_start: flags & 0x02 != 0,
        keep_alive,
        will,
        username,
        password,
        properties,
    })
}

impl Packet {
    /// Decode a packet from its first byte and body.
    pub(crate) fn decode(first: u8, body: &[u8], version: Version) -> Result<Self, String> {
        let kind = first >> 4;
        let flags = first & 0x0F;
        let expect_flags = |want: u8| -> Result<(), String> {
            if flags == want {
                Ok(())
            } else {
                Err(format!("reserved flags 0x{flags:x} on packet type {kind}"))
            }
        };
        let mut r = Reader::new(body);
        let packet = match kind {
            1 => {
                expect_flags(0)?;
                Self::Connect(Box::new(decode_connect(body)?))
            }
            2 => {
                expect_flags(0)?;
                let ack_flags = r.u8()?;
                if ack_flags & 0xFE != 0 {
                    return Err("reserved CONNACK flags".into());
                }
                let code = r.u8()?;
                let properties = props(&mut r, version)?;
                finish(&r, "CONNACK")?;
                Self::ConnAck(ConnAck {
                    session_present: ack_flags & 1 == 1,
                    code,
                    properties,
                })
            }
            3 => {
                let level = qos((flags >> 1) & 0x03)?;
                let dup = flags & 0x08 != 0;
                if dup && level == QoS::AtMostOnce {
                    return Err("DUP set on a QoS 0 PUBLISH".into());
                }
                let topic = r.string()?;
                let packet_id = if level == QoS::AtMostOnce {
                    0
                } else {
                    nonzero_id(&mut r)?
                };
                let properties = props(&mut r, version)?;
                Self::Publish(Publish {
                    dup,
                    qos: level,
                    retain: flags & 0x01 != 0,
                    topic,
                    packet_id,
                    properties,
                    payload: r.rest().to_vec(),
                })
            }
            4 => {
                expect_flags(0)?;
                Self::PubAck(decode_ack(body, version, "PUBACK")?)
            }
            5 => {
                expect_flags(0)?;
                Self::PubRec(decode_ack(body, version, "PUBREC")?)
            }
            6 => {
                expect_flags(2)?;
                Self::PubRel(decode_ack(body, version, "PUBREL")?)
            }
            7 => {
                expect_flags(0)?;
                Self::PubComp(decode_ack(body, version, "PUBCOMP")?)
            }
            8 => {
                expect_flags(2)?;
                let packet_id = nonzero_id(&mut r)?;
                let properties = props(&mut r, version)?;
                let mut filters = Vec::new();
                while !r.is_empty() {
                    let filter = r.string()?;
                    let options = r.u8()?;
                    let reserved = if version.is_v5() { 0xC0 } else { 0xFC };
                    if options & reserved != 0 || options & 0x03 == 3 || (options >> 4) & 0x03 == 3
                    {
                        return Err("malformed subscription options".into());
                    }
                    filters.push((filter, options));
                }
                if filters.is_empty() {
                    return Err("SUBSCRIBE without filters".into());
                }
                Self::Subscribe(Subscribe {
                    packet_id,
                    properties,
                    filters,
                })
            }
            9 => {
                expect_flags(0)?;
                let packet_id = nonzero_id(&mut r)?;
                let properties = props(&mut r, version)?;
                let codes = r.rest().to_vec();
                if codes.is_empty() {
                    return Err("SUBACK without return codes".into());
                }
                Self::SubAck(SubAck {
                    packet_id,
                    properties,
                    codes,
                })
            }
            10 => {
                expect_flags(2)?;
                let packet_id = nonzero_id(&mut r)?;
                let properties = props(&mut r, version)?;
                let mut filters = Vec::new();
                while !r.is_empty() {
                    filters.push(r.string()?);
                }
                if filters.is_empty() {
                    return Err("UNSUBSCRIBE without filters".into());
                }
                Self::Unsubscribe(Unsubscribe {
                    packet_id,
                    properties,
                    filters,
                })
            }
            11 => {
                expect_flags(0)?;
                let packet_id = nonzero_id(&mut r)?;
                let properties = props(&mut r, version)?;
                let codes = if version.is_v5() {
                    r.rest().to_vec()
                } else {
                    Vec::new()
                };
                finish(&r, "UNSUBACK")?;
                Self::UnsubAck(UnsubAck {
                    packet_id,
                    properties,
                    codes,
                })
            }
            12 => {
                expect_flags(0)?;
                finish(&r, "PINGREQ")?;
                Self::PingReq
            }
            13 => {
                expect_flags(0)?;
                finish(&r, "PINGRESP")?;
                Self::PingResp
            }
            14 => {
                expect_flags(0)?;
                let mut code = 0;
                let mut properties = Properties::default();
                if version.is_v5() && !r.is_empty() {
                    code = r.u8()?;
                    if !r.is_empty() {
                        properties = Properties::decode(&mut r)?;
                    }
                }
                finish(&r, "DISCONNECT")?;
                Self::Disconnect(Disconnect { code, properties })
            }
            15 if version.is_v5() => {
                expect_flags(0)?;
                let code = if r.is_empty() { 0 } else { r.u8()? };
                if !r.is_empty() {
                    Properties::decode(&mut r)?;
                }
                finish(&r, "AUTH")?;
                Self::Auth { code }
            }
            other => return Err(format!("packet type {other} is not valid here")),
        };
        Ok(packet)
    }

    /// Encode for `version`.
    pub(crate) fn encode(&self, version: Version) -> Vec<u8> {
        let v5 = version.is_v5();
        let mut body = Vec::new();
        let first = match self {
            Self::Connect(c) => {
                write_string(&mut body, "MQTT");
                body.push(if c.version.is_v5() { 5 } else { 4 });
                let mut flags = 0_u8;
                if c.clean_start {
                    flags |= 0x02;
                }
                if let Some(w) = &c.will {
                    flags |= 0x04 | (w.qos.bits() << 3);
                    if w.retain {
                        flags |= 0x20;
                    }
                }
                if c.password.is_some() {
                    flags |= 0x40;
                }
                if c.username.is_some() {
                    flags |= 0x80;
                }
                body.push(flags);
                write_u16(&mut body, c.keep_alive);
                if c.version.is_v5() {
                    c.properties.encode(&mut body);
                }
                write_string(&mut body, &c.client_id);
                if let Some(w) = &c.will {
                    if c.version.is_v5() {
                        w.properties.encode(&mut body);
                    }
                    write_string(&mut body, &w.topic);
                    write_binary(&mut body, &w.payload);
                }
                if let Some(u) = &c.username {
                    write_string(&mut body, u);
                }
                if let Some(p) = &c.password {
                    write_binary(&mut body, p);
                }
                0x10
            }
            Self::ConnAck(a) => {
                body.push(u8::from(a.session_present));
                body.push(a.code);
                if v5 {
                    a.properties.encode(&mut body);
                }
                0x20
            }
            Self::Publish(p) => {
                write_string(&mut body, &p.topic);
                if p.qos != QoS::AtMostOnce {
                    write_u16(&mut body, p.packet_id);
                }
                if v5 {
                    p.properties.encode(&mut body);
                }
                body.extend_from_slice(&p.payload);
                0x30 | (u8::from(p.dup) << 3) | (p.qos.bits() << 1) | u8::from(p.retain)
            }
            Self::PubAck(a) => Self::encode_ack(&mut body, a, v5, 0x40),
            Self::PubRec(a) => Self::encode_ack(&mut body, a, v5, 0x50),
            Self::PubRel(a) => Self::encode_ack(&mut body, a, v5, 0x62),
            Self::PubComp(a) => Self::encode_ack(&mut body, a, v5, 0x70),
            Self::Subscribe(s) => {
                write_u16(&mut body, s.packet_id);
                if v5 {
                    s.properties.encode(&mut body);
                }
                for (filter, options) in &s.filters {
                    write_string(&mut body, filter);
                    body.push(*options);
                }
                0x82
            }
            Self::SubAck(s) => {
                write_u16(&mut body, s.packet_id);
                if v5 {
                    s.properties.encode(&mut body);
                }
                body.extend_from_slice(&s.codes);
                0x90
            }
            Self::Unsubscribe(u) => {
                write_u16(&mut body, u.packet_id);
                if v5 {
                    u.properties.encode(&mut body);
                }
                for filter in &u.filters {
                    write_string(&mut body, filter);
                }
                0xA2
            }
            Self::UnsubAck(u) => {
                write_u16(&mut body, u.packet_id);
                if v5 {
                    u.properties.encode(&mut body);
                    body.extend_from_slice(&u.codes);
                }
                0xB0
            }
            Self::PingReq => 0xC0,
            Self::PingResp => 0xD0,
            Self::Disconnect(d) => {
                if v5 && (d.code != 0 || !d.properties.is_empty()) {
                    body.push(d.code);
                    if !d.properties.is_empty() {
                        d.properties.encode(&mut body);
                    }
                }
                0xE0
            }
            Self::Auth { code } => {
                body.push(*code);
                0xF0
            }
        };
        let mut out = Vec::with_capacity(body.len() + 5);
        out.push(first);
        write_varint(&mut out, u32::try_from(body.len()).unwrap_or(u32::MAX));
        out.extend_from_slice(&body);
        out
    }

    fn encode_ack(body: &mut Vec<u8>, a: &Ack, v5: bool, first: u8) -> u8 {
        write_u16(body, a.packet_id);
        if v5 && (a.code != 0 || !a.properties.is_empty()) {
            body.push(a.code);
            if !a.properties.is_empty() {
                a.properties.encode(body);
            }
        }
        first
    }
}

#[cfg(test)]
mod tests {
    use super::super::decode;
    use super::*;

    fn roundtrip(packet: &Packet, version: Version) -> Result<(), String> {
        let bytes = packet.encode(version);
        let (decoded, used) = decode(&bytes, version, 1 << 20)?.ok_or("incomplete")?;
        assert_eq!(used, bytes.len());
        assert_eq!(&decoded, packet);
        Ok(())
    }

    #[test]
    fn known_encodings() {
        // MQTT 3.1.1 section 3.1: CONNECT with client id "a", clean session,
        // keep-alive 60.
        let connect = Packet::Connect(Box::new(Connect {
            version: Version::V311,
            client_id: "a".into(),
            clean_start: true,
            keep_alive: 60,
            will: None,
            username: None,
            password: None,
            properties: Properties::default(),
        }));
        assert_eq!(
            connect.encode(Version::V311),
            [
                0x10, 13, 0, 4, b'M', b'Q', b'T', b'T', 4, 0x02, 0, 60, 0, 1, b'a'
            ]
        );
        assert_eq!(Packet::PingReq.encode(Version::V5), [0xC0, 0]);
        assert_eq!(
            Packet::PubRel(Ack::new(7)).encode(Version::V311),
            [0x62, 2, 0, 7]
        );
        // A v5 PUBACK with success and no properties is just the id.
        assert_eq!(
            Packet::PubAck(Ack::new(1)).encode(Version::V5),
            [0x40, 2, 0, 1]
        );
        assert_eq!(
            Packet::Disconnect(Disconnect {
                code: 0x04,
                properties: Properties::default()
            })
            .encode(Version::V5),
            [0xE0, 1, 0x04]
        );
    }

    #[test]
    fn roundtrips() -> Result<(), String> {
        let props = Properties {
            content_type: Some("application/json".into()),
            user: vec![("k".into(), "v".into())],
            subscription_ids: vec![5],
            message_expiry: Some(30),
            ..Properties::default()
        };
        for version in [Version::V311, Version::V5] {
            let p = |props: &Properties| {
                if version.is_v5() {
                    props.clone()
                } else {
                    Properties::default()
                }
            };
            let will_props = Properties {
                will_delay: Some(5),
                ..Properties::default()
            };
            roundtrip(
                &Packet::Connect(Box::new(Connect {
                    version,
                    client_id: "twin-1".into(),
                    clean_start: false,
                    keep_alive: 30,
                    will: Some(LastWill {
                        topic: "twins/1/status".into(),
                        payload: b"offline".to_vec(),
                        qos: QoS::AtLeastOnce,
                        retain: true,
                        properties: p(&will_props),
                    }),
                    username: Some("u".into()),
                    password: Some(b"p".to_vec()),
                    properties: p(&props),
                })),
                version,
            )?;
            roundtrip(
                &Packet::Publish(Publish {
                    dup: true,
                    qos: QoS::ExactlyOnce,
                    retain: true,
                    topic: "a/b".into(),
                    packet_id: 9,
                    properties: p(&props),
                    payload: b"x".to_vec(),
                }),
                version,
            )?;
            roundtrip(
                &Packet::Subscribe(Subscribe {
                    packet_id: 3,
                    properties: Properties::default(),
                    filters: vec![("a/+".into(), 1), ("b/#".into(), 2)],
                }),
                version,
            )?;
            roundtrip(
                &Packet::SubAck(SubAck {
                    packet_id: 3,
                    properties: Properties::default(),
                    codes: vec![1, 0x80],
                }),
                version,
            )?;
            roundtrip(
                &Packet::Unsubscribe(Unsubscribe {
                    packet_id: 4,
                    properties: Properties::default(),
                    filters: vec!["a/+".into()],
                }),
                version,
            )?;
            for packet in [
                Packet::PubAck(Ack::new(1)),
                Packet::PubRec(Ack::new(2)),
                Packet::PubRel(Ack::new(3)),
                Packet::PubComp(Ack::new(4)),
                Packet::PingReq,
                Packet::PingResp,
            ] {
                roundtrip(&packet, version)?;
            }
        }
        roundtrip(&Packet::PubAck(Ack::with_code(1, 0x87)), Version::V5)?;
        roundtrip(
            &Packet::UnsubAck(UnsubAck {
                packet_id: 4,
                properties: Properties::default(),
                codes: vec![0x11],
            }),
            Version::V5,
        )?;
        Ok(())
    }

    #[test]
    fn malformed_packets_are_refused() {
        let v = Version::V5;
        // QoS 3, DUP on QoS 0, packet id 0, reserved flags.
        assert!(Packet::decode(0x36, &[0, 1, b'a', 0, 1, 0], v).is_err());
        assert!(Packet::decode(0x38, &[0, 1, b'a', 0], v).is_err());
        assert!(Packet::decode(0x32, &[0, 1, b'a', 0, 0, 0], v).is_err());
        assert!(Packet::decode(0x41, &[0, 1], v).is_err());
        assert!(Packet::decode(0x60, &[0, 1], v).is_err());
        assert!(Packet::decode(0xC0, &[0], v).is_err());
        // Duplicate property, unknown property.
        assert!(Packet::decode(0x20, &[0, 0, 4, 0x11, 0, 0, 0], v).is_err());
        assert!(Packet::decode(0x20, &[0, 0, 10, 0x11, 0, 0, 0, 1, 0x11, 0, 0, 0, 2], v).is_err());
        assert!(Packet::decode(0x20, &[0, 0, 2, 0x7F, 0], v).is_err());
        // Trailing bytes.
        assert!(Packet::decode(0x20, &[0, 0, 0, 9], v).is_err());
        // AUTH is not a 3.1.1 packet.
        assert!(Packet::decode(0xF0, &[], Version::V311).is_err());
    }
}
