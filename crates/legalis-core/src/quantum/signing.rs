//! Post-quantum signatures for [`QuantumProof`] and the signed, hash-chained
//! [`QuantumAuditTrail`].
//!
//! Every signature is made and checked by `legalis_crypto::sign`: ML-DSA
//! (FIPS 204, the standardised Dilithium), alone or in the hybrid
//! Ed25519 + ML-DSA, for [`PostQuantumScheme::Dilithium`], and SLH-DSA
//! (FIPS 205, the standardised SPHINCS+) for
//! [`PostQuantumScheme::SphincsPlus`]. Falcon (FN-DSA) is not offered by
//! the cryptographic foundation and is refused with
//! [`BackendError::Unsupported`]; Kyber (ML-KEM) is a key-encapsulation
//! mechanism, not a signature scheme, and is refused as invalid input.
//!
//! A signature proves who signed only when it is checked against a public
//! key the verifier already trusts: [`QuantumProof::verify_with_key`] and
//! [`QuantumAuditTrail::verify_with_key`] take that key. The public key
//! carried inside a proof is never trusted by them; it only has to match.
//!
//! Domain-separation contexts (one per purpose, never reused):
//! [`PROOF_CONTEXT`] for proofs over caller data, [`AUDIT_ENTRY_CONTEXT`]
//! for audit entries, and [`AUDIT_CHAIN_DOMAIN`] for the hash chain.
//!
//! # Audit trail format (entry format 2)
//!
//! Entry `i` is the record `{"action", "data" (hex), "index", "scheme",
//! "timestamp"}`, chained with `legalis_crypto::chain::link_digest` over
//! SHA3-256 under [`AUDIT_CHAIN_DOMAIN`] (the link digest covers the
//! previous link's digest, so changing, removing, inserting or reordering
//! an entry breaks every later link), and the link digest text is signed
//! under [`AUDIT_ENTRY_CONTEXT`]. A chain cannot reveal that its newest
//! entries were cut off: keep an [`AuditCheckpoint`] and verify with
//! [`QuantumAuditTrail::verify_against_checkpoint`]. The trail stores
//! `format_version: 2`; a trail written by 0.1.6 (no version, no chain
//! digests) still deserializes, as format 1, and is refused by verification
//! and by `record_signed`.

use super::QuantumError;
use crate::backend::BackendError;
use crate::clock::Clock;
use crate::quantum::{AuditEntry, PostQuantumScheme, QuantumAuditTrail, QuantumProof};
use legalis_crypto::HashAlgorithm;
use legalis_crypto::rand::{SecureRandom, SystemRandom};
use legalis_crypto::sign::{PublicKey, Signature, SignatureAlgorithm, SigningKey};

/// Context of [`QuantumProof`] signatures over caller data.
pub const PROOF_CONTEXT: &str = "legalis/core/quantum/proof/v1";
/// Context of the signature on each audit-trail entry.
pub const AUDIT_ENTRY_CONTEXT: &str = "legalis/core/quantum/audit-entry/v1";
/// Domain of the audit trail's hash chain.
pub const AUDIT_CHAIN_DOMAIN: &str = "legalis/core/quantum/audit-chain/v1";

/// Format of a 0.1.6 proof (a keyless digest; not a signature).
pub(crate) const PROOF_FORMAT_LEGACY: u8 = 1;
/// Format of a proof that holds a `legalis_crypto` signature.
pub(crate) const PROOF_FORMAT_SIGNED: u8 = 2;

#[cfg(feature = "serde")]
pub(crate) fn legacy_proof_format() -> u8 {
    PROOF_FORMAT_LEGACY
}

/// Format of a 0.1.6 audit trail (entries neither chained nor signed).
pub(crate) const TRAIL_FORMAT_LEGACY: u8 = 1;
/// Format of a trail with chained (and, through `record_signed`, signed)
/// entries.
pub(crate) const TRAIL_FORMAT_CHAINED: u8 = 2;

#[cfg(feature = "serde")]
pub(crate) fn legacy_trail_format() -> u8 {
    TRAIL_FORMAT_LEGACY
}

