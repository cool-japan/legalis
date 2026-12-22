//! The issuer flow: an authority attests attributes by signing commitments
//! to them; the holder later proves statements about them.

mod presentation;

use std::fmt;
use std::str::FromStr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};
use zeroize::Zeroizing;

use super::attributes::{CommittedAttributes, Witness};
use super::commitment::ZK_FORMAT_VERSION;
use super::proof::{ProverMode, prove_internal};
use super::statement::Statement;
use crate::codec::{Reader, base64url_text_impls, put_bytes_u32};
use crate::error::{CryptoError, Result};
use crate::rand::{SecureRandom, SystemRandom};
use crate::secret::SecretBytes;
use crate::sign::{PublicKeyId, Signature, Signer, TrustStore};

pub use presentation::{PRESENTATION_MAGIC, Presentation, VerifiedPresentation};

/// The signature context under which an issuer signs commitments. No other
/// signature made with the issuer's key verifies as a credential.
pub const CREDENTIAL_CONTEXT: &str = "legalis-crypto/zk/credential/v1";

/// Magic bytes of encoded [`SignedCommitments`]: `"LGZC"`.
pub const SIGNED_COMMITMENTS_MAGIC: [u8; 4] = *b"LGZC";

/// Magic bytes of an encoded [`Credential`] (secret): `"LGZH"`.
pub const CREDENTIAL_MAGIC: [u8; 4] = *b"LGZH";

/// Longest [`CredentialId`], in characters.
pub const MAX_CREDENTIAL_ID_LEN: usize = 64;

/// Longest encoded signature accepted inside signed commitments.
const MAX_SIGNATURE_BYTES: usize = 16 * 1024;
/// Longest encoded signed commitments accepted inside another encoding.
pub(crate) const MAX_SIGNED_BYTES: usize = 128 * 1024;

const WHAT: &str = "zk credential";

/// Whole seconds since the Unix epoch.
fn unix_seconds(time: SystemTime) -> Result<u64> {
    time.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| CryptoError::malformed(WHAT, "a time before 1970 is not representable"))
}

/// The identifier an issuer gives a credential: 1 to
/// [`MAX_CREDENTIAL_ID_LEN`] characters out of `A-Z a-z 0-9 . _ : -`.
///
/// It is public and travels with every presentation; a verifier can keep
/// its own list of withdrawn identifiers. Do not put personal data in it.
///
/// # Example
///
/// ```
/// use legalis_crypto::zk::CredentialId;
///
/// let id = CredentialId::new("urn:legalis:credential:2026-000017")?;
/// assert_eq!(id.as_str(), "urn:legalis:credential:2026-000017");
/// assert!(CredentialId::new("with space").is_err());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CredentialId(String);

impl CredentialId {
    /// Validates an identifier.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when it is empty, too long or contains a
    /// character outside the allowed set.
    pub fn new(id: impl Into<String>) -> Result<Self> {
        let id = id.into();
        let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-');
        if id.is_empty() || id.len() > MAX_CREDENTIAL_ID_LEN || !id.chars().all(allowed) {
            return Err(CryptoError::malformed(
                "zk credential identifier",
                format!(
                    "must be 1..={MAX_CREDENTIAL_ID_LEN} characters out of A-Z a-z 0-9 . _ : -"
                ),
            ));
        }
        Ok(Self(id))
    }

    /// The identifier.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CredentialId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for CredentialId {
    type Err = CryptoError;

    fn from_str(s: &str) -> Result<Self> {
        Self::new(s)
    }
}

impl Serialize for CredentialId {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for CredentialId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl Visitor<'_> for V {
            type Value = CredentialId;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a credential identifier")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> std::result::Result<CredentialId, E> {
                CredentialId::new(v).map_err(E::custom)
            }
        }
        deserializer.deserialize_str(V)
    }
}

