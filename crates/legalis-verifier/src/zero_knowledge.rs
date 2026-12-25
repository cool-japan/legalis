//! Zero-knowledge proofs of knowledge of a committed statute: the behaviour
//! of [`ZeroKnowledgeProof`].
//!
//! # What a verified proof means
//!
//! A [`ZeroKnowledgeProof`] that verifies shows exactly this: *whoever made
//! it knew a statute whose canonical digest (legalis-core's
//! [`statute_digest`]) and a blinding factor open the published
//! commitment, and the proof was made for this `statement` text, this
//! `proof_id` and this `timestamp`* (and, when `challenge` holds a
//! verifier's nonce, after that nonce was chosen). The statute stays hidden:
//! the commitment is a Pedersen commitment (unconditionally hiding) and the
//! proof is a Schnorr-type sigma proof of knowledge of its opening, made
//! non-interactive by the Fiat-Shamir transformation (legalis-crypto
//! [`zk::sigma::prove_opening`](legalis_crypto::zk::sigma::prove_opening)).
//!
//! It does **not** show that the statement is true. The statement ("this
//! statute satisfies the constitutional requirements") is bound to the
//! proof, so it cannot be swapped, but its truth is the prover's assertion.
//! Proving a property of hidden statute text needs a general-purpose proof
//! system, which the workspace does not have. To check later which statute
//! was committed, the prover reveals the [`StatuteOpening`] returned by
//! [`ZeroKnowledgeProof::try_prove`] to a party of its choice, who checks
//! it with [`StatuteOpening::verify_statute`].
//!
//! `metadata` is not bound (it can be added after the proof was made).
//!
//! # Encoding (version 1)
//!
//! * `commitment`: `zkc1:` followed by the lower-case hex of the 32-byte
//!   ristretto255 commitment to the text value of the statute digest.
//! * `challenge`: the verifier's nonce
//!   ([`MIN_NONCE_LEN`]..=[`MAX_NONCE_LEN`] bytes), or empty for a proof
//!   without one (a bearer proof that anyone who saw it can show again).
//! * `response`: the encoded `SigmaProof` (legalis-crypto layout `LGZG` v1).
//! * The proof context: domain [`ZERO_KNOWLEDGE_PROOF_DOMAIN`], subject the
//!   SHA-256 digest (domain [`ZERO_KNOWLEDGE_SUBJECT_DOMAIN`]) of the RFC
//!   8785 JSON `{"format": 1, "proof_id", "statement", "timestamp"}` with
//!   the timestamp in RFC 3339 with nanoseconds.
//!
//! Proofs made by 0.1.6 (a SHA-256 hex commitment and random challenge and
//! response bytes) still deserialise, but never verify: they proved
//! nothing.
//!
//! # Assumptions
//!
//! Soundness rests on the discrete-logarithm assumption in ristretto255
//! and SHA-512 as a random oracle; it is **not post-quantum**: a large
//! quantum computer can forge such proofs. Hiding is unconditional.
//!
//! [`statute_digest`]: legalis_core::digest::statute_digest
//! [`MIN_NONCE_LEN`]: legalis_crypto::zk::MIN_NONCE_LEN
//! [`MAX_NONCE_LEN`]: legalis_crypto::zk::MAX_NONCE_LEN

use std::collections::HashMap;
use std::fmt;

use chrono::{DateTime, Utc};
use legalis_core::Statute;
use legalis_core::clock::{Clock, SystemClock};
use legalis_crypto::rand::{SecureRandom, SystemRandom};
use legalis_crypto::zk::sigma::{self, SigmaProof};
use legalis_crypto::zk::{AttributeValue, Commitment, Opening, ProofContext};

use crate::ZeroKnowledgeProof;
use crate::error::VerifierError;

/// The proof-context domain of [`ZeroKnowledgeProof`].
pub const ZERO_KNOWLEDGE_PROOF_DOMAIN: &str = "legalis/verifier/zero-knowledge-statute-proof/v1";

/// The digest domain of the proof-context subject.
pub const ZERO_KNOWLEDGE_SUBJECT_DOMAIN: &str =
    "legalis/verifier/zero-knowledge-statute-proof-subject/v1";

