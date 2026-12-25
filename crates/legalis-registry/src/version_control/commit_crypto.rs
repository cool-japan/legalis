//! Content hashes and signatures of [`Commit`]s.
//!
//! # Commit hash (format 2, `sha256:<hex>`)
//!
//! Two legalis-crypto transcripts (length-prefixed, domain-separated
//! SHA-256):
//!
//! 1. the *content digest* under [`crypto_contexts::COMMIT_CONTENT`]: branch,
//!    statute id, the canonical JSON (RFC 8785) of the whole
//!    [`StatuteEntry`], message, author, timestamp (RFC 3339, nanoseconds)
//!    and the ordered parent commit ids;
//! 2. the *commit hash* under [`crypto_contexts::COMMIT_HASH`]: the content
//!    digest and, for every parent in order, that parent's commit hash.
//!
//! So a commit hash covers the snapshot and, through the parents' hashes,
//! the whole history behind it (a Merkle DAG, as in git): rewriting any
//! ancestor changes every descendant's hash.
//! [`VersionControlManager::verify_commit`](super::VersionControlManager::verify_commit) recomputes both from the store.
//! A parent added by id alone ([`Commit::with_parent`]) contributes an empty
//! hash and therefore never verifies inside a manager.
//!
//! 0.1.6 hashes were bare hex over branch, statute id, message, author and
//! timestamp only; [`Commit::verify_legacy_v016_hash`] recognises them.
//!
//! # Commit signatures (`lgcs1:<base64url>`)
//!
//! A legalis-crypto signature (hybrid Ed25519 + ML-DSA-65 by default) under
//! [`crypto_contexts::COMMIT_SIGNATURE`] over the commit hash and the
//! content digest, encoded as `lgcs1:` followed by the base64url
//! signature bytes. Checking it recomputes the content digest from the
//! commit, so an edited snapshot, message, author, time or parent list no
//! longer verifies, whatever `commit_hash` says. Public keys are passed as
//! text in the form [`encode_commit_public_key`] produces.

use chrono::SecondsFormat;
use legalis_crypto::encoding::{base64url_decode, base64url_encode};
use legalis_crypto::hash::Transcript;
use legalis_crypto::sign::{PublicKey, PublicKeyId, Signature, Signer, Verifier};

use super::Commit;
use crate::StatuteEntry;
use crate::crypto_contexts;
use crate::error::{ServiceError, ServiceResult};

/// Prefix of commit hashes in format 2.
pub const COMMIT_HASH_PREFIX: &str = "sha256:";
/// Prefix of encoded commit signatures.
pub const COMMIT_SIGNATURE_PREFIX: &str = "lgcs1:";
/// Prefix of encoded commit public keys.
pub const COMMIT_PUBLIC_KEY_PREFIX: &str = "lgpk1:";

/// The text form of `key` accepted by [`Commit::verify_signature`].
pub fn encode_commit_public_key(key: &PublicKey) -> String {
    format!(
        "{COMMIT_PUBLIC_KEY_PREFIX}{}",
        base64url_encode(&key.to_bytes())
    )
}

/// Parses the text form of [`encode_commit_public_key`].
///
/// # Errors
///
/// [`ServiceError::InvalidInput`] for anything else.
pub fn decode_commit_public_key(text: &str) -> ServiceResult<PublicKey> {
    let body = text
        .strip_prefix(COMMIT_PUBLIC_KEY_PREFIX)
        .ok_or_else(|| ServiceError::invalid("commit public key without the lgpk1: prefix"))?;
    let bytes = base64url_decode(body)?;
    Ok(PublicKey::from_bytes(&bytes)?)
}

fn decode_signature(text: &str) -> ServiceResult<Signature> {
    let body = text
        .strip_prefix(COMMIT_SIGNATURE_PREFIX)
        .ok_or_else(|| ServiceError::invalid("commit signature without the lgcs1: prefix"))?;
    let bytes = base64url_decode(body)?;
    Ok(Signature::from_bytes(&bytes)?)
}

/// Checks that `text` is an encoded commit signature (it is not verified).
pub(super) fn check_signature_encoding(text: &str) -> ServiceResult<()> {
    decode_signature(text).map(|_| ())
}

fn canonical_entry(entry: &StatuteEntry) -> ServiceResult<String> {
    let value = serde_json::to_value(entry)
        .map_err(|e| ServiceError::invalid(format!("statute entry cannot be encoded: {e}")))?;
    Ok(legalis_crypto::canonical::canonicalize_value(&value)?)
}

