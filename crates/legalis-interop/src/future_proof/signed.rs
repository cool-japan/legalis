//! Preservation archives that are signed as a whole, with standardized
//! post-quantum schemes, and read only with the keys the reader trusts.
//!
//! A [`SignedArchive`] is JSON with three members:
//!
//! ```text
//! { "schema": "legalis.signed-preservation-archive/v1",
//!   "archive": "<the JSON text of the PreservationArchive>",
//!   "signature": "<base64 of the encoded legalis_crypto Signature>" }
//! ```
//!
//! The signature is over the bytes of the text in `archive`, under the context
//! [`ARCHIVE_SIGNATURE_CONTEXT`], so that the manifest, the history and the
//! checksums are covered as well as the statutes, and no two readers can
//! disagree about what was signed. It names its algorithm and the id of the
//! key; the key itself is not in the document, because a key that comes with a
//! signature proves nothing. The text is parsed only after the signature was
//! verified.
//!
//! The dates in an archive are the claims of the signer, not evidence of time.
//!
//! ```
//! use legalis_crypto::sign::{SignatureAlgorithm, SigningKey};
//! use legalis_interop::future_proof::archive::{ArchivalStrategy, PreservationArchive};
//! use legalis_interop::future_proof::signed::SignedArchive;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let key = SigningKey::generate(SignatureAlgorithm::default())?; // Ed25519 + ML-DSA-65
//! let archive = PreservationArchive::build(&[], &ArchivalStrategy::standard())?;
//! let document = SignedArchive::sign(&archive, &key)?.to_json()?;
//!
//! let verified = SignedArchive::from_json(&document)?.verify(key.public_key())?;
//! assert_eq!(verified.archive(), &archive);
//! assert_eq!(verified.signer(), key.key_id());
//! # Ok(())
//! # }
//! ```

use super::agility::{AlgorithmRegistry, SignatureScheme};
use super::archive::{
    ArchivalStrategy, PreservationArchive, PreservationArchiveImporter, has_schema, unrepresented,
    whole_report,
};
use super::hash_sig::MerklePublicKey;
use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropError, InteropResult, LegalFormat,
};
use legalis_core::Statute;
use legalis_core::clock::{Clock, SystemClock};
use legalis_crypto::encoding::{base64_decode, base64_encode};
use legalis_crypto::kem::{self, Decapsulator, RecipientPublicKey, SealedBox};
use legalis_crypto::sign::{
    PublicKeyId, Signature, SignatureAlgorithm, Signer, TrustStore, Verifier,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::SystemTime;

/// Schema identifier of a [`SignedArchive`].
pub const SIGNED_SCHEMA: &str = "legalis.signed-preservation-archive/v1";

/// The context of the signature of a [`SignedArchive`]; used for nothing else.
pub const ARCHIVE_SIGNATURE_CONTEXT: &str = "legalis/interop/preservation-archive/v1";

/// What a [`SignedArchive`] is bound to when it is encrypted.
const SEALED_ARCHIVE: &[u8] = b"legalis/interop/sealed-archive/v1";

/// A [`PreservationArchive`] with a signature over all of it. See the
/// [module documentation](self).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedArchive {
    schema: String,
    archive: String,
    signature: String,
}

/// An archive whose signature was verified with a trusted key.
#[derive(Debug, Clone, PartialEq)]
pub struct VerifiedArchive {
    archive: PreservationArchive,
    signer: PublicKeyId,
    algorithm: SignatureAlgorithm,
}

impl VerifiedArchive {
    /// The archive.
    #[must_use]
    pub fn archive(&self) -> &PreservationArchive {
        &self.archive
    }

    /// The archive, by value.
    #[must_use]
    pub fn into_archive(self) -> PreservationArchive {
        self.archive
    }

    /// The trusted key that made the signature.
    #[must_use]
    pub fn signer(&self) -> PublicKeyId {
        self.signer
    }

    /// The algorithm of the signature.
    #[must_use]
    pub fn algorithm(&self) -> SignatureAlgorithm {
        self.algorithm
    }
}

fn refused(what: impl std::fmt::Display) -> InteropError {
    InteropError::ValidationError(format!("the signed archive is not accepted: {what}"))
}

