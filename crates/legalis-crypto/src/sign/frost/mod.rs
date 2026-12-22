//! FROST(Ed25519, SHA-512) threshold signatures (RFC 9591): **classical
//! only, opt-in** (feature `frost-ed25519`, off by default).
//!
//! `t` of `n` participants jointly produce one ordinary Ed25519 signature
//! of the group key; fewer than `t` cannot. The post-quantum default for
//! multi-party approval is [`super::quorum`]; use FROST only where a single
//! compact Ed25519 signature is required (for example by an external
//! verifier) and a classical security level is acceptable.
//!
//! # Protocol
//!
//! 1. **Key generation** by a trusted dealer: [`FrostGroup::generate`]
//!    returns the public [`FrostGroup`] and one [`FrostKeyShare`] per
//!    participant.
//! 2. **Round one**: each signer calls [`FrostKeyShare::commit`], keeps the
//!    secret [`FrostNonces`] and sends the [`FrostCommitment`] to the
//!    coordinator.
//! 3. The coordinator fixes a [`FrostSigningPackage`] (group, context,
//!    message, at least `t` commitments) and sends it to the signers.
//! 4. **Round two**: each signer calls [`FrostNonces::sign`], which consumes
//!    the nonces, checks that the package carries exactly the commitment
//!    made with them, and returns a [`FrostSignatureShare`].
//! 5. **Aggregation**: [`FrostSigningPackage::aggregate`] checks coverage,
//!    verifies every share, aggregates, and verifies the result. The output
//!    is a [`crate::sign::Signature`] (algorithm Ed25519, key id of
//!    [`FrostGroup::public_key`]) over the usual [`crate::sign`] transcript,
//!    so [`crate::sign::PublicKey::verify`] and
//!    [`crate::sign::TrustStore::verify_at`] accept it like any Ed25519
//!    signature.
//!
//! # Security model
//!
//! * **Classical only.** The aggregate is an Ed25519 signature: a quantum
//!   adversary running Shor's algorithm forges it. Quorum policies count
//!   such signatures only with
//!   [`super::quorum::QuorumPolicyBuilder::allow_classical`].
//! * **Trusted dealer.** Key generation sees the group secret; it must run
//!   on a trusted machine and the shares must reach the participants over
//!   confidential, authenticated channels. Distributed key generation is
//!   not provided (the backend has none).
//! * **Nonce safety.** Nonces are drawn fresh from the crate's random
//!   source for every round one, never serialised, not `Clone`, and consumed
//!   by round two, so the API cannot sign twice with one nonce pair.
//!   Signing also refuses a package whose commitment for this participant
//!   is not the one made with these nonces.
//! * **Robustness.** Every share is verified before aggregation and the
//!   aggregate is verified before it is returned; a misbehaving signer makes
//!   aggregation fail with a typed error rather than produce an invalid
//!   signature. Identifying and excluding the signer, then re-running with
//!   others, is the caller's decision.
//! * Group arithmetic is the constant-time `curve25519-dalek`; secret shares
//!   and nonces are zeroised on drop by the backend.
//!
//! # Encodings
//!
//! | Type | Magic |
//! |---|---|
//! | [`FrostGroup`] | `LGFG` |
//! | [`FrostKeyShare`] (secret) | `LGFS` |
//! | [`FrostCommitment`] | `LGFC` |
//! | [`FrostSignatureShare`] | `LGFZ` |
//!
//! All are versioned (`0x01`), length-checked, refuse trailing bytes and
//! never panic on arbitrary input. Nonces have no encoding by design.
//!
//! # Example
//!
//! ```
//! use legalis_crypto::sign::frost::{FrostGroup, FrostSigningPackage};
//!
//! let (group, keys) = FrostGroup::generate(2, 3)?;
//! let context = "legalis/registry/anchor/v1";
//! let message = b"root 7f3a...";
//!
//! // Round one, by participants 1 and 3.
//! let (n1, c1) = keys[0].commit()?;
//! let (n3, c3) = keys[2].commit()?;
//! let package = FrostSigningPackage::new(&group, context, message, vec![c1, c3])?;
//!
//! // Round two, then aggregation by the coordinator.
//! let shares = [n1.sign(&keys[0], &package)?, n3.sign(&keys[2], &package)?];
//! let signature = package.aggregate(&group, &shares)?;
//!
//! group.public_key().verify(context, message, &signature)?;
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

mod keys;
mod signing;

pub use keys::{
    FROST_FORMAT_VERSION, FROST_GROUP_MAGIC, FROST_KEY_SHARE_MAGIC, FrostGroup, FrostKeyShare,
    MAX_FROST_PARTICIPANTS,
};
pub use signing::{
    FROST_COMMITMENT_MAGIC, FROST_SIGNATURE_SHARE_MAGIC, FrostCommitment, FrostNonces,
    FrostSignatureShare, FrostSigningPackage,
};

#[cfg(test)]
pub(crate) use signing::aggregate_raw;

#[cfg(test)]
mod tests;
