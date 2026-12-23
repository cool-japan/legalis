//! Wire format of [`super::tcp::TcpTransport`], version 1.
//!
//! Every frame is `length: u32 big-endian` followed by `length` bytes:
//! one kind byte and the body. The length is checked against the limit
//! before anything is allocated.
//!
//! | kind | name | body |
//! |---|---|---|
//! | 1 | HELLO | `"LGTP"`, version `u8` (= 1), name length `u8`, name (UTF-8) |
//! | 2 | HELLO_ACK | name length `u8`, name |
//! | 3 | DATA | sequence `u64` BE, payload |
//! | 4 | ACK | sequence `u64` BE |
//! | 5 | NACK | sequence `u64` BE, reason `u8` (1 inbox full, 2 too large, 3 closing) |
//!
//! The dialing side sends HELLO with its name; the accepting side answers
//! HELLO_ACK with its own name, then answers each DATA with ACK or NACK
//! carrying the same sequence number. A NACK for a frame whose header
//! announced more than the limit carries sequence 0 (the body was not
//! read) and the connection is closed after it.

use std::io::{self, Read, Write};

use super::{MAX_PEER_ID_LEN, PeerId};

pub(crate) const MAGIC: &[u8; 4] = b"LGTP";
pub(crate) const VERSION: u8 = 1;

const KIND_HELLO: u8 = 1;
const KIND_HELLO_ACK: u8 = 2;
const KIND_DATA: u8 = 3;
const KIND_ACK: u8 = 4;
const KIND_NACK: u8 = 5;

/// Bytes of a DATA frame besides the payload: kind and sequence.
pub(crate) const DATA_OVERHEAD: usize = 1 + 8;

/// Why a NACK was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NackReason {
    InboxFull,
    TooLarge,
    Closing,
}

impl NackReason {
    fn code(self) -> u8 {
        match self {
            Self::InboxFull => 1,
            Self::TooLarge => 2,
            Self::Closing => 3,
        }
    }

    fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::InboxFull),
            2 => Some(Self::TooLarge),
            3 => Some(Self::Closing),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Frame {
    Hello { version: u8, peer: PeerId },
    HelloAck { peer: PeerId },
    Data { seq: u64, payload: Vec<u8> },
    Ack { seq: u64 },
    Nack { seq: u64, reason: NackReason },
}

#[derive(Debug)]
pub(crate) enum FrameError {
    /// The connection ended at a frame boundary or inside a frame.
    Eof,
    /// Reading or writing failed (including timeouts).
    Io(io::Error),
    /// The header announced more than the limit.
    TooLarge { length: usize, limit: usize },
    /// The frame does not follow the format.
    Malformed(String),
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Eof => f.write_str("connection closed"),
            Self::Io(err) => write!(f, "{err}"),
            Self::TooLarge { length, limit } => {
                write!(f, "frame of {length} bytes exceeds the limit of {limit}")
            }
            Self::Malformed(what) => write!(f, "malformed frame: {what}"),
        }
    }
}

impl From<io::Error> for FrameError {
    fn from(err: io::Error) -> Self {
        if err.kind() == io::ErrorKind::UnexpectedEof {
            Self::Eof
        } else {
            Self::Io(err)
        }
    }
}

fn push_name(out: &mut Vec<u8>, peer: &PeerId) {
    let name = peer.as_str().as_bytes();
    // PeerId guarantees 1..=255 bytes.
    out.push(u8::try_from(name.len()).unwrap_or(u8::MAX));
    out.extend_from_slice(name);
}

