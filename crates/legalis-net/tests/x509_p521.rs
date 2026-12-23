//! ECDSA P-521 certificates made by another implementation.
//!
//! `tests/data/x509/p521/p521-self-<digest>.der` are self-signed
//! certificates written by OpenSSL 4.1.0 with the P-521 key of
//! `tests/data/x509/signer_spki/p521.pk8.der`
//! (`openssl req -x509 -new -key p521.pk8.der -keyform DER -<digest>`), and
//! accepted by `openssl verify`.

use legalis_net::x509::{AlgorithmPolicy, Certificate, EcCurve, PublicKeyAlgorithm};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CERTIFICATES: &[(&str, &[u8])] = &[
    (
        "SHA-256",
        include_bytes!("data/x509/p521/p521-self-sha256.der"),
    ),
    (
        "SHA-384",
        include_bytes!("data/x509/p521/p521-self-sha384.der"),
    ),
    (
        "SHA-512",
        include_bytes!("data/x509/p521/p521-self-sha512.der"),
    ),
];

#[test]
fn openssl_p521_certificates_verify_with_every_digest() -> TestResult {
    let policy = AlgorithmPolicy::default();
    for (digest, der) in CERTIFICATES {
        let cert = Certificate::from_der(der)?;
        assert_eq!(
            cert.public_key().algorithm(),
            &PublicKeyAlgorithm::Ec(EcCurve::P521),
            "{digest}"
        );
        cert.verify_issued_by(&cert, &policy)
            .map_err(|e| format!("{digest}: {e}"))?;
    }
    Ok(())
}

#[test]
fn an_altered_p521_signature_is_refused() -> TestResult {
    let policy = AlgorithmPolicy::default();
    for (digest, der) in CERTIFICATES {
        // The last byte belongs to the signature value's DER INTEGER `s`.
        let mut altered = der.to_vec();
        if let Some(last) = altered.last_mut() {
            *last ^= 0x01;
        }
        let cert = Certificate::from_der(&altered)?;
        assert!(
            cert.verify_issued_by(&cert, &policy).is_err(),
            "{digest}: an altered signature verified"
        );
    }
    Ok(())
}
