//! Every domain-separation tag and signing context this crate uses.
//!
//! legalis-crypto requires a context string on every signature, envelope and
//! purpose-specific digest. One string serves exactly one purpose: a
//! signature or digest made for one of them never verifies as another. New
//! purposes get a new constant here (never reuse one); a changed format gets
//! a new version suffix, and the old constant stays for reading.
//!
//! The tags follow the legalis-crypto convention
//! `legalis/<crate-or-area>/<purpose>/v<N>`.

/// Digest of one [`crate::AuditRecord`] (every field except `record_hash`),
/// stored in `record_hash` as `sha256:<hex>`. See [`crate::chain`].
pub const RECORD_HASH_DOMAIN: &str = "legalis/audit/record-hash/v1";

/// Names the file of one partition (the digest of its key) and heads the
/// files of [`crate::storage::partitioned`].
pub const PARTITION_FILE_DOMAIN: &str = "legalis/audit/partition-file/v1";

/// `attestation_hash` of a
/// [`crate::autonomous::ComplianceAttestation`] (every field except the hash
/// and the signature).
pub const ATTESTATION_HASH_DOMAIN: &str = "legalis/audit/attestation-hash/v1";

/// The signature of a [`crate::autonomous::SignedAttestation`] over its
/// `attestation_hash`.
pub const ATTESTATION_SIGNATURE_CONTEXT: &str = "legalis/audit/attestation-signature/v1";

/// Digest of the signed content of a [`crate::quantum::SignedHybridProof`].
pub const HYBRID_PROOF_DOMAIN: &str = "legalis/audit/hybrid-proof/v1";

/// The signature of a [`crate::quantum::SignedHybridProof`].
pub const HYBRID_PROOF_SIGNATURE_CONTEXT: &str = "legalis/audit/hybrid-proof-signature/v1";

/// `record_hash` of a [`crate::autonomous::RemediationRecord`].
pub const REMEDIATION_HASH_DOMAIN: &str = "legalis/audit/remediation-hash/v1";

/// Digest of a whole [`crate::integrity::blockchain::BlockchainAnchor`], by
/// which a registry remembers the anchors it has verified.
pub const ANCHOR_STATE_DOMAIN: &str = "legalis/audit/anchor-state/v1";

/// Associated data label of records encrypted at rest by
/// [`crate::encryption::EncryptionKey`] (the record id is bound with it).
pub const RECORD_ENCRYPTION_AAD: &str = "legalis/audit/record-at-rest/v1";

/// Key id written into the envelopes of [`crate::encryption::EncryptionKey`].
pub const RECORD_ENCRYPTION_KEY_ID: &str = "legalis-audit-record-key";

/// The context of the multi-party approval signatures (quorum shares) of
/// [`crate::integrity::multiparty`].
pub const MULTIPARTY_APPROVAL_CONTEXT: &str = "legalis/audit/multiparty-approval/v1";

/// Name (domain tag) of the quorum policy of a
/// [`crate::integrity::multiparty::ThresholdConfig`].
pub const MULTIPARTY_POLICY_DOMAIN: &str = "legalis/audit/multiparty-policy/v1";

/// Leaves of the RFC 6962 Merkle tree over the records that parties approve
/// ([`crate::integrity::multiparty::MultiPartyVerifier::records_digest`]).
pub const MULTIPARTY_RECORDS_DOMAIN: &str = "legalis/audit/multiparty-records/v1";

/// The data whose RFC 3161 message imprint is time-stamped for one record
/// ([`crate::integrity::timestamp`]).
pub const RECORD_TIMESTAMP_DOMAIN: &str = "legalis/audit/record-timestamp/v1";

/// Signature of a node over its vote on a record proposal
/// ([`crate::distributed::consensus`]).
pub const CONSENSUS_VOTE_CONTEXT: &str = "legalis/audit/consensus-vote/v1";

/// The signature of a witness over its statement about one record
/// ([`crate::integrity::witness`]).
pub const WITNESS_SIGNATURE_CONTEXT: &str = "legalis/audit/witness/v1";

/// Digest of the statement a witness signs ([`crate::integrity::witness`]).
pub const WITNESS_STATEMENT_DOMAIN: &str = "legalis/audit/witness-statement/v1";

/// Reserved (unused) for sealed logs ([`crate::integrity::sealed`]): the
/// sealed-box context of an encryption to a recipient key. Sealed logs are
/// signed, not encrypted, in this release.
pub const SEALED_LOG_CONTEXT: &str = "legalis/audit/sealed-log/v1";

