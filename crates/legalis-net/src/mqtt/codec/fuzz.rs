//! Mutated-valid property tests of the MQTT 3.1.1 / 5.0 codec: every
//! packet type, encoded by this codec with every MQTT 5 property the
//! client reads or writes, then truncated at every length, flipped at
//! every bit, with every length field edited, and mutated structurally
//! (variable-length integers over-long, segments duplicated or dropped).
//! Decoding returns a packet or an error, never panics, and a packet that
//! still decodes re-encodes to bytes that decode to the same packet.

use proptest::prelude::*;

use super::packets::{ConnAck, SubAck, UnsubAck};
use super::{
    Ack, Connect, Disconnect, LastWill, Packet, Properties, Publish, Subscribe, Unsubscribe,
    Version, decode,
};
use crate::mqtt::QoS;

const MAX_PACKET: usize = 4096;

fn rich_properties() -> Properties {
    Properties {
        payload_format_utf8: Some(true),
        message_expiry: Some(30),
        content_type: Some("application/json".into()),
        response_topic: Some("reply/to".into()),
        correlation_data: Some(vec![1, 2, 3]),
        subscription_ids: vec![5, 300],
        session_expiry: Some(3600),
        assigned_client_id: Some("auto-\u{e9}".into()),
        server_keep_alive: Some(25),
        reason_string: Some("ok".into()),
        receive_maximum: Some(20),
        topic_alias_maximum: Some(10),
        topic_alias: Some(3),
        maximum_qos: Some(1),
        retain_available: Some(true),
        user: vec![("k".into(), "v".into()), ("k".into(), "w".into())],
        maximum_packet_size: Some(65_536),
        wildcard_available: Some(true),
        subscription_ids_available: Some(false),
        shared_available: Some(true),
        ..Properties::default()
    }
}

/// One encoding of every packet type for `version`.
fn samples(version: Version) -> Vec<Vec<u8>> {
    let props = |p: Properties| {
        if version.is_v5() {
            p
        } else {
            Properties::default()
        }
    };
    let mut packets = vec![
        Packet::Connect(Box::new(Connect {
            version,
            client_id: "twin-1".into(),
            clean_start: false,
            keep_alive: 30,
            will: Some(LastWill {
                topic: "twins/1/status".into(),
                payload: b"offline".to_vec(),
                qos: QoS::AtLeastOnce,
                retain: true,
                properties: props(Properties {
                    will_delay: Some(5),
                    ..Properties::default()
                }),
            }),
            username: Some("u".into()),
            password: Some(b"p".to_vec()),
            properties: props(Properties {
                session_expiry: Some(60),
                receive_maximum: Some(10),
                request_problem_information: Some(true),
                request_response_information: Some(false),
                ..Properties::default()
            }),
        })),
        Packet::ConnAck(ConnAck {
            session_present: true,
            code: 0,
            properties: props(rich_properties()),
        }),
        Packet::Publish(Publish {
            dup: true,
            qos: QoS::ExactlyOnce,
            retain: true,
            topic: "a/b/\u{1F600}".into(),
            packet_id: 9,
            properties: props(rich_properties()),
            payload: b"payload with \r\n and \0".to_vec(),
        }),
        Packet::Publish(Publish {
            dup: false,
            qos: QoS::AtMostOnce,
            retain: false,
            topic: "q0".into(),
            packet_id: 0,
            properties: Properties::default(),
            payload: Vec::new(),
        }),
        Packet::PubAck(Ack::new(1)),
        Packet::PubRec(Ack::new(2)),
        Packet::PubRel(Ack::new(3)),
        Packet::PubComp(Ack::new(4)),
        Packet::Subscribe(Subscribe {
            packet_id: 3,
            properties: props(Properties {
                subscription_ids: vec![7],
                ..Properties::default()
            }),
            filters: vec![("a/+".into(), 1), ("b/#".into(), 2)],
        }),
        Packet::SubAck(SubAck {
            packet_id: 3,
            properties: props(Properties {
                reason_string: Some("granted".into()),
                ..Properties::default()
            }),
            codes: vec![1, 0x80],
        }),
        Packet::Unsubscribe(Unsubscribe {
            packet_id: 4,
            properties: Properties::default(),
            filters: vec!["a/+".into(), "c".into()],
        }),
        Packet::PingReq,
        Packet::PingResp,
    ];
    if version.is_v5() {
        packets.push(Packet::PubAck(Ack {
            packet_id: 5,
            code: 0x87,
            properties: Properties {
                reason_string: Some("not authorized".into()),
                user: vec![("why".into(), "acl".into())],
                ..Properties::default()
            },
        }));
        packets.push(Packet::UnsubAck(UnsubAck {
            packet_id: 4,
            properties: Properties::default(),
            codes: vec![0x00, 0x11],
        }));
        packets.push(Packet::Disconnect(Disconnect {
            code: 0x9C,
            properties: Properties {
                reason_string: Some("use another server".into()),
                server_reference: Some("other:1883".into()),
                session_expiry: Some(0),
                ..Properties::default()
            },
        }));
    } else {
        packets.push(Packet::UnsubAck(UnsubAck {
            packet_id: 4,
            properties: Properties::default(),
            codes: Vec::new(),
        }));
        packets.push(Packet::Disconnect(Disconnect {
            code: 0,
            properties: Properties::default(),
        }));
    }
    packets.iter().map(|p| p.encode(version)).collect()
}

