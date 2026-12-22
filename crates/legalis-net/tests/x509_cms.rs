//! CMS `SignedData` creation and verification: every key type, attached and
//! detached content, several signers, selection, validation times,
//! tampering, the RFC 9882 ML-DSA examples, and an ML-DSA / RSASSA-PSS
//! RFC 3161 time-stamp token checked by the TSA verifier.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use legalis_net::NetError;
use legalis_net::test_util::ManualClock;
use legalis_net::test_util::x509::{KeyKind, TestCa, TestEndEntity};
use legalis_net::tsa::{HashAlgorithm, TimeStampToken, TimeStampVerifier};
use legalis_net::x509::cms::{
    CmsSigner, CmsVerifier, SignedData, SignedDataBuilder, SignerIdentifier, SignerSelection,
    ValidationTime,
};
use legalis_net::x509::{
    Certificate, PathCheck, PathValidator, Purpose, RevocationPolicy, SignatureAlgorithm,
    ValidationPolicy, X509Error,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CONTENT: &[u8] = b"Article 1. This Act applies to electronic signatures.";
const DAY: Duration = Duration::from_secs(86_400);

fn policy() -> Result<ValidationPolicy, NetError> {
    ValidationPolicy::builder(Purpose::document_signing())
        .revocation(RevocationPolicy::None)
        .build()
}

fn verifier(ca: &TestCa) -> Result<CmsVerifier, NetError> {
    Ok(CmsVerifier::new(
        PathValidator::builder()
            .trust_anchor(ca.certificate().clone())
            .build()?,
        policy()?,
    ))
}

fn cms_signer(leaf: &TestEndEntity) -> Result<CmsSigner, NetError> {
    Ok(CmsSigner::new(
        Arc::new(leaf.signer()?),
        leaf.certificate().clone(),
    ))
}

fn x509(err: &NetError) -> Option<&X509Error> {
    err.as_x509()
}

#[tokio::test]
async fn every_key_kind_round_trips() -> TestResult {
    let kinds = [
        (KeyKind::Ed25519, SignatureAlgorithm::Ed25519),
        (KeyKind::EcdsaP256, SignatureAlgorithm::EcdsaSha256),
        (KeyKind::EcdsaP384, SignatureAlgorithm::EcdsaSha384),
        (KeyKind::Rsa2048, SignatureAlgorithm::RsaPssSha256),
        (KeyKind::Rsa2048Pkcs1, SignatureAlgorithm::RsaPkcs1Sha256),
        (KeyKind::MlDsa44, SignatureAlgorithm::MlDsa44),
        (KeyKind::MlDsa65, SignatureAlgorithm::MlDsa65),
        (KeyKind::MlDsa87, SignatureAlgorithm::MlDsa87),
    ];
    let ca = TestCa::new(KeyKind::MlDsa65)?;
    for (kind, algorithm) in kinds {
        let leaf = ca.issue_end_entity("CN=Signer", kind, Purpose::document_signing())?;
        let message = SignedDataBuilder::new(CONTENT.to_vec())
            .signer(cms_signer(&leaf)?)
            .build()
            .await?;
        let parsed = SignedData::from_der(message.as_der())?;
        assert_eq!(parsed.content(), Some(CONTENT));
        assert_eq!(parsed.content_type(), "1.2.840.113549.1.7.1");
        assert!(parsed.signers()[0].matches(leaf.certificate()));
        let verified = verifier(&ca)?.verify_offline(&parsed, None)?;
        assert_eq!(verified.content(), CONTENT, "{kind:?}");
        let signer = &verified.signers()[0];
        assert_eq!(signer.signature_algorithm(), algorithm, "{kind:?}");
        assert_eq!(signer.certificate(), leaf.certificate());
        assert!(signer.signing_time().is_some());
        // The PEM form parses back to the same message.
        let pem = SignedData::from_pem(message.to_pem().as_bytes())?;
        assert_eq!(pem.as_der(), message.as_der());
    }
    Ok(())
}

#[tokio::test]
async fn detached_content_is_required_and_checked() -> TestResult {
    let ca = TestCa::new(KeyKind::EcdsaP256)?;
    let leaf = ca.issue_end_entity("CN=Signer", KeyKind::EcdsaP256, Purpose::document_signing())?;
    let message = SignedDataBuilder::new(CONTENT.to_vec())
        .detached()
        .signer(cms_signer(&leaf)?)
        .build()
        .await?;
    assert!(message.is_detached());
    let v = verifier(&ca)?;
    let verified = v.verify_offline(&message, Some(CONTENT))?;
    assert_eq!(verified.content(), CONTENT);
    let missing = v.verify_offline(&message, None).err().ok_or("no content")?;
    assert!(
        matches!(x509(&missing), Some(X509Error::Content { .. })),
        "{missing}"
    );
    let wrong = v
        .verify_offline(&message, Some(b"Article 1. Amended."))
        .err()
        .ok_or("other content verified")?;
    assert!(
        matches!(
            x509(&wrong),
            Some(X509Error::SignedAttributes { .. } | X509Error::Signer { .. })
        ),
        "{wrong}"
    );
    Ok(())
}

#[tokio::test]
async fn several_signers_and_selection() -> TestResult {
    let ca = TestCa::new(KeyKind::EcdsaP384)?;
    let alice = ca.issue_end_entity("CN=Alice", KeyKind::MlDsa65, Purpose::document_signing())?;
    let bob = ca.issue_end_entity("CN=Bob", KeyKind::Ed25519, Purpose::document_signing())?;
    let message = SignedDataBuilder::new(CONTENT.to_vec())
        .signer(cms_signer(&alice)?)
        .signer(cms_signer(&bob)?.identify_by_key_id())
        .build()
        .await?;
    assert_eq!(message.signers().len(), 2);
    // signerInfos is a DER SET OF: the order is the encoding's, not the
    // builder's.
    assert!(
        message
            .signers()
            .iter()
            .any(|s| matches!(s, SignerIdentifier::SubjectKeyIdentifier(_)))
    );
    assert!(
        message
            .signers()
            .iter()
            .any(|s| matches!(s, SignerIdentifier::IssuerAndSerialNumber { .. }))
    );
    let all = verifier(&ca)?.verify_offline(&message, None)?;
    assert_eq!(all.signers().len(), 2);
    assert_eq!(all.signers()[1].index(), 1);

    let only_bob = verifier(&ca)?
        .select(SignerSelection::Certificate(bob.certificate().clone()))
        .verify_offline(&message, None)?;
    assert_eq!(only_bob.signers().len(), 1);
    assert_eq!(only_bob.signers()[0].certificate(), bob.certificate());

    let by_serial = verifier(&ca)?
        .select(SignerSelection::IssuerAndSerialNumber {
            issuer: alice.certificate().issuer().clone(),
            serial: alice.certificate().serial_number().to_vec(),
        })
        .verify_offline(&message, None)?;
    assert_eq!(by_serial.signers()[0].certificate(), alice.certificate());

    let nobody = ca.issue_end_entity("CN=Carol", KeyKind::Ed25519, Purpose::document_signing())?;
    let err = verifier(&ca)?
        .select(SignerSelection::Certificate(nobody.certificate().clone()))
        .verify_offline(&message, None)
        .err()
        .ok_or("selected a signer that did not sign")?;
    assert!(
        matches!(x509(&err), Some(X509Error::NoMatchingSigner)),
        "{err}"
    );
    Ok(())
}

#[tokio::test]
async fn the_signer_path_is_validated_at_the_chosen_time() -> TestResult {
    let ca = TestCa::new(KeyKind::EcdsaP256)?;
    let leaf = ca.issue(
        &legalis_net::test_util::x509::CertificateSpec::end_entity(
            "CN=Retired signer",
            KeyKind::EcdsaP256,
            &Purpose::document_signing(),
        )
        .validity_days(-30, -10),
    )?;
    let signing_time = SystemTime::now() - 20 * DAY;
    let clock = Arc::new(ManualClock::starting_at(signing_time));
    let message = SignedDataBuilder::new(CONTENT.to_vec())
        .signer(cms_signer(&leaf)?)
        .clock(clock)
        .build()
        .await?;
    // Now the certificate has expired.
    let err = verifier(&ca)?
        .verify_offline(&message, None)
        .err()
        .ok_or("an expired signer verified now")?;
    let path = x509(&err)
        .and_then(X509Error::path_error)
        .ok_or_else(|| format!("not a path failure: {err}"))?;
    assert_eq!(path.check(), PathCheck::Validity);
    assert!(matches!(
        x509(&err),
        Some(X509Error::Signer { signer: 0, .. })
    ));
    // At the (claimed) signing time, or a caller time, it was valid.
    let verified = verifier(&ca)?
        .validation_time(ValidationTime::SigningTime)
        .verify_offline(&message, None)?;
    let claimed = verified.signers()[0]
        .signing_time()
        .ok_or("no signing time")?;
    assert_eq!(
        claimed.duration_since(UNIX_EPOCH)?.as_secs(),
        signing_time.duration_since(UNIX_EPOCH)?.as_secs()
    );
    verifier(&ca)?
        .validation_time(ValidationTime::At(signing_time))
        .verify_offline(&message, None)?;
    Ok(())
}

#[tokio::test]
async fn tampering_is_detected() -> TestResult {
    let ca = TestCa::new(KeyKind::Ed25519)?;
    let leaf = ca.issue_end_entity("CN=Signer", KeyKind::Ed25519, Purpose::document_signing())?;
    let message = SignedDataBuilder::new(CONTENT.to_vec())
        .signer(cms_signer(&leaf)?)
        .build()
        .await?;
    let der = message.as_der();
    // Flip one byte of the content.
    let at = der
        .windows(CONTENT.len())
        .position(|w| w == CONTENT)
        .ok_or("content not found")?;
    let mut changed = der.to_vec();
    changed[at] ^= 0x01;
    let changed = SignedData::from_der(&changed)?;
    assert!(verifier(&ca)?.verify_offline(&changed, None).is_err());
    // Flip the last byte (inside the signature).
    let mut changed = der.to_vec();
    let last = changed.len() - 1;
    changed[last] ^= 0x01;
    let changed = SignedData::from_der(&changed)?;
    let err = verifier(&ca)?
        .verify_offline(&changed, None)
        .err()
        .ok_or("a broken signature verified")?;
    assert!(
        matches!(x509(&err), Some(X509Error::Signer { .. })),
        "{err}"
    );
    // An untrusted CA's signer is refused.
    let other = TestCa::new(KeyKind::Ed25519)?;
    let err = verifier(&other)?
        .verify_offline(&message, None)
        .err()
        .ok_or("verified without a trusted path")?;
    assert_eq!(
        x509(&err)
            .and_then(X509Error::path_error)
            .map(|p| p.check()),
        Some(PathCheck::NoTrustedIssuer)
    );
    Ok(())
}

#[tokio::test]
async fn signed_attributes_are_optional_and_can_be_required() -> TestResult {
    let ca = TestCa::new(KeyKind::MlDsa44)?;
    let leaf = ca.issue_end_entity("CN=Signer", KeyKind::MlDsa44, Purpose::document_signing())?;
    let message = SignedDataBuilder::new(CONTENT.to_vec())
        .without_signed_attributes()
        .signer(cms_signer(&leaf)?)
        .build()
        .await?;
    let verified = verifier(&ca)?.verify_offline(&message, None)?;
    assert!(verified.signers()[0].signing_time().is_none());
    let err = verifier(&ca)?
        .require_signed_attributes()
        .verify_offline(&message, None)
        .err()
        .ok_or("accepted a signer without signed attributes")?;
    assert!(
        matches!(
            x509(&err),
            Some(X509Error::SignedAttributes { .. } | X509Error::Signer { .. })
        ),
        "{err}"
    );
    Ok(())
}

#[tokio::test]
async fn a_signer_whose_key_does_not_match_its_certificate_is_refused() -> TestResult {
    let ca = TestCa::new(KeyKind::Ed25519)?;
    let alice = ca.issue_end_entity("CN=Alice", KeyKind::Ed25519, Purpose::document_signing())?;
    let bob = ca.issue_end_entity("CN=Bob", KeyKind::Ed25519, Purpose::document_signing())?;
    let err = SignedDataBuilder::new(CONTENT.to_vec())
        .signer(CmsSigner::new(
            Arc::new(alice.signer()?),
            bob.certificate().clone(),
        ))
        .build()
        .await
        .err()
        .ok_or("built a message with a mismatched key")?;
    assert!(
        matches!(x509(&err), Some(X509Error::KeyMismatch { .. })),
        "{err}"
    );
    Ok(())
}

#[tokio::test]
async fn ml_dsa_digest_strength_is_enforced_with_signed_attributes() -> TestResult {
    let ca = TestCa::new(KeyKind::MlDsa87)?;
    let leaf = ca.issue_end_entity("CN=Signer", KeyKind::MlDsa87, Purpose::document_signing())?;
    // RFC 9882 Table 1: ML-DSA-87 needs SHA-512 (or SHAKE256) with
    // signed attributes; the builder refuses to create a weaker message.
    let result = SignedDataBuilder::new(CONTENT.to_vec())
        .signer(cms_signer(&leaf)?.digest(HashAlgorithm::Sha256))
        .build()
        .await;
    assert!(result.is_err(), "built an ML-DSA-87 message over SHA-256");
    Ok(())
}

fn rfc9882_case(level: &str) -> Result<(Certificate, SignedData), NetError> {
    let (cert, cms): (&[u8], &[u8]) = match level {
        "44" => (
            include_bytes!("data/x509/rfc9881/ml-dsa-44.der"),
            include_bytes!("data/x509/rfc9882/ml-dsa-44.der"),
        ),
        "65" => (
            include_bytes!("data/x509/rfc9881/ml-dsa-65.der"),
            include_bytes!("data/x509/rfc9882/ml-dsa-65.der"),
        ),
        _ => (
            include_bytes!("data/x509/rfc9881/ml-dsa-87.der"),
            include_bytes!("data/x509/rfc9882/ml-dsa-87.der"),
        ),
    };
    Ok((Certificate::from_der(cert)?, SignedData::from_der(cms)?))
}

/// RFC 9881 Appendix C certificates and RFC 9882 Appendix B / C / D
/// messages: published by the IETF, generated by other implementations.
#[test]
fn rfc9882_ml_dsa_examples_verify() -> TestResult {
    // The examples' certificates are valid 2020-02-03 to 2040-01-29.
    let at = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    for (level, algorithm) in [
        ("44", SignatureAlgorithm::MlDsa44),
        ("65", SignatureAlgorithm::MlDsa65),
        ("87", SignatureAlgorithm::MlDsa87),
    ] {
        let (cert, message) = rfc9882_case(level)?;
        assert_eq!(cert.signature_algorithm()?, algorithm);
        cert.verify_issued_by(&cert, &legalis_net::x509::AlgorithmPolicy::default())?;
        let validator = PathValidator::builder()
            .trust_anchor(cert.clone())
            .build()?;
        let policy = ValidationPolicy::builder(Purpose::any())
            .revocation(RevocationPolicy::None)
            .build()?;
        let verified = CmsVerifier::new(validator, policy)
            .validation_time(ValidationTime::At(at))
            .verify_offline(&message, None)?;
        let text = format!("ML-DSA-{level} signed-data example with signed attributes");
        assert_eq!(verified.content(), text.as_bytes());
        assert_eq!(verified.signers()[0].signature_algorithm(), algorithm);
        assert_eq!(verified.signers()[0].certificate(), &cert);
        // Changing one byte of the content breaks the message digest.
        let mut der = message.as_der().to_vec();
        let pos = der
            .windows(text.len())
            .position(|w| w == text.as_bytes())
            .ok_or("content not found")?;
        der[pos] ^= 0x20;
        let validator = PathValidator::builder()
            .trust_anchor(cert.clone())
            .build()?;
        let policy = ValidationPolicy::builder(Purpose::any())
            .revocation(RevocationPolicy::None)
            .build()?;
        assert!(
            CmsVerifier::new(validator, policy)
                .validation_time(ValidationTime::At(at))
                .verify_offline(&SignedData::from_der(&der)?, None)
                .is_err()
        );
    }
    Ok(())
}

/// DER `TSTInfo` (RFC 3161) for `imprint` at `gen_time`.
fn tst_info(digest: &[u8], gen_time: &str) -> Vec<u8> {
    fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        let len = content.len();
        if len < 0x80 {
            out.push(u8::try_from(len).unwrap_or(0));
        } else {
            let bytes = len.to_be_bytes();
            let skip = bytes.iter().take_while(|b| **b == 0).count();
            out.push(0x80 | u8::try_from(bytes.len() - skip).unwrap_or(0));
            out.extend_from_slice(&bytes[skip..]);
        }
        out.extend_from_slice(content);
        out
    }
    // SHA-256 AlgorithmIdentifier with absent parameters.
    let sha256 = tlv(
        0x30,
        &tlv(
            0x06,
            &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01],
        ),
    );
    let imprint = tlv(0x30, &[sha256, tlv(0x04, digest)].concat());
    // Policy 1.3.6.1.4.1.55555.3
    let policy = tlv(
        0x06,
        &[0x2b, 0x06, 0x01, 0x04, 0x01, 0x83, 0xb2, 0x23, 0x03],
    );
    tlv(
        0x30,
        &[
            tlv(0x02, &[1]),
            policy,
            imprint,
            tlv(0x02, &[0x2a]),
            tlv(0x18, gen_time.as_bytes()),
        ]
        .concat(),
    )
}

