//! Hybrid integrity proofs under standardised post-quantum signatures.
//!
//! A [`SignedHybridProof`] binds a record set with the same two digests as a
//! [`super::HybridProof`] (the classical Merkle root and the head of a
//! [`PqHashChain`]), signed by a `legalis_crypto::sign` key instead of this
//! crate's own one-time scheme. SLH-DSA (FIPS 205) rests on hash functions
//! alone, like [`super::signatures`], but is standardised, tested against
//! published vectors and **stateless**: there is no leaf that a restored
//! backup could use twice.
//!
//! ```
//! use legalis_audit::quantum::{PqHashAlgorithm, SignedHybridProof};
//! use legalis_crypto::sign::{SignatureAlgorithm, SigningKey};
//!
//! let key = SigningKey::generate(SignatureAlgorithm::SlhDsaSha2_128f)?;
//! let records = [];
//! let proof = SignedHybridProof::sign(&records, PqHashAlgorithm::Sha256, &key)?;
//! // The verifier has the public key from a source it trusts.
//! proof.verify_with(&records, key.public_key())?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use super::pq_hash::{PqHashAlgorithm, PqHashChain, hashes_match, to_hex};
use crate::contexts::{HYBRID_PROOF_DOMAIN, HYBRID_PROOF_SIGNATURE_CONTEXT};
use crate::integrity::MerkleTree;
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use legalis_crypto::canonical::canonical_digest;
use legalis_crypto::sign::{PublicKeyId, Signature, SignatureAlgorithm, Signer, Verifier};
use serde::{Deserialize, Serialize};

/// Refuses an algorithm that a quantum computer breaks.
pub(crate) fn require_post_quantum(algorithm: SignatureAlgorithm) -> AuditResult<()> {
    if algorithm.is_post_quantum() {
        Ok(())
    } else {
        Err(AuditError::InvalidRecord(format!(
            "{algorithm} is not a post-quantum signature"
        )))
    }
}

/// A classical and a post-quantum digest of a record set under one
/// standardised post-quantum signature.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedHybridProof {
    algorithm: PqHashAlgorithm,
    record_count: u64,
    classical_root: Option<String>,
    pq_chain_head: String,
    created_at: DateTime<Utc>,
    signature: Signature,
}

/// What the signature covers: every field but itself.
#[derive(Serialize)]
struct ProofView<'a> {
    algorithm: PqHashAlgorithm,
    record_count: u64,
    classical_root: Option<&'a str>,
    pq_chain_head: &'a str,
    created_at: &'a DateTime<Utc>,
}

impl ProofView<'_> {
    fn digest(&self) -> AuditResult<[u8; 32]> {
        canonical_digest(HYBRID_PROOF_DOMAIN, self)
            .map(|d| d.into_bytes())
            .map_err(|e| AuditError::InvalidRecord(format!("hybrid proof digest: {e}")))
    }
}

impl SignedHybridProof {
    /// Signs `records`, in their order, with `signer`; `algorithm` is the
    /// digest of the post-quantum hash chain.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a signer whose algorithm is not
    /// post-quantum; [`AuditError::TamperDetected`] when a record does not
    /// match its own hash; the signer's errors.
    pub fn sign(
        records: &[AuditRecord],
        algorithm: PqHashAlgorithm,
        signer: &dyn Signer,
    ) -> AuditResult<Self> {
        require_post_quantum(signer.algorithm())?;
        if !hashes_match(records) {
            return Err(AuditError::TamperDetected(
                "a record to be signed does not match its hash".to_string(),
            ));
        }
        let classical_root = MerkleTree::from_records(records).root_hash();
        let pq_chain_head = to_hex(&PqHashChain::from_records(records, algorithm).head());
        let created_at = Utc::now();
        let record_count = records.len() as u64;
        let digest = ProofView {
            algorithm,
            record_count,
            classical_root: classical_root.as_deref(),
            pq_chain_head: &pq_chain_head,
            created_at: &created_at,
        }
        .digest()?;
        let signature = signer.sign(HYBRID_PROOF_SIGNATURE_CONTEXT, &digest)?;
        Ok(Self {
            algorithm,
            record_count,
            classical_root,
            pq_chain_head,
            created_at,
            signature,
        })
    }

