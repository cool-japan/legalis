//! The domain-separation contexts of this crate's own formats, one per
//! purpose, and the content digest of a registry entry.
//!
//! Every signature, envelope, MAC and hash chain of legalis-crypto takes a
//! mandatory context string. A context names exactly one purpose: a value
//! signed or sealed for one purpose never verifies for another. The
//! constants below are the only contexts this crate uses for formats it
//! defines; a new purpose gets a new constant (and a test entry below), never
//! a reused one. Bump the trailing `/vN` when the bytes under a context
//! change.
//!
//! Classical algorithms, legacy digests and the `raw` entry points of
//! legalis-crypto are for formats that others define (X.509, JOSE, cloud
//! key services) and never appear under these contexts. Signature bytes are
//! never used as identifiers or de-duplication keys (ECDSA signatures are
//! malleable).

use legalis_crypto::PrefixedDigest;

use crate::StatuteEntry;
use crate::error::{ServiceError, ServiceResult};

/// Signatures over version-control commits.
pub const COMMIT_SIGNATURE: &str = "legalis/registry/commit-signature/v1";
/// Transcript domain of the content digest of a version-control commit
/// (`version_control::Commit`, format 2).
pub const COMMIT_CONTENT: &str = "legalis/registry/commit-content/v1";
/// Transcript domain of version-control commit hashes (content digest plus
/// the parents' hashes, format 2).
pub const COMMIT_HASH: &str = "legalis/registry/commit-hash/v1";
/// Transcript domain of the integrity digest of cold-storage event archive
/// files (`event_sourcing_v2::EventArchiver`).
pub const EVENT_ARCHIVE_DIGEST: &str = "legalis/registry/event-archive-digest/v1";
/// Transcript domain of the event ids of event notifications
/// (`event_sourcing_v2::notification_event_id`).
pub const NOTIFICATION_ID: &str = "legalis/registry/notification-id/v1";
/// Signatures over statute entries.
pub const STATUTE_SIGNATURE: &str = "legalis/registry/statute-signature/v1";
/// The hash chain of the tamper-proof audit log.
pub const AUDIT_LOG_CHAIN: &str = "legalis/registry/audit-log-chain/v1";
/// Signed checkpoints (chain heads) of the tamper-proof audit log.
pub const AUDIT_LOG_CHECKPOINT: &str = "legalis/registry/audit-log-checkpoint/v1";
/// Keyed MACs of single audit-log entries (symmetric secret).
pub const AUDIT_LOG_ENTRY_MAC: &str = "legalis/registry/audit-log-entry-mac/v1";
/// Associated data of field-level encryption envelopes.
pub const FIELD_ENCRYPTION: &str = "legalis/registry/field-encryption/v1";
/// Signatures over outbound federation requests.
pub const FEDERATION_REQUEST: &str = "legalis/registry/federation-request/v1";
/// Signatures over federation responses.
pub const FEDERATION_RESPONSE: &str = "legalis/registry/federation-response/v1";
/// Post-quantum signatures made through
/// `enterprise_security::HsmClient::sign_post_quantum` on behalf of callers
/// (the RSA / ECDSA signatures of `HsmClient::sign` are raw classical
/// signatures for interoperability and carry no context).
pub const HSM_SIGNATURE: &str = "legalis/registry/hsm-signature/v1";
/// Associated data of values sealed under an HSM data key through
/// `enterprise_security::HsmClient::encrypt` / `encrypt_with_aad`.
pub const HSM_ENCRYPTION: &str = "legalis/registry/hsm-encryption/v1";
/// Records of reserved one-time signature leaves.
pub const ONE_TIME_LEAF_STATE: &str = "legalis/registry/one-time-leaf-state/v1";
/// Keyed pseudonyms of personal data (`MaskingStrategy::Hash`).
pub const PII_PSEUDONYM: &str = "legalis/registry/pii-pseudonym/v1";