/// Decode; a packet that decodes must survive encode / decode unchanged.
fn check(data: &[u8], version: Version) -> Result<(), TestCaseError> {
    if let Ok(Some((packet, used))) = decode(data, version, MAX_PACKET) {
        prop_assert!(used <= data.len());
        let again = packet.encode(version);
        match decode(&again, version, MAX_PACKET) {
            Ok(Some((round, n))) => {
                prop_assert_eq!(n, again.len());
                prop_assert!(round == packet, "re-encoding changed {:?}", data);
            }
            other => prop_assert!(false, "a decoded packet does not re-decode: {:?}", other),
        }
    }
    Ok(())
}

#[test]
fn valid_samples_decode_and_round_trip() -> Result<(), TestCaseError> {
    for version in [Version::V311, Version::V5] {
        for sample in samples(version) {
            let decoded = decode(&sample, version, MAX_PACKET);
            assert!(
                matches!(decoded, Ok(Some((_, n))) if n == sample.len()),
                "{version:?} {sample:?}: {decoded:?}"
            );
            check(&sample, version)?;
        }
    }
    Ok(())
}

#[test]
fn every_truncation_flip_and_field_edit_returns() -> Result<(), TestCaseError> {
    for version in [Version::V311, Version::V5] {
        for sample in samples(version) {
            for cut in crate::fuzz_support::every_truncation(&sample) {
                // A cut packet is incomplete or an error, never a packet.
                let decoded = decode(cut, version, MAX_PACKET);
                assert!(
                    !matches!(decoded, Ok(Some(_))),
                    "{version:?}: a {}-byte prefix decoded",
                    cut.len()
                );
            }
            for flipped in crate::fuzz_support::every_bit_flip(&sample) {
                check(&flipped, version)?;
            }
            for edited in crate::fuzz_support::every_field_edit(&sample, false) {
                check(&edited, version)?;
            }
        }
    }
    Ok(())
}

fn version() -> impl Strategy<Value = Version> {
    prop_oneof![Just(Version::V311), Just(Version::V5)]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn structurally_mutated_packets_never_panic(
        (version, data) in version().prop_flat_map(|v| {
            (Just(v), crate::fuzz_support::one_mutated_binary(samples(v)))
        }),
    ) {
        check(&data, version)?;
    }

    /// Several packets back to back, cut anywhere: the frame finder never
    /// reads past what it was given.
    #[test]
    fn concatenated_packets_split_anywhere(
        v5 in any::<bool>(),
        picks in proptest::collection::vec(any::<prop::sample::Index>(), 1..6),
        cut in any::<prop::sample::Index>(),
    ) {
        let version = if v5 { Version::V5 } else { Version::V311 };
        let all = samples(version);
        let stream: Vec<u8> = picks.iter().flat_map(|i| all[i.index(all.len())].clone()).collect();
        let cut = cut.index(stream.len() + 1);
        let mut rest = &stream[..cut];
        while let Ok(Some((_, used))) = decode(rest, version, MAX_PACKET) {
            prop_assert!(used > 0 && used <= rest.len());
            rest = &rest[used..];
        }
    }
}