/// The TSA verifier, now built on the shared x509 module, accepts
/// time-stamp tokens signed with ML-DSA (RFC 9882) and RSASSA-PSS.
#[tokio::test]
async fn tsa_tokens_signed_with_ml_dsa_and_rsa_pss_verify() -> TestResult {
    let data = b"audit log segment 9";
    let digest = HashAlgorithm::Sha256.digest(data)?;
    for kind in [KeyKind::MlDsa65, KeyKind::Rsa2048] {
        let ca = TestCa::new(KeyKind::EcdsaP256)?;
        let tsa = ca.issue_end_entity("CN=Test TSA", kind, Purpose::time_stamping())?;
        let gen_time = SystemTime::now() - Duration::from_secs(60);
        let secs = gen_time.duration_since(UNIX_EPOCH)?.as_secs();
        let text = format_generalized(secs);
        let message = SignedDataBuilder::new(tst_info(&digest, &text))
            .content_type("1.2.840.113549.1.9.16.1.4")
            .signer(cms_signer(&tsa)?)
            .build()
            .await?;
        let token = TimeStampToken::from_der(message.as_der())?;
        let verifier = TimeStampVerifier::builder()
            .trust_anchor_der(ca.certificate().as_der().to_vec())
            .build()?;
        let verified = token.verify_data(&verifier, data)?;
        assert_eq!(
            verified.gen_time().duration_since(UNIX_EPOCH)?.as_secs(),
            secs
        );
        assert!(
            token.verify_data(&verifier, b"other data").is_err(),
            "{kind:?}"
        );
    }
    Ok(())
}