/// The prefix of a version 1 commitment text.
pub const ZERO_KNOWLEDGE_COMMITMENT_PREFIX: &str = "zkc1:";

/// The version of the proof encoding.
pub const ZERO_KNOWLEDGE_FORMAT_VERSION: u32 = 1;

/// The secret opening of a [`ZeroKnowledgeProof`]'s commitment: reveals
/// which statute was committed. Keep it private; give it only to a party
/// that may learn the statute.
#[derive(Clone)]
pub struct StatuteOpening {
    opening: Opening,
}

impl fmt::Debug for StatuteOpening {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StatuteOpening(redacted)")
    }
}

impl StatuteOpening {
    /// Checks that this opening opens `proof`'s commitment to the canonical
    /// digest of `statute`.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] for a malformed commitment or a
    /// statute without a canonical digest; [`VerifierError::Crypto`] when
    /// the opening does not open the commitment or the commitment is to
    /// another statute.
    pub fn verify_statute(
        &self,
        proof: &ZeroKnowledgeProof,
        statute: &Statute,
    ) -> Result<(), VerifierError> {
        let commitment = parse_commitment(&proof.commitment)?;
        commitment.verify_opening(&self.opening)?;
        if self.opening.value() != &statute_value(statute)? {
            return Err(VerifierError::Crypto(
                "the commitment is to another statute".to_string(),
            ));
        }
        Ok(())
    }

    /// The secret encoding of the opening (to store it; zeroised).
    ///
    /// # Errors
    ///
    /// [`VerifierError::Crypto`] when it cannot be encoded.
    pub fn to_secret_bytes(&self) -> Result<legalis_crypto::secret::SecretBytes, VerifierError> {
        Ok(self.opening.to_secret_bytes()?)
    }

    /// Reads an opening written by [`StatuteOpening::to_secret_bytes`].
    ///
    /// # Errors
    ///
    /// [`VerifierError::Crypto`] for malformed bytes.
    pub fn from_secret_bytes(bytes: &[u8]) -> Result<Self, VerifierError> {
        Ok(Self {
            opening: Opening::from_secret_bytes(bytes)?,
        })
    }
}

impl ZeroKnowledgeProof {
    /// Proves knowledge of the committed `statute` for `statement` (see the
    /// [module documentation](crate::zero_knowledge)), without a verifier
    /// nonce, at the system time, and discards the opening.
    ///
    /// When the proof cannot be made (the statute has no canonical digest,
    /// the statement is too large, no randomness) the returned proof has an
    /// empty commitment and response and never verifies. Use
    /// [`ZeroKnowledgeProof::try_prove`] to see the error and keep the
    /// opening.
    pub fn new(statement: impl Into<String>, statute: &Statute) -> Self {
        let statement = statement.into();
        match Self::try_prove_with(&mut SystemRandom, &SystemClock, &statement, statute, None) {
            Ok((proof, _opening)) => proof,
            Err(_) => Self {
                proof_id: String::new(),
                statement,
                commitment: String::new(),
                challenge: Vec::new(),
                response: Vec::new(),
                timestamp: SystemClock.now(),
                metadata: HashMap::new(),
            },
        }
    }

    /// Proves knowledge of the committed `statute` for `statement`, bound to
    /// the verifier's `nonce` when one is given, at the system time, with
    /// system randomness. Returns the proof and the secret opening.
    ///
    /// # Errors
    ///
    /// As [`ZeroKnowledgeProof::try_prove_with`].
    pub fn try_prove(
        statement: &str,
        statute: &Statute,
        nonce: Option<&[u8]>,
    ) -> Result<(Self, StatuteOpening), VerifierError> {
        Self::try_prove_with(&mut SystemRandom, &SystemClock, statement, statute, nonce)
    }