/// What an issuer states about a credential besides the attributes: its
/// identifier and the period in which it is valid.
///
/// Times are kept in whole seconds (fractions are dropped). The credential
/// is valid from `not_before` (included) to `expires_at` (excluded).
///
/// # Example
///
/// ```
/// use std::time::{Duration, SystemTime};
/// use legalis_crypto::zk::{CredentialHeader, CredentialId};
///
/// let now = SystemTime::now();
/// let header = CredentialHeader::new(
///     CredentialId::new("cred-17")?,
///     now,
///     now + Duration::from_secs(365 * 86_400),
/// )?;
/// assert_eq!(header.id().as_str(), "cred-17");
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialHeader {
    id: CredentialId,
    not_before: u64,
    expires_at: u64,
}

impl CredentialHeader {
    /// A header for the credential `id`, valid in `[not_before,
    /// expires_at)`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when a time is before 1970 or the period
    /// is empty.
    pub fn new(id: CredentialId, not_before: SystemTime, expires_at: SystemTime) -> Result<Self> {
        Self::from_seconds(id, unix_seconds(not_before)?, unix_seconds(expires_at)?)
    }

    fn from_seconds(id: CredentialId, not_before: u64, expires_at: u64) -> Result<Self> {
        if expires_at <= not_before {
            return Err(CryptoError::malformed(
                WHAT,
                "a credential must expire after it becomes valid",
            ));
        }
        Ok(Self {
            id,
            not_before,
            expires_at,
        })
    }

    /// The credential identifier.
    #[must_use]
    pub fn id(&self) -> &CredentialId {
        &self.id
    }

    /// The first instant at which the credential is valid.
    #[must_use]
    pub fn not_before(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(self.not_before)
    }

    /// The instant from which the credential is no longer valid.
    #[must_use]
    pub fn expires_at(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(self.expires_at)
    }
}

/// The public part of a credential: the issuer's signature over the
/// credential's identifier, validity period and the list of (attribute
/// name, kind, commitment).
///
/// It contains no attribute value. It does show the *names* and kinds of
/// all attributes of the credential and the same commitments every time it
/// is shown: see the linkability note in [`crate::zk`].
///
/// # Byte layout (version 1)
///
/// | Field | Length | Content |
/// |---|---|---|
/// | magic | 4 | `"LGZC"` |
/// | version | 1 | `0x01` |
/// | identifier | 1 + n | `u8` length, ASCII |
/// | not before | 8 | seconds since 1970, big-endian |
/// | expires at | 8 | seconds since 1970, big-endian |
/// | attributes | | `u16` count (at least 1), then per attribute in ascending order of name: name (`u8` length + UTF-8), kind, commitment (32 bytes) |
/// | signature | 4 + n | `u32` length, then the encoded [`Signature`] |
///
/// The signature is made under the context [`CREDENTIAL_CONTEXT`] over all
/// bytes before the signature field. Text form (`Display`, `FromStr`,
/// serde): unpadded base64url.
///
/// # Example
///
/// ```
/// use std::time::{Duration, SystemTime};
/// use legalis_crypto::sign::{SigningKey, TrustStore, Validity};
/// use legalis_crypto::zk::{CredentialHeader, CredentialId, SignedCommitments, Witness};
///
/// let issuer = SigningKey::generate(Default::default())?;
/// let mut witness = Witness::new();
/// witness.commit("age", 34u64)?;
/// let now = SystemTime::now();
/// let header = CredentialHeader::new(
///     CredentialId::new("cred-17")?, now, now + Duration::from_secs(3600))?;
///
/// let signed = SignedCommitments::sign(&issuer, &header, &witness.commitments())?;
///
/// let mut trust = TrustStore::new();
/// trust.insert(issuer.public_key().clone(), Validity::unbounded())?;
/// assert_eq!(signed.verify(&trust, now)?, issuer.public_key().key_id());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct SignedCommitments {
    header: CredentialHeader,
    attributes: CommittedAttributes,
    signature: Signature,
}

