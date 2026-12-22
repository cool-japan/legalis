//! Commitment operations: the edges of a timestamp tree.

use std::cmp::Ordering;
use std::fmt;

use legalis_crypto::hash::legacy::{legacy_ripemd160, legacy_sha1};
use legalis_crypto::hash::{keccak256, sha256};

use super::codec::{Reader, write_varbytes};
use super::error::{malformed, unsupported};
use crate::error::NetError;

/// Longest message an operation is applied to, and longest result it may
/// produce (4096 bytes, as in the reference implementation).
pub const MAX_MSG_LEN: usize = 4096;

/// Longest message [`Op::Hexlify`] is applied to (its result doubles).
pub const MAX_HEXLIFY_MSG_LEN: usize = MAX_MSG_LEN / 2;

/// The hash that turns a file into the digest a proof starts from.
///
/// OpenTimestamps allows exactly these three. SHA-1 and RIPEMD-160 are
/// accepted for reading existing proofs: a collision attack does not
/// forge a timestamp (both colliding documents existed before the
/// attested time), but a second-preimage attack would, so new proofs made
/// by this crate always use SHA-256.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum FileHashOp {
    /// SHA-1 (tag `0x02`, 20 bytes). Legacy, read-only use.
    Sha1Legacy,
    /// RIPEMD-160 (tag `0x03`, 20 bytes). Legacy, read-only use.
    Ripemd160Legacy,
    /// SHA-256 (tag `0x08`, 32 bytes). The default.
    Sha256,
}

impl FileHashOp {
    /// The tag byte.
    pub const fn tag(self) -> u8 {
        match self {
            Self::Sha1Legacy => 0x02,
            Self::Ripemd160Legacy => 0x03,
            Self::Sha256 => 0x08,
        }
    }

    /// The digest length in bytes.
    pub const fn digest_len(self) -> usize {
        match self {
            Self::Sha1Legacy | Self::Ripemd160Legacy => 20,
            Self::Sha256 => 32,
        }
    }

    /// The name used by the reference client (`sha1`, `ripemd160`,
    /// `sha256`).
    pub const fn name(self) -> &'static str {
        match self {
            Self::Sha1Legacy => "sha1",
            Self::Ripemd160Legacy => "ripemd160",
            Self::Sha256 => "sha256",
        }
    }

    /// The operation of the same hash.
    pub const fn op(self) -> Op {
        match self {
            Self::Sha1Legacy => Op::Sha1,
            Self::Ripemd160Legacy => Op::Ripemd160,
            Self::Sha256 => Op::Sha256,
        }
    }

    /// The digest of `data`.
    pub fn digest(self, data: &[u8]) -> Vec<u8> {
        match self {
            Self::Sha1Legacy => legacy_sha1(data).as_bytes().to_vec(),
            Self::Ripemd160Legacy => legacy_ripemd160(data).as_bytes().to_vec(),
            Self::Sha256 => sha256(data).as_bytes().to_vec(),
        }
    }

    pub(crate) fn from_tag(tag: u8) -> Result<Self, NetError> {
        match tag {
            0x02 => Ok(Self::Sha1Legacy),
            0x03 => Ok(Self::Ripemd160Legacy),
            0x08 => Ok(Self::Sha256),
            other => Err(unsupported(format!("file hash operation 0x{other:02x}"))),
        }
    }
}

impl fmt::Display for FileHashOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// One commitment operation.
///
/// Ordering follows the reference implementation (tag byte, then the
/// argument bytes), which is the order operations are serialized in.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Op {
    /// `msg || arg` (tag `0xf0`).
    Append(Vec<u8>),
    /// `arg || msg` (tag `0xf1`).
    Prepend(Vec<u8>),
    /// The bytes in reverse order (tag `0xf2`; deprecated upstream, kept
    /// for reading old proofs).
    Reverse,
    /// Lower-case hexadecimal of the message (tag `0xf3`).
    Hexlify,
    /// SHA-1 (tag `0x02`). Legacy.
    Sha1,
    /// RIPEMD-160 (tag `0x03`).
    Ripemd160,
    /// SHA-256 (tag `0x08`).
    Sha256,
    /// Keccak-256, the original Keccak padding as used by Ethereum (tag
    /// `0x67`).
    Keccak256,
}