/// An archive for decades is not signed with, or believed for, a signature
/// that a quantum computer can forge.
fn post_quantum(algorithm: SignatureAlgorithm) -> InteropResult<()> {
    if algorithm.is_post_quantum() {
        return Ok(());
    }
    Err(InteropError::UnsupportedFeature(format!(
        "'{algorithm}' is not quantum-resistant; preservation archives are signed with \
         '{}' or another post-quantum algorithm",
        SignatureAlgorithm::default()
    )))
}

fn check_fixity(archive: &PreservationArchive) -> InteropResult<()> {
    if archive.verify_fixity()?.is_valid() {
        Ok(())
    } else {
        Err(refused("the payload does not match its checksums"))
    }
}

impl SignedArchive {
    /// Signs `archive`. `signer` is a
    /// [`SigningKey`](legalis_crypto::sign::SigningKey) or a key in a key
    /// store.
    ///
    /// # Errors
    ///
    /// [`InteropError::UnsupportedFeature`] for an algorithm that is not
    /// post-quantum; [`InteropError::ValidationError`] when the checksums of
    /// the archive do not verify or the signer fails.
    pub fn sign(archive: &PreservationArchive, signer: &dyn Signer) -> InteropResult<Self> {
        post_quantum(signer.algorithm())?;
        check_fixity(archive)?;
        let text = archive.to_json()?;
        let signature = signer
            .sign(ARCHIVE_SIGNATURE_CONTEXT, text.as_bytes())
            .map_err(|e| InteropError::ValidationError(format!("signing failed: {e}")))?;
        Ok(Self {
            schema: SIGNED_SCHEMA.to_string(),
            archive: text,
            signature: base64_encode(&signature.to_bytes()),
        })
    }

    /// The archive, if a key that `trusted` accepts signed it. `trusted` is a
    /// [`PublicKey`](legalis_crypto::sign::PublicKey) or a trust store at a
    /// time ([`TrustStore::at`]).
    ///
    /// # Errors
    ///
    /// [`InteropError::ValidationError`] when the signature does not verify,
    /// the key is not trusted, not valid at the time or revoked, or the
    /// checksums do not verify; [`InteropError::UnsupportedFeature`] for an
    /// algorithm that is not post-quantum; [`InteropError::ParseError`] for a
    /// malformed document.
    pub fn verify(&self, trusted: &dyn Verifier) -> InteropResult<VerifiedArchive> {
        let signature = self.signature()?;
        post_quantum(signature.algorithm())?;
        let signer = trusted
            .verify(
                ARCHIVE_SIGNATURE_CONTEXT,
                self.archive.as_bytes(),
                &signature,
            )
            .map_err(refused)?;
        let archive = PreservationArchive::from_json(&self.archive)?;
        check_fixity(&archive)?;
        Ok(VerifiedArchive {
            archive,
            signer,
            algorithm: signature.algorithm(),
        })
    }

    fn signature(&self) -> InteropResult<Signature> {
        let malformed = |e: legalis_crypto::CryptoError| {
            InteropError::ParseError(format!("the signature of the archive is malformed: {e}"))
        };
        let bytes = base64_decode(&self.signature).map_err(malformed)?;
        Signature::from_bytes(&bytes).map_err(malformed)
    }

    /// The key the signature claims to be made with, to look it up.
    ///
    /// # Errors
    ///
    /// [`InteropError::ParseError`] for a malformed signature.
    pub fn key_id(&self) -> InteropResult<PublicKeyId> {
        Ok(self.signature()?.key_id())
    }

    /// The algorithm the signature claims to be of.
    ///
    /// # Errors
    ///
    /// [`InteropError::ParseError`] for a malformed signature.
    pub fn algorithm(&self) -> InteropResult<SignatureAlgorithm> {
        Ok(self.signature()?.algorithm())
    }

    /// The archive without any check of the signature: anybody can have
    /// written it.
    ///
    /// # Errors
    ///
    /// [`InteropError::ParseError`] when it is not an archive.
    pub fn unverified_archive(&self) -> InteropResult<PreservationArchive> {
        PreservationArchive::from_json(&self.archive)
    }