    /// As [`ZeroKnowledgeProof::try_prove`], drawing the proof id, the
    /// blinding factor and the proof nonces from `rng` and the time from
    /// `clock`.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] when the statute has no canonical
    /// digest or the nonce has the wrong length; [`VerifierError::Crypto`]
    /// when randomness is unavailable.
    pub fn try_prove_with(
        rng: &mut dyn SecureRandom,
        clock: &dyn Clock,
        statement: &str,
        statute: &Statute,
        nonce: Option<&[u8]>,
    ) -> Result<(Self, StatuteOpening), VerifierError> {
        let mut id_bytes = [0u8; 16];
        rng.fill_bytes(&mut id_bytes)?;
        let proof_id = format!(
            "zkp-{}",
            uuid::Builder::from_random_bytes(id_bytes).into_uuid()
        );
        let timestamp = clock.now();
        let challenge = nonce.map(<[u8]>::to_vec).unwrap_or_default();
        let context = proof_context(&proof_id, statement, &timestamp, &challenge)?;
        let (commitment, opening) = legalis_crypto::zk::commit_with(rng, &statute_value(statute)?)?;
        let sigma = sigma::prove_opening(rng, &context, &commitment, &opening)?;
        let proof = Self {
            proof_id,
            statement: statement.to_string(),
            commitment: format!(
                "{ZERO_KNOWLEDGE_COMMITMENT_PREFIX}{}",
                legalis_crypto::encoding::hex_encode(commitment.as_bytes())
            ),
            challenge,
            response: sigma.to_bytes(),
            timestamp,
            metadata: HashMap::new(),
        };
        Ok((proof, StatuteOpening { opening }))
    }

    /// Adds metadata to the proof (not bound by the proof).
    pub fn with_metadata(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.metadata.insert(key.into(), value.into());
        self
    }

    /// Whether the proof verifies ([`ZeroKnowledgeProof::try_verify`]).
    pub fn verify(&self) -> bool {
        self.try_verify().is_ok()
    }

    /// Verifies the proof of knowledge of the committed statute for this
    /// statement, proof id, time and nonce. It does not check that the
    /// nonce is one the caller chose: use
    /// [`ZeroKnowledgeProof::try_verify_with_nonce`] for that.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] for a malformed commitment, nonce or
    /// proof (including every 0.1.6 proof); [`VerifierError::Crypto`] when
    /// the proof does not verify.
    pub fn try_verify(&self) -> Result<(), VerifierError> {
        let commitment = parse_commitment(&self.commitment)?;
        let context = proof_context(
            &self.proof_id,
            &self.statement,
            &self.timestamp,
            &self.challenge,
        )?;
        let sigma = SigmaProof::from_bytes(&self.response)
            .map_err(|e| VerifierError::invalid_input(format!("zero-knowledge proof: {e}")))?;
        sigma::verify_opening(&context, &commitment, &sigma)?;
        Ok(())
    }

    /// As [`ZeroKnowledgeProof::try_verify`], and checks that the proof was
    /// made for `expected_nonce` (the fresh value the verifier chose), so it
    /// is not a replay.
    ///
    /// # Errors
    ///
    /// [`VerifierError::Crypto`] when the proof was made for another nonce
    /// or none; as [`ZeroKnowledgeProof::try_verify`].
    pub fn try_verify_with_nonce(&self, expected_nonce: &[u8]) -> Result<(), VerifierError> {
        if self.challenge != expected_nonce {
            return Err(VerifierError::Crypto(
                "the proof was not made for the expected nonce".to_string(),
            ));
        }
        self.try_verify()
    }

    /// Generates a report for this proof
    pub fn report(&self) -> String {
        let commitment: String = self.commitment.chars().take(21).collect();
        format!(
            "Zero-Knowledge Proof Report\n\
             ==========================\n\
             Proof ID: {}\n\
             Statement (asserted, not proven): {}\n\
             Proves: knowledge of the committed statute\n\
             Commitment: {}\n\
             Verifier Nonce: {}\n\
             Proof Length: {} bytes\n\
             Timestamp: {}\n\
             Valid: {}\n",
            self.proof_id,
            self.statement,
            commitment,
            if self.challenge.is_empty() {
                "none (bearer proof)".to_string()
            } else {
                format!("{} bytes", self.challenge.len())
            },
            self.response.len(),
            self.timestamp.format("%Y-%m-%d %H:%M:%S UTC"),
            self.verify()
        )
    }
}