/// The scheme a signature algorithm belongs to.
///
/// # Errors
///
/// [`QuantumError::InvalidInput`] for an algorithm that is not
/// post-quantum (plain Ed25519).
pub fn scheme_of(algorithm: SignatureAlgorithm) -> Result<PostQuantumScheme, QuantumError> {
    let name = algorithm.name();
    if !algorithm.is_post_quantum() {
        return Err(QuantumError::InvalidInput(format!(
            "{name} is not a post-quantum signature algorithm"
        )));
    }
    if name.starts_with("slh-dsa") {
        Ok(PostQuantumScheme::SphincsPlus)
    } else if name.contains("ml-dsa") {
        Ok(PostQuantumScheme::Dilithium)
    } else {
        Err(QuantumError::InvalidInput(format!(
            "{name} belongs to no scheme of PostQuantumScheme"
        )))
    }
}

/// Fails for the schemes that cannot sign here.
pub(crate) fn check_scheme_can_sign(scheme: PostQuantumScheme) -> Result<(), QuantumError> {
    match scheme {
        PostQuantumScheme::Dilithium | PostQuantumScheme::SphincsPlus => Ok(()),
        PostQuantumScheme::Falcon => Err(QuantumError::Backend(BackendError::unsupported(
            "Falcon (FN-DSA) signatures: legalis-crypto does not provide them",
        ))),
        PostQuantumScheme::Kyber => Err(QuantumError::InvalidInput(
            "Kyber (ML-KEM) is a key-encapsulation mechanism, not a signature scheme".to_string(),
        )),
    }
}

impl QuantumProof {
    /// Signs `data` with `key` under [`PROOF_CONTEXT`]. The scheme follows
    /// from the key's algorithm (ML-DSA or hybrid: Dilithium; SLH-DSA:
    /// SPHINCS+).
    ///
    /// # Errors
    ///
    /// [`QuantumError::InvalidInput`] for a key that is not post-quantum;
    /// [`QuantumError::Crypto`] when signing fails (no randomness).
    pub fn sign_with_key(data: &[u8], key: &SigningKey) -> Result<Self, QuantumError> {
        Self::sign_with_key_rng(data, key, &mut SystemRandom)
    }

    /// As [`QuantumProof::sign_with_key`], drawing the signing randomness
    /// from `rng`.
    ///
    /// # Errors
    ///
    /// As for [`QuantumProof::sign_with_key`].
    pub fn sign_with_key_rng(
        data: &[u8],
        key: &SigningKey,
        rng: &mut dyn SecureRandom,
    ) -> Result<Self, QuantumError> {
        Self::sign_in_context(data, key, rng, PROOF_CONTEXT)
    }

    pub(crate) fn sign_in_context(
        data: &[u8],
        key: &SigningKey,
        rng: &mut dyn SecureRandom,
        context: &str,
    ) -> Result<Self, QuantumError> {
        let scheme = scheme_of(key.algorithm())?;
        let signature = key.sign_with(rng, context, data)?;
        Ok(Self {
            scheme,
            signature: signature.to_bytes(),
            public_key: key.public_key().to_bytes(),
            format_version: PROOF_FORMAT_SIGNED,
        })
    }

    /// Verifies the proof over `data` against `trusted`, a public key the
    /// caller already trusts.
    ///
    /// # Errors
    ///
    /// [`QuantumError::Crypto`] when the proof is a 0.1.6 digest (not a
    /// signature), was made by another key, its scheme tag does not match
    /// the signature algorithm, or the signature does not verify over
    /// `data`.
    pub fn verify_with_key(&self, data: &[u8], trusted: &PublicKey) -> Result<(), QuantumError> {
        self.verify_in_context(data, trusted, PROOF_CONTEXT)
    }

