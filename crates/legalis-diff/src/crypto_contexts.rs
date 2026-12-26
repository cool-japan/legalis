//! The domain-separation contexts of this crate's own formats, one per
//! purpose.
//!
//! Every signature, envelope, MAC and transcript of legalis-crypto takes a
//! context. A value signed or sealed for one purpose never verifies for
//! another. The constants below are the only contexts this crate uses for
//! formats it defines: a new purpose gets a new constant and an entry in
//! [`ALL`], never a reused one, and the trailing `/vN` changes when the bytes
//! under a context change. Signature bytes are never identifiers.

/// Which arm of an A/B test a request belongs to
/// ([`crate::ml_advanced::ABTestManager::assign`]).
pub const AB_ASSIGNMENT: &str = "legalis/diff/ab-assignment/v1";
/// Canonical digest of a [`crate::StatuteDiff`] ([`crate::digests::diff_digest`]).
pub const DIFF_CONTENT: &str = "legalis/diff/diff-content/v1";
/// Digest of an (old, new) pair of statutes ([`crate::digests::pair_digest`]).
pub const STATUTE_PAIR: &str = "legalis/diff/statute-pair/v1";
/// Signatures over diffs ([`crate::security::sign_diff`]).
pub const DIFF_SIGNATURE: &str = "legalis/diff/diff-signature/v1";
/// Associated data of encrypted diffs ([`crate::security::encrypt_diff`]).
pub const DIFF_ENCRYPTION: &str = "legalis/diff/diff-encryption/v1";
/// Signatures over entries of [`crate::security::AuditTrail`].
pub const AUDIT_ENTRY_SIGNATURE: &str = "legalis/diff/audit-entry-signature/v1";
/// The hash chain of [`crate::security::AuditTrail`].
pub const AUDIT_CHAIN: &str = "legalis/diff/audit-chain/v1";
/// Entries of [`crate::governance::audit_log::EnterpriseAuditLog`].
pub const ENTERPRISE_AUDIT_ENTRY: &str = "legalis/diff/enterprise-audit-entry/v2";
/// Signatures of [`crate::quantum::QuantumSafeSignature`].
pub const QUANTUM_SAFE_SIGNATURE: &str = "legalis/diff/quantum-safe-signature/v1";
/// MACs of the tokens of
/// [`crate::governance::sso::InMemoryIdentityProvider`].
pub const SSO_TOKEN: &str = "legalis/diff/sso-token/v2";
/// Session identifiers of [`crate::governance::sso`].
pub const SSO_SESSION: &str = "legalis/diff/sso-session/v2";
/// Authorizations of token-ledger transactions.
pub const TOKEN_TRANSACTION: &str = "legalis/diff/token-transaction/v1";
/// Authorizations of NFT transfers and burns.
pub const NFT_OPERATION: &str = "legalis/diff/nft-operation/v1";
/// Signatures over consensus votes.
pub const CONSENSUS_VOTE: &str = "legalis/diff/consensus-vote/v1";
/// Signatures over workflow approvals.
pub const WORKFLOW_APPROVAL: &str = "legalis/diff/workflow-approval/v1";
/// Digest that turns a payload hash of any form into the 32 bytes that are
/// anchored ([`crate::blockchain::anchoring`]).
pub const ANCHOR_PAYLOAD: &str = "legalis/diff/anchor-payload/v1";
/// Associated data of diffs sealed before they are put into object storage.
pub const CLOUD_OBJECT: &str = "legalis/diff/cloud-object/v1";
/// Hashes of the shingles of a statute ([`crate::quantum`]).
pub const SHINGLE: &str = "legalis/diff/shingle/v1";
/// Parameters of the hash functions of
/// [`crate::quantum::QuantumFingerprint`].
pub const MINHASH_FAMILY: &str = "legalis/diff/minhash-family/v1";
/// Keys of the answers that [`crate::llm::LlmAnalyzer`] keeps.
pub const LLM_QUESTION: &str = "legalis/diff/llm-question/v1";

/// Every context above.
pub const ALL: &[&str] = &[
    DIFF_CONTENT,
    STATUTE_PAIR,
    DIFF_SIGNATURE,
    DIFF_ENCRYPTION,
    AUDIT_ENTRY_SIGNATURE,
    AUDIT_CHAIN,
    ENTERPRISE_AUDIT_ENTRY,
    QUANTUM_SAFE_SIGNATURE,
    SSO_TOKEN,
    SSO_SESSION,
    TOKEN_TRANSACTION,
    NFT_OPERATION,
    CONSENSUS_VOTE,
    WORKFLOW_APPROVAL,
    ANCHOR_PAYLOAD,
    CLOUD_OBJECT,
    SHINGLE,
    MINHASH_FAMILY,
    LLM_QUESTION,
    AB_ASSIGNMENT,
];

#[cfg(test)]
mod tests {
    use super::ALL;

    #[test]
    fn contexts_are_distinct_and_well_formed() {
        let mut seen = std::collections::BTreeSet::new();
        for context in ALL {
            assert!(seen.insert(context), "{context} is used twice");
            assert!(context.starts_with("legalis/diff/"));
            assert!(legalis_crypto::hash::Transcript::new(context).is_ok());
        }
    }
}
