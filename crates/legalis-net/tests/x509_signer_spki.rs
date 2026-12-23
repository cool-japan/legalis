//! `SoftwareSigner::public_key_der` is a stored format: the bytes must not
//! change between releases, and legalis-crypto must read what this crate
//! writes.
//!
//! Provenance of `tests/data/x509/signer_spki`: the `*.pk8.der` keys are
//! the P-256 / P-384 / RSA-2048 test keys of legalis-crypto (`tests/data`,
//! converted to DER), and a P-521, an Ed25519 and an ML-DSA-44 (seed form,
//! RFC 9881) key generated once by legalis-crypto and written with
//! `to_pkcs8_der`; OpenSSL 4.1.0 parses all six. Each `*.spki.der` was
//! written by OpenSSL 4.1.0
//! (`openssl pkey -inform DER -in K.pk8.der -pubout -outform DER`) and is
//! byte-identical to what `public_key_der` returned at commit 6a93e4d
//! (uncompressed EC points, RFC 5480 section 2.2).

use legalis_crypto::classical::ClassicalPublicKey;
use legalis_crypto::external::ExternalPublicKey;
use legalis_net::x509::{SoftwareSigner, SubjectPublicKeyInfo};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CASES: &[(&str, &[u8], &[u8])] = &[
    (
        "P-256",
        include_bytes!("data/x509/signer_spki/p256.pk8.der"),
        include_bytes!("data/x509/signer_spki/p256.spki.der"),
    ),
    (
        "P-384",
        include_bytes!("data/x509/signer_spki/p384.pk8.der"),
        include_bytes!("data/x509/signer_spki/p384.spki.der"),
    ),
    (
        "P-521",
        include_bytes!("data/x509/signer_spki/p521.pk8.der"),
        include_bytes!("data/x509/signer_spki/p521.spki.der"),
    ),
    (
        "Ed25519",
        include_bytes!("data/x509/signer_spki/ed25519.pk8.der"),
        include_bytes!("data/x509/signer_spki/ed25519.spki.der"),
    ),
    (
        "RSA-2048",
        include_bytes!("data/x509/signer_spki/rsa2048.pk8.der"),
        include_bytes!("data/x509/signer_spki/rsa2048.spki.der"),
    ),
    (
        "ML-DSA-44",
        include_bytes!("data/x509/signer_spki/ml-dsa-44.pk8.der"),
        include_bytes!("data/x509/signer_spki/ml-dsa-44.spki.der"),
    ),
];

/// Regression: after the move onto legalis-crypto, EC keys were written
/// with compressed points (`03 88f4...` instead of `04 88f4...`), which
/// changed the stored bytes and which legalis-crypto's `from_spki_der`
/// refuses.
#[test]
fn regression_public_key_der_is_byte_identical_to_openssl_and_6a93e4d() -> TestResult {
    for (name, pkcs8, expected) in CASES {
        let signer = SoftwareSigner::from_pkcs8_der(pkcs8)?;
        let spki = signer.public_key_der()?;
        assert_eq!(&spki[..], *expected, "{name}: SubjectPublicKeyInfo bytes");
    }
    Ok(())
}

/// What this crate writes, legalis-crypto reads (one acceptance rule for
/// a stored key across the seam), and this crate's own parser agrees.
#[test]
fn regression_legalis_crypto_reads_every_written_public_key() -> TestResult {
    for (name, pkcs8, _) in CASES {
        let spki = SoftwareSigner::from_pkcs8_der(pkcs8)?.public_key_der()?;
        let external = ExternalPublicKey::from_spki_der(&spki)
            .map_err(|e| format!("{name}: ExternalPublicKey::from_spki_der: {e}"))?;
        assert_eq!(external.to_spki_der()?, spki, "{name}: re-encoding");
        SubjectPublicKeyInfo::from_der(&spki)
            .map_err(|e| format!("{name}: SubjectPublicKeyInfo::from_der: {e}"))?;
        // The classical key type (ECDSA and RSA only) reads it too.
        if name.starts_with("P-") || name.starts_with("RSA") {
            ClassicalPublicKey::from_spki_der(&spki)
                .map_err(|e| format!("{name}: ClassicalPublicKey::from_spki_der: {e}"))?;
        }
    }
    Ok(())
}