    pub(crate) fn verify_in_context(
        &self,
        data: &[u8],
        trusted: &PublicKey,
        context: &str,
    ) -> Result<(), QuantumError> {
        if self.format_version != PROOF_FORMAT_SIGNED {
            return Err(QuantumError::Crypto(
                "a 0.1.6 proof is a keyless digest, not a signature".to_string(),
            ));
        }
        if self.public_key != trusted.to_bytes() {
            return Err(QuantumError::Crypto(
                "the proof was made by a key other than the trusted key".to_string(),
            ));
        }
        let signature = Signature::from_bytes(&self.signature)?;
        if scheme_of(signature.algorithm())? != self.scheme {
            return Err(QuantumError::Crypto(format!(
                "scheme tag {} does not match signature algorithm {}",
                self.scheme,
                signature.algorithm()
            )));
        }
        trusted.verify(context, data, &signature)?;
        Ok(())
    }

    /// `true` for a proof written by 0.1.6 (a keyless SHA-256 digest).
    #[must_use]
    pub fn is_legacy_v016(&self) -> bool {
        self.format_version == PROOF_FORMAT_LEGACY
    }

    /// Recomputes the 0.1.6 digest `SHA-256(data || scheme byte)` of a
    /// legacy proof. This shows only that `data` is the data the proof was
    /// computed over: anyone can compute such a proof, so it proves nothing
    /// about who made it. `false` for a signed proof.
    #[must_use]
    pub fn verify_legacy_v016(&self, data: &[u8]) -> bool {
        self.is_legacy_v016() && self.signature == legacy_digest(data, self.scheme)
    }

    /// The format version: 1 for a 0.1.6 digest, 2 for a signature.
    #[must_use]
    pub fn format_version(&self) -> u8 {
        self.format_version
    }

    /// A proof that verifies under no key: what the deprecated keyless
    /// `sign` returns when it cannot sign.
    pub(crate) fn unsigned(scheme: PostQuantumScheme) -> Self {
        Self {
            scheme,
            signature: Vec::new(),
            public_key: Vec::new(),
            format_version: PROOF_FORMAT_SIGNED,
        }
    }

    /// Signs with a freshly generated key (the deprecated keyless `sign`).
    pub(crate) fn sign_ephemeral(data: &[u8], scheme: PostQuantumScheme) -> Self {
        let algorithm = match scheme {
            PostQuantumScheme::Dilithium => SignatureAlgorithm::MlDsa65,
            PostQuantumScheme::SphincsPlus => SignatureAlgorithm::SlhDsaShake128f,
            PostQuantumScheme::Falcon | PostQuantumScheme::Kyber => {
                return Self::unsigned(scheme);
            }
        };
        SigningKey::generate(algorithm)
            .map_err(QuantumError::from)
            .and_then(|key| Self::sign_with_key(data, &key))
            .unwrap_or_else(|_| Self::unsigned(scheme))
    }
}

pub(crate) fn legacy_digest(data: &[u8], scheme: PostQuantumScheme) -> Vec<u8> {
    let mut buf = Vec::with_capacity(data.len() + 1);
    buf.extend_from_slice(data);
    buf.push(scheme as u8);
    legalis_crypto::hash::sha256(&buf).as_bytes().to_vec()
}

/// The length and head digest of an audit trail, kept by a verifier so
/// that a later copy of the trail can be checked for truncation.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AuditCheckpoint {
    /// The number of entries at the time of the checkpoint.
    pub entries: usize,
    /// The chain digest of the last of them.
    pub head: String,
}

/// The outcome of a successful audit-trail verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditTrailVerified {
    /// Entries verified.
    pub entries: usize,
    /// The chain digest of the last entry (`None` for an empty trail).
    pub head: Option<String>,
}

fn entry_record(index: usize, entry: &AuditEntry, scheme: PostQuantumScheme) -> serde_json::Value {
    serde_json::json!({
        "index": index,
        "timestamp": entry.timestamp,
        "action": entry.action,
        "data": legalis_crypto::encoding::hex_encode(&entry.data),
        "scheme": scheme.to_string(),
    })
}

