//! Content hashes of statutes, used as cache keys and commitments.

use legalis_core::Statute;

/// The marker returned for a statute that has no canonical digest. It is not
/// hexadecimal, so it never equals a digest and a cache entry made for such
/// a statute is never valid.
pub(crate) const NO_DIGEST: &str = "no-digest";

/// The canonical content digest of a statute (legalis-core
/// `digest::statute_digest`: RFC 8785 over every field, domain-separated
/// SHA-256) as 64 lower-case hex characters, or [`NO_DIGEST`] when the
/// statute has no digest (a condition nested beyond the limit).
pub(crate) fn statute_content_hash(statute: &Statute) -> String {
    legalis_core::digest::statute_digest(statute)
        .map(|d| d.to_hex())
        .unwrap_or_else(|_| NO_DIGEST.to_string())
}

#[cfg(test)]
mod tests {
    use crate::{CachedProof, VerificationResult, ZeroKnowledgeProof};
    use legalis_core::{Effect, EffectType, Statute};

    fn statute(id: &str) -> Statute {
        Statute::new(id, "Title", Effect::new(EffectType::Grant, "Test"))
    }

    fn is_lower_hex(s: &str) -> bool {
        s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }

    #[test]
    fn cached_proof_key_is_the_canonical_digest() {
        let proof = CachedProof::new(&statute("s-1"), VerificationResult::pass());
        assert_eq!(proof.content_hash.len(), 64, "{}", proof.content_hash);
        assert!(is_lower_hex(&proof.content_hash));
        let expected = legalis_core::digest::statute_digest(&statute("s-1")).map(|d| d.to_hex());
        assert_eq!(
            Ok(proof.content_hash.clone()),
            expected.map_err(|e| e.to_string())
        );
        assert!(proof.is_valid(&statute("s-1")));
        assert!(!proof.is_valid(&statute("s-2")));
    }

    #[test]
    fn digest_does_not_depend_on_parameter_order() {
        // The Debug form of a HashMap has no fixed order; the canonical
        // digest does not depend on it.
        let mut a = statute("s");
        let mut b = statute("s");
        for i in 0..16 {
            a.effect.parameters.insert(format!("k{i}"), format!("v{i}"));
        }
        for i in (0..16).rev() {
            b.effect.parameters.insert(format!("k{i}"), format!("v{i}"));
        }
        assert_eq!(
            super::statute_content_hash(&a),
            super::statute_content_hash(&b)
        );
    }

    /// 0.1.6 keyed the cache by the MD5 of the statute's Debug text, whose
    /// parameter order follows the HashMap's random state: an equal statute
    /// built again could miss its own cache entry.
    #[test]
    fn cached_proof_stays_valid_for_an_equal_statute_with_rebuilt_parameters() {
        let mut original = statute("s");
        for i in 0..32 {
            original
                .effect
                .parameters
                .insert(format!("k{i}"), format!("v{i}"));
        }
        let proof = CachedProof::new(&original, VerificationResult::pass());
        for round in 0..8 {
            let mut rebuilt = statute("s");
            let order: Vec<usize> = if round % 2 == 0 {
                (0..32).rev().collect()
            } else {
                (0..32).map(|i| (i * 7 + round) % 32).collect()
            };
            for i in order {
                rebuilt
                    .effect
                    .parameters
                    .insert(format!("k{i}"), format!("v{i}"));
            }
            assert!(proof.is_valid(&rebuilt), "round {round}");
        }
        let mut changed = original.clone();
        changed
            .effect
            .parameters
            .insert("k0".to_string(), "other".to_string());
        assert!(!proof.is_valid(&changed));
    }

    #[test]
    fn zero_knowledge_commitment_is_a_hiding_commitment_not_the_content_hash() {
        // 0.1.7: a Pedersen commitment (zkc1:<hex>), not the public hash
        // that anyone holding the statute could recompute.
        let proof = ZeroKnowledgeProof::new("statement", &statute("s-1"));
        let hex = proof
            .commitment
            .strip_prefix(crate::zero_knowledge::ZERO_KNOWLEDGE_COMMITMENT_PREFIX)
            .unwrap_or_default();
        assert_eq!(hex.len(), 64, "{}", proof.commitment);
        assert!(is_lower_hex(hex));
        assert_ne!(hex, super::statute_content_hash(&statute("s-1")));
        assert!(proof.verify());
    }
}