impl SignedCommitments {
    /// Signs `attributes` under `header` with the issuer's key.
    ///
    /// The issuer must have convinced itself that the commitments hide the
    /// subject's true attributes, normally by having made them itself
    /// ([`Credential::issue`]) or by checking the openings.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when there is no attribute or a
    /// commitment is the identity element; the signer's errors.
    pub fn sign(
        signer: &dyn Signer,
        header: &CredentialHeader,
        attributes: &CommittedAttributes,
    ) -> Result<Self> {
        if attributes.is_empty() {
            return Err(CryptoError::malformed(
                WHAT,
                "a credential needs at least one attribute",
            ));
        }
        for (_, _, commitment) in attributes.iter() {
            commitment.require_not_identity(WHAT)?;
        }
        let body = Self::encode_signed(header, attributes);
        let signature = signer.sign(CREDENTIAL_CONTEXT, &body)?;
        Ok(Self {
            header: header.clone(),
            attributes: attributes.clone(),
            signature,
        })
    }

    /// The bytes the issuer signs.
    fn encode_signed(header: &CredentialHeader, attributes: &CommittedAttributes) -> Vec<u8> {
        let mut out = Vec::with_capacity(64 + attributes.len() * 48);
        out.extend_from_slice(&SIGNED_COMMITMENTS_MAGIC);
        out.push(ZK_FORMAT_VERSION);
        // At most MAX_CREDENTIAL_ID_LEN (64) by construction.
        out.push(header.id.as_str().len() as u8);
        out.extend_from_slice(header.id.as_str().as_bytes());
        out.extend_from_slice(&header.not_before.to_be_bytes());
        out.extend_from_slice(&header.expires_at.to_be_bytes());
        attributes.encode_body(&mut out);
        out
    }

    /// The bytes the signature covers.
    pub(crate) fn signed_bytes(&self) -> Vec<u8> {
        Self::encode_signed(&self.header, &self.attributes)
    }

    /// The credential identifier.
    #[must_use]
    pub fn id(&self) -> &CredentialId {
        &self.header.id
    }

    /// The identifier and validity period.
    #[must_use]
    pub fn header(&self) -> &CredentialHeader {
        &self.header
    }

    /// The first instant at which the credential is valid.
    #[must_use]
    pub fn not_before(&self) -> SystemTime {
        self.header.not_before()
    }

    /// The instant from which the credential is no longer valid.
    #[must_use]
    pub fn expires_at(&self) -> SystemTime {
        self.header.expires_at()
    }

    /// The attested commitments.
    #[must_use]
    pub fn attributes(&self) -> &CommittedAttributes {
        &self.attributes
    }

    /// The key the signature names. This is a claim until
    /// [`SignedCommitments::verify`] has succeeded.
    #[must_use]
    pub fn issuer(&self) -> PublicKeyId {
        self.signature.key_id()
    }

    /// The issuer's signature.
    #[must_use]
    pub fn signature(&self) -> &Signature {
        &self.signature
    }

    /// Checks the issuer's signature against `trust` and the validity
    /// period against the time `at`; returns the issuer's key identifier.
    ///
    /// # Errors
    ///
    /// [`CryptoError::KeyNotFound`] when the issuer is not trusted;
    /// [`CryptoError::KeyUnusable`] when its key is revoked or outside its
    /// own validity at `at`; [`CryptoError::VerificationFailed`] when the
    /// signature does not verify; [`CryptoError::ClaimRejected`] (claim
    /// `not_before` or `expires_at`) when the credential is not valid at
    /// `at`.
    pub fn verify(&self, trust: &TrustStore, at: SystemTime) -> Result<PublicKeyId> {
        let issuer = trust.verify_at(
            at,
            CREDENTIAL_CONTEXT,
            &self.signed_bytes(),
            &self.signature,
        )?;
        // A time before 1970 is before every credential.
        let now = at
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if at < UNIX_EPOCH || now < self.header.not_before {
            return Err(CryptoError::ClaimRejected {
                claim: "not_before",
                reason: "the credential is not valid yet".into(),
            });
        }
        if now >= self.header.expires_at {
            return Err(CryptoError::ClaimRejected {
                claim: "expires_at",
                reason: "the credential has expired".into(),
            });
        }
        Ok(issuer)
    }

