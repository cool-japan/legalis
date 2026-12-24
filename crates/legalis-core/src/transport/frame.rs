//! Wire format of [`super::tcp::TcpTransport`], version 2.
//!
//! Every frame is `length: u32 big-endian` followed by `length` bytes:
//! one kind byte and the body. The length is checked against the limit of
//! the frame expected next before anything is allocated, and every field
//! inside the body is checked against the bytes that remain (and the
//! signature length against [`MAX_SIGNATURE_LEN`]) before it is copied.
//!
//! | kind | name | body |
//! |---|---|---|
//! | 1 | HELLO | `"LGTP"`, version `u8` (= 2), mode `u8`, name length `u8`, name (UTF-8), client nonce (32 bytes) |
//! | 2 | HELLO_ACK | name length `u8`, name, mode `u8`, server nonce (32 bytes), signature |
//! | 3 | DATA | sequence `u64` BE, signature, payload |
//! | 4 | ACK | sequence `u64` BE, signature |
//! | 5 | NACK | sequence `u64` BE, reason `u8` (1 inbox full, 2 too large, 3 closing), signature |
//! | 6 | REFUSE | reason `u8` (see [`RefuseReason`]) |
//! | 7 | CLIENT_AUTH | signature |
//! | 8 | AUTH_OK | (empty) |
//!
//! `signature` is `length: u16 BE` and that many bytes of an encoded
//! legalis-crypto signature; the length is 0 where the mode signs nothing.
//! Modes: 1 signed, 2 TLS client certificates, 3 unauthenticated. What
//! each frame means and what is signed is described in
//! [`super::auth`] and the module documentation of [`super::tcp`].

use std::io::{self, Read, Write};

use super::auth::{MAX_SIGNATURE_LEN, NONCE_LEN};
use super::{MAX_PEER_ID_LEN, PeerId};

pub(crate) const MAGIC: &[u8; 4] = b"LGTP";
pub(crate) const VERSION: u8 = 2;

const KIND_HELLO: u8 = 1;
const KIND_HELLO_ACK: u8 = 2;
const KIND_DATA: u8 = 3;
const KIND_ACK: u8 = 4;
const KIND_NACK: u8 = 5;
const KIND_REFUSE: u8 = 6;
const KIND_CLIENT_AUTH: u8 = 7;
const KIND_AUTH_OK: u8 = 8;

/// Bytes of a signature field besides the signature: its length.
const SIGNATURE_FIELD: usize = 2;

/// Largest HELLO body: kind, magic, version, mode, name length, name and
/// nonce.
pub(crate) const HELLO_LIMIT: usize = 1 + 4 + 1 + 1 + 1 + MAX_PEER_ID_LEN + NONCE_LEN;

/// Largest body of every other control frame (HELLO_ACK is the largest:
/// kind, name length, name, mode, nonce and a signature of the largest
/// supported algorithm).
pub(crate) const CONTROL_FRAME_LIMIT: usize =
    1 + 1 + MAX_PEER_ID_LEN + 1 + NONCE_LEN + SIGNATURE_FIELD + MAX_SIGNATURE_LEN;

/// Bytes of a DATA frame besides the payload and the signature: kind,
/// sequence and the signature length.
pub(crate) const DATA_HEADER: usize = 1 + 8 + SIGNATURE_FIELD;

/// The most bytes a DATA frame adds to its payload: [`DATA_HEADER`] and
/// a signature of the largest supported algorithm.
pub(crate) const DATA_OVERHEAD: usize = DATA_HEADER + MAX_SIGNATURE_LEN;

/// Why a NACK was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NackReason {
    InboxFull,
    TooLarge,
    Closing,
}