/// The seal signature over [`crate::integrity::sealed::SealedLog::seal_digest`].
pub const SEALED_LOG_SIGNATURE_CONTEXT: &str = "legalis/audit/sealed-log-signature/v1";

/// Leaves of the RFC 6962 Merkle tree over the records of a sealed log
/// ([`crate::integrity::sealed`]).
pub const SEALED_LOG_RECORDS_DOMAIN: &str = "legalis/audit/sealed-log-records/v1";

/// Digest of the sealed content of a sealed log (what the seal signs).
pub const SEALED_LOG_DIGEST_DOMAIN: &str = "legalis/audit/sealed-log-digest/v1";

/// Leaves of the RFC 6962 Merkle tree over the records of a forensic
/// package ([`crate::forensic`]); also the `evidence_hash` of its custody
/// events.
pub const FORENSIC_RECORDS_DOMAIN: &str = "legalis/audit/forensic-records/v1";

/// Digest of the content of a forensic package (what is time-stamped,
/// signed and witnessed).
pub const FORENSIC_PACKAGE_DOMAIN: &str = "legalis/audit/forensic-package/v1";

/// The exporter's signature over a forensic package.
pub const FORENSIC_SIGNATURE_CONTEXT: &str = "legalis/audit/forensic-signature/v1";

/// A witness signature over a forensic package.
pub const FORENSIC_WITNESS_CONTEXT: &str = "legalis/audit/forensic-witness/v1";

/// The data whose RFC 3161 imprint is time-stamped for a forensic package.
pub const FORENSIC_TIMESTAMP_DOMAIN: &str = "legalis/audit/forensic-timestamp/v1";

/// The purpose (domain) of the `legalis_crypto::zk::ProofContext` of the
/// zero-knowledge proofs of [`crate::privacy::zkp`].
pub const ZK_PROOF_PURPOSE: &str = "legalis/audit/zk-proof/v1";

/// The record context of the signed selective disclosures
/// (`legalis_crypto::commit`) of [`crate::privacy::selective_disclosure`].
pub const SELECTIVE_DISCLOSURE_CONTEXT: &str = "legalis/audit/selective-disclosure/v1";

/// Field commitments of [`crate::privacy::selective_disclosure`]
/// (record id, field name, salt and value).
pub const SELECTIVE_DISCLOSURE_FIELD_DOMAIN: &str = "legalis/audit/selective-disclosure-field/v1";

/// The input from which the per-field salts of
/// [`crate::privacy::selective_disclosure`] are derived with the
/// commitment key (HMAC-SHA-256).
pub const SELECTIVE_DISCLOSURE_SALT_DOMAIN: &str = "legalis/audit/selective-disclosure-salt/v1";

/// The statement authenticated by the tag of a statistic or summary
/// disclosure of [`crate::privacy::selective_disclosure`].
pub const SELECTIVE_DISCLOSURE_STATISTIC_DOMAIN: &str =
    "legalis/audit/selective-disclosure-statistic/v1";

/// Leaves of the RFC 6962 Merkle tree over the records a statistic or
/// summary of [`crate::privacy::selective_disclosure`] is computed from.
pub const SELECTIVE_DISCLOSURE_RECORDS_DOMAIN: &str =
    "legalis/audit/selective-disclosure-records/v1";

/// The hash of one entry of an origin's log in
/// [`crate::storage::partition_tolerant`] (chains the entries of an origin
/// and is checked on every replicated entry).
pub const PARTITION_ENTRY_DOMAIN: &str = "legalis/audit/partition-entry/v1";

/// Reserved (unused) for the digest of a chain head submitted to a
/// time-stamping service. Per-record RFC 3161 time-stamps
/// ([`crate::integrity::timestamp`]) use [`RECORD_TIMESTAMP_DOMAIN`];
/// blockchain anchors of records use [`BLOCKCHAIN_ANCHOR_LEAF_DOMAIN`].
pub const CHAIN_HEAD_ANCHOR_DOMAIN: &str = "legalis/audit/chain-head-anchor/v1";

/// Leaves of the RFC 6962 Merkle tree over the records of one blockchain
/// anchor ([`crate::integrity::blockchain::AnchorBatch`]).
pub const BLOCKCHAIN_ANCHOR_LEAF_DOMAIN: &str = "legalis/audit/blockchain-anchor-leaf/v1";

/// The AEAD associated data of encrypted report delivery
/// ([`crate::delivery`]).
pub const DELIVERY_ENVELOPE_AAD: &str = "legalis/audit/delivery/v1";

/// Digest of an evidence package ([`crate::evidence::EvidencePackage`]),
/// stored in `package_hash`.
pub const EVIDENCE_PACKAGE_DOMAIN: &str = "legalis/audit/evidence-package/v1";

