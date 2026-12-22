//! The detached timestamp file (`.ots`): header, file hash and tree.

use super::codec::Reader;
use super::error::{OtsError, limit, malformed, unsupported};
use super::op::FileHashOp;
use super::timestamp::Timestamp;
use crate::error::NetError;

/// The magic bytes every `.ots` file starts with.
pub const HEADER_MAGIC: [u8; 31] =
    *b"\x00OpenTimestamps\x00\x00Proof\x00\xbf\x89\xe2\xe8\x84\xe8\x92\x94";

/// The only major version of the format.
pub const MAJOR_VERSION: u8 = 1;

/// Largest `.ots` file accepted (1 MiB).
pub const MAX_PROOF_LEN: usize = 1024 * 1024;

/// A detached timestamp: the proof for one document, as stored in an
/// `.ots` file.
///
/// It records which hash was applied to the document ([`FileHashOp`]), the
/// resulting digest, and the [`Timestamp`] tree that starts from that
/// digest.
///
/// ```
/// use legalis_net::opentimestamps::{Attestation, DetachedTimestamp, FileHashOp, Op};
///
/// let mut proof = DetachedTimestamp::for_document(FileHashOp::Sha256, b"Hello World!\n");
/// proof
///     .timestamp_mut()
///     .add_op(Op::Sha256)?
///     .add_attestation(Attestation::pending("https://calendar.example")?);
/// let bytes = proof.to_bytes()?;
/// let parsed = DetachedTimestamp::parse(&bytes)?;
/// assert_eq!(parsed, proof);
/// parsed.check_document(b"Hello World!\n")?;
/// assert!(parsed.check_document(b"something else").is_err());
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetachedTimestamp {
    file_hash: FileHashOp,
    timestamp: Timestamp,
}

impl DetachedTimestamp {
    /// A proof (still without attestations) for a document.
    pub fn for_document(file_hash: FileHashOp, document: &[u8]) -> Self {
        Self {
            file_hash,
            timestamp: Self::root(file_hash.digest(document)),
        }
    }

    /// A proof (still without attestations) for an already computed
    /// digest.
    ///
    /// # Errors
    ///
    /// [`OtsError::Malformed`] when `digest` does not have the length of
    /// `file_hash`.
    pub fn for_digest(file_hash: FileHashOp, digest: &[u8]) -> Result<Self, NetError> {
        if digest.len() != file_hash.digest_len() {
            return Err(malformed(format!(
                "a {} digest has {} bytes, not {}",
                file_hash,
                file_hash.digest_len(),
                digest.len()
            )));
        }
        Ok(Self {
            file_hash,
            timestamp: Self::root(digest.to_vec()),
        })
    }

    fn root(digest: Vec<u8>) -> Timestamp {
        // A digest of at most 32 bytes is always a valid message.
        Timestamp::from_short_message(digest)
    }

    /// A proof from its parts.
    ///
    /// # Errors
    ///
    /// [`OtsError::Malformed`] when the timestamp's message does not have
    /// the length of `file_hash`'s digest.
    pub fn from_parts(file_hash: FileHashOp, timestamp: Timestamp) -> Result<Self, NetError> {
        if timestamp.msg().len() != file_hash.digest_len() {
            return Err(malformed(
                "the timestamp message is not a digest of the file hash",
            ));
        }
        Ok(Self {
            file_hash,
            timestamp,
        })
    }

    /// The hash that was applied to the document.
    pub fn file_hash(&self) -> FileHashOp {
        self.file_hash
    }

    /// The document digest the proof starts from.
    pub fn digest(&self) -> &[u8] {
        self.timestamp.msg()
    }

    /// The tree.
    pub fn timestamp(&self) -> &Timestamp {
        &self.timestamp
    }

    /// Mutable access to the tree (to add operations or merge answers).
    pub fn timestamp_mut(&mut self) -> &mut Timestamp {
        &mut self.timestamp
    }

    /// Check that the proof is for `document`.
    ///
    /// # Errors
    ///
    /// [`OtsError::DigestMismatch`] when the document's digest differs.
    pub fn check_document(&self, document: &[u8]) -> Result<(), NetError> {
        self.check_digest(&self.file_hash.digest(document))
    }

    /// Check that the proof is for a document with this digest (constant
    /// time).
    ///
    /// # Errors
    ///
    /// [`OtsError::DigestMismatch`] when the digests differ.
    pub fn check_digest(&self, digest: &[u8]) -> Result<(), NetError> {
        let ours = self.digest();
        let same = ours.len() == digest.len()
            && ours
                .iter()
                .zip(digest)
                .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                == 0;
        if same {
            Ok(())
        } else {
            Err(OtsError::DigestMismatch.into())
        }
    }

    /// The `.ots` bytes.
    ///
    /// # Errors
    ///
    /// As for [`Timestamp::serialize`].
    pub fn to_bytes(&self) -> Result<Vec<u8>, NetError> {
        let mut out = Vec::with_capacity(64);
        out.extend_from_slice(&HEADER_MAGIC);
        out.push(MAJOR_VERSION);
        out.push(self.file_hash.tag());
        out.extend_from_slice(self.digest());
        out.extend_from_slice(&self.timestamp.serialize()?);
        if out.len() > MAX_PROOF_LEN {
            return Err(limit("proof size in bytes", MAX_PROOF_LEN as u64));
        }
        Ok(out)
    }

    /// Parse an `.ots` file.
    ///
    /// # Errors
    ///
    /// [`OtsError::Malformed`] for a wrong magic, a truncated or
    /// non-canonical encoding, trailing bytes, repeated operations or
    /// attestations, or an operation that cannot be applied;
    /// [`OtsError::Unsupported`] for another major version or file hash;
    /// [`OtsError::LimitExceeded`] above [`MAX_PROOF_LEN`] or the limits of
    /// [`Timestamp`].
    pub fn parse(bytes: &[u8]) -> Result<Self, NetError> {
        if bytes.len() > MAX_PROOF_LEN {
            return Err(limit("proof size in bytes", MAX_PROOF_LEN as u64));
        }
        let mut reader = Reader::new(bytes);
        let magic = reader
            .read_bytes(HEADER_MAGIC.len())
            .map_err(|_| malformed("not an OpenTimestamps proof (too short)"))?;
        if magic != HEADER_MAGIC {
            return Err(malformed("not an OpenTimestamps proof (bad magic)"));
        }
        let version = reader.read_u8()?;
        if version != MAJOR_VERSION {
            return Err(unsupported(format!("major version {version}")));
        }
        let file_hash = FileHashOp::from_tag(reader.read_u8()?)?;
        let digest = reader.read_bytes(file_hash.digest_len())?;
        let timestamp = Timestamp::read(&mut reader, digest)?;
        reader.expect_eof()?;
        Ok(Self {
            file_hash,
            timestamp,
        })
    }
}
