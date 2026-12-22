//! Path building over hostile certificate pools: a message may carry many
//! certificates that share one name and cross-certify each other. The
//! search must stay within its work budget and end quickly with
//! `PathCheck::WorkLimit` or `PathCheck::NoTrustedIssuer`, whether the pool
//! reaches it through `PathValidator::validate_offline`, a CMS
//! `SignedData` or an RFC 3161 time-stamp token.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use legalis_net::NetError;
use legalis_net::test_util::x509::{CertificateSpec, KeyKind, TestCa, TestEndEntity};
use legalis_net::tsa::{HashAlgorithm, TimeStampToken, TimeStampVerifier};
use legalis_net::x509::cms::{CmsSigner, CmsVerifier, SignedDataBuilder};
use legalis_net::x509::{
    Certificate, PathCheck, PathValidator, Purpose, RevocationPolicy, ValidationPolicy,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Generous for a debug build on a loaded machine; the unbounded search
/// took tens of seconds (and grows by x5 - x11 per extra certificate).
const BUDGET: Duration = Duration::from_secs(3);

const MESH: &str = "CN=Mesh CA,O=attacker";

/// `keys` self-signed CAs named [`MESH`] with distinct keys, and every
/// cross certificate between them (key `i` certified by key `j`, `i != j`):
/// `keys * keys` certificates in all, every one of them named `MESH` both
/// as subject and as issuer, every edge a valid signature.
fn mesh(keys: usize) -> Result<(Vec<TestCa>, Vec<Certificate>), NetError> {
    let roots: Vec<TestCa> = (0..keys)
        .map(|_| TestCa::root(CertificateSpec::ca(MESH, KeyKind::Ed25519).validity_days(-1, 30)))
        .collect::<Result<_, _>>()?;
    let mut pool: Vec<Certificate> = roots.iter().map(|r| r.certificate().clone()).collect();
    for (i, subject) in roots.iter().enumerate() {
        for (j, signer) in roots.iter().enumerate() {
            if i != j {
                let cross = signer.issue_ca(
                    &CertificateSpec::ca(MESH, KeyKind::Ed25519)
                        .with_key(subject.key_handle())
                        .validity_days(-1, 30),
                )?;
                pool.push(cross.certificate().clone());
            }
        }
    }
    Ok((roots, pool))
}

fn unrelated_validator() -> Result<PathValidator, NetError> {
    PathValidator::builder()
        .trust_anchor(TestCa::new(KeyKind::Ed25519)?.certificate().clone())
        .build()
}

fn policy(purpose: Purpose) -> Result<ValidationPolicy, NetError> {
    ValidationPolicy::builder(purpose)
        .revocation(RevocationPolicy::None)
        .build()
}

fn expect_bounded_refusal(err: &NetError, elapsed: Duration, what: &str) -> TestResult {
    assert!(
        elapsed < BUDGET,
        "{what}: the search took {elapsed:?} ({err})"
    );
    let path = err
        .as_x509()
        .and_then(|e| e.path_error())
        .ok_or_else(|| format!("{what}: not a path error: {err}"))?;
    assert!(
        matches!(
            path.check(),
            PathCheck::WorkLimit | PathCheck::NoTrustedIssuer
        ),
        "{what}: {err}"
    );
    Ok(())
}

#[test]
fn a_same_name_mesh_is_searched_within_the_work_budget() -> TestResult {
    // 8 keys: 64 certificates.
    let (roots, pool) = mesh(8)?;
    assert_eq!(pool.len(), 64);
    let leaf = roots[0].issue_end_entity("CN=Leaf", KeyKind::Ed25519, Purpose::any())?;
    let validator = unrelated_validator()?;
    let start = Instant::now();
    let err = validator
        .validate_offline(
            leaf.certificate(),
            &pool,
            SystemTime::now(),
            &policy(Purpose::any())?,
        )
        .err()
        .ok_or("validated against an unrelated anchor")?;
    expect_bounded_refusal(&err, start.elapsed(), "validate_offline")
}

#[test]
fn self_signed_same_name_certificates_are_dead_ends() -> TestResult {
    // 64 self-signed CAs that share one name: none signs another.
    let roots: Vec<TestCa> = (0..64)
        .map(|_| TestCa::root(CertificateSpec::ca(MESH, KeyKind::Ed25519).validity_days(-1, 30)))
        .collect::<Result<_, _>>()?;
    let pool: Vec<Certificate> = roots.iter().map(|r| r.certificate().clone()).collect();
    let leaf = roots[0].issue_end_entity("CN=Leaf", KeyKind::Ed25519, Purpose::any())?;
    let start = Instant::now();
    let err = unrelated_validator()?
        .validate_offline(
            leaf.certificate(),
            &pool,
            SystemTime::now(),
            &policy(Purpose::any())?,
        )
        .err()
        .ok_or("validated against an unrelated anchor")?;
    expect_bounded_refusal(&err, start.elapsed(), "self-signed mesh")
}

/// The search budget does not stop a real path behind a few decoys.
#[test]
fn a_real_path_is_still_found_next_to_decoys() -> TestResult {
    let root = TestCa::new(KeyKind::Ed25519)?;
    let issuing = root.issue_intermediate("CN=Issuing CA,O=legalis", KeyKind::Ed25519)?;
    let leaf = issuing.issue_end_entity("CN=Clerk", KeyKind::Ed25519, Purpose::any())?;
    let mut pool: Vec<Certificate> = (0..16)
        .map(|_| {
            TestCa::root(
                CertificateSpec::ca("CN=Issuing CA,O=legalis", KeyKind::Ed25519)
                    .validity_days(-1, 30),
            )
            .map(|ca| ca.certificate().clone())
        })
        .collect::<Result<_, _>>()?;
    pool.push(issuing.certificate().clone());
    let path = PathValidator::builder()
        .trust_anchor(root.certificate().clone())
        .build()?
        .validate_offline(
            leaf.certificate(),
            &pool,
            SystemTime::now(),
            &policy(Purpose::any())?,
        )?;
    assert_eq!(path.certificates().len(), 2);
    Ok(())
}

fn cms_signer(leaf: &TestEndEntity) -> Result<CmsSigner, NetError> {
    Ok(CmsSigner::new(
        Arc::new(leaf.signer()?),
        leaf.certificate().clone(),
    ))
}

#[tokio::test]
async fn a_mesh_inside_a_cms_message_is_searched_within_the_work_budget() -> TestResult {
    // 7 keys: 49 certificates, plus the signer's (the CMS limit is 64).
    let (roots, pool) = mesh(7)?;
    let leaf =
        roots[0].issue_end_entity("CN=Signer", KeyKind::Ed25519, Purpose::document_signing())?;
    let mut builder = SignedDataBuilder::new(b"content".to_vec()).signer(cms_signer(&leaf)?);
    for cert in pool {
        builder = builder.certificate(cert);
    }
    let message = builder.build().await?;
    let verifier = CmsVerifier::new(unrelated_validator()?, policy(Purpose::document_signing())?);
    let start = Instant::now();
    let err = verifier
        .verify_offline(&message, None)
        .err()
        .ok_or("verified against an unrelated anchor")?;
    expect_bounded_refusal(&err, start.elapsed(), "CMS")
}

/// DER `TSTInfo` (RFC 3161) for a SHA-256 `digest` at `gen_time`.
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
    let sha256 = tlv(
        0x30,
        &tlv(
            0x06,
            &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01],
        ),
    );
    let imprint = tlv(0x30, &[sha256, tlv(0x04, digest)].concat());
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

