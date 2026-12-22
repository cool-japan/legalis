//! RFC 5280 section 6 path validation against the run-time test PKI:
//! every key type, every check, failures naming the check and the
//! certificate.

use std::time::{Duration, SystemTime};

use legalis_net::NetError;
use legalis_net::test_util::x509::{CertificateSpec, KeyKind, Subtree, TestCa};
use legalis_net::x509::{
    AlgorithmPolicy, Certificate, KeyPurpose, KeyUsageBit, PathCheck, PathError, PathValidator,
    Purpose, RevocationPolicy, RevocationStatus, ValidationPolicy,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DAY: Duration = Duration::from_secs(86_400);

fn path_error(err: &NetError) -> Option<&PathError> {
    err.as_x509().and_then(|e| e.path_error())
}

fn policy(purpose: Purpose) -> Result<ValidationPolicy, NetError> {
    ValidationPolicy::builder(purpose)
        .revocation(RevocationPolicy::None)
        .build()
}

fn validator(anchor: &TestCa, intermediates: &[&TestCa]) -> Result<PathValidator, NetError> {
    PathValidator::builder()
        .trust_anchor(anchor.certificate().clone())
        .intermediates(intermediates.iter().map(|ca| ca.certificate().clone()))
        .build()
}

/// Assert that validation fails with `check` on certificate `index`.
fn expect_failure(
    result: Result<impl std::fmt::Debug, NetError>,
    check: PathCheck,
    index: usize,
) -> TestResult {
    let err = match result {
        Ok(ok) => return Err(format!("expected {check} failure, got {ok:?}").into()),
        Err(err) => err,
    };
    let path = path_error(&err).ok_or_else(|| format!("not a path error: {err}"))?;
    assert_eq!(path.check(), check, "{err}");
    assert_eq!(path.index(), index, "{err}");
    assert!(!path.detail().is_empty());
    Ok(())
}

#[test]
fn three_level_chain_with_post_quantum_keys_validates() -> TestResult {
    let root = TestCa::new(KeyKind::EcdsaP384)?;
    let issuing = root.issue_intermediate("CN=Issuing CA,O=legalis", KeyKind::MlDsa65)?;
    let leaf = issuing.issue_end_entity(
        "CN=Clerk,O=legalis",
        KeyKind::MlDsa44,
        Purpose::document_signing(),
    )?;
    let validator = validator(&root, &[])?;
    let path = validator.validate_offline(
        leaf.certificate(),
        &[issuing.certificate().clone()],
        SystemTime::now(),
        &policy(Purpose::document_signing())?,
    )?;
    assert_eq!(path.end_entity(), leaf.certificate());
    assert_eq!(path.trust_anchor(), root.certificate());
    assert!(path.certificates().contains(issuing.certificate()));
    assert!(
        path.revocation()
            .iter()
            .all(|s| *s == RevocationStatus::NotChecked)
    );
    assert!(path.to_string().contains("CN=Clerk"));
    Ok(())
}

#[test]
fn every_key_kind_signs_and_is_signed() -> TestResult {
    let kinds = [
        KeyKind::Ed25519,
        KeyKind::EcdsaP256,
        KeyKind::EcdsaP384,
        KeyKind::Rsa2048,
        KeyKind::Rsa2048Pkcs1,
        KeyKind::MlDsa44,
        KeyKind::MlDsa65,
        KeyKind::MlDsa87,
    ];
    for kind in kinds {
        let root = TestCa::new(kind)?;
        let leaf = root.issue_end_entity("CN=Leaf", kind, Purpose::any())?;
        let path = validator(&root, &[])?.validate_offline(
            leaf.certificate(),
            &[],
            SystemTime::now(),
            &policy(Purpose::any())?,
        )?;
        assert_eq!(path.end_entity(), leaf.certificate(), "{kind:?}");
        leaf.certificate()
            .verify_issued_by(root.certificate(), &AlgorithmPolicy::default())
            .map_err(|e| format!("{kind:?}: {e}"))?;
    }
    Ok(())
}

#[test]
fn validity_is_checked_at_the_validation_time() -> TestResult {
    let root = TestCa::new(KeyKind::EcdsaP256)?;
    let leaf = root.issue(
        &CertificateSpec::end_entity("CN=Old", KeyKind::EcdsaP256, &Purpose::any())
            .validity_days(-30, -10),
    )?;
    let v = validator(&root, &[])?;
    let p = policy(Purpose::any())?;
    expect_failure(
        v.validate_offline(leaf.certificate(), &[], SystemTime::now(), &p),
        PathCheck::Validity,
        0,
    )?;
    let then = SystemTime::now() - 20 * DAY;
    let path = v.validate_offline(leaf.certificate(), &[], then, &p)?;
    assert_eq!(path.validation_time(), then);

    // A not-yet-valid intermediate fails at index 1.
    let future = root
        .issue_ca(&CertificateSpec::ca("CN=Future CA", KeyKind::EcdsaP256).validity_days(5, 50))?;
    let leaf = future.issue(
        &CertificateSpec::end_entity("CN=Leaf", KeyKind::EcdsaP256, &Purpose::any())
            .validity_days(-1, 60),
    )?;
    expect_failure(
        v.validate_offline(
            leaf.certificate(),
            &[future.certificate().clone()],
            SystemTime::now(),
            &p,
        ),
        PathCheck::Validity,
        1,
    )
}

#[test]
fn an_issuer_without_ca_rights_is_refused() -> TestResult {
    let root = TestCa::new(KeyKind::EcdsaP256)?;
    let p = policy(Purpose::any())?;
    let v = validator(&root, &[])?;

    let not_ca = root.issue_ca(
        &CertificateSpec::ca("CN=Not a CA", KeyKind::EcdsaP256).basic_constraints(Some(false)),
    )?;
    let leaf = not_ca.issue_end_entity("CN=Leaf", KeyKind::EcdsaP256, Purpose::any())?;
    expect_failure(
        v.validate_offline(
            leaf.certificate(),
            &[not_ca.certificate().clone()],
            SystemTime::now(),
            &p,
        ),
        PathCheck::BasicConstraints,
        1,
    )?;

    let no_bc = root.issue_ca(
        &CertificateSpec::ca("CN=No basicConstraints", KeyKind::EcdsaP256).basic_constraints(None),
    )?;
    let leaf = no_bc.issue_end_entity("CN=Leaf", KeyKind::EcdsaP256, Purpose::any())?;
    expect_failure(
        v.validate_offline(
            leaf.certificate(),
            &[no_bc.certificate().clone()],
            SystemTime::now(),
            &p,
        ),
        PathCheck::BasicConstraints,
        1,
    )?;

    let no_cert_sign = root.issue_ca(
        &CertificateSpec::ca("CN=No keyCertSign", KeyKind::EcdsaP256)
            .key_usage(Some(&[KeyUsageBit::DigitalSignature, KeyUsageBit::CrlSign])),
    )?;
    let leaf = no_cert_sign.issue_end_entity("CN=Leaf", KeyKind::EcdsaP256, Purpose::any())?;
    expect_failure(
        v.validate_offline(
            leaf.certificate(),
            &[no_cert_sign.certificate().clone()],
            SystemTime::now(),
            &p,
        ),
        PathCheck::KeyUsage,
        1,
    )
}

#[test]
fn path_length_constraints_are_enforced() -> TestResult {
    let root = TestCa::new(KeyKind::Ed25519)?;
    let first = root.issue_ca(&CertificateSpec::ca("CN=First", KeyKind::Ed25519).path_len(0))?;
    let second = first.issue_intermediate("CN=Second", KeyKind::Ed25519)?;
    let leaf = second.issue_end_entity("CN=Leaf", KeyKind::Ed25519, Purpose::any())?;
    let chain = [first.certificate().clone(), second.certificate().clone()];
    expect_failure(
        validator(&root, &[])?.validate_offline(
            leaf.certificate(),
            &chain,
            SystemTime::now(),
            &policy(Purpose::any())?,
        ),
        PathCheck::PathLength,
        1,
    )?;

    // pathLen 1 allows the same chain.
    let first = root.issue_ca(&CertificateSpec::ca("CN=First", KeyKind::Ed25519).path_len(1))?;
    let second = first.issue_intermediate("CN=Second", KeyKind::Ed25519)?;
    let leaf = second.issue_end_entity("CN=Leaf", KeyKind::Ed25519, Purpose::any())?;
    validator(&root, &[&first, &second])?.validate_offline(
        leaf.certificate(),
        &[],
        SystemTime::now(),
        &policy(Purpose::any())?,
    )?;
    Ok(())
}

#[test]
fn the_end_entity_purpose_is_checked() -> TestResult {
    let root = TestCa::new(KeyKind::EcdsaP256)?;
    let tsa = root.issue_end_entity("CN=TSA", KeyKind::EcdsaP256, Purpose::time_stamping())?;
    let v = validator(&root, &[])?;
    v.validate_offline(
        tsa.certificate(),
        &[],
        SystemTime::now(),
        &policy(Purpose::time_stamping())?,
    )?;
    expect_failure(
        v.validate_offline(
            tsa.certificate(),
            &[],
            SystemTime::now(),
            &policy(Purpose::document_signing())?,
        ),
        PathCheck::ExtendedKeyUsage,
        0,
    )?;

    // A key usage that does not allow signatures.
    let encipher = root.issue(
        &CertificateSpec::end_entity("CN=Encipher", KeyKind::EcdsaP256, &Purpose::any())
            .key_usage(Some(&[KeyUsageBit::KeyAgreement])),
    )?;
    expect_failure(
        v.validate_offline(
            encipher.certificate(),
            &[],
            SystemTime::now(),
            &policy(Purpose::document_signing().allow_absent_eku())?,
        ),
        PathCheck::KeyUsage,
        0,
    )?;

    // A CA whose own EKU excludes the purpose constrains its subtree.
    let ca = root.issue_ca(
        &CertificateSpec::ca("CN=TLS-only CA", KeyKind::EcdsaP256)
            .extended_key_usage(&[KeyPurpose::ServerAuth], false),
    )?;
    let signer =
        ca.issue_end_entity("CN=Signer", KeyKind::EcdsaP256, Purpose::document_signing())?;
    expect_failure(
        v.validate_offline(
            signer.certificate(),
            &[ca.certificate().clone()],
            SystemTime::now(),
            &policy(Purpose::document_signing())?,
        ),
        PathCheck::ExtendedKeyUsage,
        1,
    )?;
    v.validate_offline(
        signer.certificate(),
        &[ca.certificate().clone()],
        SystemTime::now(),
        &policy(Purpose::document_signing().ignore_ca_eku())?,
    )?;
    Ok(())
}

#[test]
fn name_constraints_are_enforced() -> TestResult {
    let root = TestCa::new(KeyKind::EcdsaP256)?;
    let constrained = root.issue_ca(
        &CertificateSpec::ca("CN=Constrained CA,O=Legalis", KeyKind::EcdsaP256)
            .permit(Subtree::Dns("legalis.example".to_string()))
            .permit(Subtree::Directory("O=Legalis".to_string()))
            .exclude(Subtree::Dns("secret.legalis.example".to_string())),
    )?;
    let v = validator(&root, &[&constrained])?;
    let p = policy(Purpose::any())?;
    let issue = |subject: &str, dns: &str| {
        constrained.issue(
            &CertificateSpec::end_entity(subject, KeyKind::EcdsaP256, &Purpose::any())
                .dns_name(dns),
        )
    };
    let ok = issue("CN=www,O=Legalis", "www.legalis.example")?;
    v.validate_offline(ok.certificate(), &[], SystemTime::now(), &p)?;
    let outside = issue("CN=www,O=Legalis", "www.other.example")?;
    expect_failure(
        v.validate_offline(outside.certificate(), &[], SystemTime::now(), &p),
        PathCheck::NameConstraints,
        0,
    )?;
    let excluded = issue("CN=www,O=Legalis", "a.secret.legalis.example")?;
    expect_failure(
        v.validate_offline(excluded.certificate(), &[], SystemTime::now(), &p),
        PathCheck::NameConstraints,
        0,
    )?;
    let wrong_dn = issue("CN=www,O=Other", "www.legalis.example")?;
    expect_failure(
        v.validate_offline(wrong_dn.certificate(), &[], SystemTime::now(), &p),
        PathCheck::NameConstraints,
        0,
    )?;

    // A constraint on a name form that cannot be processed refuses a path
    // whose certificates carry a name of that form (RFC 5280 section
    // 4.2.1.10), and does not affect one that carries none.
    let odd = root.issue_ca(
        &CertificateSpec::ca("CN=Odd CA", KeyKind::EcdsaP256)
            .permit(Subtree::RegisteredId("1.2.3.4".to_string())),
    )?;
    let plain = odd.issue_end_entity("CN=Leaf", KeyKind::EcdsaP256, Purpose::any())?;
    v.validate_offline(
        plain.certificate(),
        &[odd.certificate().clone()],
        SystemTime::now(),
        &p,
    )?;
    // subjectAltName: SEQUENCE { [8] registeredID 1.2.3.4.5 }
    let registered = odd.issue(
        &CertificateSpec::end_entity("CN=Leaf", KeyKind::EcdsaP256, &Purpose::any()).extension(
            "2.5.29.17",
            false,
            &[0x30, 0x06, 0x88, 0x04, 0x2a, 0x03, 0x04, 0x05],
        ),
    )?;
    expect_failure(
        v.validate_offline(
            registered.certificate(),
            &[odd.certificate().clone()],
            SystemTime::now(),
            &p,
        ),
        PathCheck::UnsupportedNameConstraint,
        0,
    )
}

#[test]
fn unknown_critical_extensions_are_refused() -> TestResult {
    let root = TestCa::new(KeyKind::Ed25519)?;
    let leaf = root.issue(
        &CertificateSpec::end_entity("CN=Leaf", KeyKind::Ed25519, &Purpose::any()).extension(
            "1.3.6.1.4.1.55555.1",
            true,
            &[0x05, 0x00],
        ),
    )?;
    assert_eq!(
        leaf.certificate().unhandled_critical_extensions(),
        ["1.3.6.1.4.1.55555.1".to_string()]
    );
    expect_failure(
        validator(&root, &[])?.validate_offline(
            leaf.certificate(),
            &[],
            SystemTime::now(),
            &policy(Purpose::any())?,
        ),
        PathCheck::CriticalExtension,
        0,
    )?;
    // The same extension non-critical is ignored.
    let leaf = root.issue(
        &CertificateSpec::end_entity("CN=Leaf", KeyKind::Ed25519, &Purpose::any()).extension(
            "1.3.6.1.4.1.55555.1",
            false,
            &[0x05, 0x00],
        ),
    )?;
    validator(&root, &[])?.validate_offline(
        leaf.certificate(),
        &[],
        SystemTime::now(),
        &policy(Purpose::any())?,
    )?;
    Ok(())
}

#[test]
fn key_sizes_below_the_policy_minimum_are_refused() -> TestResult {
    let root = TestCa::new(KeyKind::EcdsaP256)?;
    let leaf = root.issue_end_entity("CN=Leaf", KeyKind::Rsa2048, Purpose::any())?;
    let strict = ValidationPolicy::builder(Purpose::any())
        .revocation(RevocationPolicy::None)
        .algorithms(AlgorithmPolicy::default().with_min_rsa_bits(3072)?)
        .build()?;
    expect_failure(
        validator(&root, &[])?.validate_offline(
            leaf.certificate(),
            &[],
            SystemTime::now(),
            &strict,
        ),
        PathCheck::KeySize,
        0,
    )?;
    assert!(AlgorithmPolicy::default().with_min_rsa_bits(1024).is_err());
    Ok(())
}

#[test]
fn a_certificate_signed_by_another_key_with_the_same_name_fails_the_signature_check() -> TestResult
{
    let root = TestCa::new(KeyKind::EcdsaP256)?;
    let real = root.issue_intermediate("CN=Twin CA", KeyKind::EcdsaP256)?;
    let impostor = root.issue_intermediate("CN=Twin CA", KeyKind::EcdsaP256)?;
    let leaf = impostor.issue_end_entity("CN=Leaf", KeyKind::EcdsaP256, Purpose::any())?;
    let err = validator(&root, &[&real])?.validate_offline(
        leaf.certificate(),
        &[],
        SystemTime::now(),
        &policy(Purpose::any())?,
    );
    expect_failure(err, PathCheck::Signature, 0)?;
    // With the right intermediate in the message, the search finds it.
    validator(&root, &[&real])?.validate_offline(
        leaf.certificate(),
        &[impostor.certificate().clone()],
        SystemTime::now(),
        &policy(Purpose::any())?,
    )?;
    Ok(())
}

#[test]
fn unknown_roots_and_long_paths_are_refused() -> TestResult {
    let root = TestCa::new(KeyKind::Ed25519)?;
    let other = TestCa::new(KeyKind::Ed25519)?;
    let leaf = other.issue_end_entity("CN=Leaf", KeyKind::Ed25519, Purpose::any())?;
    let err = validator(&root, &[])?
        .validate_offline(
            leaf.certificate(),
            &[],
            SystemTime::now(),
            &policy(Purpose::any())?,
        )
        .err()
        .ok_or("validated without a trusted issuer")?;
    assert_eq!(
        path_error(&err).map(PathError::check),
        Some(PathCheck::NoTrustedIssuer)
    );

    let mut cas = vec![root.clone()];
    for i in 0..4 {
        let next =
            cas[cas.len() - 1].issue_intermediate(&format!("CN=Level {i}"), KeyKind::Ed25519)?;
        cas.push(next);
    }
    let leaf = cas[cas.len() - 1].issue_end_entity("CN=Deep", KeyKind::Ed25519, Purpose::any())?;
    let chain: Vec<Certificate> = cas[1..].iter().map(|c| c.certificate().clone()).collect();
    let short = ValidationPolicy::builder(Purpose::any())
        .revocation(RevocationPolicy::None)
        .max_intermediates(2)
        .build()?;
    let err = validator(&root, &[])?
        .validate_offline(leaf.certificate(), &chain, SystemTime::now(), &short)
        .err()
        .ok_or("validated a path longer than allowed")?;
    assert_eq!(
        path_error(&err).map(PathError::check),
        Some(PathCheck::PathTooLong)
    );
    validator(&root, &[])?.validate_offline(
        leaf.certificate(),
        &chain,
        SystemTime::now(),
        &policy(Purpose::any())?,
    )?;
    Ok(())
}

#[test]
fn certificate_policies_are_processed() -> TestResult {
    const P1: &str = "1.3.6.1.4.1.55555.2.1";
    const P2: &str = "1.3.6.1.4.1.55555.2.2";
    let root = TestCa::new(KeyKind::EcdsaP256)?;
    let ca = root.issue_ca(&CertificateSpec::ca("CN=Policy CA", KeyKind::EcdsaP256).policy(P1))?;
    let leaf = ca.issue(
        &CertificateSpec::end_entity("CN=Leaf", KeyKind::EcdsaP256, &Purpose::any()).policy(P1),
    )?;
    let v = validator(&root, &[&ca])?;
    let explicit = |set: &[&str]| {
        ValidationPolicy::builder(Purpose::any())
            .revocation(RevocationPolicy::None)
            .require_explicit_policy()
            .initial_policies(set.iter().copied())
            .build()
    };
    let path = v.validate_offline(
        leaf.certificate(),
        &[],
        SystemTime::now(),
        &explicit(&[P1])?,
    )?;
    assert_eq!(path.valid_policies(), Some(&[P1.to_string()][..]));
    expect_failure(
        v.validate_offline(
            leaf.certificate(),
            &[],
            SystemTime::now(),
            &explicit(&[P2])?,
        ),
        PathCheck::Policy,
        0,
    )
}

#[test]
fn the_policy_builder_refuses_unset_revocation_and_bad_limits() {
    assert!(ValidationPolicy::builder(Purpose::any()).build().is_err());
    assert!(
        ValidationPolicy::builder(Purpose::any())
            .revocation(RevocationPolicy::None)
            .max_intermediates(1000)
            .build()
            .is_err()
    );
    assert!(PathValidator::builder().build().is_err());
}

/// OpenSSL-made fixtures (`tests/data/x509/legacy`, valid 2026-12-01 to
/// 2036-12-01): an RSA-1024 end entity and a SHA-1-signed end entity under
/// an RSA-2048 root. The default policy refuses both; the legacy policy
/// is the only way to accept SHA-1.
#[test]
fn small_rsa_keys_and_sha1_are_refused_by_default() -> TestResult {
    let root = Certificate::from_der(include_bytes!("data/x509/legacy/root.der"))?;
    let small = Certificate::from_der(include_bytes!("data/x509/legacy/rsa1024-leaf.der"))?;
    let sha1 = Certificate::from_der(include_bytes!("data/x509/legacy/sha1-leaf.der"))?;
    let at = std::time::UNIX_EPOCH + Duration::from_secs(1_798_761_600); // 2027-01-01
    let v = PathValidator::builder().trust_anchor(root).build()?;
    let default = policy(Purpose::any())?;
    expect_failure(
        v.validate_offline(&small, &[], at, &default),
        PathCheck::KeySize,
        0,
    )?;
    expect_failure(
        v.validate_offline(&sha1, &[], at, &default),
        PathCheck::Algorithm,
        0,
    )?;
    let legacy = ValidationPolicy::builder(Purpose::any())
        .revocation(RevocationPolicy::None)
        .algorithms(AlgorithmPolicy::legacy_allow_sha1())
        .build()?;
    v.validate_offline(&sha1, &[], at, &legacy)?;
    Ok(())
}
