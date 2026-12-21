//! Content hashes of statutes, used as cache keys and commitments.

use legalis_core::Statute;
use sha2::{Digest, Sha256};

/// Lower-case hex SHA-256 of `bytes`.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// SHA-256 (lower-case hex, 64 characters) of a statute's `Debug` form.
pub(crate) fn statute_content_hash(statute: &Statute) -> String {
    sha256_hex(format!("{statute:?}").as_bytes())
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
    fn cached_proof_key_is_sha256_hex() {
        let proof = CachedProof::new(&statute("s-1"), VerificationResult::pass());
        assert_eq!(proof.content_hash.len(), 64, "{}", proof.content_hash);
        assert!(is_lower_hex(&proof.content_hash));
        assert!(proof.is_valid(&statute("s-1")));
        assert!(!proof.is_valid(&statute("s-2")));
    }

    #[test]
    fn known_sha256_vector() {
        // SHA-256("abc"), FIPS 180-2 appendix B.1.
        assert_eq!(
            super::sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn zero_knowledge_commitment_is_sha256_hex() {
        let proof = ZeroKnowledgeProof::new("statement", &statute("s-1"));
        assert_eq!(proof.commitment.len(), 64, "{}", proof.commitment);
        assert!(is_lower_hex(&proof.commitment));
    }
}