impl NackReason {
    pub(crate) fn code(self) -> u8 {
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

/// Why the accepting side refused a connection (unsigned: a refusal can
/// only make a connection fail, never make one succeed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefuseReason {
    /// The announced name is not a registered peer (signed mode: no key
    /// is registered for it).
    UnknownPeer,
    /// The dialing side uses another authentication mode.
    ModeMismatch,
    /// The dialing side speaks another protocol version.
    Version,
    /// A signature or certificate check failed.
    AuthenticationFailed,
}

impl RefuseReason {
    fn code(self) -> u8 {
        match self {
            Self::UnknownPeer => 1,
            Self::ModeMismatch => 2,
            Self::Version => 3,
            Self::AuthenticationFailed => 4,
        }
    }

    fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::UnknownPeer),
            2 => Some(Self::ModeMismatch),
            3 => Some(Self::Version),
            4 => Some(Self::AuthenticationFailed),
            _ => None,
        }
    }

    pub(crate) fn describe(self) -> &'static str {
        match self {
            Self::UnknownPeer => "the peer does not know this node's name (no key registered)",
            Self::ModeMismatch => "the peer uses another authentication mode",
            Self::Version => "the peer speaks another protocol version",
            Self::AuthenticationFailed => "the peer could not authenticate this node",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Frame {
    Hello {
        mode: u8,
        peer: PeerId,
        nonce: [u8; NONCE_LEN],
    },
    HelloAck {
        peer: PeerId,
        mode: u8,
        nonce: [u8; NONCE_LEN],
        signature: Vec<u8>,
    },
    Data {
        seq: u64,
        signature: Vec<u8>,
        payload: Vec<u8>,
    },
    Ack {
        seq: u64,
        signature: Vec<u8>,
    },
    Nack {
        seq: u64,
        reason: NackReason,
        signature: Vec<u8>,
    },
    Refuse {
        reason: RefuseReason,
    },
    ClientAuth {
        signature: Vec<u8>,
    },
    AuthOk,
}

impl Frame {
    /// The frame's name, for error messages (never its contents).
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::Hello { .. } => "HELLO",
            Self::HelloAck { .. } => "HELLO_ACK",
            Self::Data { .. } => "DATA",
            Self::Ack { .. } => "ACK",
            Self::Nack { .. } => "NACK",
            Self::Refuse { .. } => "REFUSE",
            Self::ClientAuth { .. } => "CLIENT_AUTH",
            Self::AuthOk => "AUTH_OK",
        }
    }
}

#[derive(Debug)]
pub(crate) enum FrameError {
    /// The connection ended at a frame boundary or inside a frame.
    Eof,
    /// Reading or writing failed (including timeouts).
    Io(io::Error),
    /// The header announced more than the limit.
    TooLarge { length: usize, limit: usize },
    /// A HELLO of another protocol version.
    Version(u8),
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
            Self::Version(version) => write!(f, "protocol version {version} is not supported"),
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

fn push_signature(out: &mut Vec<u8>, signature: &[u8]) -> io::Result<()> {
    out.extend_from_slice(&signature_length(signature)?.to_be_bytes());
    out.extend_from_slice(signature);
    Ok(())
}

fn signature_length(signature: &[u8]) -> io::Result<u16> {
    if signature.len() > MAX_SIGNATURE_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "signature longer than any supported algorithm",
        ));
    }
    u16::try_from(signature.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "signature too long"))
}