/// The committed value: the hex text of the statute's canonical digest.
fn statute_value(statute: &Statute) -> Result<AttributeValue, VerifierError> {
    Ok(AttributeValue::Text(
        legalis_core::digest::statute_digest(statute)?.to_hex(),
    ))
}

fn parse_commitment(text: &str) -> Result<Commitment, VerifierError> {
    let hex = text
        .strip_prefix(ZERO_KNOWLEDGE_COMMITMENT_PREFIX)
        .ok_or_else(|| {
            VerifierError::invalid_input(format!(
                "a zero-knowledge commitment starts with {ZERO_KNOWLEDGE_COMMITMENT_PREFIX:?} \
                 (0.1.6 proofs carry no commitment that can be verified)"
            ))
        })?;
    let bytes = legalis_crypto::encoding::hex_decode(hex)
        .map_err(|e| VerifierError::invalid_input(format!("zero-knowledge commitment: {e}")))?;
    Commitment::from_bytes(&bytes)
        .map_err(|e| VerifierError::invalid_input(format!("zero-knowledge commitment: {e}")))
}

fn proof_context(
    proof_id: &str,
    statement: &str,
    timestamp: &DateTime<Utc>,
    nonce: &[u8],
) -> Result<ProofContext, VerifierError> {
    let model = serde_json::json!({
        "format": ZERO_KNOWLEDGE_FORMAT_VERSION,
        "proof_id": proof_id,
        "statement": statement,
        "timestamp": timestamp.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
    });
    let subject =
        legalis_crypto::canonical::canonical_digest(ZERO_KNOWLEDGE_SUBJECT_DOMAIN, &model)?;
    let context = ProofContext::new(ZERO_KNOWLEDGE_PROOF_DOMAIN, subject.as_ref())?;
    if nonce.is_empty() {
        Ok(context)
    } else {
        context
            .with_nonce(nonce)
            .map_err(|e| VerifierError::invalid_input(format!("verifier nonce: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::clock::FixedClock;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType};
    use legalis_crypto::rand::DeterministicRng;

    fn statute(id: &str) -> Statute {
        Statute::new(id, "Benefit", Effect::new(EffectType::Grant, "benefit"))
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
    }

    fn clock() -> Result<FixedClock, VerifierError> {
        FixedClock::from_unix_seconds(1_780_272_000)
            .ok_or_else(|| VerifierError::invalid_input("clock"))
    }

    fn prove(
        seed: u8,
        nonce: Option<&[u8]>,
    ) -> Result<(ZeroKnowledgeProof, StatuteOpening), VerifierError> {
        let mut rng = DeterministicRng::from_seed([seed; 32]);
        ZeroKnowledgeProof::try_prove_with(
            &mut rng,
            &clock()?,
            "statute satisfies the constitutional requirements",
            &statute("s-1"),
            nonce,
        )
    }

    #[test]
    fn valid_proof_verifies_and_round_trips() -> Result<(), VerifierError> {
        let (proof, opening) = prove(1, None)?;
        proof.try_verify()?;
        assert!(proof.verify());
        assert!(
            proof
                .commitment
                .starts_with(ZERO_KNOWLEDGE_COMMITMENT_PREFIX)
        );
        assert!(proof.challenge.is_empty());
        let json = serde_json::to_string(&proof)
            .map_err(|e| VerifierError::invalid_input(e.to_string()))?;
        let back: ZeroKnowledgeProof =
            serde_json::from_str(&json).map_err(|e| VerifierError::invalid_input(e.to_string()))?;
        back.try_verify()?;
        opening.verify_statute(&back, &statute("s-1"))?;
        let stored = opening.to_secret_bytes()?;
        StatuteOpening::from_secret_bytes(stored.expose())?
            .verify_statute(&back, &statute("s-1"))?;
        // Metadata is not bound.
        assert!(back.with_metadata("prover", "alice").verify());
        Ok(())
    }

    #[test]
    fn mutated_proofs_are_rejected() -> Result<(), VerifierError> {
        let (proof, _) = prove(2, None)?;

        let mut p = proof.clone();
        p.statement = "statute violates the constitution".to_string();
        assert!(!p.verify());

        let mut p = proof.clone();
        p.proof_id = "zkp-other".to_string();
        assert!(!p.verify());

        let mut p = proof.clone();
        p.timestamp += chrono::Duration::nanoseconds(1);
        assert!(!p.verify());

        for index in 0..p.response.len() {
            let mut p = proof.clone();
            p.response[index] ^= 0x01;
            assert!(!p.verify(), "response byte {index}");
        }

        // Another valid commitment (to another statute).
        let mut rng = DeterministicRng::from_seed([9; 32]);
        let (other, _) =
            ZeroKnowledgeProof::try_prove_with(&mut rng, &clock()?, "x", &statute("s-2"), None)?;
        let mut p = proof.clone();
        p.commitment = other.commitment.clone();
        assert!(!p.verify());

        // A nonce added afterwards.
        let mut p = proof.clone();
        p.challenge = vec![7; 32];
        assert!(!p.verify());
        Ok(())
    }

    #[test]
    fn nonce_binds_the_proof_to_the_verifier() -> Result<(), VerifierError> {
        let nonce = [5u8; 32];
        let (proof, _) = prove(3, Some(&nonce))?;
        proof.try_verify_with_nonce(&nonce)?;
        assert!(proof.try_verify_with_nonce(&[6u8; 32]).is_err());
        let mut replay = proof.clone();
        replay.challenge = vec![6u8; 32];
        assert!(replay.try_verify_with_nonce(&[6u8; 32]).is_err());
        let (bearer, _) = prove(3, None)?;
        assert!(bearer.try_verify_with_nonce(&nonce).is_err());
        // A nonce that is too short is refused when proving.
        assert!(prove(3, Some(&[1u8; 4])).is_err());
        Ok(())
    }

    #[test]
    fn opening_reveals_only_the_committed_statute() -> Result<(), VerifierError> {
        let (proof, opening) = prove(4, None)?;
        assert!(opening.verify_statute(&proof, &statute("s-2")).is_err());
        let mut edited = statute("s-1");
        edited.title = "Edited".to_string();
        assert!(opening.verify_statute(&proof, &edited).is_err());
        let (_, other_opening) = prove(5, None)?;
        assert!(
            other_opening
                .verify_statute(&proof, &statute("s-1"))
                .is_err()
        );
        assert_eq!(format!("{opening:?}"), "StatuteOpening(redacted)");
        Ok(())
    }

    #[test]
    fn proofs_shaped_like_0_1_6_never_verify() -> Result<(), VerifierError> {
        let old = ZeroKnowledgeProof {
            proof_id: "zkp-00000000-0000-4000-8000-000000000000".to_string(),
            statement: "statute is valid".to_string(),
            commitment: "a".repeat(64),
            challenge: vec![1; 32],
            response: vec![2; 32],
            timestamp: clock()?.now(),
            metadata: HashMap::new(),
        };
        assert!(!old.verify());
        assert!(
            old.try_verify()
                .is_err_and(|e| matches!(e, VerifierError::InvalidInput { .. }))
        );
        // A report of a proof with a multi-byte commitment text does not
        // panic.
        let mut odd = old.clone();
        odd.commitment = "é".repeat(20);
        assert!(odd.report().contains("Valid: false"));
        Ok(())
    }

    #[test]
    fn same_seed_same_proof_and_different_statutes_different_commitments()
    -> Result<(), VerifierError> {
        let (a, _) = prove(7, None)?;
        let (b, _) = prove(7, None)?;
        assert_eq!(a.commitment, b.commitment);
        assert_eq!(a.response, b.response);
        let mut rng = DeterministicRng::from_seed([7; 32]);
        let (c, _) = ZeroKnowledgeProof::try_prove_with(
            &mut rng,
            &clock()?,
            "statute satisfies the constitutional requirements",
            &statute("s-2"),
            None,
        )?;
        assert_ne!(a.commitment, c.commitment);
        Ok(())
    }
}