/// Proof-context domain of `blockchain` compliance proofs (statement proofs
/// of `ZkProofType::Compliance`).
pub const ZK_COMPLIANCE_PROOF: &str = "legalis/registry/zk-compliance-proof/v1";
/// Proof-context domain of `blockchain` range proofs.
pub const ZK_RANGE_PROOF: &str = "legalis/registry/zk-range-proof/v1";
/// Proof-context domain of `blockchain` ownership proofs.
pub const ZK_OWNERSHIP_PROOF: &str = "legalis/registry/zk-ownership-proof/v1";
/// Transcript domain of `blockchain::ZkVerificationKey::key_hash`.
pub const ZK_VERIFICATION_KEY: &str = "legalis/registry/zk-verification-key/v1";
/// Signatures of cross-datacenter sync requests (`distributed::dc_sync`).
pub const DC_SYNC_REQUEST: &str = "legalis/registry/dc-sync-request/v1";
/// Signatures of cross-datacenter sync responses (`distributed::dc_sync`).
pub const DC_SYNC_RESPONSE: &str = "legalis/registry/dc-sync-response/v1";

/// Every context above, for the uniqueness check and for reviewers.
pub const ALL: &[&str] = &[
    COMMIT_SIGNATURE,
    COMMIT_CONTENT,
    COMMIT_HASH,
    EVENT_ARCHIVE_DIGEST,
    NOTIFICATION_ID,
    STATUTE_SIGNATURE,
    AUDIT_LOG_CHAIN,
    AUDIT_LOG_CHECKPOINT,
    AUDIT_LOG_ENTRY_MAC,
    FIELD_ENCRYPTION,
    FEDERATION_REQUEST,
    FEDERATION_RESPONSE,
    HSM_SIGNATURE,
    HSM_ENCRYPTION,
    ONE_TIME_LEAF_STATE,
    PII_PSEUDONYM,
    ZK_COMPLIANCE_PROOF,
    ZK_RANGE_PROOF,
    ZK_OWNERSHIP_PROOF,
    ZK_VERIFICATION_KEY,
    DC_SYNC_REQUEST,
    DC_SYNC_RESPONSE,
];

/// The content digest of the statute held by `entry`: legalis-core's
/// canonical statute digest (RFC 8785, domain-separated, `sha256:<hex>`).
///
/// It covers the statute only (not the registry's bookkeeping such as tags,
/// status or timestamps), so two entries holding the same statute have the
/// same digest. Use it for duplicate detection, content addressing and as the
/// statute part of anything this crate signs.
///
/// # Errors
///
/// [`ServiceError::InvalidInput`] when the statute cannot be encoded
/// canonically (for example a condition nested deeper than
/// `legalis_core::MAX_CONDITION_DEPTH`).
pub fn statute_content_digest(entry: &StatuteEntry) -> ServiceResult<PrefixedDigest> {
    legalis_core::digest::statute_digest_prefixed(&entry.statute)
        .map_err(|err| ServiceError::invalid(format!("statute digest: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{Effect, EffectType, Statute};
    use std::collections::HashSet;

    #[test]
    fn contexts_are_unique_and_well_formed() {
        let unique: HashSet<&&str> = ALL.iter().collect();
        assert_eq!(unique.len(), ALL.len(), "a context was reused");
        for context in ALL {
            assert!(context.starts_with("legalis/registry/"), "{context}");
            assert!(context.ends_with("/v1"), "{context}");
            assert!(
                context.bytes().all(|b| b.is_ascii_graphic()),
                "{context} has a space or control byte"
            );
            // legalis-crypto accepts it as a domain.
            assert!(legalis_crypto::hash::Transcript::new(context).is_ok());
        }
    }

    #[test]
    fn content_digest_is_cores_statute_digest() {
        let statute = Statute::new("s-1", "Title", Effect::new(EffectType::Grant, "g"));
        let a = StatuteEntry::new(statute.clone(), "JP");
        let b = StatuteEntry::new(statute.clone(), "US").with_tag("other");
        let da = statute_content_digest(&a).ok();
        assert!(da.is_some());
        assert_eq!(da, statute_content_digest(&b).ok());
        assert_eq!(
            da,
            legalis_core::digest::statute_digest_prefixed(&statute).ok()
        );
        let changed = StatuteEntry::new(
            Statute::new("s-1", "Other title", Effect::new(EffectType::Grant, "g")),
            "JP",
        );
        assert_ne!(da, statute_content_digest(&changed).ok());
        assert!(da.is_some_and(|d| d.to_string().starts_with("sha256:")));
    }
}