/// Digest of a chain-of-custody record ([`crate::custody`]), stored in its
/// `record_hash`.
pub const CUSTODY_RECORD_DOMAIN: &str = "legalis/audit/custody-record/v1";

/// The handler's signature over a custody record hash ([`crate::custody`]).
pub const CUSTODY_SIGNATURE_CONTEXT: &str = "legalis/audit/custody-signature/v1";

/// Leaves of the Merkle tree over the records of a zero-knowledge trail
/// proof ([`crate::privacy::zkp`]): record id, timestamp and the blinded
/// record commitment.
pub const ZK_RECORD_LEAF_DOMAIN: &str = "legalis/audit/zk-record-leaf/v1";

/// The blinded commitment to one record's hash in a trail proof.
pub const ZK_RECORD_BLINDING_DOMAIN: &str = "legalis/audit/zk-record-blinding/v1";

/// HKDF info of the key from which the per-record salts of trail proofs
/// are derived (input: the operator's signing key).
pub const ZK_RECORD_SALT_KEY_INFO: &str = "legalis/audit/zk-record-salt-key/v1";

/// Digest of the public statement of a trail proof (existence, integrity).
pub const ZK_TRAIL_STATEMENT_DOMAIN: &str = "legalis/audit/zk-trail-statement/v1";

/// Signature of the operator over a trail-proof statement.
pub const ZK_TRAIL_SIGNATURE_CONTEXT: &str = "legalis/audit/zk-trail-signature/v1";

/// Digest of the public value set of an attribute-membership proof.
pub const ZK_SET_DIGEST_DOMAIN: &str = "legalis/audit/zk-set-digest/v1";

/// Digest of one item of an evidence package ([`crate::evidence`]).
pub const EVIDENCE_ITEM_DOMAIN: &str = "legalis/audit/evidence-item/v1";

/// Digest of the sealed content of an evidence package, which the seal
/// signature signs.
pub const EVIDENCE_SEAL_DOMAIN: &str = "legalis/audit/evidence-seal/v1";

/// Signature sealing an evidence package.
pub const EVIDENCE_SEAL_SIGNATURE_CONTEXT: &str = "legalis/audit/evidence-seal-signature/v1";

/// Link digest of one entry of an evidence chain of custody
/// ([`crate::evidence::ChainOfCustody`]).
pub const EVIDENCE_CUSTODY_LINK_DOMAIN: &str = "legalis/audit/evidence-custody-link/v1";

/// Custodian signature over an evidence chain-of-custody link.
pub const EVIDENCE_CUSTODY_SIGNATURE_CONTEXT: &str = "legalis/audit/evidence-custody-signature/v1";

/// Associated data of an encrypted evidence export (sealed box).
pub const EVIDENCE_EXPORT_AAD: &str = "legalis/audit/evidence-export/v1";

/// Sender signature inside a sender-authenticated evidence export.
pub const EVIDENCE_EXPORT_SENDER_CONTEXT: &str = "legalis/audit/evidence-export-sender/v1";

/// Digest of the signed content of an archive index ([`crate::archival`]).
pub const ARCHIVE_INDEX_DOMAIN: &str = "legalis/audit/archive-index/v1";

/// Signature over an archive index.
pub const ARCHIVE_INDEX_SIGNATURE_CONTEXT: &str = "legalis/audit/archive-index-signature/v1";

/// Domain of a record's leaf in [`crate::integrity::MerkleTree`].
pub const MERKLE_RECORD_LEAF_DOMAIN: &str = "legalis/audit/merkle-record-leaf/v1";

/// Domain from which the trace and span ids of an exported record are
/// derived ([`crate::telemetry`]).
pub const TELEMETRY_ID_DOMAIN: &str = "legalis/audit/telemetry-id/v1";

/// Domain of the keyed pseudonyms of [`crate::retention::pseudonym`].
pub const PSEUDONYM_DOMAIN: &str = "legalis/audit/pseudonym/v1";

/// Domain of the recognition check of a pseudonym (see
/// [`crate::retention::pseudonym`]).
pub const PSEUDONYM_CHECK_DOMAIN: &str = "legalis/audit/pseudonym-check/v1";

/// Digest domain of a checkpoint of an append-only log
/// ([`crate::storage::append_only::LogCheckpoint`]).
pub const LOG_CHECKPOINT_DOMAIN: &str = "legalis/audit/log-checkpoint/v1";

/// Signature context of a checkpoint of an append-only log.
pub const LOG_CHECKPOINT_SIGNATURE_CONTEXT: &str = "legalis/audit/log-checkpoint-signature/v1";

