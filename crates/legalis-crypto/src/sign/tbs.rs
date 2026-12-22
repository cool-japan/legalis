//! The to-be-signed transcript of the [`crate::sign`] API.

use super::algorithm::SignatureAlgorithm;
use super::key_id::PublicKeyId;
use crate::error::Result;
use crate::hash::{frame, validate_domain};

/// Domain tag that starts every signed transcript.
pub(crate) const SIGN_TAG: &[u8] = b"legalis-crypto/sign/v1";

/// `true` when `bytes` begin with `F(SIGN_TAG)`, the prefix shared by every
/// transcript [`to_be_signed`] produces. Raw (unframed) Ed25519 signing
/// refuses such input: framed Ed25519 is pure Ed25519 over the transcript,
/// so signing it raw would forge a framed signature.
pub(crate) fn starts_like_transcript(bytes: &[u8]) -> bool {
    let len = (SIGN_TAG.len() as u64).to_be_bytes();
    bytes
        .strip_prefix(&len[..])
        .is_some_and(|rest| rest.starts_with(SIGN_TAG))
}

/// The exact bytes every component algorithm signs:
///
/// `F("legalis-crypto/sign/v1") || F(algorithm name) || F(key id) ||
/// F(context) || F(message)` with `F(x) = u64be(len(x)) || x`.
///
/// * The algorithm name makes a hybrid's Ed25519 half useless as a
///   standalone Ed25519 signature (and the reverse).
/// * The key id binds the signature to the complete (hybrid) public key.
/// * The context separates purposes: a signature for
///   `legalis/audit/record/v1` never verifies for `legalis/core/statute/v1`.
pub(crate) fn to_be_signed(
    algorithm: SignatureAlgorithm,
    key_id: &PublicKeyId,
    context: &str,
    message: &[u8],
) -> Result<Vec<u8>> {
    validate_domain(context)?;
    let mut out = Vec::with_capacity(message.len() + context.len() + 128);
    frame(&mut out, SIGN_TAG);
    frame(&mut out, algorithm.name().as_bytes());
    frame(&mut out, key_id.as_bytes());
    frame(&mut out, context.as_bytes());
    frame(&mut out, message);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_and_context_validation() {
        let id = PublicKeyId::from_bytes([7; 32]);
        let tbs = to_be_signed(SignatureAlgorithm::Ed25519, &id, "legalis/x/y/v1", b"m").unwrap();
        let mut expected = Vec::new();
        for part in [
            &b"legalis-crypto/sign/v1"[..],
            b"ed25519",
            &[7u8; 32],
            b"legalis/x/y/v1",
            b"m",
        ] {
            expected.extend_from_slice(&(part.len() as u64).to_be_bytes());
            expected.extend_from_slice(part);
        }
        assert_eq!(tbs, expected);
        assert!(to_be_signed(SignatureAlgorithm::Ed25519, &id, "", b"m").is_err());
        assert!(to_be_signed(SignatureAlgorithm::Ed25519, &id, "a\nb", b"m").is_err());
        assert!(starts_like_transcript(&tbs));
        assert!(starts_like_transcript(&tbs[..30]));
        assert!(!starts_like_transcript(&tbs[..29]));
        assert!(!starts_like_transcript(&tbs[1..]));
        assert!(!starts_like_transcript(b""));
    }
}