impl Op {
    /// The tag byte.
    pub const fn tag(&self) -> u8 {
        match self {
            Self::Append(_) => 0xf0,
            Self::Prepend(_) => 0xf1,
            Self::Reverse => 0xf2,
            Self::Hexlify => 0xf3,
            Self::Sha1 => 0x02,
            Self::Ripemd160 => 0x03,
            Self::Sha256 => 0x08,
            Self::Keccak256 => 0x67,
        }
    }

    /// The argument of `Append` / `Prepend`.
    pub fn argument(&self) -> Option<&[u8]> {
        match self {
            Self::Append(arg) | Self::Prepend(arg) => Some(arg),
            _ => None,
        }
    }

    /// The reference implementation's name (`append`, `sha256`, ...).
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Append(_) => "append",
            Self::Prepend(_) => "prepend",
            Self::Reverse => "reverse",
            Self::Hexlify => "hexlify",
            Self::Sha1 => "sha1",
            Self::Ripemd160 => "ripemd160",
            Self::Sha256 => "sha256",
            Self::Keccak256 => "keccak256",
        }
    }

    /// An `Append` operation, checking the argument length.
    ///
    /// # Errors
    ///
    /// [`super::OtsError::Malformed`] for an empty argument or one longer
    /// than [`MAX_MSG_LEN`].
    pub fn append(arg: impl Into<Vec<u8>>) -> Result<Self, NetError> {
        Ok(Self::Append(check_arg(arg.into())?))
    }

    /// A `Prepend` operation, checking the argument length.
    ///
    /// # Errors
    ///
    /// As for [`Op::append`].
    pub fn prepend(arg: impl Into<Vec<u8>>) -> Result<Self, NetError> {
        Ok(Self::Prepend(check_arg(arg.into())?))
    }

    /// Apply the operation to `msg`.
    ///
    /// # Errors
    ///
    /// [`super::OtsError::Malformed`] when `msg` is too long (or empty for
    /// `reverse` / `hexlify`), or the result would exceed [`MAX_MSG_LEN`].
    pub fn apply(&self, msg: &[u8]) -> Result<Vec<u8>, NetError> {
        if msg.len() > MAX_MSG_LEN {
            return Err(malformed(format!(
                "{} applied to a message longer than {MAX_MSG_LEN} bytes",
                self.name()
            )));
        }
        let result = match self {
            Self::Append(arg) => [msg, arg.as_slice()].concat(),
            Self::Prepend(arg) => [arg.as_slice(), msg].concat(),
            Self::Reverse => {
                if msg.is_empty() {
                    return Err(malformed("reverse of an empty message"));
                }
                msg.iter().rev().copied().collect()
            }
            Self::Hexlify => {
                if msg.is_empty() {
                    return Err(malformed("hexlify of an empty message"));
                }
                if msg.len() > MAX_HEXLIFY_MSG_LEN {
                    return Err(malformed(format!(
                        "hexlify of a message longer than {MAX_HEXLIFY_MSG_LEN} bytes"
                    )));
                }
                hex::encode(msg).into_bytes()
            }
            Self::Sha1 => legacy_sha1(msg).as_bytes().to_vec(),
            Self::Ripemd160 => legacy_ripemd160(msg).as_bytes().to_vec(),
            Self::Sha256 => sha256(msg).as_bytes().to_vec(),
            Self::Keccak256 => keccak256(msg).as_bytes().to_vec(),
        };
        if result.len() > MAX_MSG_LEN {
            return Err(malformed(format!(
                "{} result longer than {MAX_MSG_LEN} bytes",
                self.name()
            )));
        }
        Ok(result)
    }

    pub(crate) fn serialize(&self, out: &mut Vec<u8>) {
        out.push(self.tag());
        if let Some(arg) = self.argument() {
            write_varbytes(out, arg);
        }
    }

    pub(crate) fn read_after_tag(tag: u8, reader: &mut Reader<'_>) -> Result<Self, NetError> {
        Ok(match tag {
            0xf0 => Self::Append(
                reader
                    .read_varbytes(1, MAX_MSG_LEN, "append argument")?
                    .to_vec(),
            ),
            0xf1 => Self::Prepend(
                reader
                    .read_varbytes(1, MAX_MSG_LEN, "prepend argument")?
                    .to_vec(),
            ),
            0xf2 => Self::Reverse,
            0xf3 => Self::Hexlify,
            0x02 => Self::Sha1,
            0x03 => Self::Ripemd160,
            0x08 => Self::Sha256,
            0x67 => Self::Keccak256,
            other => {
                return Err(malformed(format!("unknown operation tag 0x{other:02x}")));
            }
        })
    }
}