    /// Whether the signature and all that protects the archive in it are of
    /// algorithms that are quantum-resistant per `registry`. Says nothing
    /// about whether the signature is genuine.
    ///
    /// # Errors
    ///
    /// [`InteropError::ParseError`] for a malformed document.
    pub fn is_quantum_resistant(&self, registry: &AlgorithmRegistry) -> InteropResult<bool> {
        Ok(registry.is_quantum_resistant(self.algorithm()?.name())
            && self.unverified_archive()?.is_quantum_resistant(registry))
    }

    /// Serialises to JSON.
    ///
    /// # Errors
    ///
    /// [`InteropError::SerializationError`], which does not happen for text.
    pub fn to_json(&self) -> InteropResult<String> {
        serde_json::to_string_pretty(self)
            .map_err(|e| InteropError::SerializationError(format!("signed archive: {e}")))
    }

    /// Parses JSON. Nothing is verified; see [`Self::verify`].
    ///
    /// # Errors
    ///
    /// [`InteropError::ParseError`] for another document or version.
    pub fn from_json(source: &str) -> InteropResult<Self> {
        let signed: Self = serde_json::from_str(source)
            .map_err(|e| InteropError::ParseError(format!("not a signed archive: {e}")))?;
        if signed.schema != SIGNED_SCHEMA {
            return Err(InteropError::ParseError(format!(
                "not a signed archive of version 1: '{}'",
                crate::condition_expr::excerpt(&signed.schema)
            )));
        }
        Ok(signed)
    }

    /// Encrypts the document so that only the holder of the key of
    /// `recipient` reads it ([`legalis_crypto::kem::seal`]; by default X25519 +
    /// ML-KEM-768). The result is an encoded [`SealedBox`]. Whoever encrypted
    /// it is not known; the signature inside says who made the archive.
    ///
    /// # Errors
    ///
    /// [`InteropError::UnsupportedFeature`] for a key that is not
    /// post-quantum: what is recorded today could be read later.
    /// [`InteropError::ValidationError`] when the encryption fails.
    pub fn seal_to(&self, recipient: &RecipientPublicKey) -> InteropResult<Vec<u8>> {
        let algorithm = recipient.algorithm();
        if !algorithm.is_post_quantum() {
            return Err(InteropError::UnsupportedFeature(format!(
                "'{algorithm}' is not quantum-resistant; archives are encrypted with '{}'",
                kem::KemAlgorithm::default()
            )));
        }
        kem::seal(recipient, self.to_json()?.as_bytes(), SEALED_ARCHIVE)
            .map(|sealed| sealed.to_bytes())
            .map_err(|e| InteropError::ValidationError(format!("encryption failed: {e}")))
    }

    /// Decrypts what [`Self::seal_to`] returned. Verify the result.
    ///
    /// # Errors
    ///
    /// [`InteropError::ValidationError`] when the box is for another key or
    /// was changed; [`InteropError::ParseError`] when it is no box or holds
    /// no signed archive.
    pub fn open_sealed(recipient: &dyn Decapsulator, sealed: &[u8]) -> InteropResult<Self> {
        let sealed = SealedBox::from_bytes(sealed)
            .map_err(|e| InteropError::ParseError(format!("not an encrypted archive: {e}")))?;
        let text = kem::open(recipient, &sealed, SEALED_ARCHIVE)
            .map_err(|e| InteropError::ValidationError(format!("decryption failed: {e}")))?;
        let text = std::str::from_utf8(&text)
            .map_err(|e| InteropError::ParseError(format!("not a signed archive: {e}")))?;
        Self::from_json(text)
    }
}

/// Writes [`SignedArchive`] documents.
#[derive(Clone)]
pub struct SignedArchiveExporter {
    strategy: ArchivalStrategy,
    signer: Arc<dyn Signer>,
}

impl std::fmt::Debug for SignedArchiveExporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignedArchiveExporter")
            .field("strategy", &self.strategy)
            .field("key_id", &self.signer.key_id())
            .finish()
    }
}

impl SignedArchiveExporter {
    /// An exporter that signs with `signer`, with the checksums of
    /// [`ArchivalStrategy::maximum_security`].
    pub fn new(signer: Arc<dyn Signer>) -> Self {
        Self {
            strategy: ArchivalStrategy {
                signature_scheme: None,
                ..ArchivalStrategy::maximum_security()
            },
            signer,
        }
    }

