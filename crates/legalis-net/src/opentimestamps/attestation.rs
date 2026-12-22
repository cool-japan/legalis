//! Attestations: the leaves of a timestamp tree.

use std::cmp::Ordering;
use std::fmt;

use super::codec::{Reader, write_varbytes, write_varuint};
use super::error::malformed;
use crate::error::NetError;

/// Largest attestation payload (8192 bytes, as in the reference
/// implementation).
pub const MAX_PAYLOAD_LEN: usize = 8192;

/// Longest calendar URI in a pending attestation (1000 bytes).
pub const MAX_URI_LEN: usize = 1000;

const PENDING_TAG: [u8; 8] = [0x83, 0xdf, 0xe3, 0x0d, 0x2e, 0xf9, 0x0c, 0x8e];
const BITCOIN_TAG: [u8; 8] = [0x05, 0x88, 0x96, 0x0d, 0x73, 0xd7, 0x19, 0x01];
const LITECOIN_TAG: [u8; 8] = [0x06, 0x86, 0x9a, 0x0d, 0x73, 0xd7, 0x1b, 0x45];
const ETHEREUM_TAG: [u8; 8] = [0x30, 0xfe, 0x80, 0x87, 0xb5, 0xc7, 0xea, 0xd7];

/// A statement that the message at this point of the tree existed at some
/// time.
///
/// Ordering follows the reference implementation (tag bytes first, then
/// the URI, the height, or the payload), which is the order attestations
/// are serialized in.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Attestation {
    /// The message was submitted to the calendar at `uri`; the calendar
    /// promises a complete proof later. Proves nothing by itself.
    Pending {
        /// The calendar URI (at most [`MAX_URI_LEN`] bytes of
        /// `A-Z a-z 0-9 - . _ / :`).
        uri: String,
    },
    /// The message is the Merkle root of the Bitcoin block at `height`.
    Bitcoin {
        /// The block height.
        height: u32,
    },
    /// The message is the Merkle root of the Litecoin block at `height`.
    /// Parsed and kept; not verified by this crate.
    Litecoin {
        /// The block height.
        height: u32,
    },
    /// The reference implementation's "dubious" Ethereum block attestation.
    /// Parsed and kept; not verified by this crate.
    Ethereum {
        /// The block height.
        height: u32,
    },
    /// An attestation of a kind this crate does not know, kept verbatim so
    /// that re-serialization preserves it.
    Unknown {
        /// The 8-byte tag.
        tag: [u8; 8],
        /// The payload (at most [`MAX_PAYLOAD_LEN`] bytes).
        payload: Vec<u8>,
    },
}

impl Attestation {
    /// A pending attestation, checking the URI.
    ///
    /// # Errors
    ///
    /// [`super::OtsError::Malformed`] for a URI that is too long or uses a
    /// character outside the allowed set.
    pub fn pending(uri: impl Into<String>) -> Result<Self, NetError> {
        let uri = uri.into();
        check_uri(uri.as_bytes())?;
        Ok(Self::Pending { uri })
    }

    /// The 8-byte tag.
    pub fn tag(&self) -> [u8; 8] {
        match self {
            Self::Pending { .. } => PENDING_TAG,
            Self::Bitcoin { .. } => BITCOIN_TAG,
            Self::Litecoin { .. } => LITECOIN_TAG,
            Self::Ethereum { .. } => ETHEREUM_TAG,
            Self::Unknown { tag, .. } => *tag,
        }
    }

    /// Whether this attestation can be checked by this crate (Bitcoin).
    pub fn is_verifiable(&self) -> bool {
        matches!(self, Self::Bitcoin { .. })
    }

    fn payload(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Self::Pending { uri } => write_varbytes(&mut out, uri.as_bytes()),
            Self::Bitcoin { height } | Self::Litecoin { height } | Self::Ethereum { height } => {
                write_varuint(&mut out, u64::from(*height));
            }
            Self::Unknown { payload, .. } => out.extend_from_slice(payload),
        }
        out
    }

    pub(crate) fn serialize(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.tag());
        write_varbytes(out, &self.payload());
    }

    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, NetError> {
        let tag_bytes = reader.read_bytes(8)?;
        let mut tag = [0u8; 8];
        tag.copy_from_slice(tag_bytes);
        let payload = reader.read_varbytes(0, MAX_PAYLOAD_LEN, "attestation payload")?;
        let mut inner = Reader::new(payload);
        let attestation = match tag {
            PENDING_TAG => {
                let uri = inner.read_varbytes(0, MAX_URI_LEN, "calendar URI")?;
                check_uri(uri)?;
                let uri = String::from_utf8(uri.to_vec())
                    .map_err(|_| malformed("calendar URI is not UTF-8"))?;
                Self::Pending { uri }
            }
            BITCOIN_TAG => Self::Bitcoin {
                height: read_height(&mut inner)?,
            },
            LITECOIN_TAG => Self::Litecoin {
                height: read_height(&mut inner)?,
            },
            ETHEREUM_TAG => Self::Ethereum {
                height: read_height(&mut inner)?,
            },
            _ => {
                return Ok(Self::Unknown {
                    tag,
                    payload: payload.to_vec(),
                });
            }
        };
        inner
            .expect_eof()
            .map_err(|_| malformed("trailing bytes in an attestation payload"))?;
        Ok(attestation)
    }

    fn rank_within_kind(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Pending { uri: a }, Self::Pending { uri: b }) => a.as_bytes().cmp(b.as_bytes()),
            (Self::Bitcoin { height: a }, Self::Bitcoin { height: b })
            | (Self::Litecoin { height: a }, Self::Litecoin { height: b })
            | (Self::Ethereum { height: a }, Self::Ethereum { height: b }) => a.cmp(b),
            (Self::Unknown { payload: a, .. }, Self::Unknown { payload: b, .. }) => a.cmp(b),
            _ => Ordering::Equal,
        }
    }
}

fn read_height(reader: &mut Reader<'_>) -> Result<u32, NetError> {
    let height = reader.read_varuint()?;
    u32::try_from(height).map_err(|_| malformed(format!("block height {height} above 2^32 - 1")))
}

fn check_uri(uri: &[u8]) -> Result<(), NetError> {
    if uri.len() > MAX_URI_LEN {
        return Err(malformed(format!(
            "calendar URI longer than {MAX_URI_LEN} bytes"
        )));
    }
    if let Some(bad) = uri
        .iter()
        .find(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'/' | b':')))
    {
        return Err(malformed(format!(
            "calendar URI contains the character 0x{bad:02x}"
        )));
    }
    Ok(())
}

impl PartialOrd for Attestation {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Attestation {
    fn cmp(&self, other: &Self) -> Ordering {
        self.tag()
            .cmp(&other.tag())
            .then_with(|| self.rank_within_kind(other))
    }
}

impl fmt::Display for Attestation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pending { uri } => write!(f, "pending at {uri}"),
            Self::Bitcoin { height } => write!(f, "Bitcoin block {height}"),
            Self::Litecoin { height } => write!(f, "Litecoin block {height}"),
            Self::Ethereum { height } => write!(f, "Ethereum block {height}"),
            Self::Unknown { tag, payload } => write!(
                f,
                "unknown attestation {} ({} bytes)",
                hex::encode(tag),
                payload.len()
            ),
        }
    }
}