    /// Verifies that a key `trusted` knows signed exactly `records`, and
    /// returns the id of that key. `trusted` is one `PublicKey`, or a
    /// `TrustStore` at a point in time (`TrustStore::at`).
    ///
    /// # Errors
    ///
    /// [`AuditError::TamperDetected`] when a record, a digest or the
    /// signature does not match; [`AuditError::InvalidRecord`] for a
    /// signature that is not post-quantum and for a key that `trusted` does
    /// not know or no longer accepts.
    pub fn verify_with(
        &self,
        records: &[AuditRecord],
        trusted: &dyn Verifier,
    ) -> AuditResult<PublicKeyId> {
        require_post_quantum(self.signature.algorithm())?;
        let digest = ProofView {
            algorithm: self.algorithm,
            record_count: self.record_count,
            classical_root: self.classical_root.as_deref(),
            pq_chain_head: &self.pq_chain_head,
            created_at: &self.created_at,
        }
        .digest()?;
        let id = trusted.verify(HYBRID_PROOF_SIGNATURE_CONTEXT, &digest, &self.signature)?;
        let same = records.len() as u64 == self.record_count
            && hashes_match(records)
            && MerkleTree::from_records(records).root_hash() == self.classical_root
            && to_hex(&PqHashChain::from_records(records, self.algorithm).head())
                == self.pq_chain_head;
        if !same {
            return Err(AuditError::TamperDetected(
                "the records are not the ones the hybrid proof was signed over".to_string(),
            ));
        }
        Ok(id)
    }

    /// The digest of the post-quantum hash chain.
    #[must_use]
    pub fn algorithm(&self) -> PqHashAlgorithm {
        self.algorithm
    }

    /// Number of records covered.
    #[must_use]
    pub fn record_count(&self) -> u64 {
        self.record_count
    }

    /// The signer's claim of when it signed (covered by the signature).
    #[must_use]
    pub fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    /// The signature.
    #[must_use]
    pub fn signature(&self) -> &Signature {
        &self.signature
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::tests::sample;
    use legalis_crypto::sign::{SigningKey, TrustStore, Validity};
    use std::time::SystemTime;

    fn records(n: usize) -> Vec<AuditRecord> {
        let mut previous = None;
        (0..n)
            .map(|i| {
                let mut r = sample(i);
                r.try_relink(previous.clone()).expect("link");
                previous = Some(r.record_hash.clone());
                r
            })
            .collect()
    }

    fn slh_dsa() -> SigningKey {
        SigningKey::generate(SignatureAlgorithm::SlhDsaSha2_128f).expect("key")
    }

    #[test]
    fn an_slh_dsa_proof_verifies_for_the_trusted_key_only() {
        let (records, key) = (records(4), slh_dsa());
        let proof = SignedHybridProof::sign(&records, PqHashAlgorithm::Sha512, &key).expect("sign");
        let json = serde_json::to_string(&proof).expect("json");
        let proof: SignedHybridProof = serde_json::from_str(&json).expect("read");
        let id = proof
            .verify_with(&records, key.public_key())
            .expect("verify");
        assert_eq!(id, key.public_key().key_id());

        // An attacker's own proof over the attacker's records.
        assert!(proof.verify_with(&records, slh_dsa().public_key()).is_err());
        // The key was revoked, or never known.
        let mut trust = TrustStore::new();
        let now = SystemTime::now();
        assert!(proof.verify_with(&records, &trust.at(now)).is_err());
        trust
            .insert(key.public_key().clone(), Validity::unbounded())
            .expect("insert");
        proof.verify_with(&records, &trust.at(now)).expect("known");
    }

    #[test]
    fn a_changed_record_set_or_proof_is_refused() {
        let (records, key) = (records(4), slh_dsa());
        let public = key.public_key();
        let proof = SignedHybridProof::sign(&records, PqHashAlgorithm::Sha256, &key).expect("sign");
        let mut edited = records.clone();
        edited[1].statute_id = "other".to_string();
        let mut swapped = records.clone();
        swapped.swap(0, 1);
        for wrong in [&edited[..], &swapped[..], &records[..3], &[]] {
            assert!(matches!(
                proof.verify_with(wrong, public),
                Err(AuditError::TamperDetected(_))
            ));
        }
        let mut later = proof.clone();
        later.created_at += chrono::Duration::seconds(1);
        let mut fewer = proof;
        fewer.record_count = 3;
        assert!(later.verify_with(&records, public).is_err());
        assert!(fewer.verify_with(&records[..3], public).is_err());
        assert!(SignedHybridProof::sign(&edited, PqHashAlgorithm::Sha256, &key).is_err());
    }

    #[test]
    fn a_classical_signer_is_refused() {
        let key = SigningKey::generate(SignatureAlgorithm::Ed25519).expect("key");
        assert!(SignedHybridProof::sign(&records(1), PqHashAlgorithm::Sha256, &key).is_err());
    }
}
