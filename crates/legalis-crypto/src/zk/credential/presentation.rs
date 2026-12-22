//! Presentations: a statement, a proof and the signed commitments it is
//! about.

use std::time::SystemTime;

use super::{CredentialId, MAX_SIGNED_BYTES, SignedCommitments};
use crate::codec::{Reader, base64url_text_impls, put_bytes_u32};
use crate::error::{CryptoError, Result};
use crate::sign::{PublicKeyId, TrustStore};
use crate::zk::commitment::ZK_FORMAT_VERSION;
use crate::zk::proof::{Proof, verify_internal};
use crate::zk::statement::Statement;

/// Magic bytes of an encoded [`Presentation`]: `"LGZV"`.
pub const PRESENTATION_MAGIC: [u8; 4] = *b"LGZV";

const WHAT: &str = "zk presentation";

/// What a holder sends a verifier: the statement, the issuer-signed
/// commitments and a proof that the committed attributes satisfy the
/// statement.
///
/// Made by [`Credential::present`](super::Credential::present). The proof
/// is bound to the exact signed commitments (identifier, validity period,
/// signature and all), so it cannot be moved to another credential.
///
/// # What a verifier learns
///
/// The statement and that it holds; the credential identifier, validity
/// period and issuer; the names and kinds of **all** attributes of the
/// credential and their commitments. Not the attribute values.
///
/// The commitments and the identifier are the same in every presentation
/// of one credential: presentations are **linkable** to each other and, by
/// the issuer, to the issuance. See [`crate::zk`] for what that means and
/// what to do about it.
///
/// # Byte layout (version 1)
///
/// | Field | Length | Content |
/// |---|---|---|
/// | magic | 4 | `"LGZV"` |
/// | version | 1 | `0x01` |
/// | statement | | as in [`Statement`], without magic and version |
/// | signed commitments | 4 + n | `u32` length, then the encoded [`SignedCommitments`] |
/// | proof | | as in [`Proof`], without magic and version |
///
/// Text form (`Display`, `FromStr`, serde): unpadded base64url.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Presentation {
    pub(super) statement: Statement,
    pub(super) signed: SignedCommitments,
    pub(super) proof: Proof,
}

impl Presentation {
    pub(super) fn from_parts(
        statement: Statement,
        signed: SignedCommitments,
        proof: Proof,
    ) -> Self {
        Self {
            statement,
            signed,
            proof,
        }
    }

    /// The statement the holder claims to have proven. Compare it with the
    /// statement you asked for; [`Presentation::verify`] does.
    #[must_use]
    pub fn statement(&self) -> &Statement {
        &self.statement
    }

    /// The issuer-signed commitments. Unverified until
    /// [`Presentation::verify`] has succeeded.
    #[must_use]
    pub fn signed_commitments(&self) -> &SignedCommitments {
        &self.signed
    }

    /// The proof.
    #[must_use]
    pub fn proof(&self) -> &Proof {
        &self.proof
    }

    /// Verifies the presentation at time `at`:
    ///
    /// 1. it is about `expected`, the statement the verifier asked for
    ///    (predicate, purpose, subject and nonce all equal);
    /// 2. the commitments are signed by an issuer in `trust` whose key is
    ///    usable at `at`, and the credential is within its validity
    ///    period;
    /// 3. the proof shows the statement for those commitments and was made
    ///    for this credential.
    ///
    /// # Errors
    ///
    /// [`CryptoError::VerificationFailed`] when the statement is not the
    /// expected one, the signature does not verify or the proof does not
    /// verify; [`CryptoError::KeyNotFound`] / [`CryptoError::KeyUnusable`]
    /// for the issuer's key; [`CryptoError::ClaimRejected`] when the
    /// credential is not yet valid or has expired.
    ///
    /// # Example
    ///
    /// See [`Credential`](super::Credential).
    pub fn verify(
        &self,
        trust: &TrustStore,
        at: SystemTime,
        expected: &Statement,
    ) -> Result<VerifiedPresentation> {
        if self.statement != *expected {
            return Err(CryptoError::verification(
                "presentation (not the expected statement)",
            ));
        }
        let issuer = self.signed.verify(trust, at)?;
        verify_internal(
            expected,
            self.signed.attributes(),
            &self.proof,
            Some(&self.signed.binding()),
        )?;
        Ok(VerifiedPresentation {
            issuer,
            credential_id: self.signed.id().clone(),
            not_before: self.signed.not_before(),
            expires_at: self.signed.expires_at(),
        })
    }

    /// Parses the encoded form.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for anything but a canonical encoding;
    /// [`CryptoError::UnsupportedVersion`] for an unknown version; the
    /// errors of [`Statement::from_bytes`] for the statement inside.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(WHAT, bytes);
        r.header(&PRESENTATION_MAGIC, ZK_FORMAT_VERSION)?;
        let statement = Statement::decode_body(&mut r)?;
        let signed = SignedCommitments::from_bytes(r.bytes_u32(MAX_SIGNED_BYTES)?)?;
        let proof = Proof::decode_body(&mut r)?;
        r.finish()?;
        Ok(Self {
            statement,
            signed,
            proof,
        })
    }

    /// The encoded form.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(8192);
        out.extend_from_slice(&PRESENTATION_MAGIC);
        out.push(ZK_FORMAT_VERSION);
        // Every part was built or parsed within its own limits, so no
        // length can overflow its field.
        let complete = self.statement.encode_body(&mut out).is_ok()
            && put_bytes_u32(&mut out, &self.signed.to_bytes()).is_ok()
            && self.proof.encode_body(&mut out).is_ok();
        if !complete {
            out.truncate(5);
        }
        out
    }
}

base64url_text_impls!(Presentation, "a base64url-encoded presentation");

/// What a verifier knows after [`Presentation::verify`] succeeded.
///
/// # Example
///
/// See [`Credential`](super::Credential).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedPresentation {
    issuer: PublicKeyId,
    credential_id: CredentialId,
    not_before: SystemTime,
    expires_at: SystemTime,
}

impl VerifiedPresentation {
    /// The trusted issuer key that signed the credential.
    #[must_use]
    pub fn issuer(&self) -> PublicKeyId {
        self.issuer
    }

    /// The credential identifier, for example to look it up in the
    /// verifier's own list of withdrawn credentials.
    #[must_use]
    pub fn credential_id(&self) -> &CredentialId {
        &self.credential_id
    }

    /// The first instant at which the credential is valid.
    #[must_use]
    pub fn not_before(&self) -> SystemTime {
        self.not_before
    }

    /// The instant from which the credential is no longer valid.
    #[must_use]
    pub fn expires_at(&self) -> SystemTime {
        self.expires_at
    }
}