/// The bytes of `frame`, length prefix included.
///
/// # Errors
///
/// [`io::ErrorKind::InvalidInput`] for a signature longer than
/// [`MAX_SIGNATURE_LEN`] or a frame longer than `u32::MAX`.
pub(crate) fn encode(frame: &Frame) -> io::Result<Vec<u8>> {
    let mut body = Vec::new();
    match frame {
        Frame::Hello { mode, peer, nonce } => {
            body.push(KIND_HELLO);
            body.extend_from_slice(MAGIC);
            body.push(VERSION);
            body.push(*mode);
            push_name(&mut body, peer);
            body.extend_from_slice(nonce);
        }
        Frame::HelloAck {
            peer,
            mode,
            nonce,
            signature,
        } => {
            body.push(KIND_HELLO_ACK);
            push_name(&mut body, peer);
            body.push(*mode);
            body.extend_from_slice(nonce);
            push_signature(&mut body, signature)?;
        }
        Frame::Data {
            seq,
            signature,
            payload,
        } => {
            body.reserve(DATA_HEADER + signature.len() + payload.len());
            body.push(KIND_DATA);
            body.extend_from_slice(&seq.to_be_bytes());
            push_signature(&mut body, signature)?;
            body.extend_from_slice(payload);
        }
        Frame::Ack { seq, signature } => {
            body.push(KIND_ACK);
            body.extend_from_slice(&seq.to_be_bytes());
            push_signature(&mut body, signature)?;
        }
        Frame::Nack {
            seq,
            reason,
            signature,
        } => {
            body.push(KIND_NACK);
            body.extend_from_slice(&seq.to_be_bytes());
            body.push(reason.code());
            push_signature(&mut body, signature)?;
        }
        Frame::Refuse { reason } => {
            body.push(KIND_REFUSE);
            body.push(reason.code());
        }
        Frame::ClientAuth { signature } => {
            body.push(KIND_CLIENT_AUTH);
            push_signature(&mut body, signature)?;
        }
        Frame::AuthOk => body.push(KIND_AUTH_OK),
    }
    let length = u32::try_from(body.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame too large"))?;
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// Writes a DATA frame without copying the payload, and flushes.
pub(crate) fn write_data(
    writer: &mut impl Write,
    seq: u64,
    signature: &[u8],
    payload: &[u8],
) -> io::Result<()> {
    let total = DATA_HEADER
        .checked_add(signature.len())
        .and_then(|n| n.checked_add(payload.len()))
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "payload too large for a frame")
        })?;
    let mut head = Vec::with_capacity(4 + DATA_HEADER + signature.len());
    head.extend_from_slice(&total.to_be_bytes());
    head.push(KIND_DATA);
    head.extend_from_slice(&seq.to_be_bytes());
    push_signature(&mut head, signature)?;
    writer.write_all(&head)?;
    writer.write_all(payload)?;
    writer.flush()
}

/// Writes `frame` and flushes.
pub(crate) fn write_frame(writer: &mut impl Write, frame: &Frame) -> io::Result<()> {
    writer.write_all(&encode(frame)?)?;
    writer.flush()
}

/// A cursor over a frame body that never reads past its end.
struct Cursor<'a> {
    bytes: &'a [u8],
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize, what: &str) -> Result<&'a [u8], FrameError> {
        if self.bytes.len() < n {
            return Err(FrameError::Malformed(format!("short {what}")));
        }
        let (head, rest) = self.bytes.split_at(n);
        self.bytes = rest;
        Ok(head)
    }

    fn u8(&mut self, what: &str) -> Result<u8, FrameError> {
        let (&first, rest) = self
            .bytes
            .split_first()
            .ok_or_else(|| FrameError::Malformed(format!("short {what}")))?;
        self.bytes = rest;
        Ok(first)
    }

    fn u64(&mut self, what: &str) -> Result<u64, FrameError> {
        let array: [u8; 8] = self
            .take(8, what)?
            .try_into()
            .map_err(|_| FrameError::Malformed(format!("short {what}")))?;
        Ok(u64::from_be_bytes(array))
    }

    fn nonce(&mut self, what: &str) -> Result<[u8; NONCE_LEN], FrameError> {
        self.take(NONCE_LEN, what)?
            .try_into()
            .map_err(|_| FrameError::Malformed(format!("short {what}")))
    }

    fn name(&mut self) -> Result<PeerId, FrameError> {
        let length = usize::from(self.u8("name length")?);
        if length == 0 || length > MAX_PEER_ID_LEN {
            return Err(FrameError::Malformed("bad name length".to_string()));
        }
        let name = std::str::from_utf8(self.take(length, "name")?)
            .map_err(|_| FrameError::Malformed("name is not UTF-8".to_string()))?;
        PeerId::new(name).map_err(|e| FrameError::Malformed(e.to_string()))
    }

    /// A signature field: the length is checked against
    /// [`MAX_SIGNATURE_LEN`] and the remaining bytes before the copy.
    fn signature(&mut self) -> Result<Vec<u8>, FrameError> {
        let length: [u8; 2] = self
            .take(SIGNATURE_FIELD, "signature length")?
            .try_into()
            .map_err(|_| FrameError::Malformed("short signature length".to_string()))?;
        let length = usize::from(u16::from_be_bytes(length));
        if length > MAX_SIGNATURE_LEN {
            return Err(FrameError::Malformed(
                "signature longer than any supported algorithm".to_string(),
            ));
        }
        Ok(self.take(length, "signature")?.to_vec())
    }

    fn rest(self) -> &'a [u8] {
        self.bytes
    }

    fn finish(self, what: &str) -> Result<(), FrameError> {
        if self.bytes.is_empty() {
            Ok(())
        } else {
            Err(FrameError::Malformed(format!(
                "trailing bytes after {what}"
            )))
        }
    }
}

