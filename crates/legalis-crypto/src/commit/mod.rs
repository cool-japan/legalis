//! Salted hash commitments and selective disclosure of signed records.
//!
//! * [`commit`] / [`Commitment::verify`]: commit to a byte string now,
//!   reveal it later. The commitment is a SHA-256 transcript over the
//!   caller's context, a 256-bit random salt and the value.
//! * [`RecordBuilder`] → [`CommittedRecord`] → [`SignedRecord`]: an issuer
//!   commits to every named field of a record separately, builds an
//!   RFC 6962 Merkle tree over the field commitments and signs its root
//!   ([`SignedRecordRoot`]) with any [`crate::sign::Signer`] (hybrid
//!   post-quantum by default).
//! * [`SignedRecord::disclose`] → [`Disclosure`] →
//!   [`Disclosure::verify`]: the holder reveals chosen fields with their
//!   salts and inclusion proofs; a verifier checks them against the signed
//!   root through a [`crate::sign::TrustStore`] without learning anything
//!   about the other fields except their number.
//!
//! # Security model
//!
//! **What a verified disclosure means.** The key reported by
//! [`VerifiedDisclosure::issuer`], trusted at the given time, signed a root
//! that commits, at position `i`, to exactly the name and value shown. The
//! field commitment binds the record context, the index, the name, the
//! salt and the value, so a disclosed field cannot be renamed, moved to
//! another position, given another value, or carried over to another
//! record or another kind of record; the signed root binds the number of
//! fields together with the Merkle root (Merkle proofs alone do not bind
//! the tree size).
//!
//! **Assumptions.** Binding rests on the collision resistance of SHA-256
//! (also for the Merkle tree) and on the unforgeability of the issuer's
//! signature. Hiding rests on SHA-256 behaving as a random oracle: with a
//! uniformly random 256-bit salt per field, a commitment reveals nothing
//! about a low-entropy value (a yes/no flag, an age) that could be found by
//! trying candidates. Both properties are believed to hold against quantum
//! adversaries (only generic Grover/BHT speed-ups apply), and the root
//! signature is the hybrid Ed25519 + ML-DSA-65 by default, so this module
//! is a post-quantum-safe way to disclose attributes.
//!
//! **What it does NOT do.**
//!
//! * Disclosures are **linkable**: every disclosure of one record carries
//!   the same signed root, so two verifiers can tell they saw the same
//!   record. Unlinkable presentations need the zero-knowledge credentials
//!   of [`crate::zk`] (which are not post-quantum sound).
//! * A disclosure reveals the number of fields of the record and the
//!   positions of the disclosed ones.
//! * It proves what the issuer signed, not that it is true, and not that
//!   the presenter is the subject of the record: bind the holder separately
//!   (for example by a field naming the holder's key and a signature by
//!   that key over a verifier nonce).
//! * There is no revocation of individual records; issuer keys are revoked
//!   in the trust store.
//! * Hashing and comparison of public data are not constant time; secret
//!   values and salts are zeroised on drop where this crate holds them.
//!
//! # Encodings
//!
//! | Type | Magic | Notes |
//! |---|---|---|
//! | [`Opening`] (secret) | `LGCO` | salt, value |
//! | [`SignedRecordRoot`] | `LGCR` | context, field count, Merkle root, signature |
//! | [`SignedRecord`] (secret) | `LGCH` | signed root, names, salts, values |
//! | [`Disclosure`] | `LGCD` | signed root, revealed fields with salts and paths |
//!
//! All start with the magic and version `0x01`, are length-checked, refuse
//! trailing bytes and never panic on arbitrary input. [`Commitment`] is 64
//! lowercase hex digits.
//!
//! # Example
//!
//! ```
//! use std::time::SystemTime;
//! use legalis_crypto::commit::{Disclosure, RecordBuilder};
//! use legalis_crypto::sign::{SignatureAlgorithm, SigningKey, TrustStore, Validity};
//!
//! let registrar = SigningKey::generate(SignatureAlgorithm::default())?;
//! let mut trust = TrustStore::new();
//! trust.insert(registrar.public_key().clone(), Validity::unbounded())?;
//!
//! // The registrar commits to a resident record and signs its root.
//! let record = RecordBuilder::new("legalis/registry/resident/v1")?
//!     .field("name", b"Taro Suzuki")?
//!     .field("birth_year", b"1990")?
//!     .field("municipality", b"Sapporo")?
//!     .build()?
//!     .sign(&registrar)?;
//!
//! // The resident shows only the municipality.
//! let text = record.disclose(&["municipality"])?.to_string();
//! let disclosure: Disclosure = text.parse()?;
//! let seen = disclosure.verify(&trust, SystemTime::now(), "legalis/registry/resident/v1")?;
//! assert_eq!(seen.get("municipality"), Some(&b"Sapporo"[..]));
//! assert_eq!(seen.get("name"), None);
//! assert_eq!(seen.field_count(), 3);
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

mod disclosure;
mod hash;
mod record;

pub use disclosure::{DISCLOSURE_MAGIC, DisclosedField, Disclosure, VerifiedDisclosure};
pub(crate) use hash::commitment_digest;
pub use hash::{
    COMMIT_FORMAT_VERSION, Commitment, HASH_COMMITMENT_DOMAIN, MAX_COMMITTED_VALUE_LEN,
    OPENING_MAGIC, Opening, SALT_LEN, commit, commit_with,
};
pub use record::{
    CommittedRecord, FIELD_COMMITMENT_DOMAIN, MAX_FIELD_NAME_LEN, MAX_RECORD_FIELDS,
    RECORD_ROOT_CONTEXT, RECORD_ROOT_MAGIC, RecordBuilder, SIGNED_RECORD_MAGIC, SignedRecord,
    SignedRecordRoot,
};

#[cfg(test)]
mod tests;
