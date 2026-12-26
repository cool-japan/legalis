//! The domain-separation contexts of this crate's own formats, one for each
//! purpose. Something signed for one purpose never verifies for another. A
//! new purpose gets a new constant and an entry in `ALL`; the trailing `/vN`
//! changes with the bytes that are signed under a context.

/// Proofs of verifiable credentials.
pub const CREDENTIAL_PROOF: &str = "legalis/lod/credential-proof/v1";
/// Proofs of verifiable presentations.
pub const PRESENTATION_PROOF: &str = "legalis/lod/presentation-proof/v1";
/// Proofs of verifiable presentations that answer the challenge of a verifier.
pub const PRESENTATION_ANSWER: &str = "legalis/lod/presentation-answer/v1";
/// Credentials whose claims are disclosed one by one.
pub const DISCLOSABLE_CREDENTIAL: &str = "legalis/lod/disclosable-credential/v1";
/// Start of the message signed for a credential proof made with the key of an
/// X.509 certificate. Such signatures have no context of their own.
pub const CERTIFICATE_CREDENTIAL_PROOF: &str = "legalis/lod/certificate-credential-proof/v1";
/// The hash chain over the content identifiers of a provenance chain.
pub const PROVENANCE_CHAIN: &str = "legalis/lod/provenance-chain/v1";

/// All contexts above.
pub const ALL: &[&str] = &[
    CREDENTIAL_PROOF,
    PRESENTATION_PROOF,
    PRESENTATION_ANSWER,
    DISCLOSABLE_CREDENTIAL,
    CERTIFICATE_CREDENTIAL_PROOF,
    PROVENANCE_CHAIN,
];

#[cfg(test)]
mod tests {
    #[test]
    fn every_purpose_has_its_own_context() {
        let own: std::collections::BTreeSet<_> = super::ALL.iter().collect();
        assert_eq!(own.len(), super::ALL.len());
        let source = include_str!("crypto_contexts.rs");
        let constants = source
            .lines()
            .filter(|l| l.starts_with("pub const"))
            .count();
        assert_eq!(constants, super::ALL.len() + 1, "one is missing in ALL");
    }
}
