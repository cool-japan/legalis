use super::*;
use proptest::prelude::*;

fn peer(name: &str) -> PeerId {
    PeerId::new(name).unwrap_or_else(|_| PeerId(String::from("x")))
}

fn samples() -> Vec<Frame> {
    vec![
        Frame::Hello {
            mode: 1,
            peer: peer("node-a"),
            nonce: [7; NONCE_LEN],
        },
        Frame::HelloAck {
            peer: peer("ノードB"),
            mode: 1,
            nonce: [9; NONCE_LEN],
            signature: vec![0xA5; 120],
        },
        Frame::HelloAck {
            peer: peer("b"),
            mode: 3,
            nonce: [0; NONCE_LEN],
            signature: Vec::new(),
        },
        Frame::Data {
            seq: 7,
            signature: vec![1; 64],
            payload: b"payload".to_vec(),
        },
        Frame::Data {
            seq: u64::MAX,
            signature: Vec::new(),
            payload: Vec::new(),
        },
        Frame::Ack {
            seq: 42,
            signature: vec![3; 40],
        },
        Frame::Nack {
            seq: 9,
            reason: NackReason::InboxFull,
            signature: vec![4; 40],
        },
        Frame::Refuse {
            reason: RefuseReason::UnknownPeer,
        },
        Frame::ClientAuth {
            signature: vec![5; 99],
        },
        Frame::AuthOk,
    ]
}

fn encoded(frame: &Frame) -> Vec<u8> {
    encode(frame).unwrap_or_default()
}

#[test]
fn frames_round_trip() {
    for frame in samples() {
        let bytes = encoded(&frame);
        assert!(!bytes.is_empty());
        let mut reader = bytes.as_slice();
        let decoded = read_frame(&mut reader, CONTROL_FRAME_LIMIT, &mut || {});
        assert!(matches!(decoded, Ok(ref f) if *f == frame), "{frame:?}");
        assert!(reader.is_empty());
    }
}

#[test]
fn write_data_matches_encode() {
    let mut out = Vec::new();
    assert!(write_data(&mut out, 7, &[1; 64], b"payload").is_ok());
    assert_eq!(
        out,
        encoded(&Frame::Data {
            seq: 7,
            signature: vec![1; 64],
            payload: b"payload".to_vec()
        })
    );
}

#[test]
fn the_largest_signature_fits_the_control_limit_and_a_longer_one_is_refused() {
    let largest = Frame::HelloAck {
        peer: peer(&"n".repeat(MAX_PEER_ID_LEN)),
        mode: 1,
        nonce: [1; NONCE_LEN],
        signature: vec![2; MAX_SIGNATURE_LEN],
    };
    let bytes = encoded(&largest);
    assert_eq!(bytes.len(), 4 + CONTROL_FRAME_LIMIT);
    assert!(read_frame(&mut bytes.as_slice(), CONTROL_FRAME_LIMIT, &mut || {}).is_ok());
    // Encoding refuses a longer signature.
    assert!(
        encode(&Frame::ClientAuth {
            signature: vec![0; MAX_SIGNATURE_LEN + 1]
        })
        .is_err()
    );
    // A decoder given one (length field forged) refuses it before copying.
    let mut body = vec![KIND_CLIENT_AUTH];
    let too_long = u16::try_from(MAX_SIGNATURE_LEN + 1).unwrap_or(u16::MAX);
    body.extend_from_slice(&too_long.to_be_bytes());
    body.extend_from_slice(&vec![0; MAX_SIGNATURE_LEN + 1]);
    assert!(matches!(decode(&body), Err(FrameError::Malformed(_))));
    // A signature length beyond the remaining bytes.
    let mut short = vec![KIND_ACK];
    short.extend_from_slice(&1u64.to_be_bytes());
    short.extend_from_slice(&100u16.to_be_bytes());
    short.extend_from_slice(&[0; 10]);
    assert!(matches!(decode(&short), Err(FrameError::Malformed(_))));
}

#[test]
fn oversized_header_is_rejected_before_allocation() {
    let bytes = [0xFF, 0xFF, 0xFF, 0xFF, KIND_DATA];
    let result = read_frame(&mut bytes.as_slice(), 1024, &mut || {});
    assert!(matches!(
        result,
        Err(FrameError::TooLarge {
            length: 0xFFFF_FFFF,
            limit: 1024
        })
    ));
    assert!(matches!(
        read_frame(&mut [0u8, 0, 0, 0].as_slice(), 1024, &mut || {}),
        Err(FrameError::Malformed(_))
    ));
    assert!(matches!(
        read_frame(&mut [0u8, 0].as_slice(), 1024, &mut || {}),
        Err(FrameError::Eof)
    ));
}

#[test]
fn a_version_1_hello_is_reported_as_another_version() {
    let mut body = vec![KIND_HELLO];
    body.extend_from_slice(MAGIC);
    body.push(1);
    body.push(5);
    body.extend_from_slice(b"alice");
    assert!(matches!(decode(&body), Err(FrameError::Version(1))));
}

proptest! {
    #[test]
    fn mutated_frames_never_panic(index in 0usize..10, edits in proptest::collection::vec((any::<usize>(), any::<u8>(), 0u8..3), 1..8)) {
        let frames = samples();
        let mut bytes = encoded(&frames[index % frames.len()]);
        for (position, byte, op) in edits {
            let at = position % (bytes.len() + 1);
            match op {
                0 => bytes.insert(at, byte),
                1 if at < bytes.len() => { bytes.remove(at); }
                _ => if let Some(slot) = bytes.get_mut(at) { *slot = byte; },
            }
        }
        let _ = read_frame(&mut bytes.as_slice(), CONTROL_FRAME_LIMIT, &mut || {});
        if let Some(body) = bytes.get(4..) {
            let _ = decode(body);
        }
    }

    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
        let _ = read_frame(&mut bytes.as_slice(), CONTROL_FRAME_LIMIT, &mut || {});
        let _ = decode(&bytes);
    }

    #[test]
    fn arbitrary_bodies_of_every_kind_never_panic(kind in 0u8..10, rest in proptest::collection::vec(any::<u8>(), 0..400)) {
        let mut body = vec![kind];
        body.extend_from_slice(&rest);
        let _ = decode(&body);
    }
}
