//! Raw (unframed) signing requests for [`super::KeyBackend::sign_raw`].

use crate::classical::ClassicalAlgorithm;

/// The scheme of a raw signature: a signature over exactly the caller's
/// bytes, **without** this crate's domain-separated transcript.
///
/// Raw signatures exist for interoperability only (JOSE, X.509, CMS, a
/// peer that verifies plain FIPS 204 / FIPS 205 / RFC 8032 signatures). A
/// raw signature carries no purpose, so one made for one protocol can be
/// replayed in another that signs the same bytes; [`super::KeyBackend::sign`]
/// is the default and should be preferred whenever both sides use this
/// crate.
///
/// # Raw and framed signatures from one key
///
/// A key used here may also make this crate's framed signatures
/// ([`super::KeyBackend::sign`]). The two must never be interchangeable:
///
/// * ML-DSA and SLH-DSA are separated by the FIPS 204 / FIPS 205 context
///   string: framed signing passes `"legalis-crypto/sign/v1"`, raw signing
///   the empty context, so no raw signature verifies as a framed one.
/// * Pure Ed25519 has no context. Framed Ed25519 signs the public transcript
///   `F("legalis-crypto/sign/v1") || F(alg) || F(key id) || F(context) ||
///   F(message)` (with `F(x) = u64be(len(x)) || x`), so whoever could have
///   that transcript signed raw would hold a framed signature for a context
///   and message of their choosing. Raw Ed25519 therefore **refuses any
///   message that begins with the 30 bytes `F("legalis-crypto/sign/v1")`**
///   (`00 00 00 00 00 00 00 16` followed by the tag) with
///   [`crate::CryptoError::KeyUnusable`]. Every framed transcript begins
///   with those bytes, so the refusal covers all of them. An external
///   protocol whose signed bytes could begin that way cannot use this path;
///   none of JOSE, X.509, CMS, SSH or DNSSEC does.
/// * Backends implemented outside this crate (a KMS, a hardware module)
///   that sign raw Ed25519 with a key that also signs framed **must apply
///   the same refusal**; this crate's stores do.
///
/// The guard is not general key separation: a raw Ed25519 signature made for
/// one external protocol still verifies wherever the same bytes are
/// accepted. Use a dedicated key per external protocol when that matters.
///
/// | Scheme | Key | Input | Output |
/// |---|---|---|---|
/// | [`RawSignatureScheme::Ed25519`] | [`crate::sign::SignatureAlgorithm::Ed25519`] | message | RFC 8032 signature, 64 bytes |
/// | [`RawSignatureScheme::MlDsa`] | ML-DSA-65 / ML-DSA-87 | message | FIPS 204 `ML-DSA.Sign`, empty context, hedged |
/// | [`RawSignatureScheme::SlhDsa`] | any SLH-DSA set | message | FIPS 205 `slh_sign`, empty context, hedged |
/// | [`RawSignatureScheme::Classical`] | classical key | message or digest | ECDSA `r ‖ s`, RSA signature |
///
/// Hybrid keys have no raw form; a digest input is accepted only by the
/// classical schemes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RawSignatureScheme {
    /// Pure Ed25519 (RFC 8032). Classical only. Refuses a message that
    /// begins with this crate's signing transcript prefix (see the type
    /// documentation).
    Ed25519,
    /// ML-DSA (FIPS 204) with an empty context string.
    MlDsa,
    /// SLH-DSA (FIPS 205) with an empty context string.
    SlhDsa,
    /// A [`crate::classical`] scheme. Classical only.
    Classical(ClassicalAlgorithm),
}

/// What a raw signature covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RawSignInput<'a> {
    /// The message itself (hashed by the scheme where it hashes).
    Message(&'a [u8]),
    /// A digest the caller computed, of exactly the scheme's digest length
    /// (classical schemes only).
    Digest(&'a [u8]),
}