impl QuantumAuditTrail {
    /// Appends an entry signed with `key`, time-stamped by `clock`.
    ///
    /// # Errors
    ///
    /// [`QuantumError::Backend`] (unsupported) for a Falcon trail;
    /// [`QuantumError::InvalidInput`] for a Kyber trail, a key of another
    /// scheme, a clock before 1970, or a trail whose last entry is an
    /// unchained 0.1.6 entry; [`QuantumError::Crypto`] when hashing or
    /// signing fails.
    pub fn record_signed(
        &mut self,
        action: &str,
        data: &[u8],
        key: &SigningKey,
        clock: &dyn Clock,
    ) -> Result<(), QuantumError> {
        self.record_signed_with(action, data, key, clock, &mut SystemRandom)
    }

    /// As [`QuantumAuditTrail::record_signed`], drawing the signing
    /// randomness from `rng`.
    ///
    /// # Errors
    ///
    /// As for [`QuantumAuditTrail::record_signed`].
    pub fn record_signed_with(
        &mut self,
        action: &str,
        data: &[u8],
        key: &SigningKey,
        clock: &dyn Clock,
        rng: &mut dyn SecureRandom,
    ) -> Result<(), QuantumError> {
        check_scheme_can_sign(self.scheme)?;
        let key_scheme = scheme_of(key.algorithm())?;
        if key_scheme != self.scheme {
            return Err(QuantumError::InvalidInput(format!(
                "a {key_scheme} key cannot sign a {} trail",
                self.scheme
            )));
        }
        let timestamp = u64::try_from(clock.unix_seconds()).map_err(|_| {
            QuantumError::InvalidInput("the clock is before the Unix epoch".to_string())
        })?;
        let mut entry = AuditEntry {
            timestamp,
            action: action.to_string(),
            data: data.to_vec(),
            proof: QuantumProof::unsigned(self.scheme),
            chain_digest: None,
        };
        let digest = self.link_for(&entry)?;
        entry.proof =
            QuantumProof::sign_in_context(digest.as_bytes(), key, rng, AUDIT_ENTRY_CONTEXT)?;
        entry.chain_digest = Some(digest);
        self.entries.push(entry);
        Ok(())
    }

    /// The chain digest the next entry would get.
    fn link_for(&self, entry: &AuditEntry) -> Result<String, QuantumError> {
        if self.format_version != TRAIL_FORMAT_CHAINED {
            return Err(QuantumError::InvalidInput(format!(
                "trail format {} (0.1.6) cannot be extended; start a new trail",
                self.format_version
            )));
        }
        let index = self.entries.len();
        let previous = match self.entries.last() {
            None => None,
            Some(last) => Some(last.chain_digest.clone().ok_or_else(|| {
                QuantumError::InvalidInput(
                    "the last entry is an unchained 0.1.6 entry; start a new trail".to_string(),
                )
            })?),
        };
        let record = entry_record(index, entry, self.scheme);
        let digest = legalis_crypto::chain::link_digest(
            HashAlgorithm::Sha3_256,
            AUDIT_CHAIN_DOMAIN,
            index as u64,
            previous.as_deref(),
            &record,
        )?;
        Ok(digest.to_string())
    }

    /// Appends an unsigned but chained entry (the deprecated `record`).
    pub(crate) fn record_unsigned(&mut self, action: &str, data: &[u8], timestamp: u64) {
        let mut entry = AuditEntry {
            timestamp,
            action: action.to_string(),
            data: data.to_vec(),
            proof: QuantumProof::unsigned(self.scheme),
            chain_digest: None,
        };
        entry.chain_digest = self.link_for(&entry).ok();
        self.entries.push(entry);
    }

