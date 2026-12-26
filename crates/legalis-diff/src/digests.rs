//! Content digests of statutes and diffs.
//!
//! These are the digests to key a cache with, to compare content and to refer
//! to a diff from outside. They cover every field, do not depend on the
//! toolchain, and are written as `sha256:<hex>`.

use crate::crypto_contexts::{DIFF_CONTENT, STATUTE_PAIR};
use crate::{DiffError, DiffResult, StatuteDiff};
use legalis_core::Statute;
use legalis_core::digest::statute_digest_prefixed;
use legalis_crypto::canonical::to_canonical_bytes;
use legalis_crypto::hash::Transcript;

/// The digest of a statute over all of its fields
/// ([`legalis_core::digest::statute_digest`]).
///
/// # Errors
///
/// [`DiffError::SerializationError`] when the statute has no canonical form
/// (a non-finite number, an integer that JSON cannot carry exactly).
pub fn statute_content_digest(statute: &Statute) -> DiffResult<String> {
    statute_digest_prefixed(statute)
        .map(|digest| digest.to_string())
        .map_err(|err| DiffError::SerializationError(err.to_string()))
}

/// The digest of an ordered pair of statutes: the key under which the diff of
/// the pair may be cached.
///
/// # Errors
///
/// As [`statute_content_digest`].
pub fn pair_digest(old: &Statute, new: &Statute) -> DiffResult<String> {
    let mut transcript = Transcript::new(STATUTE_PAIR)?;
    transcript.append("old", statute_content_digest(old)?.as_bytes());
    transcript.append("new", statute_content_digest(new)?.as_bytes());
    Ok(transcript.finalize()?.to_string())
}

/// The RFC 8785 canonical JSON of a diff: the bytes that are signed, sealed
/// and hashed.
///
/// # Errors
///
/// [`DiffError::SerializationError`] when the diff cannot be serialized.
pub fn canonical_diff_bytes(diff: &StatuteDiff) -> DiffResult<Vec<u8>> {
    to_canonical_bytes(diff).map_err(|err| DiffError::SerializationError(err.to_string()))
}

/// The digest of a diff.
///
/// # Errors
///
/// As [`canonical_diff_bytes`].
pub fn diff_digest(diff: &StatuteDiff) -> DiffResult<String> {
    let mut transcript = Transcript::new(DIFF_CONTENT)?;
    transcript.append("diff", &canonical_diff_bytes(diff)?);
    Ok(transcript.finalize()?.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{Effect, EffectType};

    #[test]
    fn every_change_of_content_changes_the_digest() -> DiffResult<()> {
        let old = Statute::new("law", "Law", Effect::new(EffectType::Grant, "Benefit"));
        let mut new = old.clone();
        new.jurisdiction = Some("JP".to_string());
        assert_ne!(statute_content_digest(&old)?, statute_content_digest(&new)?);
        assert_ne!(pair_digest(&old, &new)?, pair_digest(&new, &old)?);
        assert_eq!(pair_digest(&old, &new)?, pair_digest(&old, &new.clone())?);

        let diff = crate::diff(&old, &old)?;
        let mut other = diff.clone();
        other.impact.notes.push("note".to_string());
        assert_ne!(diff_digest(&diff)?, diff_digest(&other)?);
        assert!(diff_digest(&diff)?.starts_with("sha256:"));
        Ok(())
    }
}