    /// What a presentation proof is bound to: the SHA-512 digest of the
    /// encoded signed commitments (signature included).
    pub(crate) fn binding(&self) -> [u8; 64] {
        *crate::hash::sha512(&self.to_bytes()).as_bytes()
    }

    /// Parses the encoded form.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for anything but a canonical encoding;
    /// [`CryptoError::UnsupportedVersion`] for an unknown version.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(WHAT, bytes);
        r.header(&SIGNED_COMMITMENTS_MAGIC, ZK_FORMAT_VERSION)?;
        let id_len = usize::from(r.u8()?);
        let id = std::str::from_utf8(r.take(id_len)?)
            .map_err(|_| CryptoError::malformed(WHAT, "the identifier is not ASCII"))?;
        let id = CredentialId::new(id)?;
        let not_before = r.u64()?;
        let expires_at = r.u64()?;
        let header = CredentialHeader::from_seconds(id, not_before, expires_at)?;
        let attributes = CommittedAttributes::decode_body(&mut r)?;
        if attributes.is_empty() {
            return Err(CryptoError::malformed(
                WHAT,
                "a credential needs at least one attribute",
            ));
        }
        let signature = Signature::from_bytes(r.bytes_u32(MAX_SIGNATURE_BYTES)?)?;
        r.finish()?;
        Ok(Self {
            header,
            attributes,
            signature,
        })
    }

    /// The encoded form.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = self.signed_bytes();
        let signature = self.signature.to_bytes();
        // A signature is a few kilobytes: its length always fits.
        if put_bytes_u32(&mut out, &signature).is_err() {
            out.clear();
        }
        out
    }
}

impl fmt::Debug for SignedCommitments {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignedCommitments")
            .field("id", &self.header.id.as_str())
            .field("not_before", &self.header.not_before)
            .field("expires_at", &self.header.expires_at)
            .field("attributes", &self.attributes.names().collect::<Vec<_>>())
            .field("issuer", &self.signature.key_id())
            .finish()
    }
}

base64url_text_impls!(SignedCommitments, "base64url-encoded signed commitments");

/// A credential as its holder keeps it: the issuer's
/// [`SignedCommitments`] and the openings of the commitments. **Secret:**
/// whoever has it can prove statements as the holder, and can read every
/// attribute.
///
/// The issuer hands it to the holder over a confidential channel (for
/// example sealed with [`crate::kem`]); it is stored with
/// [`Credential::to_secret_bytes`].
///
/// # Example
///
/// ```
/// use std::time::{Duration, SystemTime};
/// use legalis_crypto::sign::{SigningKey, TrustStore, Validity};
/// use legalis_crypto::zk::{
///     Credential, CredentialHeader, CredentialId, Predicate, ProofContext, Statement, Witness,
/// };
///
/// // The authority attests what it knows about the subject.
/// let issuer = SigningKey::generate(Default::default())?; // hybrid Ed25519 + ML-DSA-65
/// let mut attributes = Witness::new();
/// attributes.commit("age", 34u64)?;
/// attributes.commit("country", "JP")?;
/// let now = SystemTime::now();
/// let header = CredentialHeader::new(
///     CredentialId::new("cred-2026-000017")?, now, now + Duration::from_secs(86_400))?;
/// let credential = Credential::issue(&issuer, header, attributes)?;
///
/// // A verifier asks for a proof, with a fresh nonce.
/// let nonce: [u8; 32] = legalis_crypto::rand::random_array()?;
/// let statement = Statement::new(
///     Predicate::at_least("age", 18u64),
///     ProofContext::new("legalis/example/eligibility/v1", "JP-STATUTE-1")?.with_nonce(nonce)?,
/// )?;
///
/// // The holder answers; the verifier checks against the issuers it trusts.
/// let presentation = credential.present(&statement)?;
/// let mut trust = TrustStore::new();
/// trust.insert(issuer.public_key().clone(), Validity::unbounded())?;
/// let verified = presentation.verify(&trust, SystemTime::now(), &statement)?;
/// assert_eq!(verified.credential_id().as_str(), "cred-2026-000017");
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone)]
pub struct Credential {
    signed: SignedCommitments,
    witness: Witness,
}

