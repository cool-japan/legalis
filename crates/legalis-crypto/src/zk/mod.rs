//! Zero-knowledge proofs for statute predicates.
//!
//! A statute asks questions about a person: *is the applicant at least 18,
//! resident in the prefecture, with an income below the threshold?* This
//! module lets the applicant answer "yes" in a way a third party can check,
//! without showing the age, the address or the income.
//!
//! # The pieces
//!
//! | Layer | Items | What it does |
//! |---|---|---|
//! | Values | [`AttributeValue`], [`AttributeKind`] | integers, amounts, booleans, dates, text |
//! | Commitments | [`commit`], [`Commitment`], [`Opening`] | hide a value in 32 bytes; the opening is the holder's secret |
//! | Named attributes | [`Witness`], [`CommittedAttributes`] | the holder's openings; the public commitments |
//! | Statements | [`Predicate`], [`ProofContext`], [`Statement`] | the condition, and what the proof is for |
//! | Proofs | [`prove`], [`verify`], [`Proof`] | the proof itself |
//! | Issuer flow | [`Credential`], [`SignedCommitments`], [`Presentation`] | an authority vouches for the committed values |
//! | Building blocks | [`sigma`], [`range`] | the protocols underneath, usable on bare commitments |
//!
//! # Example
//!
//! ```
//! use std::time::{Duration, SystemTime};
//! use legalis_crypto::sign::{SigningKey, TrustStore, Validity};
//! use legalis_crypto::zk::{
//!     AttributeValue, Credential, CredentialHeader, CredentialId, Predicate, ProofContext,
//!     Statement, Witness,
//! };
//!
//! // 1. The municipal office attests the applicant's attributes.
//! let office = SigningKey::generate(Default::default())?; // Ed25519 + ML-DSA-65
//! let mut attributes = Witness::new();
//! attributes.commit("age", 34u64)?;
//! attributes.commit("prefecture", "Tokyo")?;
//! attributes.commit("income", AttributeValue::Amount { minor_units: 2_400_000, scale: 0 })?;
//! let now = SystemTime::now();
//! let credential = Credential::issue(
//!     &office,
//!     CredentialHeader::new(
//!         CredentialId::new("resident-2026-000017")?,
//!         now,
//!         now + Duration::from_secs(365 * 86_400),
//!     )?,
//!     attributes,
//! )?;
//!
//! // 2. The benefits agency states the condition and sends a fresh nonce.
//! let nonce: [u8; 32] = legalis_crypto::rand::random_array()?;
//! let statement = Statement::new(
//!     Predicate::at_least("age", 18u64)
//!         .and(Predicate::is_in("prefecture", ["Tokyo", "Kanagawa"]))
//!         .and(Predicate::less_than(
//!             "income",
//!             AttributeValue::Amount { minor_units: 3_000_000, scale: 0 },
//!         )),
//!     ProofContext::new("legalis/example/housing-benefit/v1", "JP-HOUSING-ACT-12")?
//!         .with_nonce(nonce)?,
//! )?;
//!
//! // 3. The applicant proves it. Age, prefecture and income stay private.
//! let presentation = credential.present(&statement)?;
//!
//! // 4. The agency checks the proof against the issuers it trusts.
//! let mut trust = TrustStore::new();
//! trust.insert(office.public_key().clone(), Validity::unbounded())?;
//! let verified = presentation.verify(&trust, SystemTime::now(), &statement)?;
//! assert_eq!(verified.issuer(), office.public_key().key_id());
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```
//!
//! Without an issuer, [`prove`] and [`verify`] work on commitments alone;
//! see their examples.
//!
//! # Security model
//!
//! Written for the person who has to decide whether a verified proof can
//! be relied on.
//!
//! ## What a verified proof means
//!
//! [`verify`] returning `Ok(())` means: *whoever made this proof knew, for
//! every attribute the statement names, a value and a blinding factor that
//! open the given commitment, and those values satisfy the predicate; and
//! the proof was made for this context* (this purpose, this statute or
//! record, and, if the context has a nonce, after the nonce was chosen).
//!
//! It does **not** mean that the values are true. A commitment is only a
//! sealed envelope; anyone can seal any number. That the envelope contains
//! the applicant's real age is the *issuer's* statement, made by signing
//! the commitments. [`Presentation::verify`] checks both: the issuer's
//! signature (against a [`crate::sign::TrustStore`], at a given time, with
//! expiry) and the proof. A verified presentation therefore means: *an
//! issuer I trust attested attributes that satisfy my statement, and the
//! party in front of me holds the secret openings of that attestation.*
//!
//! Nor does it identify the prover. Whoever holds a [`Credential`] can
//! present it; protect it like a private key. A statement proven without a
//! verifier nonce can be shown again by anyone who has seen it.
//!
//! ## What is hidden, what is not
//!
//! Hidden: every attribute value, including which branch of an "or" holds
//! and which element of a set matched. Two proofs of the same statement
//! from the same attributes have the same length and are otherwise
//! unrelated random strings.
//!
//! Not hidden: the statement itself (the conditions and their constants);
//! the commitments; the kind of each attribute; in a presentation also the
//! credential identifier, its validity period, the issuer, and the *names*
//! of all attributes of the credential, whether the statement uses them or
//! not.
//!
//! **Linkability.** The commitments are fixed when the credential is
//! issued, and every presentation shows them. Two verifiers who compare
//! notes can tell that the same credential was shown to both, and the
//! issuer can recognise it. The proofs do not make the holder anonymous;
//! they keep the attribute values private. Where that is not enough, issue
//! several credentials with fresh commitments and use each once.
//! Re-randomising the commitments at each presentation is deliberately not
//! offered: the issuer's signature is over the commitments, and proving
//! "I hold a signature on commitments I will not show" needs either a
//! signature scheme built for it (pairing-based: BBS+, CL, PS) or a
//! general-purpose proof system. Neither is in this crate, and a
//! look-alike would be unsound.
//!
//! **Low-entropy text.** A text attribute is hashed before it is
//! committed, and the commitment is blinded, so a commitment alone reveals
//! nothing. An [`Opening`], however, contains the value: never publish
//! openings.
//!
//! ## Assumptions
//!
//! *Soundness* (no proof of a false statement) rests on two assumptions:
//!
//! 1. computing discrete logarithms in the ristretto255 group is
//!    infeasible (the 128-bit security level of Curve25519);
//! 2. SHA-512 behaves like a random oracle (the Fiat-Shamir heuristic that
//!    turns the interactive protocols into non-interactive proofs).
//!
//! *Zero-knowledge* (a proof reveals nothing beyond the statement) needs
//! only the second. Commitments hide their values unconditionally: no
//! amount of computing power opens them.
//!
//! **Not post-quantum.** A large quantum computer breaks assumption 1.
//! What follows from that is precise:
//!
//! * *Privacy survives.* Values committed and proofs made today stay
//!   hidden against a future quantum adversary.
//! * *Soundness does not.* Such an adversary can open a commitment to any
//!   value and so prove false statements. A proof made today cannot serve
//!   as evidence at a time when quantum computers of that size exist.
//!
//! The issuer's signature is hybrid (Ed25519 and ML-DSA-65) by default, so
//! the attestation of the commitments does not share this weakness; the
//! proofs about them do. No standardised post-quantum replacement with
//! comparable proof sizes exists; this crate offers none and does not
//! pretend to.
//!
//! ## Side channels
//!
//! Secret values, blinding factors and nonces are combined with the group
//! through constant-time operations, kept in zeroising memory and never
//! printed. Two things are not constant-time and cannot be:
//!
//! * whether [`prove`] succeeds or refuses is the truth of the statement;
//! * inside an "or" (including set membership), the prover computes the
//!   real branch and simulates the others. The group operations have the
//!   same shape for both, but which witness is read depends on the secret.
//!   An attacker who can measure the prover's memory access pattern or
//!   fine-grained timing may learn which branch held. Do not prove on a
//!   machine shared with the adversary.
//!
//! Verification handles only public data and is variable-time.
//!
//! Every nonce is derived from fresh system randomness *and* the statement
//! *and* the secrets, so a random number generator that repeats does not
//! leak the witness.
//!
//! ## Limits
//!
//! * Integers are 64-bit (unsigned, signed, amounts with a fixed scale,
//!   dates as day numbers). Comparisons are exact at every boundary,
//!   including the ends of the 64-bit range; nothing wraps around.
//! * Text and booleans support equality and set membership only.
//! * A statement holds at most [`MAX_PREDICATE_NODES`] conditions and
//!   connectives, at most 32 comparisons with a bound (21 between two
//!   attributes), sets of at most [`MAX_SET_SIZE`] values and, counting
//!   every value of a set as one condition, 4096 conditions in all. A
//!   verifier refuses a larger statement before it does any work.
//! * Set membership costs 64 bytes of proof per value of the set.
//! * Arithmetic between attributes (`a + b < c`), pattern matching,
//!   comparisons between amounts of different scales and anything else
//!   outside the table in [`Predicate`] is refused with
//!   [`crate::CryptoError::Unsupported`], naming the construct.
//! * **Not provided:** general-purpose proof systems (Groth16, PLONK,
//!   STARKs) and with them arbitrary circuits; anonymous (unlinkable)
//!   credentials; per-credential revocation (revoke the issuer's key in
//!   the trust store, or keep your own list of withdrawn
//!   [`CredentialId`]s); batch verification of several proofs.
//!
//! # Protocols
//!
//! * Commitments: Pedersen, `C = value * G + blinding * H` in
//!   ristretto255 (RFC 9496). `G`, `H` and all other generators are
//!   derived by hashing fixed strings to the group.
//! * Equality, inequality, membership, knowledge: sigma protocols,
//!   composed with AND and OR (Cramer, Damgard, Schoenmakers), made
//!   non-interactive with the strong Fiat-Shamir transformation. See
//!   [`sigma`].
//! * Comparisons: Bulletproofs range proofs (logarithmic size, no trusted
//!   setup), aggregated over all comparisons of a statement, implemented
//!   in this crate and cross-checked against an independent
//!   bit-decomposition proof. See [`range`].
//!
//! Every proof hashes, before any challenge is drawn: the protocol name
//! and version, the domain under which the generators were derived, the
//! [`ProofContext`], the complete statement, every commitment involved and
//! every message of the prover so far, each item with its label and
//! length. There is one transcript construction for all protocols: the
//! crate's [`crate::hash::Transcript`] with SHA-512.
//!
//! # Encodings
//!
//! Every encoding starts with four magic bytes and a version byte and is
//! parsed strictly: canonical group elements and scalars only, every count
//! bounded before anything is allocated, no trailing bytes. The public
//! ones have an unpadded base64url text form used by `Display`, `FromStr`
//! and serde ([`Commitment`], 32 bytes without a header, is written as 64
//! hexadecimal digits). The secret ones have no text form and no serde:
//! they are written with `to_secret_bytes` and read with
//! `from_secret_bytes` only.
//!
//! | Type | Magic | Secret |
//! |---|---|---|
//! | [`Opening`] | `LGZO` | yes |
//! | [`CommittedAttributes`] | `LGZA` | |
//! | [`Statement`] | `LGZS` | |
//! | [`Proof`] | `LGZP` | |
//! | [`SignedCommitments`] | `LGZC` | |
//! | [`Credential`] | `LGZH` | yes |
//! | [`Presentation`] | `LGZV` | |
//! | [`sigma::SigmaProof`] | `LGZG` | |
//! | [`range::RangeProof`] | `LGZR` | |
//! | [`range::BitRangeProof`] | `LGZB` | |

mod attributes;
mod commitment;
mod context;
mod credential;
mod group;
mod plan;
mod predicate;
mod proof;
pub mod range;
pub mod sigma;
mod statement;
mod transcript;
mod value;

pub use attributes::{ATTRIBUTES_MAGIC, CommittedAttributes, MAX_ATTRIBUTES, Witness};
pub use commitment::{Commitment, OPENING_MAGIC, Opening, ZK_FORMAT_VERSION, commit, commit_with};
pub use context::{MAX_CONTEXT_SUBJECT_LEN, MAX_NONCE_LEN, MIN_NONCE_LEN, ProofContext};
pub use credential::{
    CREDENTIAL_CONTEXT, CREDENTIAL_MAGIC, Credential, CredentialHeader, CredentialId,
    MAX_CREDENTIAL_ID_LEN, PRESENTATION_MAGIC, Presentation, SIGNED_COMMITMENTS_MAGIC,
    SignedCommitments, VerifiedPresentation,
};
pub use predicate::{Comparison, MAX_PREDICATE_DEPTH, MAX_PREDICATE_NODES, Predicate};
pub use proof::{PROOF_MAGIC, Proof, prove, prove_with, verify};
pub use statement::{STATEMENT_MAGIC, Statement};
pub use value::{
    AttributeKind, AttributeValue, MAX_AMOUNT_SCALE, MAX_ATTRIBUTE_NAME_LEN, MAX_SET_SIZE,
    MAX_TEXT_LEN,
};

#[cfg(test)]
mod tests;
