//! Arbitrary and mutated input never panics any x509 parser: certificates
//! (names, extensions, public keys), CRLs, CMS messages, PKCS #8 keys,
//! PEM, algorithm identifiers.

use std::sync::OnceLock;

use legalis_net::x509::cms::SignedData;
use legalis_net::x509::{
    AlgorithmIdentifier, AlgorithmPolicy, Certificate, Crl, SoftwareSigner, SubjectPublicKeyInfo,
};
use proptest::prelude::*;

struct Samples {
    certificate: Vec<u8>,
    crl: Vec<u8>,
    cms: Vec<u8>,
    pkcs8: Vec<u8>,
}

/// Real encodings to mutate: the RFC 9881 / 9882 examples, a PKITS
/// certificate and CRL rich in extensions, and an RSA PKCS #8 key.
fn samples() -> &'static [Samples] {
    static SAMPLES: OnceLock<Vec<Samples>> = OnceLock::new();
    SAMPLES.get_or_init(|| {
        let pkcs8 = legalis_net::test_util::x509::TestKey::generate(
            legalis_net::test_util::x509::KeyKind::EcdsaP256,
        )
        .map(|k| k.pkcs8_der().to_vec())
        .unwrap_or_default();
        vec![
            Samples {
                certificate: include_bytes!("data/x509/rfc9881/ml-dsa-44.der").to_vec(),
                crl: include_bytes!("data/x509/pkits/crls/GoodCACRL.crl").to_vec(),
                cms: include_bytes!("data/x509/rfc9882/ml-dsa-44.der").to_vec(),
                pkcs8: pkcs8.clone(),
            },
            Samples {
                certificate: include_bytes!("data/x509/pkits/certs/nameConstraintsDN1CACert.crt")
                    .to_vec(),
                crl: include_bytes!("data/x509/pkits/crls/RevokedsubCACRL.crl").to_vec(),
                cms: include_bytes!("data/x509/rfc9882/ml-dsa-87.der").to_vec(),
                pkcs8,
            },
        ]
    })
}

fn mutate(base: &[u8], edits: &[(usize, u8)], cut: Option<usize>) -> Vec<u8> {
    let mut out = base.to_vec();
    for &(at, value) in edits {
        if !out.is_empty() {
            let i = at % out.len();
            out[i] = value;
        }
    }
    if let Some(cut) = cut
        && !out.is_empty()
    {
        out.truncate(cut % out.len());
    }
    out
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..2048)) {
        let _ = Certificate::from_der(&bytes);
        let _ = Certificate::from_pem(&bytes);
        let _ = Certificate::chain_from_pem(&bytes);
        let _ = Crl::from_der_or_pem(&bytes);
        let _ = Crl::all_from_pem(&bytes);
        let _ = SignedData::from_der(&bytes);
        let _ = SignedData::from_pem(&bytes);
        let _ = SoftwareSigner::from_pkcs8_der(&bytes);
        let _ = SoftwareSigner::from_pkcs8_pem(&bytes);
        let _ = AlgorithmIdentifier::from_der(&bytes);
        let _ = SubjectPublicKeyInfo::from_der(&bytes);
    }

    #[test]
    fn mutated_encodings_never_panic(
        which in 0..2_usize,
        edits in proptest::collection::vec((any::<usize>(), any::<u8>()), 1..6),
        cut in proptest::option::of(any::<usize>()),
    ) {
        let s = &samples()[which];
        if let Ok(cert) = Certificate::from_der(&mutate(&s.certificate, &edits, cut)) {
            // Every accessor works on whatever parsed.
            let _ = cert.subject().to_string();
            let _ = cert.issuer().common_name();
            let _ = cert.signature_algorithm();
            let _ = cert.unhandled_critical_extensions();
            let _ = cert.verify_issued_by(&cert, &AlgorithmPolicy::default());
            let _ = cert.to_pem();
        }
        if let Ok(crl) = Crl::from_der(&mutate(&s.crl, &edits, cut)) {
            let _ = crl.revoked_certificates().len();
            let _ = crl.issuing_distribution_point();
        }
        if let Ok(cms) = SignedData::from_der(&mutate(&s.cms, &edits, cut)) {
            let _ = cms.signers().iter().map(ToString::to_string).count();
        }
        let _ = SoftwareSigner::from_pkcs8_der(&mutate(&s.pkcs8, &edits, cut));
    }

    #[test]
    fn pem_framing_never_panics(
        label in "[A-Z ]{0,20}",
        body in "[A-Za-z0-9+/=\\n -]{0,400}",
        end_label in "[A-Z ]{0,20}",
    ) {
        let text = format!("-----BEGIN {label}-----\n{body}\n-----END {end_label}-----\n");
        let _ = Certificate::chain_from_pem(text.as_bytes());
        let _ = Crl::all_from_pem(text.as_bytes());
        let _ = SignedData::from_pem(text.as_bytes());
        let _ = SoftwareSigner::from_pkcs8_pem(text.as_bytes());
    }
}