fn check_arg(arg: Vec<u8>) -> Result<Vec<u8>, NetError> {
    if arg.is_empty() {
        return Err(malformed("empty append / prepend argument"));
    }
    if arg.len() > MAX_MSG_LEN {
        return Err(malformed(format!(
            "append / prepend argument longer than {MAX_MSG_LEN} bytes"
        )));
    }
    Ok(arg)
}

impl PartialOrd for Op {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Op {
    fn cmp(&self, other: &Self) -> Ordering {
        self.tag()
            .cmp(&other.tag())
            .then_with(|| self.argument().cmp(&other.argument()))
    }
}

impl fmt::Display for Op {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.argument() {
            Some(arg) => write!(f, "{} {}", self.name(), hex::encode(arg)),
            None => f.write_str(self.name()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_ops_match_known_answers() -> Result<(), NetError> {
        // FIPS 180 / RIPEMD-160 / Keccak "abc" and "" vectors.
        assert_eq!(
            hex::encode(Op::Sha256.apply(b"abc")?),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex::encode(Op::Sha1.apply(b"abc")?),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex::encode(Op::Ripemd160.apply(b"abc")?),
            "8eb208f7e05d987a9b044a8e98c6b087f15a0bfc"
        );
        assert_eq!(
            hex::encode(Op::Keccak256.apply(b"")?),
            "c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470"
        );
        Ok(())
    }

    #[test]
    fn byte_ops_and_limits() -> Result<(), NetError> {
        assert_eq!(Op::append(b"cd".to_vec())?.apply(b"ab")?, b"abcd");
        assert_eq!(Op::prepend(b"cd".to_vec())?.apply(b"ab")?, b"cdab");
        assert_eq!(Op::Reverse.apply(b"abc")?, b"cba");
        assert_eq!(Op::Hexlify.apply(&[0xab, 0x01])?, b"ab01");
        assert!(Op::Reverse.apply(b"").is_err());
        assert!(Op::Hexlify.apply(b"").is_err());
        assert!(Op::Hexlify.apply(&[0u8; MAX_HEXLIFY_MSG_LEN + 1]).is_err());
        assert!(Op::append(Vec::new()).is_err());
        assert!(Op::append(vec![1u8; 4000])?.apply(&[0u8; 97]).is_err());
        assert!(Op::Sha256.apply(&[0u8; MAX_MSG_LEN + 1]).is_err());
        Ok(())
    }

    #[test]
    fn ordering_is_tag_then_argument() -> Result<(), NetError> {
        let mut ops = vec![
            Op::Hexlify,
            Op::append(vec![2])?,
            Op::Sha256,
            Op::append(vec![1, 9])?,
            Op::Keccak256,
            Op::Sha1,
        ];
        ops.sort();
        assert_eq!(
            ops,
            vec![
                Op::Sha1,
                Op::Sha256,
                Op::Keccak256,
                Op::append(vec![1, 9])?,
                Op::append(vec![2])?,
                Op::Hexlify,
            ]
        );
        Ok(())
    }
}
