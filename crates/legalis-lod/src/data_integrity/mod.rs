//! W3C Data Integrity proofs with the cryptosuite `eddsa-rdfc-2022`
//! (*Data Integrity EdDSA Cryptosuites v1.0*, section 3.2), for credentials
//! and presentations that other systems have to read.
//!
//! These functions work on JSON documents, because
//! [`VerifiableCredential`](crate::verifiable::VerifiableCredential) has no
//! members for a challenge or for anything beyond its own fields. A document
//! is read as JSON-LD, converted to RDF, canonicalized with RDFC-1.0, hashed
//! with SHA-256 and signed with Ed25519. The suite knows no other signature:
//! for signatures that also hold against quantum computers, use the format of
//! [`crate::credential_proof`].
//!
//! # What a signature covers
//!
//! JSON-LD drops members that no context defines, and RDF conversion drops
//! terms that are no IRI. Such a member could be added to a signed document
//! without breaking the signature. A document in which anything would be
//! dropped is refused here, both when signing and when verifying. Contexts
//! are never fetched: a document may name only those of a [`ContextSet`], and
//! may not define terms of its own.
//!
//! What is signed is the meaning, not the text. The same thing can be written
//! in several ways, so a [`DocumentVerifier`] refuses a document in which a
//! member that it reads, such as `validUntil`, is written otherwise than by
//! its name. These differences stay without effect on a signature:
//!
//! - the order of a JSON list and how often a value is in it, unless the list
//!   is written as `{"@list": [...]}`;
//! - whether a term is written by its name or as an IRI, for all members that
//!   the verifier does not read: compare claims by their meaning.
//!
//! Numbers with more digits than JSON-LD keeps are refused.
//!
//! # Whose key it is
//!
//! [`verify_proof`] checks a signature with a key you name.
//! [`DocumentVerifier`] also checks that the key belongs to the issuer or
//! holder, by a [`CredentialTrust`](crate::credential_proof::CredentialTrust).
//!
//! ```
//! use legalis_crypto::external::RawEd25519Signer;
//! use legalis_lod::credential_proof::CredentialTrust;
//! use legalis_lod::data_integrity::{ContextSet, DocumentVerifier, ProofOptions, add_proof};
//! use legalis_lod::did::DidKey;
//!
//! let signer = RawEd25519Signer::from_seed(&[7; 32]);
//! let issuer = DidKey::from_ed25519(&signer.public_key())?;
//! let mut trust = CredentialTrust::new();
//! let method = trust.authorize_did_key(&issuer)?;
//!
//! let credential = serde_json::json!({
//!     "@context": [
//!         "https://www.w3.org/ns/credentials/v2",
//!         "https://legalis.dev/credentials/v1",
//!     ],
//!     "type": ["VerifiableCredential"],
//!     "issuer": issuer.to_uri(),
//!     "credentialSubject": { "id": "https://justice.example/statute/1", "title": "Data Act" },
//! });
//! let contexts = ContextSet::standard();
//! let now = chrono::Utc::now();
//! let options = ProofOptions::assertion(&method).created(now);
//! let signed = add_proof(&credential, &options, &contexts, &signer)?;
//! let verified = DocumentVerifier::new(&trust, &contexts).verify_credential(&signed, now)?;
//! assert_eq!(verified.issuer, issuer.to_uri());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod contexts;
mod documents;
mod proof;
mod rdf;
#[cfg(test)]
mod tests;

pub use contexts::{
    CREDENTIALS_V1, CREDENTIALS_V2, ContextSet, DATA_INTEGRITY_V2, LEGALIS_CREDENTIALS_V1,
};
pub use documents::{DocumentVerifier, VerifiedCredential, VerifiedPresentationDocument};
pub use proof::{
    CRYPTOSUITE, Ed25519ProofSigner, PROOF_TYPE, ProofOptions, add_proof, verify_proof,
};
