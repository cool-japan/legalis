//! Shared pieces of the attestation verifiers: certificate path validation
//! to the pinned anchor, revocation reporting, a bounded byte reader.

use std::fmt;
use std::sync::Arc;
use std::time::SystemTime;

use legalis_core::clock::Clock;
use legalis_crypto::external::{ExternalKeyPolicy, ExternalKeyType, ExternalPublicKey};
use legalis_net::x509::{
    Certificate, KeyUsageBit, PathValidator, Purpose, RevocationPolicy, RevocationStatus,
    ValidationPolicy,
};

use super::CertificateRevocation;
use crate::error::VerifierError;

/// The pinned trust anchors, revocation policy and clock of a verifier.
pub(super) struct ChainPolicy {
    validator: PathValidator,
    revocation: RevocationPolicy,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for ChainPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChainPolicy")
            .field("anchors", &self.validator.trust_anchors().len())
            .field("revocation", &self.revocation)
            .finish_non_exhaustive()
    }
}

/// A validated signing certificate.
pub(super) struct ValidatedChain {
    /// The signing (end-entity) certificate's public key.
    pub(super) key: ExternalPublicKey,
    /// Subjects from the signing certificate to the anchor.
    pub(super) subjects: Vec<String>,
    /// Revocation status of every certificate below the anchor.
    pub(super) revocation: Vec<CertificateRevocation>,
}

impl ChainPolicy {
    pub(super) fn new(
        validator: PathValidator,
        revocation: RevocationPolicy,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            validator,
            revocation,
            clock,
        }
    }

    /// The clock's time.
    pub(super) fn now(&self) -> chrono::DateTime<chrono::Utc> {
        self.clock.now()
    }

    /// Validates `signer` (with `intermediates`) to a pinned anchor at the
    /// clock's time, and checks that its key is an ECDSA key on `curve`.
    pub(super) fn validate(
        &self,
        what: &str,
        signer: &Certificate,
        intermediates: &[Certificate],
        curve: ExternalKeyType,
    ) -> Result<ValidatedChain, VerifierError> {
        if self.validator.trust_anchors().is_empty() {
            return Err(VerifierError::not_configured(format!(
                "a pinned trust anchor for the {what} certificate chain"
            )));
        }
        let policy =
            ValidationPolicy::builder(Purpose::any().key_usage(&[KeyUsageBit::DigitalSignature]))
                .revocation(self.revocation)
                .build()
                .map_err(|e| VerifierError::invalid_input(format!("validation policy: {e}")))?;
        let time = SystemTime::from(self.clock.now());
        let path = self
            .validator
            .validate_offline(signer, intermediates, time, &policy)
            .map_err(|e| VerifierError::Crypto(format!("{what} certificate path: {e}")))?;
        let mut revocation = Vec::new();
        for status in path.revocation() {
            revocation.push(match status {
                RevocationStatus::NotChecked => CertificateRevocation::NotChecked,
                RevocationStatus::Unavailable { reason } => CertificateRevocation::Unavailable {
                    reason: reason.clone(),
                },
                RevocationStatus::Good { .. } => CertificateRevocation::Good,
                RevocationStatus::RevokedAfterValidationTime { .. } => {
                    CertificateRevocation::RevokedAfterValidationTime
                }
                // A revoked certificate never validates; any status this
                // crate does not know is not a pass.
                other => {
                    return Err(VerifierError::Crypto(format!(
                        "{what} certificate revocation status {other:?}"
                    )));
                }
            });
        }
        let mut subjects: Vec<String> = path
            .certificates()
            .iter()
            .map(|c| c.subject().to_string())
            .collect();
        subjects.push(path.trust_anchor().subject().to_string());
        let key = ExternalPublicKey::from_spki_der(path.end_entity().public_key().as_der())
            .map_err(|e| VerifierError::Crypto(format!("{what} certificate key: {e}")))?;
        if key.key_type() != curve {
            return Err(VerifierError::Crypto(format!(
                "the {what} certificate key is {:?}, expected {curve:?}",
                key.key_type()
            )));
        }
        Ok(ValidatedChain {
            key,
            subjects,
            revocation,
        })
    }
}

/// The key policy for the ECDSA signatures of attestation evidence (no RSA,
/// no SHA-1 involved; the default policy).
pub(super) fn key_policy() -> ExternalKeyPolicy {
    ExternalKeyPolicy::default()
}

/// A bounded reader over evidence bytes: every read is checked, so no input
/// panics.
pub(super) struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
    what: &'static str,
}

impl<'a> Reader<'a> {
    pub(super) fn new(what: &'static str, bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            offset: 0,
            what,
        }
    }

    pub(super) fn offset(&self) -> usize {
        self.offset
    }

    pub(super) fn take(&mut self, len: usize) -> Result<&'a [u8], VerifierError> {
        let end = self
            .offset
            .checked_add(len)
            .filter(|end| *end <= self.bytes.len())
            .ok_or_else(|| {
                VerifierError::invalid_input(format!(
                    "{}: truncated at byte {} (needs {len} more bytes, {} left)",
                    self.what,
                    self.offset,
                    self.bytes.len().saturating_sub(self.offset)
                ))
            })?;
        let slice = &self.bytes[self.offset..end];
        self.offset = end;
        Ok(slice)
    }

    pub(super) fn array<const N: usize>(&mut self) -> Result<[u8; N], VerifierError> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    pub(super) fn u16_le(&mut self) -> Result<u16, VerifierError> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    pub(super) fn u32_le(&mut self) -> Result<u32, VerifierError> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    pub(super) fn finish(&self) -> Result<(), VerifierError> {
        if self.offset == self.bytes.len() {
            Ok(())
        } else {
            Err(VerifierError::invalid_input(format!(
                "{}: {} trailing bytes after byte {}",
                self.what,
                self.bytes.len() - self.offset,
                self.offset
            )))
        }
    }
}

/// Reads a little-endian `u16` at `offset` of a fixed-size structure.
pub(super) fn le_u16(bytes: &[u8], offset: usize) -> u16 {
    let mut b = [0u8; 2];
    if let Some(s) = bytes.get(offset..offset + 2) {
        b.copy_from_slice(s);
    }
    u16::from_le_bytes(b)
}

/// Reads a little-endian `u32` at `offset` of a fixed-size structure.
pub(super) fn le_u32(bytes: &[u8], offset: usize) -> u32 {
    let mut b = [0u8; 4];
    if let Some(s) = bytes.get(offset..offset + 4) {
        b.copy_from_slice(s);
    }
    u32::from_le_bytes(b)
}

/// Reads a little-endian `u64` at `offset` of a fixed-size structure.
pub(super) fn le_u64(bytes: &[u8], offset: usize) -> u64 {
    let mut b = [0u8; 8];
    if let Some(s) = bytes.get(offset..offset + 8) {
        b.copy_from_slice(s);
    }
    u64::from_le_bytes(b)
}

/// The `len` bytes at `offset` of a fixed-size structure (empty when out of
/// range; callers only use offsets inside the structures they own).
pub(super) fn field(bytes: &[u8], offset: usize, len: usize) -> &[u8] {
    bytes.get(offset..offset + len).unwrap_or(&[])
}