impl Credential {
    /// Issues a credential: signs the commitments of `attributes` under
    /// `header` and returns them together with the openings.
    ///
    /// # Errors
    ///
    /// As [`SignedCommitments::sign`].
    pub fn issue(
        signer: &dyn Signer,
        header: CredentialHeader,
        attributes: Witness,
    ) -> Result<Self> {
        let signed = SignedCommitments::sign(signer, &header, &attributes.commitments())?;
        Ok(Self {
            signed,
            witness: attributes,
        })
    }

    /// Puts signed commitments and their openings together (the holder's
    /// side when the two travelled separately).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when the openings are not exactly the
    /// openings of the signed commitments.
    pub fn from_parts(signed: SignedCommitments, witness: Witness) -> Result<Self> {
        if witness.commitments() != signed.attributes {
            return Err(CryptoError::malformed(
                WHAT,
                "the openings do not match the signed commitments",
            ));
        }
        Ok(Self { signed, witness })
    }

    /// The credential identifier.
    #[must_use]
    pub fn id(&self) -> &CredentialId {
        self.signed.id()
    }

    /// The public part.
    #[must_use]
    pub fn signed_commitments(&self) -> &SignedCommitments {
        &self.signed
    }

    /// The openings of the attributes.
    #[must_use]
    pub fn witness(&self) -> &Witness {
        &self.witness
    }

    /// Proves `statement` about this credential, with randomness from the
    /// operating system.
    ///
    /// # Errors
    ///
    /// As [`prove`](super::prove): notably [`CryptoError::NotSatisfied`]
    /// when the attributes do not satisfy the statement.
    pub fn present(&self, statement: &Statement) -> Result<Presentation> {
        self.present_with(&mut SystemRandom, statement)
    }

    /// As [`Credential::present`], with the caller's random number
    /// generator.
    ///
    /// # Errors
    ///
    /// As [`Credential::present`].
    pub fn present_with(
        &self,
        rng: &mut dyn SecureRandom,
        statement: &Statement,
    ) -> Result<Presentation> {
        let proof = prove_internal(
            rng,
            statement,
            &self.witness,
            Some(&self.signed.binding()),
            ProverMode::Honest,
        )?;
        Ok(Presentation::from_parts(
            statement.clone(),
            self.signed.clone(),
            proof,
        ))
    }

    /// The encoded credential, for the holder's storage. Version 1:
    /// `"LGZH"`, `0x01`, the signed commitments (`u32` length + bytes),
    /// then a `u16` count and, per attribute in ascending order of name,
    /// the name and the opening (kind, value, blinding factor).
    ///
    /// # Errors
    ///
    /// [`CryptoError::LimitExceeded`] if a length does not fit its field
    /// (cannot happen for a credential built by this module).
    pub fn to_secret_bytes(&self) -> Result<SecretBytes> {
        let mut out = Zeroizing::new(Vec::with_capacity(4096));
        out.extend_from_slice(&CREDENTIAL_MAGIC);
        out.push(ZK_FORMAT_VERSION);
        put_bytes_u32(&mut out, &self.signed.to_bytes())?;
        self.witness.encode_body(&mut out)?;
        Ok(SecretBytes::from_slice(&out))
    }

    /// Parses what [`Credential::to_secret_bytes`] wrote.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for anything but a canonical encoding
    /// whose openings match its commitments;
    /// [`CryptoError::UnsupportedVersion`] for an unknown version.
    pub fn from_secret_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(WHAT, bytes);
        r.header(&CREDENTIAL_MAGIC, ZK_FORMAT_VERSION)?;
        let signed = SignedCommitments::from_bytes(r.bytes_u32(MAX_SIGNED_BYTES)?)?;
        let witness = Witness::decode_body(&mut r)?;
        r.finish()?;
        Self::from_parts(signed, witness)
    }
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credential")
            .field("signed", &self.signed)
            .field("openings", &self.witness)
            .finish()
    }
}

#[cfg(test)]
mod tests;