/// Decodes the bytes after the length prefix.
pub(crate) fn decode(body: &[u8]) -> Result<Frame, FrameError> {
    let mut cursor = Cursor { bytes: body };
    let kind = cursor.u8("frame")?;
    let frame = match kind {
        KIND_HELLO => {
            if cursor.take(4, "HELLO")? != MAGIC {
                return Err(FrameError::Malformed("bad magic".to_string()));
            }
            let version = cursor.u8("HELLO")?;
            if version != VERSION {
                return Err(FrameError::Version(version));
            }
            let mode = cursor.u8("HELLO")?;
            let peer = cursor.name()?;
            let nonce = cursor.nonce("HELLO nonce")?;
            cursor.finish("HELLO")?;
            Frame::Hello { mode, peer, nonce }
        }
        KIND_HELLO_ACK => {
            let peer = cursor.name()?;
            let mode = cursor.u8("HELLO_ACK")?;
            let nonce = cursor.nonce("HELLO_ACK nonce")?;
            let signature = cursor.signature()?;
            cursor.finish("HELLO_ACK")?;
            Frame::HelloAck {
                peer,
                mode,
                nonce,
                signature,
            }
        }
        KIND_DATA => {
            let seq = cursor.u64("DATA")?;
            let signature = cursor.signature()?;
            Frame::Data {
                seq,
                signature,
                payload: cursor.rest().to_vec(),
            }
        }
        KIND_ACK => {
            let seq = cursor.u64("ACK")?;
            let signature = cursor.signature()?;
            cursor.finish("ACK")?;
            Frame::Ack { seq, signature }
        }
        KIND_NACK => {
            let seq = cursor.u64("NACK")?;
            let reason = NackReason::from_code(cursor.u8("NACK")?)
                .ok_or_else(|| FrameError::Malformed("unknown NACK reason".to_string()))?;
            let signature = cursor.signature()?;
            cursor.finish("NACK")?;
            Frame::Nack {
                seq,
                reason,
                signature,
            }
        }
        KIND_REFUSE => {
            let reason = RefuseReason::from_code(cursor.u8("REFUSE")?)
                .ok_or_else(|| FrameError::Malformed("unknown REFUSE reason".to_string()))?;
            cursor.finish("REFUSE")?;
            Frame::Refuse { reason }
        }
        KIND_CLIENT_AUTH => {
            let signature = cursor.signature()?;
            cursor.finish("CLIENT_AUTH")?;
            Frame::ClientAuth { signature }
        }
        KIND_AUTH_OK => {
            cursor.finish("AUTH_OK")?;
            Frame::AuthOk
        }
        _ => return Err(FrameError::Malformed("unknown frame kind".to_string())),
    };
    Ok(frame)
}

/// Reads one frame whose body (kind byte included) is at most `limit`
/// bytes. `after_header` runs once the length is known and accepted, before
/// the body is read (to switch from an idle deadline to an I/O deadline).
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
#[path = "frame_tests.rs"]
mod tests;