    /// Sets the archival strategy. Its signature scheme has to be the one of
    /// the signer, or none.
    #[must_use]
    pub fn with_strategy(mut self, strategy: ArchivalStrategy) -> Self {
        self.strategy = strategy;
        self
    }
}

impl FormatExporter for SignedArchiveExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::PreservationArchive
    }

    /// The signed archive as JSON. It holds the statutes whole.
    ///
    /// # Errors
    ///
    /// Errors of [`PreservationArchive::build`] and [`SignedArchive::sign`], and
    /// [`InteropError::UnsupportedFeature`] when the strategy asks for
    /// another scheme than that of the signer.
    fn export(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        if let Some(scheme) = self.strategy.signature_scheme
            && scheme.algorithm() != Some(self.signer.algorithm())
        {
            return Err(InteropError::UnsupportedFeature(format!(
                "the strategy asks for a signature of '{}', and the key is one of '{}'",
                scheme.canonical_id(),
                self.signer.algorithm()
            )));
        }
        let archive = PreservationArchive::build(statutes, &self.strategy)?;
        let signed = SignedArchive::sign(&archive, self.signer.as_ref())?;
        Ok((signed.to_json()?, whole_report(statutes)))
    }

    fn can_represent(&self, statute: &Statute) -> Vec<String> {
        unrepresented(statute)
    }
}

/// Reads archives of signers that are trusted, and no others.
///
/// A [`SignedArchive`] needs a signature of a key in the trust store that is
/// valid at the time of the clock. A [`PreservationArchive`] with a hash-based
/// signature needs one of the trusted Merkle keys; that signature covers the
/// statutes, not the manifest and the history. Everything else, an unsigned
/// archive included, is an error.
#[derive(Debug, Clone)]
pub struct VerifyingArchiveImporter {
    keys: TrustStore,
    merkle_keys: Vec<MerklePublicKey>,
    clock: Arc<dyn Clock>,
}

impl VerifyingArchiveImporter {
    /// An importer that trusts `keys` for signed archives.
    pub fn new(keys: TrustStore) -> Self {
        Self {
            keys,
            merkle_keys: Vec::new(),
            clock: Arc::new(SystemClock),
        }
    }

    /// Trusts `key` for archives with a hash-based signature.
    #[must_use]
    pub fn trust_merkle_key(mut self, key: MerklePublicKey) -> Self {
        self.merkle_keys.push(key);
        self
    }

    /// The clock for the validity of the keys.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The archive in `source`, verified.
    ///
    /// # Errors
    ///
    /// As [`SignedArchive::verify`]; [`InteropError::ValidationError`] also
    /// for an archive that is not signed, or by no trusted Merkle key.
    pub fn read(&self, source: &str) -> InteropResult<PreservationArchive> {
        if has_schema(source, SIGNED_SCHEMA) {
            let now = SystemTime::from(self.clock.now());
            let verified = SignedArchive::from_json(source)?.verify(&self.keys.at(now))?;
            return Ok(verified.into_archive());
        }
        let archive = PreservationArchive::from_json(source)?;
        for key in &self.merkle_keys {
            if archive.verify_signature_with(key)? {
                check_fixity(&archive)?;
                return Ok(archive);
            }
        }
        Err(refused(if archive.is_signed() {
            format!(
                "its signature of the scheme '{}' is not of a trusted key",
                SignatureScheme::HashMerkleLamportSha256.canonical_id()
            )
        } else {
            "it is not signed".to_string()
        }))
    }
}

impl FormatImporter for VerifyingArchiveImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::PreservationArchive
    }

    /// The statutes of [`Self::read`].
    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let statutes = self.read(source)?.to_statutes();
        let mut report =
            ConversionReport::new(LegalFormat::PreservationArchive, LegalFormat::Legalis);
        report.statutes_converted = statutes.len();
        Ok((statutes, report))
    }

    /// Whether `source` looks like an archive; nothing is verified.
    fn validate(&self, source: &str) -> bool {
        PreservationArchiveImporter::new().validate(source)
    }
}

#[cfg(test)]
mod tests;