/// The bytes of `frame`, length prefix included.
pub(crate) fn encode(frame: &Frame) -> Vec<u8> {
    let mut body = Vec::new();
    match frame {
        Frame::Hello { version, peer } => {
            body.push(KIND_HELLO);
            body.extend_from_slice(MAGIC);
            body.push(*version);
            push_name(&mut body, peer);
        }
        Frame::HelloAck { peer } => {
            body.push(KIND_HELLO_ACK);
            push_name(&mut body, peer);
        }
        Frame::Data { seq, payload } => {
            body.reserve(DATA_OVERHEAD + payload.len());
            body.push(KIND_DATA);
            body.extend_from_slice(&seq.to_be_bytes());
            body.extend_from_slice(payload);
        }
        Frame::Ack { seq } => {
            body.push(KIND_ACK);
            body.extend_from_slice(&seq.to_be_bytes());
        }
        Frame::Nack { seq, reason } => {
            body.push(KIND_NACK);
            body.extend_from_slice(&seq.to_be_bytes());
            body.push(reason.code());
        }
    }
    let length = u32::try_from(body.len()).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(&body);
    out
}

/// Writes a DATA frame without copying the payload, and flushes.
pub(crate) fn write_data(writer: &mut impl Write, seq: u64, payload: &[u8]) -> io::Result<()> {
    let length = u32::try_from(DATA_OVERHEAD + payload.len()).map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidInput, "payload too large for a frame")
    })?;
    let mut head = [0u8; 4 + DATA_OVERHEAD];
    head[..4].copy_from_slice(&length.to_be_bytes());
    head[4] = KIND_DATA;
    head[5..].copy_from_slice(&seq.to_be_bytes());
    writer.write_all(&head)?;
    writer.write_all(payload)?;
    writer.flush()
}

/// Writes `frame` and flushes.
pub(crate) fn write_frame(writer: &mut impl Write, frame: &Frame) -> io::Result<()> {
    writer.write_all(&encode(frame))?;
    writer.flush()
}

fn read_u64(bytes: &[u8]) -> Option<u64> {
    let array: [u8; 8] = bytes.get(..8)?.try_into().ok()?;
    Some(u64::from_be_bytes(array))
}

fn read_name(bytes: &[u8]) -> Result<(PeerId, &[u8]), FrameError> {
    let (&length, rest) = bytes
        .split_first()
        .ok_or_else(|| FrameError::Malformed("missing name length".to_string()))?;
    let length = usize::from(length);
    if length == 0 || length > MAX_PEER_ID_LEN || rest.len() < length {
        return Err(FrameError::Malformed("bad name length".to_string()));
    }
    let (name, rest) = rest.split_at(length);
    let name = std::str::from_utf8(name)
        .map_err(|_| FrameError::Malformed("name is not UTF-8".to_string()))?;
    let peer = PeerId::new(name).map_err(|e| FrameError::Malformed(e.to_string()))?;
    Ok((peer, rest))
}

/// Decodes the bytes after the length prefix.
pub(crate) fn decode(body: &[u8]) -> Result<Frame, FrameError> {
    let malformed = |what: &str| FrameError::Malformed(what.to_string());
    let (&kind, rest) = body.split_first().ok_or_else(|| malformed("empty frame"))?;
    match kind {
        KIND_HELLO => {
            let magic = rest.get(..4).ok_or_else(|| malformed("short HELLO"))?;
            if magic != MAGIC {
                return Err(malformed("bad magic"));
            }
            let version = *rest.get(4).ok_or_else(|| malformed("short HELLO"))?;
            let tail = rest.get(5..).ok_or_else(|| malformed("short HELLO"))?;
            let (peer, trailing) = read_name(tail)?;
            if !trailing.is_empty() {
                return Err(malformed("trailing bytes after HELLO"));
            }
            Ok(Frame::Hello { version, peer })
        }
        KIND_HELLO_ACK => {
            let (peer, trailing) = read_name(rest)?;
            if !trailing.is_empty() {
                return Err(malformed("trailing bytes after HELLO_ACK"));
            }
            Ok(Frame::HelloAck { peer })
        }
        KIND_DATA => {
            let seq = read_u64(rest).ok_or_else(|| malformed("short DATA"))?;
            Ok(Frame::Data {
                seq,
                payload: rest.get(8..).unwrap_or_default().to_vec(),
            })
        }
        KIND_ACK => {
            if rest.len() != 8 {
                return Err(malformed("ACK length"));
            }
            let seq = read_u64(rest).ok_or_else(|| malformed("short ACK"))?;
            Ok(Frame::Ack { seq })
        }
        KIND_NACK => {
            if rest.len() != 9 {
                return Err(malformed("NACK length"));
            }
            let seq = read_u64(rest).ok_or_else(|| malformed("short NACK"))?;
            let reason = rest
                .get(8)
                .copied()
                .and_then(NackReason::from_code)
                .ok_or_else(|| malformed("unknown NACK reason"))?;
            Ok(Frame::Nack { seq, reason })
        }
        _ => Err(malformed("unknown frame kind")),
    }
}