/// `YYYYMMDDHHMMSSZ` for a Unix time (proleptic Gregorian, UTC).
fn format_generalized(secs: u64) -> String {
    let days = secs / 86_400;
    let rem = secs % 86_400;
    // Civil-from-days (Howard Hinnant).
    let z = i64::try_from(days).unwrap_or(0) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}{m:02}{d:02}{:02}{:02}{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Without the ESS signing-certificate attribute the signer's certificate
/// is not bound by the signature (another certificate for the same key
/// can be substituted); consumers that rely on the certificate's purpose
/// or identity require the attribute.
#[tokio::test]
async fn the_signing_certificate_attribute_can_be_required() -> TestResult {
    let ca = TestCa::new(KeyKind::EcdsaP256)?;
    let leaf = ca.issue_end_entity("CN=Signer", KeyKind::EcdsaP256, Purpose::document_signing())?;
    let with = SignedDataBuilder::new(CONTENT.to_vec())
        .signer(cms_signer(&leaf)?)
        .build()
        .await?;
    let without = SignedDataBuilder::new(CONTENT.to_vec())
        .without_signing_certificate()
        .signer(cms_signer(&leaf)?)
        .build()
        .await?;
    let bare = SignedDataBuilder::new(CONTENT.to_vec())
        .without_signed_attributes()
        .signer(cms_signer(&leaf)?)
        .build()
        .await?;
    // Accepted by default.
    for message in [&with, &without, &bare] {
        verifier(&ca)?.verify_offline(message, None)?;
    }
    let strict = verifier(&ca)?.require_signing_certificate();
    strict.verify_offline(&with, None)?;
    for message in [&without, &bare] {
        let err = strict
            .verify_offline(message, None)
            .err()
            .ok_or("accepted a signer without the signing-certificate attribute")?;
        assert!(
            matches!(x509(&err), Some(X509Error::SignedAttributes { .. })),
            "{err}"
        );
    }
    Ok(())
}