/// Leaves of the top tree of a [`crate::integrity::forest::MerkleForest`]:
/// one per partition.
pub const MERKLE_FOREST_PARTITION_DOMAIN: &str = "legalis/audit/merkle-forest-partition/v1";

/// Every constant of this module, for the uniqueness test.
#[cfg(test)]
pub(crate) const ALL: &[&str] = &[
    MERKLE_FOREST_PARTITION_DOMAIN,
    RECORD_HASH_DOMAIN,
    PARTITION_FILE_DOMAIN,
    ATTESTATION_HASH_DOMAIN,
    ATTESTATION_SIGNATURE_CONTEXT,
    HYBRID_PROOF_DOMAIN,
    HYBRID_PROOF_SIGNATURE_CONTEXT,
    REMEDIATION_HASH_DOMAIN,
    ANCHOR_STATE_DOMAIN,
    RECORD_ENCRYPTION_AAD,
    MULTIPARTY_APPROVAL_CONTEXT,
    MULTIPARTY_POLICY_DOMAIN,
    MULTIPARTY_RECORDS_DOMAIN,
    RECORD_TIMESTAMP_DOMAIN,
    CONSENSUS_VOTE_CONTEXT,
    WITNESS_SIGNATURE_CONTEXT,
    WITNESS_STATEMENT_DOMAIN,
    SEALED_LOG_CONTEXT,
    SEALED_LOG_SIGNATURE_CONTEXT,
    SEALED_LOG_RECORDS_DOMAIN,
    SEALED_LOG_DIGEST_DOMAIN,
    FORENSIC_RECORDS_DOMAIN,
    FORENSIC_PACKAGE_DOMAIN,
    FORENSIC_SIGNATURE_CONTEXT,
    FORENSIC_WITNESS_CONTEXT,
    FORENSIC_TIMESTAMP_DOMAIN,
    ZK_PROOF_PURPOSE,
    SELECTIVE_DISCLOSURE_CONTEXT,
    SELECTIVE_DISCLOSURE_FIELD_DOMAIN,
    SELECTIVE_DISCLOSURE_SALT_DOMAIN,
    SELECTIVE_DISCLOSURE_STATISTIC_DOMAIN,
    SELECTIVE_DISCLOSURE_RECORDS_DOMAIN,
    PARTITION_ENTRY_DOMAIN,
    CHAIN_HEAD_ANCHOR_DOMAIN,
    BLOCKCHAIN_ANCHOR_LEAF_DOMAIN,
    DELIVERY_ENVELOPE_AAD,
    EVIDENCE_PACKAGE_DOMAIN,
    CUSTODY_RECORD_DOMAIN,
    CUSTODY_SIGNATURE_CONTEXT,
    ZK_RECORD_LEAF_DOMAIN,
    ZK_RECORD_BLINDING_DOMAIN,
    ZK_RECORD_SALT_KEY_INFO,
    ZK_TRAIL_STATEMENT_DOMAIN,
    ZK_TRAIL_SIGNATURE_CONTEXT,
    ZK_SET_DIGEST_DOMAIN,
    EVIDENCE_ITEM_DOMAIN,
    EVIDENCE_SEAL_DOMAIN,
    EVIDENCE_SEAL_SIGNATURE_CONTEXT,
    EVIDENCE_CUSTODY_LINK_DOMAIN,
    EVIDENCE_CUSTODY_SIGNATURE_CONTEXT,
    EVIDENCE_EXPORT_AAD,
    EVIDENCE_EXPORT_SENDER_CONTEXT,
    ARCHIVE_INDEX_DOMAIN,
    ARCHIVE_INDEX_SIGNATURE_CONTEXT,
    MERKLE_RECORD_LEAF_DOMAIN,
    PSEUDONYM_DOMAIN,
    PSEUDONYM_CHECK_DOMAIN,
    LOG_CHECKPOINT_DOMAIN,
    TELEMETRY_ID_DOMAIN,
    LOG_CHECKPOINT_SIGNATURE_CONTEXT,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_context_is_unique_and_well_formed() {
        let mut seen = std::collections::HashSet::new();
        for tag in ALL {
            assert!(seen.insert(*tag), "duplicate context {tag}");
            assert!(tag.starts_with("legalis/audit/"), "{tag}");
            assert!(tag.rsplit('/').next().is_some_and(|v| v.starts_with('v')));
            legalis_crypto::canonical::canonical_digest(tag, &0u8)
                .unwrap_or_else(|e| panic!("{tag} rejected as a domain: {e}"));
        }
    }
}