    /// Checks the hash chain of every entry.
    fn verify_chain(&self) -> Result<Option<String>, QuantumError> {
        if self.format_version != TRAIL_FORMAT_CHAINED {
            return Err(QuantumError::AuditBroken {
                index: 0,
                reason: format!(
                    "trail format {} (0.1.6): entries are neither chained nor signed",
                    self.format_version
                ),
            });
        }
        let mut digests = Vec::with_capacity(self.entries.len());
        for (i, e) in self.entries.iter().enumerate() {
            digests.push(
                e.chain_digest
                    .clone()
                    .ok_or_else(|| QuantumError::AuditBroken {
                        index: i,
                        reason: "unchained 0.1.6 entry".to_string(),
                    })?,
            );
        }
        let records: Vec<serde_json::Value> = self
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| entry_record(i, e, self.scheme))
            .collect();
        let verifier = legalis_crypto::chain::ChainVerifier::new(AUDIT_CHAIN_DOMAIN)?;
        verifier
            .verify(records.iter().zip(&digests))
            .map_err(|e| match e {
                legalis_crypto::CryptoError::ChainBroken { index, reason } => {
                    QuantumError::AuditBroken {
                        index: usize::try_from(index).unwrap_or(usize::MAX),
                        reason: reason.into_owned(),
                    }
                }
                other => QuantumError::from(other),
            })?;
        Ok(digests.last().cloned())
    }

    /// Verifies the whole trail against `trusted`: the hash chain, and the
    /// signature of every entry under the trusted key.
    ///
    /// This shows that every entry present was written by the holder of
    /// the trusted key and that none was changed, inserted, removed from
    /// the middle or reordered. It cannot show that entries were not cut
    /// off the end; use [`QuantumAuditTrail::verify_against_checkpoint`].
    ///
    /// # Errors
    ///
    /// [`QuantumError::AuditBroken`] with the index of the first entry that
    /// fails.
    pub fn verify_with_key(&self, trusted: &PublicKey) -> Result<AuditTrailVerified, QuantumError> {
        let head = self.verify_chain()?;
        for (i, e) in self.entries.iter().enumerate() {
            let digest = e.chain_digest.as_deref().unwrap_or_default();
            e.proof
                .verify_in_context(digest.as_bytes(), trusted, AUDIT_ENTRY_CONTEXT)
                .map_err(|err| QuantumError::AuditBroken {
                    index: i,
                    reason: err.to_string(),
                })?;
        }
        Ok(AuditTrailVerified {
            entries: self.entries.len(),
            head,
        })
    }

    /// The checkpoint of the trail as it is now (`None` when empty or when
    /// the last entry is unchained).
    #[must_use]
    pub fn checkpoint(&self) -> Option<AuditCheckpoint> {
        let last = self.entries.last()?;
        Some(AuditCheckpoint {
            entries: self.entries.len(),
            head: last.chain_digest.clone()?,
        })
    }

    /// As [`QuantumAuditTrail::verify_with_key`], and also that the trail
    /// still contains the entries of `checkpoint` (it has at least that many
    /// entries and the entry at the checkpoint has the checkpoint's digest).
    ///
    /// # Errors
    ///
    /// As for [`QuantumAuditTrail::verify_with_key`];
    /// [`QuantumError::AuditBroken`] when the trail is shorter than the
    /// checkpoint or diverges from it.
    pub fn verify_against_checkpoint(
        &self,
        trusted: &PublicKey,
        checkpoint: &AuditCheckpoint,
    ) -> Result<AuditTrailVerified, QuantumError> {
        let verified = self.verify_with_key(trusted)?;
        if checkpoint.entries == 0 {
            return Ok(verified);
        }
        let at = checkpoint.entries - 1;
        match self.entries.get(at) {
            None => Err(QuantumError::AuditBroken {
                index: self.entries.len(),
                reason: format!(
                    "trail has {} entries, the checkpoint {}: entries were removed",
                    self.entries.len(),
                    checkpoint.entries
                ),
            }),
            Some(e) if e.chain_digest.as_deref() != Some(checkpoint.head.as_str()) => {
                Err(QuantumError::AuditBroken {
                    index: at,
                    reason: "entry differs from the checkpoint".to_string(),
                })
            }
            Some(_) => Ok(verified),
        }
    }

    /// Integrity of the hash chain only (the deprecated `verify_all`).
    pub(crate) fn chain_intact(&self) -> bool {
        self.verify_chain().is_ok()
    }

    /// The scheme of the trail.
    #[must_use]
    pub fn scheme(&self) -> PostQuantumScheme {
        self.scheme
    }

    /// The format version: 1 for a trail read from 0.1.6 data, 2 for a
    /// chained trail.
    #[must_use]
    pub fn format_version(&self) -> u8 {
        self.format_version
    }
}