/// Reads one frame whose body (kind byte included) is at most `limit`
/// bytes. `after_header` runs once the length is known and accepted, before
/// the body is read (to switch from an idle timeout to an I/O timeout).
pub(crate) fn read_frame(
    reader: &mut impl Read,
    limit: usize,
    after_header: &mut dyn FnMut(),
) -> Result<Frame, FrameError> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header)?;
    let length = usize::try_from(u32::from_be_bytes(header)).unwrap_or(usize::MAX);
    if length > limit {
        return Err(FrameError::TooLarge { length, limit });
    }
    if length == 0 {
        return Err(FrameError::Malformed("empty frame".to_string()));
    }
    after_header();
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    decode(&body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn peer(name: &str) -> PeerId {
        PeerId::new(name).unwrap_or_else(|_| PeerId(String::from("x")))
    }

    fn samples() -> Vec<Frame> {
        vec![
            Frame::Hello {
                version: VERSION,
                peer: peer("node-a"),
            },
            Frame::HelloAck {
                peer: peer("ノードB"),
            },
            Frame::Data {
                seq: 7,
                payload: b"payload".to_vec(),
            },
            Frame::Data {
                seq: u64::MAX,
                payload: Vec::new(),
            },
            Frame::Ack { seq: 42 },
            Frame::Nack {
                seq: 9,
                reason: NackReason::InboxFull,
            },
        ]
    }

    #[test]
    fn frames_round_trip() {
        for frame in samples() {
            let bytes = encode(&frame);
            let mut reader = bytes.as_slice();
            let decoded = read_frame(&mut reader, 1 << 20, &mut || {});
            assert!(matches!(decoded, Ok(ref f) if *f == frame), "{frame:?}");
            assert!(reader.is_empty());
        }
    }

    #[test]
    fn write_data_matches_encode() {
        let mut out = Vec::new();
        assert!(write_data(&mut out, 7, b"payload").is_ok());
        assert_eq!(
            out,
            encode(&Frame::Data {
                seq: 7,
                payload: b"payload".to_vec()
            })
        );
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

    proptest! {
        #[test]
        fn mutated_frames_never_panic(index in 0usize..6, edits in proptest::collection::vec((any::<usize>(), any::<u8>(), 0u8..3), 1..8)) {
            let frames = samples();
            let mut bytes = encode(&frames[index % frames.len()]);
            for (position, byte, op) in edits {
                let at = position % (bytes.len() + 1);
                match op {
                    0 => bytes.insert(at, byte),
                    1 if at < bytes.len() => { bytes.remove(at); }
                    _ => if let Some(slot) = bytes.get_mut(at) { *slot = byte; },
                }
            }
            let _ = read_frame(&mut bytes.as_slice(), 4096, &mut || {});
            if bytes.len() > 4 {
                let _ = decode(&bytes[4..]);
            }
        }

        #[test]
        fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            let _ = read_frame(&mut bytes.as_slice(), 4096, &mut || {});
            let _ = decode(&bytes);
        }
    }
}