/// The content digest (see the module documentation).
pub(super) fn content_digest(commit: &Commit) -> ServiceResult<[u8; 32]> {
    let entry = canonical_entry(&commit.statute_entry)?;
    let mut t = Transcript::new(crypto_contexts::COMMIT_CONTENT)?;
    t.append("branch", commit.branch_name.as_bytes())
        .append("statute-id", commit.statute_id.as_bytes())
        .append("entry", entry.as_bytes())
        .append("message", commit.message.as_bytes())
        .append("author", commit.author.as_bytes())
        .append(
            "timestamp",
            commit
                .timestamp
                .to_rfc3339_opts(SecondsFormat::Nanos, true)
                .as_bytes(),
        )
        .append_u64("parents", commit.parent_commits.len() as u64);
    for parent in &commit.parent_commits {
        t.append("parent-id", parent.as_bytes());
    }
    Ok(t.finalize_sha256()?.into_bytes())
}

/// The commit hash for the given parent hashes (one per parent, in order;
/// `""` for a parent whose hash is unknown).
pub(super) fn commit_hash(commit: &Commit, parent_hashes: &[&str]) -> ServiceResult<String> {
    if parent_hashes.len() != commit.parent_commits.len() {
        return Err(ServiceError::Internal(format!(
            "{} parent hashes for {} parents",
            parent_hashes.len(),
            commit.parent_commits.len()
        )));
    }
    let content = content_digest(commit)?;
    let mut t = Transcript::new(crypto_contexts::COMMIT_HASH)?;
    t.append("content", &content)
        .append_u64("parents", parent_hashes.len() as u64);
    for hash in parent_hashes {
        t.append("parent-hash", hash.as_bytes());
    }
    Ok(format!(
        "{COMMIT_HASH_PREFIX}{}",
        t.finalize_sha256()?.to_hex()
    ))
}

/// The message a commit signature covers.
fn signed_message(commit: &Commit) -> ServiceResult<Vec<u8>> {
    let content = content_digest(commit)?;
    let mut t = Transcript::new(crypto_contexts::COMMIT_SIGNATURE)?;
    t.append("commit-hash", commit.commit_hash.as_bytes())
        .append("content", &content);
    Ok(t.finalize_sha256()?.into_bytes().to_vec())
}

/// The 0.1.6 hash formula.
pub(super) fn legacy_v016_hash(commit: &Commit) -> String {
    let mut input = Vec::new();
    for part in [
        commit.branch_name.as_bytes(),
        commit.statute_id.as_bytes(),
        commit.message.as_bytes(),
        commit.author.as_bytes(),
        commit.timestamp.to_rfc3339().as_bytes(),
    ] {
        input.extend_from_slice(part);
    }
    legalis_crypto::hash::sha256(&input).to_hex()
}

impl Commit {
    /// Signs the commit with `signer` (see the
    /// [module documentation](self)) and stores the encoded signature.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when the snapshot cannot be encoded;
    /// the signer's errors.
    pub fn sign_with(&mut self, signer: &dyn Signer) -> ServiceResult<()> {
        let message = signed_message(self)?;
        let signature = signer.sign(crypto_contexts::COMMIT_SIGNATURE, &message)?;
        self.signature = Some(format!(
            "{COMMIT_SIGNATURE_PREFIX}{}",
            base64url_encode(&signature.to_bytes())
        ));
        Ok(())
    }

    /// Verifies the signature with `verifier` (one key, or a trust store
    /// at a point in time) and returns the id of the key that made it.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Refused`] for a missing signature;
    /// [`ServiceError::InvalidInput`] for one that is not an encoded commit
    /// signature; [`ServiceError::Crypto`] when it does not verify.
    pub fn verify_signature_with(&self, verifier: &dyn Verifier) -> ServiceResult<PublicKeyId> {
        let text = self
            .signature
            .as_deref()
            .ok_or_else(|| ServiceError::Refused("commit is not signed".into()))?;
        let signature = decode_signature(text)?;
        let message = signed_message(self)?;
        Ok(verifier.verify(crypto_contexts::COMMIT_SIGNATURE, &message, &signature)?)
    }

    /// Recomputes the commit hash for the given parent hashes (one per
    /// parent, in order) and compares it with `commit_hash`.
    pub fn verify_hash(&self, parent_hashes: &[&str]) -> bool {
        commit_hash(self, parent_hashes).is_ok_and(|h| h == self.commit_hash)
    }

    /// Whether `commit_hash` is a 0.1.6 hash of this commit (which covers
    /// neither the snapshot nor the parents).
    pub fn verify_legacy_v016_hash(&self) -> bool {
        !self.commit_hash.starts_with(COMMIT_HASH_PREFIX)
            && legacy_v016_hash(self) == self.commit_hash
    }
}
