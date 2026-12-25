//! Signed checkpoints of a [`TamperProofLog`]: they make the removal of its
//! last entries visible, which the log alone cannot.
//!
//! A checkpoint states how many entries the log had and a digest over all of
//! them (the head of a `legalis_crypto::chain` hash chain whose records are
//! the complete entries, including their tags), signed with a key that the
//! holder of the log need not have. Keep checkpoints where whoever could
//! change the log cannot remove them, or hand them to the verifier.
//!
//! The signature is made under
//! [`AUDIT_LOG_CHECKPOINT`](crate::crypto_contexts::AUDIT_LOG_CHECKPOINT)
//! over the RFC 8785 canonical JSON of `{format_version, head, length}`; the
//! chain has the domain
//! [`AUDIT_LOG_CHAIN`](crate::crypto_contexts::AUDIT_LOG_CHAIN).

use legalis_crypto::chain::ChainWriter;
use legalis_crypto::hash::HashAlgorithm;
use legalis_crypto::sign::{PublicKeyId, Signature, Signer, Verifier};

use super::log_mac::verify_entries;
use super::*;
use crate::crypto_contexts::{AUDIT_LOG_CHAIN, AUDIT_LOG_CHECKPOINT};
use crate::error::{ServiceError, ServiceResult};

/// The format of [`AuditLogCheckpoint`] this version writes and reads.
pub const AUDIT_LOG_CHECKPOINT_VERSION: u32 = 1;

/// A signed statement about the first `length` entries of an audit log (made
/// by [`TamperProofLog::checkpoint`]).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct AuditLogCheckpoint {
    /// [`AUDIT_LOG_CHECKPOINT_VERSION`].
    pub format_version: u32,
    /// Number of entries covered (at least 1).
    pub length: u64,
    /// Digest over these entries, in order: `<algorithm>:<hex>`.
    pub head: String,
    /// Signature over the fields above.
    pub signature: Signature,
}

/// What is signed.
#[derive(Serialize)]
struct Body<'a> {
    format_version: u32,
    length: u64,
    head: &'a str,
}

fn body(format_version: u32, length: u64, head: &str) -> ServiceResult<Vec<u8>> {
    Ok(legalis_crypto::canonical::to_canonical_bytes(&Body {
        format_version,
        length,
        head,
    })?)
}

/// The chain head over `entries` (`None` when there are none).
fn head_of(entries: &[TamperProofLogEntry]) -> ServiceResult<Option<String>> {
    let mut chain = ChainWriter::new(AUDIT_LOG_CHAIN, HashAlgorithm::Sha256)?;
    for entry in entries {
        chain.append(entry)?;
    }
    Ok(chain.head().map(str::to_string))
}

fn check_chain(entries: &[TamperProofLogEntry], signing_key: Option<&str>) -> ServiceResult<()> {
    verify_entries(entries, signing_key).map_err(|invalid| {
        ServiceError::Integrity(format!(
            "{} of the {} entries of the audit log fail verification",
            invalid.len(),
            entries.len()
        ))
    })
}

impl AuditLogCheckpoint {
    /// Verifies the entries of an audit log (an export, or
    /// [`TamperProofLog::get_all_entries`]) against this checkpoint and
    /// returns the id of the key that signed it.
    ///
    /// The first `length` entries must be exactly those the checkpoint was
    /// made of; entries added later may follow, linked to them. Entry tags
    /// are not checked here (that needs the secret key of the log:
    /// [`TamperProofLog::verify_with_checkpoint`]).
    ///
    /// # Errors
    ///
    /// [`ServiceError::Unsupported`] for another format version;
    /// [`ServiceError::Crypto`] when the signature is not one of
    /// `verifier`'s; [`ServiceError::Integrity`] when entries are missing,
    /// altered, reordered or not linked.
    pub fn verify_entries(
        &self,
        entries: &[TamperProofLogEntry],
        verifier: &dyn Verifier,
    ) -> ServiceResult<PublicKeyId> {
        if self.format_version != AUDIT_LOG_CHECKPOINT_VERSION {
            return Err(ServiceError::unsupported(format!(
                "audit log checkpoint format {}",
                self.format_version
            )));
        }
        let signer = verifier.verify(
            AUDIT_LOG_CHECKPOINT,
            &body(self.format_version, self.length, &self.head)?,
            &self.signature,
        )?;
        let covered = usize::try_from(self.length)
            .ok()
            .and_then(|length| entries.get(..length))
            .ok_or_else(|| {
                ServiceError::Integrity(format!(
                    "the audit log has {} entries, the checkpoint covers {}: entries were removed",
                    entries.len(),
                    self.length
                ))
            })?;
        if head_of(covered)?.as_deref() != Some(self.head.as_str()) {
            return Err(ServiceError::Integrity(
                "the audit log is not the one the checkpoint was made of".into(),
            ));
        }
        check_chain(entries, None)?;
        Ok(signer)
    }
}

impl TamperProofLog {
    /// Signs a statement about all entries present. With it,
    /// [`Self::verify_with_checkpoint`] notices when entries are removed from
    /// the end of the log, or when the log is replaced as a whole.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an empty log (there is nothing to
    /// state); [`ServiceError::Integrity`] when the log does not pass
    /// [`Self::verify_chain`] (a damaged log is not certified);
    /// [`ServiceError::Crypto`] from the signer.
    pub fn checkpoint(&self, signer: &dyn Signer) -> ServiceResult<AuditLogCheckpoint> {
        let entries = lock(&self.entries).clone();
        check_chain(&entries, self.signing_key.as_deref())?;
        let head = head_of(&entries)?
            .ok_or_else(|| ServiceError::invalid("an empty audit log has no checkpoint"))?;
        let length = u64::try_from(entries.len())
            .map_err(|_| ServiceError::invalid("the audit log is too long"))?;
        let message = body(AUDIT_LOG_CHECKPOINT_VERSION, length, &head)?;
        Ok(AuditLogCheckpoint {
            format_version: AUDIT_LOG_CHECKPOINT_VERSION,
            length,
            signature: signer.sign(AUDIT_LOG_CHECKPOINT, &message)?,
            head,
        })
    }

    /// Verifies the log as [`Self::verify_chain`] does and against
    /// `checkpoint` ([`AuditLogCheckpoint::verify_entries`]); returns the id
    /// of the key that signed the checkpoint.
    ///
    /// # Errors
    ///
    /// As [`AuditLogCheckpoint::verify_entries`]; also
    /// [`ServiceError::Integrity`] when a signing key is configured and an
    /// entry has no valid tag.
    pub fn verify_with_checkpoint(
        &self,
        checkpoint: &AuditLogCheckpoint,
        verifier: &dyn Verifier,
    ) -> ServiceResult<PublicKeyId> {
        let entries = lock(&self.entries).clone();
        check_chain(&entries, self.signing_key.as_deref())?;
        checkpoint.verify_entries(&entries, verifier)
    }
}
