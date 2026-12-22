//! Quorum certificates: the collected member signatures.

use std::fmt;

use super::policy::{MAX_QUORUM_MEMBERS, QUORUM_FORMAT_VERSION, QuorumPolicy};
use crate::codec::{Reader, base64url_text_impls};
use crate::error::{CryptoError, Result};
use crate::hash::Digest;
use crate::sign::Signature;

/// Magic bytes of an encoded [`QuorumCertificate`]: `"LGQC"`.
pub const QUORUM_CERTIFICATE_MAGIC: [u8; 4] = *b"LGQC";

/// Longest encoded member signature accepted in a certificate.
const MAX_SIGNATURE_BYTES: usize = 16 * 1024;

const WHAT: &str = "quorum certificate";

/// Member signatures collected for one [`QuorumPolicy`].
///
/// Entries are kept in ascending order of the signing key id and a key may
/// appear at most once, so every certificate has exactly one encoding.
/// Collecting a signature checks nothing else: whether an entry counts is
/// decided by [`QuorumPolicy::verify`] / [`QuorumPolicy::examine`].
///
/// # Byte layout (version 1)
///
/// | Field | Size |
/// |---|---|
/// | magic `"LGQC"`, version `0x01` | 5 |
/// | policy digest ([`QuorumPolicy::digest`]) | 32 |
/// | entry count, big-endian | 2 |
/// | per entry: `u32` length and encoded [`Signature`] | 4 + s |
///
/// Text form: unpadded base64url. See [`QuorumPolicy`] for an example.
#[derive(Clone, PartialEq, Eq)]
pub struct QuorumCertificate {
    policy: Digest<32>,
    signatures: Vec<Signature>,
}

impl QuorumCertificate {
    /// An empty certificate for `policy`.
    #[must_use]
    pub fn new(policy: &QuorumPolicy) -> Self {
        Self {
            policy: policy.digest(),
            signatures: Vec::new(),
        }
    }

    /// Builds a certificate without the ordering and uniqueness checks, so
    /// that tests can show verification counting a key once anyway.
    #[cfg(test)]
    pub(crate) fn assemble_for_tests(policy: Digest<32>, signatures: Vec<Signature>) -> Self {
        Self { policy, signatures }
    }

    /// Adds a member signature (from [`QuorumPolicy::sign`]).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when the certificate already holds a
    /// signature by the same key; [`CryptoError::LimitExceeded`] past
    /// [`MAX_QUORUM_MEMBERS`] entries.
    pub fn add(&mut self, signature: Signature) -> Result<()> {
        let id = signature.key_id();
        match self.signatures.binary_search_by_key(&id, Signature::key_id) {
            Ok(_) => Err(CryptoError::malformed(
                WHAT,
                "the key has already signed this certificate",
            )),
            Err(pos) => {
                if self.signatures.len() >= MAX_QUORUM_MEMBERS {
                    return Err(CryptoError::limit("quorum certificate entries"));
                }
                self.signatures.insert(pos, signature);
                Ok(())
            }
        }
    }

    /// The digest of the policy the certificate is for.
    #[must_use]
    pub fn policy_digest(&self) -> Digest<32> {
        self.policy
    }

    /// The collected signatures, in ascending key-id order.
    #[must_use]
    pub fn signatures(&self) -> &[Signature] {
        &self.signatures
    }

    /// Number of collected signatures.
    #[must_use]
    pub fn len(&self) -> usize {
        self.signatures.len()
    }

    /// `true` without signatures.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.signatures.is_empty()
    }

    /// The encoded form (see the type documentation).
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&QUORUM_CERTIFICATE_MAGIC);
        out.push(QUORUM_FORMAT_VERSION);
        out.extend_from_slice(self.policy.as_bytes());
        // At most MAX_QUORUM_MEMBERS entries of bounded size.
        out.extend_from_slice(&(self.signatures.len() as u16).to_be_bytes());
        for s in &self.signatures {
            let bytes = s.to_bytes();
            out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
            out.extend_from_slice(&bytes);
        }
        out
    }

    /// Parses the encoded form. Signatures are not verified here.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a bad encoding, including entries not
    /// in strictly ascending key-id order (which also refuses a key
    /// appearing twice); [`CryptoError::UnsupportedVersion`] /
    /// [`CryptoError::UnsupportedAlgorithm`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(WHAT, bytes);
        r.header(&QUORUM_CERTIFICATE_MAGIC, QUORUM_FORMAT_VERSION)?;
        let policy = Digest::from_bytes(r.array()?);
        let count = usize::from(r.u16()?);
        if count > MAX_QUORUM_MEMBERS {
            return Err(CryptoError::malformed(WHAT, "too many entries"));
        }
        let mut signatures: Vec<Signature> = Vec::with_capacity(count);
        for _ in 0..count {
            let sig = Signature::from_bytes(r.bytes_u32(MAX_SIGNATURE_BYTES)?)?;
            if signatures
                .last()
                .is_some_and(|l| sig.key_id() <= l.key_id())
            {
                return Err(CryptoError::malformed(
                    WHAT,
                    "entries must be in strictly ascending key-id order",
                ));
            }
            signatures.push(sig);
        }
        r.finish()?;
        Ok(Self { policy, signatures })
    }
}

impl fmt::Debug for QuorumCertificate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "QuorumCertificate(policy {}, {} signatures)",
            self.policy,
            self.signatures.len()
        )
    }
}

base64url_text_impls!(QuorumCertificate, "a base64url-encoded quorum certificate");