/// `YYYYMMDDHHMMSSZ` for a Unix time (proleptic Gregorian, UTC).
fn format_generalized(secs: u64) -> String {
    let days = secs / 86_400;
    let rem = secs % 86_400;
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

#[tokio::test]
async fn a_mesh_inside_a_time_stamp_token_is_searched_within_the_work_budget() -> TestResult {
    let (roots, pool) = mesh(7)?;
    let tsa =
        roots[0].issue_end_entity("CN=Mesh TSA", KeyKind::Ed25519, Purpose::time_stamping())?;
    let data = b"audit log segment";
    let digest = HashAlgorithm::Sha256.digest(data)?;
    let secs = (SystemTime::now() - Duration::from_secs(60))
        .duration_since(UNIX_EPOCH)?
        .as_secs();
    let mut builder = SignedDataBuilder::new(tst_info(&digest, &format_generalized(secs)))
        .content_type("1.2.840.113549.1.9.16.1.4")
        .signer(cms_signer(&tsa)?);
    for cert in pool {
        builder = builder.certificate(cert);
    }
    let message = builder.build().await?;
    let token = TimeStampToken::from_der(message.as_der())?;
    let verifier = TimeStampVerifier::builder()
        .trust_anchor_der(
            TestCa::new(KeyKind::Ed25519)?
                .certificate()
                .as_der()
                .to_vec(),
        )
        .build()?;
    let start = Instant::now();
    let err = token
        .verify_data(&verifier, data)
        .err()
        .ok_or("verified against an unrelated anchor")?;
    let elapsed = start.elapsed();
    assert!(
        elapsed < BUDGET,
        "time-stamp token: took {elapsed:?} ({err})"
    );
    match err.as_x509().and_then(|e| e.path_error()) {
        Some(path) => assert!(
            matches!(
                path.check(),
                PathCheck::WorkLimit | PathCheck::NoTrustedIssuer
            ),
            "time-stamp token: {err}"
        ),
        None => {
            let text = err.to_string();
            assert!(
                text.contains("path search work limit") || text.contains("no trusted issuer"),
                "time-stamp token: {text}"
            );
        }
    }
    Ok(())
}
