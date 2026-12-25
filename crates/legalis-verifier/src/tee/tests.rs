//! Tests of the attestation verifiers against evidence made by a test PKI.
//!
//! `real_evidence` at the end checks a quote and a report recorded on real
//! Intel and AMD hardware against the vendors' own roots. The other
//! fixtures are written byte by byte from the
//! offsets of the cited specifications (literals, not the parser's
//! constants) and signed with test keys whose certificates chain to a test
//! root that the tests pin in place of the Intel SGX Root CA and the AMD
//! ARK. Like the real ARK and ASK, the test ARK and ASK sign with
//! RSASSA-PSS (2048-bit test keys; AMD's are 4096-bit), the VCEK is P-384.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use legalis_core::clock::FixedClock;
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
use legalis_crypto::external::{
    EcdsaEncoding, ExternalDigest, ExternalKeyPolicy, ExternalPrivateKey, ExternalPublicKey,
    ExternalScheme,
};
use legalis_net::test_util::x509::{CertificateSpec, KeyKind, TestCa, TestEndEntity, TestKey};
use legalis_net::x509::{PathValidator, Purpose, RevocationPolicy};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};

use super::sev_snp::SevSnpVerifier;
use super::sgx::SgxDcapVerifier;
use super::sgx_collateral::{SgxCollateral, SignedCollateral};
use super::*;
use crate::StatuteVerifier;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DAY: u64 = 86_400;
/// 2026-01-01T00:00:00Z.
const NOT_BEFORE: u64 = 1_767_225_600;
/// 2026-06-01T00:00:00Z, the validation time.
const NOW: u64 = 1_780_272_000;

fn time(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
}

fn clock() -> Result<Arc<FixedClock>, Box<dyn std::error::Error>> {
    let seconds = i64::try_from(NOW)?;
    Ok(Arc::new(
        FixedClock::from_unix_seconds(seconds).ok_or("clock")?,
    ))
}

fn ca_spec(subject: &str, kind: KeyKind) -> CertificateSpec {
    CertificateSpec::ca(subject, kind).validity(time(NOT_BEFORE), time(NOT_BEFORE + 1460 * DAY))
}

fn leaf_spec(subject: &str, kind: KeyKind) -> CertificateSpec {
    CertificateSpec::end_entity(subject, kind, &Purpose::any())
        .validity(time(NOT_BEFORE), time(NOT_BEFORE + 1460 * DAY))
}

fn private_key(key: &TestKey) -> Result<ExternalPrivateKey, Box<dyn std::error::Error>> {
    Ok(ExternalPrivateKey::from_pkcs8_der(
        key.pkcs8_der(),
        &ExternalKeyPolicy::default(),
    )?)
}

fn statute() -> Statute {
    Statute::new("s-1", "Benefit", Effect::new(EffectType::Grant, "benefit"))
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
}

// ---------------------------------------------------------------- SGX ----

const MR_ENCLAVE: [u8; 32] = [0x11; 32];
const MR_SIGNER: [u8; 32] = [0x22; 32];
const QE_MR_SIGNER: [u8; 32] = [0x33; 32];

struct SgxPki {
    root: TestCa,
    platform: TestCa,
    pck: TestEndEntity,
    pck_key: ExternalPrivateKey,
    attestation_key: ExternalPrivateKey,
    attestation_point: Vec<u8>,
    tcb_signer: TestEndEntity,
}

/// A DER element with a short or two-byte length.
fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    match content.len() {
        n @ 0..=0x7f => out.push(n as u8),
        n @ 0x80..=0xff => out.extend([0x81, n as u8]),
        n => {
            out.push(0x82);
            out.extend((n as u16).to_be_bytes());
        }
    }
    out.extend_from_slice(content);
    out
}

fn der_u8(n: u8) -> Vec<u8> {
    if n < 0x80 {
        tlv(2, &[n])
    } else {
        tlv(2, &[0, n])
    }
}

const FMSPC: [u8; 6] = [0x00, 0xA0, 0x67, 0x11, 0x00, 0x00];

/// The SGX extension: component SVNs 5, 5, 200, 0, ...; PCE SVN 13.
fn sgx_extension() -> Vec<u8> {
    let entry = |arcs: &[u8], value: Vec<u8>| {
        let mut oid = vec![0x2A, 0x86, 0x48, 0x86, 0xF8, 0x4D, 0x01, 0x0D, 0x01];
        oid.extend_from_slice(arcs);
        let mut content = tlv(6, &oid);
        content.extend(value);
        tlv(0x30, &content)
    };
    let mut tcb = Vec::new();
    for n in 1..=16u8 {
        let svn = match n {
            1 | 2 => 5,
            3 => 200,
            _ => 0,
        };
        tcb.extend(entry(&[2, n], der_u8(svn)));
    }
    tcb.extend(entry(&[2, 17], der_u8(13)));
    tcb.extend(entry(&[2, 18], tlv(4, &[0; 16])));
    let mut all = entry(&[1], tlv(4, &[9; 16]));
    all.extend(entry(&[2], tlv(0x30, &tcb)));
    all.extend(entry(&[3], tlv(4, &[0, 0])));
    all.extend(entry(&[4], tlv(4, &FMSPC)));
    all.extend(entry(&[5], tlv(10, &[0])));
    tlv(0x30, &all)
}

/// TCB info with two levels; `first` are the SVNs of the first.
fn tcb_info(first: [u8; 16], pce_svn: u16, status: &str) -> serde_json::Value {
    let level = |svns: [u8; 16], pcesvn: u16, status: &str, advisory: &str| {
        serde_json::json!({
            "tcb": {
                "sgxtcbcomponents":
                    svns.iter().map(|svn| serde_json::json!({"svn": svn})).collect::<Vec<_>>(),
                "pcesvn": pcesvn,
            },
            "tcbDate": "2026-02-01T00:00:00Z",
            "tcbStatus": status,
            "advisoryIDs": [advisory],
        })
    };
    let mut low = [0u8; 16];
    low[0] = 1;
    serde_json::json!({
        "id": "SGX", "version": 3,
        "issueDate": "2026-05-15T00:00:00Z", "nextUpdate": "2026-06-14T00:00:00Z",
        "fmspc": "00A067110000", "pceId": "0000", "tcbType": 0,
        "tcbEvaluationDataNumber": 20,
        "tcbLevels": [
            level(first, pce_svn, status, "INTEL-SA-TEST-1"),
            level(low, 1, "OutOfDate", "INTEL-SA-TEST-2"),
        ],
    })
}

fn current_tcb_info() -> serde_json::Value {
    let mut svns = [0u8; 16];
    svns[..3].copy_from_slice(&[5, 5, 200]);
    tcb_info(svns, 13, "UpToDate")
}

fn qe_identity() -> serde_json::Value {
    serde_json::json!({
        "id": "QE", "version": 2,
        "issueDate": "2026-05-15T00:00:00Z", "nextUpdate": "2026-06-14T00:00:00Z",
        "tcbEvaluationDataNumber": 19,
        "miscselect": "00000000", "miscselectMask": "FFFFFFFF",
        "attributes": "11000000000000000000000000000000",
        "attributesMask": "FBFFFFFFFFFFFFFF0000000000000000",
        "mrsigner": "33".repeat(32), "isvprodid": 1,
        "tcbLevels": [
            {"tcb": {"isvsvn": 8}, "tcbDate": "2026-02-01T00:00:00Z", "tcbStatus": "UpToDate"},
            {"tcb": {"isvsvn": 5}, "tcbDate": "2020-02-01T00:00:00Z", "tcbStatus": "OutOfDate"},
        ],
    })
}

#[derive(Clone)]
struct SgxBody {
    flags: u64,
    mr_enclave: [u8; 32],
    mr_signer: [u8; 32],
    isv_prod_id: u16,
    isv_svn: u16,
    report_data: [u8; 64],
}

impl SgxBody {
    fn new(report_data: [u8; 64]) -> Self {
        Self {
            flags: 0x05, // INIT | MODE64BIT
            mr_enclave: MR_ENCLAVE,
            mr_signer: MR_SIGNER,
            isv_prod_id: 7,
            isv_svn: 3,
            report_data,
        }
    }
}

impl SgxPki {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let root = TestCa::root(ca_spec(
            "CN=Test SGX Root CA,O=legalis tests",
            KeyKind::EcdsaP256,
        ))?;
        let platform = root.issue_ca(&ca_spec(
            "CN=Test SGX PCK Platform CA,O=legalis tests",
            KeyKind::EcdsaP256,
        ))?;
        let pck = platform.issue(
            &leaf_spec(
                "CN=Test SGX PCK Certificate,O=legalis tests",
                KeyKind::EcdsaP256,
            )
            .extension("1.2.840.113741.1.13.1", false, &sgx_extension()),
        )?;
        let tcb_signer = root.issue(&leaf_spec(
            "CN=Test SGX TCB Signing,O=legalis tests",
            KeyKind::EcdsaP256,
        ))?;
        let pck_key = private_key(pck.key())?;
        let attestation = TestKey::generate(KeyKind::EcdsaP256)?;
        let attestation_key = private_key(&attestation)?;
        let point = ExternalPublicKey::from_spki_der(attestation.spki_der())?
            .ec_point(false)
            .ok_or("no point")?;
        // SEC1 uncompressed: 0x04 || x || y.
        let attestation_point = point.get(1..).ok_or("short point")?.to_vec();
        Ok(Self {
            root,
            platform,
            pck,
            pck_key,
            attestation_key,
            attestation_point,
            tcb_signer,
        })
    }

    fn sign_collateral(
        &self,
        signer: &TestEndEntity,
        chain_pem: &str,
        name: &str,
        document: &serde_json::Value,
    ) -> Result<SignedCollateral, Box<dyn std::error::Error>> {
        let p256 = ExternalScheme::ecdsa(ExternalDigest::Sha256, EcdsaEncoding::Fixed);
        let body = document.to_string();
        let signature = private_key(signer.key())?.sign(&p256, body.as_bytes())?;
        let response = format!(
            "{{\"{name}\":{body},\"signature\":\"{}\"}}",
            legalis_crypto::encoding::hex_encode(&signature)
        );
        Ok(SignedCollateral::from_response(
            &response,
            chain_pem.as_bytes(),
        )?)
    }

    fn collateral(
        &self,
        tcb_info: &serde_json::Value,
        qe_identity: &serde_json::Value,
    ) -> Result<SgxCollateral, Box<dyn std::error::Error>> {
        let chain = format!(
            "{}{}",
            self.tcb_signer.certificate().to_pem(),
            self.root.certificate().to_pem()
        );
        Ok(SgxCollateral::new(
            self.sign_collateral(&self.tcb_signer, &chain, "tcbInfo", tcb_info)?,
            self.sign_collateral(&self.tcb_signer, &chain, "enclaveIdentity", qe_identity)?,
        ))
    }

    fn chain_pem(&self) -> String {
        format!(
            "{}{}{}",
            self.pck.certificate().to_pem(),
            self.platform.certificate().to_pem(),
            self.root.certificate().to_pem()
        )
    }

    /// A version 3 quote, laid out from the offsets of the Intel quote
    /// format (appendix A of the ECDSA Quote Library API).
    fn quote(&self, body: &SgxBody) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let p256 = ExternalScheme::ecdsa(ExternalDigest::Sha256, EcdsaEncoding::Fixed);
        let mut header = vec![0u8; 48];
        header[0..2].copy_from_slice(&3u16.to_le_bytes());
        header[2..4].copy_from_slice(&2u16.to_le_bytes());
        header[8..10].copy_from_slice(&9u16.to_le_bytes()); // QE SVN
        header[10..12].copy_from_slice(&13u16.to_le_bytes()); // PCE SVN
        header[12..28].copy_from_slice(&[
            0x93, 0x9A, 0x72, 0x33, 0xF7, 0x9C, 0x4C, 0xA9, 0x94, 0x0A, 0x0D, 0xB3, 0x95, 0x7F,
            0x06, 0x07,
        ]);
        let mut report = vec![0u8; 384];
        report[48..56].copy_from_slice(&body.flags.to_le_bytes());
        report[64..96].copy_from_slice(&body.mr_enclave);
        report[128..160].copy_from_slice(&body.mr_signer);
        report[256..258].copy_from_slice(&body.isv_prod_id.to_le_bytes());
        report[258..260].copy_from_slice(&body.isv_svn.to_le_bytes());
        report[320..384].copy_from_slice(&body.report_data);
        let mut signed = header.clone();
        signed.extend_from_slice(&report);
        let isv_signature = self.attestation_key.sign(&p256, &signed)?;

        let auth_data: Vec<u8> = (0u8..32).collect();
        let mut qe_report = vec![0u8; 384];
        qe_report[128..160].copy_from_slice(&QE_MR_SIGNER);
        qe_report[256..258].copy_from_slice(&1u16.to_le_bytes());
        qe_report[258..260].copy_from_slice(&9u16.to_le_bytes());
        qe_report[48] = 0x15;
        qe_report[56] = 0xE7;
        let mut bound = self.attestation_point.clone();
        bound.extend_from_slice(&auth_data);
        qe_report[320..352].copy_from_slice(legalis_crypto::hash::sha256(&bound).as_ref());
        let qe_signature = self.pck_key.sign(&p256, &qe_report)?;

        let pem = self.chain_pem();
        let mut signature_data = Vec::new();
        signature_data.extend_from_slice(&isv_signature);
        signature_data.extend_from_slice(&self.attestation_point);
        signature_data.extend_from_slice(&qe_report);
        signature_data.extend_from_slice(&qe_signature);
        signature_data.extend_from_slice(&u16::try_from(auth_data.len())?.to_le_bytes());
        signature_data.extend_from_slice(&auth_data);
        signature_data.extend_from_slice(&5u16.to_le_bytes());
        signature_data.extend_from_slice(&u32::try_from(pem.len())?.to_le_bytes());
        signature_data.extend_from_slice(pem.as_bytes());

        let mut quote = signed;
        quote.extend_from_slice(&u32::try_from(signature_data.len())?.to_le_bytes());
        quote.extend_from_slice(&signature_data);
        Ok(quote)
    }

    fn validator(&self) -> Result<PathValidator, Box<dyn std::error::Error>> {
        Ok(PathValidator::builder()
            .trust_anchor(self.root.certificate().clone())
            .build()?)
    }

    fn verifier(&self) -> Result<SgxDcapVerifier, Box<dyn std::error::Error>> {
        Ok(
            SgxDcapVerifier::new(self.validator()?, RevocationPolicy::None, clock()?)
                .expect_mr_enclave(MR_ENCLAVE)
                .expect_mr_signer(MR_SIGNER)
                .expect_isv_prod_id(7)
                .min_isv_svn(3)
                .expect_qe_identity(QE_MR_SIGNER, 1)
                .with_collateral(self.collateral(&current_tcb_info(), &qe_identity())?),
        )
    }
}

#[test]
fn sgx_quote_verifies_and_reports_what_it_checked() -> TestResult {
    let pki = SgxPki::new()?;
    let data = [0x5A; 64];
    let quote = pki.quote(&SgxBody::new(data))?;
    let report = pki.verifier()?.verify(&quote, &data)?;
    assert_eq!(report.kind, TeeKind::SgxDcap);
    assert_eq!(report.measurement, MR_ENCLAVE.to_vec());
    assert_eq!(report.signer_measurement, Some(MR_SIGNER.to_vec()));
    assert_eq!(report.product_id, Some(7));
    assert_eq!(report.security_version, 3);
    assert!(!report.debug);
    assert_eq!(report.chain.len(), 3);
    assert!(report.chain[0].contains("PCK Certificate"));
    assert!(report.chain[2].contains("Root CA"));
    assert_eq!(
        report.revocation,
        vec![CertificateRevocation::NotChecked; 2]
    );
    let TcbEvaluation::Sgx(tcb) = report.tcb else {
        return Err("no SGX evaluation".into());
    };
    assert_eq!(tcb.status, SgxTcbStatus::UpToDate);
    assert_eq!(tcb.evaluation_data_number, 19);
    assert_eq!(tcb.advisories, ["INTEL-SA-TEST-1"]);
    assert_eq!(
        tcb.signer_revocation,
        vec![CertificateRevocation::NotChecked; 2]
    );
    Ok(())
}

#[test]
fn sgx_quote_with_wrong_values_is_rejected() -> TestResult {
    let pki = SgxPki::new()?;
    let data = [0x5A; 64];
    let verifier = pki.verifier()?;
    let good = pki.quote(&SgxBody::new(data))?;

    // Another expected report data.
    assert!(verifier.verify(&good, &[0x5B; 64]).is_err());

    let cases: Vec<(&str, SgxBody)> = vec![
        (
            "mrenclave",
            SgxBody {
                mr_enclave: [0x12; 32],
                ..SgxBody::new(data)
            },
        ),
        (
            "mrsigner",
            SgxBody {
                mr_signer: [0x23; 32],
                ..SgxBody::new(data)
            },
        ),
        (
            "prod id",
            SgxBody {
                isv_prod_id: 8,
                ..SgxBody::new(data)
            },
        ),
        (
            "svn",
            SgxBody {
                isv_svn: 2,
                ..SgxBody::new(data)
            },
        ),
        (
            "debug",
            SgxBody {
                flags: 0x07,
                ..SgxBody::new(data)
            },
        ),
    ];
    for (name, body) in cases {
        let quote = pki.quote(&body)?;
        assert!(
            verifier
                .verify(&quote, &data)
                .is_err_and(|e| matches!(e, VerifierError::Crypto(_))),
            "{name}"
        );
    }
    // Another quoting enclave identity.
    let other_qe = SgxDcapVerifier::new(pki.validator()?, RevocationPolicy::None, clock()?)
        .expect_mr_enclave(MR_ENCLAVE)
        .expect_qe_identity([0x34; 32], 1)
        .accept_unevaluated_tcb();
    assert!(other_qe.verify(&good, &data).is_err());
    // Debug is accepted only when allowed, and reported.
    let debug = pki.quote(&SgxBody {
        flags: 0x07,
        ..SgxBody::new(data)
    })?;
    let report = pki
        .verifier()?
        .allow_debug_enclaves()
        .verify(&debug, &data)?;
    assert!(report.debug);
    Ok(())
}

#[test]
fn sgx_quote_with_a_tampered_byte_is_rejected_everywhere_it_is_signed() -> TestResult {
    let pki = SgxPki::new()?;
    let data = [0x5A; 64];
    let verifier = pki.verifier()?;
    let quote = pki.quote(&SgxBody::new(data))?;
    // Header (except the version and key type, which are refused as
    // unsupported), report body, signatures, attestation key, QE report,
    // authentication data: every byte up to the certification data.
    let signed_end = 436 + 64 + 64 + 384 + 64 + 2 + 32;
    for index in 0..signed_end {
        let mut tampered = quote.clone();
        tampered[index] ^= 0x01;
        assert!(verifier.verify(&tampered, &data).is_err(), "byte {index}");
    }
    Ok(())
}

#[test]
fn sgx_quote_from_another_pki_or_without_configuration_is_refused() -> TestResult {
    let pki = SgxPki::new()?;
    let other = SgxPki::new()?;
    let data = [0x5A; 64];
    let quote = other.quote(&SgxBody::new(data))?;
    // Signed by a chain to another root.
    assert!(
        pki.verifier()?
            .verify(&quote, &data)
            .is_err_and(|e| matches!(e, VerifierError::Crypto(_)))
    );

    // No expected measurement.
    let unconfigured = SgxDcapVerifier::new(pki.validator()?, RevocationPolicy::None, clock()?);
    assert!(
        unconfigured
            .verify(&quote, &data)
            .is_err_and(|e| e.is_not_configured())
    );

    // No trust anchor: legalis-net refuses to build such a validator, so
    // no verifier without a pinned anchor can exist.
    assert!(
        PathValidator::builder()
            .build()
            .is_err_and(|e| e.is_not_configured())
    );

    // The 0.1.6 "attestation": 64 random bytes.
    assert!(pki.verifier()?.verify(&[0xAB; 64], &data).is_err());
    Ok(())
}

#[test]
fn sgx_quote_versions_and_types_that_are_not_checked_are_unsupported() -> TestResult {
    let pki = SgxPki::new()?;
    let data = [0x5A; 64];
    let quote = pki.quote(&SgxBody::new(data))?;
    let mut v4 = quote.clone();
    v4[0] = 4;
    assert!(
        pki.verifier()?
            .verify(&v4, &data)
            .is_err_and(|e| e.is_unsupported())
    );
    let mut p384 = quote.clone();
    p384[2] = 3;
    assert!(
        pki.verifier()?
            .verify(&p384, &data)
            .is_err_and(|e| e.is_unsupported())
    );
    // Certification data type 3 (PPID encrypted): needs Intel's service.
    let cert_type_at = 436 + 64 + 64 + 384 + 64 + 2 + 32;
    let mut ppid = quote.clone();
    ppid[cert_type_at] = 3;
    assert!(
        pki.verifier()?
            .verify(&ppid, &data)
            .is_err_and(|e| e.is_unsupported())
    );
    Ok(())
}

#[test]
fn sgx_revocation_is_reported_and_a_revoked_pck_is_refused() -> TestResult {
    let pki = SgxPki::new()?;
    let data = [0x5A; 64];
    let quote = pki.quote(&SgxBody::new(data))?;
    let crl = |revoke: bool| -> Result<_, Box<dyn std::error::Error>> {
        let mut spec = pki
            .platform
            .crl()
            .this_update(time(NOW - DAY))
            .next_update(Some(time(NOW + 30 * DAY)));
        if revoke {
            spec = spec.revoke(pki.pck.certificate(), time(NOW - 2 * DAY), None);
        }
        Ok(spec.build()?)
    };
    let root_crl = pki
        .root
        .crl()
        .this_update(time(NOW - DAY))
        .next_update(Some(time(NOW + 30 * DAY)))
        .build()?;
    let verifier = |platform_crl| -> Result<SgxDcapVerifier, Box<dyn std::error::Error>> {
        let validator = PathValidator::builder()
            .trust_anchor(pki.root.certificate().clone())
            .crl(platform_crl)
            .crl(root_crl.clone())
            .build()?;
        Ok(
            SgxDcapVerifier::new(validator, RevocationPolicy::Required, clock()?)
                .expect_mr_enclave(MR_ENCLAVE)
                .with_collateral(pki.collateral(&current_tcb_info(), &qe_identity())?),
        )
    };
    let report = verifier(crl(false)?)?.verify(&quote, &data)?;
    assert_eq!(report.revocation, vec![CertificateRevocation::Good; 2]);
    assert!(verifier(crl(true)?)?.verify(&quote, &data).is_err());
    // Required revocation without CRLs is refused.
    let without = SgxDcapVerifier::new(pki.validator()?, RevocationPolicy::Required, clock()?)
        .expect_mr_enclave(MR_ENCLAVE)
        .accept_unevaluated_tcb();
    assert!(without.verify(&quote, &data).is_err());
    Ok(())
}

#[test]
fn sgx_mutated_quotes_never_panic() -> TestResult {
    let pki = SgxPki::new()?;
    let data = [0x5A; 64];
    let verifier = pki.verifier()?;
    let quote = pki.quote(&SgxBody::new(data))?;
    let pem_start = quote.len() - pki.chain_pem().len();
    let mut runner = TestRunner::new_with_rng(
        Config {
            cases: 256,
            failure_persistence: None,
            ..Config::default()
        },
        TestRng::deterministic_rng(RngAlgorithm::ChaCha),
    );
    let strategy = (
        prop::collection::vec((any::<prop::sample::Index>(), 1u8..=255), 0..6),
        prop::option::of(any::<prop::sample::Index>()),
        prop::collection::vec(any::<u8>(), 0..4),
    );
    runner.run(&strategy, |(flips, cut, tail)| {
        let mut mutated = quote.clone();
        for (index, xor) in &flips {
            let i = index.index(mutated.len());
            mutated[i] ^= xor;
        }
        let signed_region_changed = mutated[..pem_start] != quote[..pem_start];
        let changed_length = cut.is_some() || !tail.is_empty();
        if let Some(cut) = cut {
            mutated.truncate(cut.index(mutated.len()));
        }
        mutated.extend_from_slice(&tail);
        let outcome = verifier.verify(&mutated, &data);
        if signed_region_changed || changed_length {
            prop_assert!(outcome.is_err());
        }
        Ok(())
    })?;
    Ok(())
}

#[test]
fn sgx_tcb_is_judged_by_the_collateral() -> TestResult {
    let pki = SgxPki::new()?;
    let data = [0x5A; 64];
    let quote = pki.quote(&SgxBody::new(data))?;
    let verifier = |info: &serde_json::Value,
                    qe: &serde_json::Value|
     -> Result<SgxDcapVerifier, Box<dyn std::error::Error>> {
        Ok(
            SgxDcapVerifier::new(pki.validator()?, RevocationPolicy::None, clock()?)
                .expect_mr_enclave(MR_ENCLAVE)
                .with_collateral(pki.collateral(info, qe)?),
        )
    };
    let refused = |info: &serde_json::Value, qe: &serde_json::Value, why: &str| -> TestResult {
        let error = verifier(info, qe)?
            .verify(&quote, &data)
            .err()
            .ok_or_else(|| format!("accepted: {why}"))?
            .to_string();
        assert!(error.contains(why), "{error}");
        Ok(())
    };
    let good = (current_tcb_info(), qe_identity());

    // Without collateral nothing is claimed unless the caller says so.
    let bare = || -> Result<_, Box<dyn std::error::Error>> {
        Ok(
            SgxDcapVerifier::new(pki.validator()?, RevocationPolicy::None, clock()?)
                .expect_mr_enclave(MR_ENCLAVE),
        )
    };
    assert!(
        bare()?
            .verify(&quote, &data)
            .is_err_and(|e| e.is_not_configured())
    );
    let report = bare()?.accept_unevaluated_tcb().verify(&quote, &data)?;
    assert_eq!(report.tcb, TcbEvaluation::NotEvaluated);

    // One component or the PCE SVN too low for the first level.
    let mut svns = [0u8; 16];
    svns[..3].copy_from_slice(&[5, 5, 201]);
    let newer = tcb_info(svns, 13, "UpToDate");
    refused(&newer, &good.1, "TCB status OutOfDate")?;
    svns[2] = 200;
    refused(
        &tcb_info(svns, 14, "UpToDate"),
        &good.1,
        "TCB status OutOfDate",
    )?;
    let report = verifier(&newer, &good.1)?
        .accept_tcb_status(SgxTcbStatus::OutOfDate)
        .verify(&quote, &data)?;
    assert!(report.tcb.to_string().contains("INTEL-SA-TEST-2"));
    // Revoked cannot be accepted.
    assert!(
        verifier(&tcb_info(svns, 13, "Revoked"), &good.1)?
            .accept_tcb_status(SgxTcbStatus::Revoked)
            .verify(&quote, &data)
            .is_err()
    );

    // Documents for another platform, of another kind, out of date or with
    // an unknown status.
    let with = |value: &serde_json::Value, key: &str, new: serde_json::Value| {
        let mut out = value.clone();
        out[key] = new;
        out
    };
    let info = |key: &str, new: &str| with(&good.0, key, new.into());
    let qe = |key: &str, new: &str| with(&good.1, key, new.into());
    refused(&info("fmspc", "00A067110001"), &good.1, "another platform")?;
    refused(&info("pceId", "0001"), &good.1, "another platform")?;
    refused(&info("id", "TDX"), &good.1, "TDX")?;
    refused(
        &info("nextUpdate", "2026-05-31T00:00:00Z"),
        &good.1,
        "valid from",
    )?;
    refused(
        &info("issueDate", "2026-06-02T00:00:00Z"),
        &good.1,
        "valid from",
    )?;
    refused(&tcb_info(svns, 13, "Splendid"), &good.1, "unknown variant")?;
    refused(
        &good.0,
        &qe("nextUpdate", "2026-05-31T00:00:00Z"),
        "valid from",
    )?;
    refused(&good.0, &qe("id", "QVE"), "QVE")?;
    for changed in [
        qe("mrsigner", &"34".repeat(32)),
        qe("miscselect", "00000001"),
        qe("attributes", "13000000000000000000000000000000"),
        with(&good.1, "isvprodid", 2.into()),
    ] {
        refused(&good.0, &changed, "not the one of Intel's QE identity")?;
    }
    let mut old_qe = good.1.clone();
    old_qe["tcbLevels"][0]["tcb"]["isvsvn"] = 10.into();
    refused(&good.0, &old_qe, "TCB status OutOfDate")?;
    Ok(())
}

#[test]
fn sgx_collateral_must_be_signed_by_the_tcb_signer() -> TestResult {
    let pki = SgxPki::new()?;
    let other = SgxPki::new()?;
    let data = [0x5A; 64];
    let quote = pki.quote(&SgxBody::new(data))?;
    let (info, qe) = (current_tcb_info(), qe_identity());
    let verify = |collateral: SgxCollateral| -> Result<_, Box<dyn std::error::Error>> {
        Ok(
            SgxDcapVerifier::new(pki.validator()?, RevocationPolicy::None, clock()?)
                .expect_mr_enclave(MR_ENCLAVE)
                .with_collateral(collateral)
                .verify(&quote, &data),
        )
    };
    assert!(verify(pki.collateral(&info, &qe)?)?.is_ok());
    // Another root.
    assert!(verify(other.collateral(&info, &qe)?)?.is_err());
    // The key of a PCK certificate, which also chains to the root.
    let qe_signed = |pki: &SgxPki| -> Result<_, Box<dyn std::error::Error>> {
        let chain = format!(
            "{}{}",
            pki.tcb_signer.certificate().to_pem(),
            pki.root.certificate().to_pem()
        );
        pki.sign_collateral(&pki.tcb_signer, &chain, "enclaveIdentity", &qe)
    };
    let by_pck = pki.sign_collateral(&pki.pck, &pki.chain_pem(), "tcbInfo", &info)?;
    let error = verify(SgxCollateral::new(by_pck, qe_signed(&pki)?))?
        .err()
        .ok_or("accepted")?;
    assert!(error.to_string().contains("not issued by the trust anchor"));
    // A changed document under an unchanged signature, and exchanged
    // documents.
    let p256 = ExternalScheme::ecdsa(ExternalDigest::Sha256, EcdsaEncoding::Fixed);
    let body = info.to_string();
    let signature = private_key(pki.tcb_signer.key())?.sign(&p256, body.as_bytes())?;
    let chain = pki.tcb_signer.certificate().to_pem();
    let parts = |body: &str| {
        SignedCollateral::from_parts(
            body,
            &legalis_crypto::encoding::hex_encode(&signature),
            chain.as_bytes(),
        )
    };
    assert!(verify(SgxCollateral::new(parts(&body)?, qe_signed(&pki)?))?.is_ok());
    let changed = body.replacen("OutOfDate", "UpToDate", 1);
    assert_ne!(changed, body);
    assert!(verify(SgxCollateral::new(parts(&changed)?, qe_signed(&pki)?))?.is_err());
    assert!(verify(SgxCollateral::new(qe_signed(&pki)?, qe_signed(&pki)?))?.is_err());
    // Responses that cannot be read.
    for bad in [
        "",
        "{}",
        "[]",
        r#"{"signature":"00"}"#,
        r#"{"tcbInfo":{},"signature":"00"}"#,
    ] {
        assert!(SignedCollateral::from_response(bad, chain.as_bytes()).is_err());
    }
    Ok(())
}

// ------------------------------------------------------------ SEV-SNP ----

const MEASUREMENT: [u8; 48] = [0x44; 48];
const CHIP_ID: [u8; 64] = [0x66; 64];

/// The VCEK extensions of AMD publication 57230; `fmc` makes it a Turin
/// certificate. Boot loader 3, TEE 0, SNP 22, microcode 213.
fn vcek_spec(chip_id: &[u8], fmc: Option<u8>) -> CertificateSpec {
    let mut spec = leaf_spec("CN=SEV-VCEK,O=legalis tests", KeyKind::EcdsaP384)
        .extension(
            "1.3.6.1.4.1.3704.1.1",
            false,
            &der_u8(u8::from(fmc.is_some())),
        )
        .extension("1.3.6.1.4.1.3704.1.2", false, &tlv(0x16, b"Test-B0"))
        .extension("1.3.6.1.4.1.3704.1.3.1", false, &der_u8(3))
        .extension("1.3.6.1.4.1.3704.1.3.2", false, &der_u8(0))
        .extension("1.3.6.1.4.1.3704.1.3.3", false, &der_u8(22))
        .extension("1.3.6.1.4.1.3704.1.3.8", false, &der_u8(213))
        .extension("1.3.6.1.4.1.3704.1.4", false, chip_id);
    if let Some(fmc) = fmc {
        spec = spec.extension("1.3.6.1.4.1.3704.1.3.9", false, &der_u8(fmc));
    }
    spec
}

struct SnpPki {
    ark: TestCa,
    ask: TestCa,
    vcek: TestEndEntity,
    vcek_key: ExternalPrivateKey,
}

#[derive(Clone)]
struct SnpFields {
    version: u32,
    guest_svn: u32,
    policy: u64,
    vmpl: u32,
    measurement: [u8; 48],
    report_data: [u8; 64],
    reported_tcb: [u8; 8],
    chip_id: [u8; 64],
}

impl SnpFields {
    fn new(report_data: [u8; 64]) -> Self {
        Self {
            version: 2,
            guest_svn: 4,
            policy: 0x3_0000, // SMT allowed, reserved bit 17 set
            vmpl: 0,
            measurement: MEASUREMENT,
            report_data,
            reported_tcb: [3, 0, 0, 0, 0, 0, 22, 213],
            chip_id: CHIP_ID,
        }
    }
}

impl SnpPki {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        Self::with_vcek(&vcek_spec(&CHIP_ID, None))
    }

    fn with_vcek(vcek: &CertificateSpec) -> Result<Self, Box<dyn std::error::Error>> {
        // Like AMD's ARK and ASK, the test CAs sign with RSASSA-PSS.
        let ark = TestCa::root(ca_spec("CN=ARK-Test,O=legalis tests", KeyKind::Rsa2048))?;
        let ask = ark.issue_ca(&ca_spec("CN=SEV-Test,O=legalis tests", KeyKind::Rsa2048))?;
        let vcek = ask.issue(vcek)?;
        let vcek_key = private_key(vcek.key())?;
        Ok(Self {
            ark,
            ask,
            vcek,
            vcek_key,
        })
    }

    /// A report laid out from the offsets of the SNP ABI's
    /// ATTESTATION_REPORT table.
    fn report(&self, fields: &SnpFields) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut report = vec![0u8; 0x4A0];
        report[0x00..0x04].copy_from_slice(&fields.version.to_le_bytes());
        report[0x04..0x08].copy_from_slice(&fields.guest_svn.to_le_bytes());
        report[0x08..0x10].copy_from_slice(&fields.policy.to_le_bytes());
        report[0x30..0x34].copy_from_slice(&fields.vmpl.to_le_bytes());
        report[0x34..0x38].copy_from_slice(&1u32.to_le_bytes());
        report[0x50..0x90].copy_from_slice(&fields.report_data);
        report[0x90..0xC0].copy_from_slice(&fields.measurement);
        report[0x180..0x188].copy_from_slice(&fields.reported_tcb);
        report[0x1A0..0x1E0].copy_from_slice(&fields.chip_id);
        let p384 = ExternalScheme::ecdsa(ExternalDigest::Sha384, EcdsaEncoding::Fixed);
        let signature = self.vcek_key.sign(&p384, &report[..0x2A0])?;
        let (r, s) = signature.split_at(48);
        let r_le: Vec<u8> = r.iter().rev().copied().collect();
        let s_le: Vec<u8> = s.iter().rev().copied().collect();
        report[0x2A0..0x2A0 + 48].copy_from_slice(&r_le);
        report[0x2E8..0x2E8 + 48].copy_from_slice(&s_le);
        Ok(report)
    }

    fn verifier(&self) -> Result<SevSnpVerifier, Box<dyn std::error::Error>> {
        let validator = PathValidator::builder()
            .trust_anchor(self.ark.certificate().clone())
            .build()?;
        Ok(
            SevSnpVerifier::new(validator, RevocationPolicy::None, clock()?)
                .with_vcek(
                    self.vcek.certificate().clone(),
                    vec![self.ask.certificate().clone()],
                )
                .expect_measurement(MEASUREMENT)
                .expect_vmpl(0)
                .min_guest_svn(4),
        )
    }
}

#[test]
fn snp_report_verifies() -> TestResult {
    let pki = SnpPki::new()?;
    let data = [0x77; 64];
    let report = pki.report(&SnpFields::new(data))?;
    let checked = pki.verifier()?.verify(&report, &data)?;
    assert_eq!(checked.kind, TeeKind::SevSnp);
    assert_eq!(checked.measurement, MEASUREMENT.to_vec());
    assert_eq!(checked.security_version, 4);
    assert_eq!(checked.chain.len(), 3);
    let TcbEvaluation::SevSnp(tcb) = checked.tcb else {
        return Err("no SEV-SNP evaluation".into());
    };
    assert_eq!(tcb.reported, SnpTcbVersion::milan_genoa(3, 0, 22, 213));
    assert_eq!(tcb.minimum, None);
    assert_eq!(tcb.chip_id, CHIP_ID.to_vec());
    assert_eq!(tcb.product, "Test-B0");
    Ok(())
}

#[test]
fn snp_report_must_be_of_the_chip_and_tcb_of_the_vcek() -> TestResult {
    let pki = SnpPki::new()?;
    let data = [0x77; 64];
    let mut other_chip = CHIP_ID;
    other_chip[63] ^= 1;
    for (why, fields) in [
        (
            "another chip",
            SnpFields {
                chip_id: other_chip,
                ..SnpFields::new(data)
            },
        ),
        (
            "masked",
            SnpFields {
                chip_id: [0; 64],
                ..SnpFields::new(data)
            },
        ),
        (
            "REPORTED_TCB",
            SnpFields {
                reported_tcb: [3, 0, 0, 0, 0, 0, 22, 214],
                ..SnpFields::new(data)
            },
        ),
        (
            "REPORTED_TCB",
            SnpFields {
                reported_tcb: [3, 0, 1, 0, 0, 0, 22, 213],
                ..SnpFields::new(data)
            },
        ),
    ] {
        let error = pki
            .verifier()?
            .verify(&pki.report(&fields)?, &data)
            .err()
            .ok_or("accepted")?
            .to_string();
        assert!(error.contains(why), "{error}");
    }
    // The minimum: every part counts, and the generation.
    let report = pki.report(&SnpFields::new(data))?;
    let with_min = |minimum| -> Result<_, Box<dyn std::error::Error>> {
        Ok(pki.verifier()?.min_tcb(minimum).verify(&report, &data))
    };
    let same = SnpTcbVersion::milan_genoa(3, 0, 22, 213);
    let accepted = with_min(same)??;
    assert!(accepted.tcb.to_string().contains("at least the required"));
    for too_high in [
        SnpTcbVersion::milan_genoa(4, 0, 0, 0),
        SnpTcbVersion::milan_genoa(0, 1, 0, 0),
        SnpTcbVersion::milan_genoa(0, 0, 23, 0),
        SnpTcbVersion::milan_genoa(0, 0, 0, 214),
        SnpTcbVersion::turin(0, 0, 0, 0, 0),
    ] {
        assert!(with_min(too_high)?.is_err(), "{too_high}");
    }
    // A certificate without the extensions is no VCEK.
    let plain = SnpPki::with_vcek(&leaf_spec(
        "CN=SEV-VCEK,O=legalis tests",
        KeyKind::EcdsaP384,
    ))?;
    let report = plain.report(&SnpFields::new(data))?;
    assert!(plain.verifier()?.verify(&report, &data).is_err());
    Ok(())
}

#[test]
fn snp_turin_layout_is_checked() -> TestResult {
    let pki = SnpPki::with_vcek(&vcek_spec(&[0x66; 8], Some(1)))?;
    let data = [0x77; 64];
    let mut chip_id = [0u8; 64];
    chip_id[..8].fill(0x66);
    let fields = SnpFields {
        version: 3,
        reported_tcb: [1, 3, 0, 22, 0, 0, 0, 213],
        chip_id,
        ..SnpFields::new(data)
    };
    let checked = pki.verifier()?.verify(&pki.report(&fields)?, &data)?;
    let TcbEvaluation::SevSnp(tcb) = checked.tcb else {
        return Err("no SEV-SNP evaluation".into());
    };
    assert_eq!(tcb.reported, SnpTcbVersion::turin(1, 3, 0, 22, 213));
    assert_eq!(tcb.chip_id, vec![0x66; 8]);
    // The same chip id with something after its 8 bytes.
    let longer = SnpFields {
        chip_id: CHIP_ID,
        ..fields
    };
    assert!(
        pki.verifier()?
            .verify(&pki.report(&longer)?, &data)
            .is_err()
    );
    Ok(())
}

#[test]
fn snp_report_with_wrong_values_or_tampering_is_rejected() -> TestResult {
    let pki = SnpPki::new()?;
    let data = [0x77; 64];
    let verifier = pki.verifier()?;
    let good = pki.report(&SnpFields::new(data))?;
    assert!(verifier.verify(&good, &[0x78; 64]).is_err());
    let cases: Vec<(&str, SnpFields)> = vec![
        (
            "measurement",
            SnpFields {
                measurement: [0x45; 48],
                ..SnpFields::new(data)
            },
        ),
        (
            "vmpl",
            SnpFields {
                vmpl: 1,
                ..SnpFields::new(data)
            },
        ),
        (
            "svn",
            SnpFields {
                guest_svn: 3,
                ..SnpFields::new(data)
            },
        ),
        (
            "debug",
            SnpFields {
                policy: 0x3_0000 | (1 << 19),
                ..SnpFields::new(data)
            },
        ),
    ];
    for (name, fields) in cases {
        let report = pki.report(&fields)?;
        assert!(verifier.verify(&report, &data).is_err(), "{name}");
    }
    let debug = pki.report(&SnpFields {
        policy: 0x3_0000 | (1 << 19),
        ..SnpFields::new(data)
    })?;
    assert!(
        pki.verifier()?
            .allow_debug_guests()
            .verify(&debug, &data)?
            .debug
    );

    // Every signed byte and every signature byte.
    for index in (0..0x2A0).chain(0x2A0..0x2A0 + 48).chain(0x2E8..0x2E8 + 48) {
        let mut tampered = good.clone();
        tampered[index] ^= 0x01;
        assert!(
            verifier.verify(&tampered, &data).is_err(),
            "byte {index:#x}"
        );
    }
    // A non-zero high byte of R.
    let mut wide = good.clone();
    wide[0x2A0 + 60] = 1;
    assert!(verifier.verify(&wide, &data).is_err());
    // VLEK-signed reports are unsupported.
    let mut vlek = good.clone();
    vlek[0x48] = 1 << 2;
    assert!(
        verifier
            .verify(&vlek, &data)
            .is_err_and(|e| e.is_unsupported())
    );
    Ok(())
}

#[test]
fn snp_without_configuration_or_with_another_vcek_is_refused() -> TestResult {
    let pki = SnpPki::new()?;
    let other = SnpPki::new()?;
    let data = [0x77; 64];
    let report = pki.report(&SnpFields::new(data))?;
    let validator = || {
        PathValidator::builder()
            .trust_anchor(pki.ark.certificate().clone())
            .build()
    };
    let no_vcek = SevSnpVerifier::new(validator()?, RevocationPolicy::None, clock()?)
        .expect_measurement(MEASUREMENT);
    assert!(
        no_vcek
            .verify(&report, &data)
            .is_err_and(|e| e.is_not_configured())
    );
    let no_measurement = SevSnpVerifier::new(validator()?, RevocationPolicy::None, clock()?)
        .with_vcek(
            pki.vcek.certificate().clone(),
            vec![pki.ask.certificate().clone()],
        );
    assert!(
        no_measurement
            .verify(&report, &data)
            .is_err_and(|e| e.is_not_configured())
    );
    // A VCEK of another chip (chaining to another ARK) does not validate.
    let foreign = SevSnpVerifier::new(validator()?, RevocationPolicy::None, clock()?)
        .with_vcek(
            other.vcek.certificate().clone(),
            vec![other.ask.certificate().clone()],
        )
        .expect_measurement(MEASUREMENT);
    assert!(foreign.verify(&report, &data).is_err());
    // Wrong sizes.
    assert!(pki.verifier()?.verify(&report[..0x49F], &data).is_err());
    Ok(())
}

#[test]
fn snp_mutated_reports_never_panic() -> TestResult {
    let pki = SnpPki::new()?;
    let data = [0x77; 64];
    let verifier = pki.verifier()?;
    let report = pki.report(&SnpFields::new(data))?;
    let mut runner = TestRunner::new_with_rng(
        Config {
            cases: 256,
            failure_persistence: None,
            ..Config::default()
        },
        TestRng::deterministic_rng(RngAlgorithm::ChaCha),
    );
    let strategy = (
        prop::collection::vec((any::<prop::sample::Index>(), 1u8..=255), 1..6),
        prop::option::of(any::<prop::sample::Index>()),
    );
    runner.run(&strategy, |(flips, cut)| {
        let mut mutated = report.clone();
        for (index, xor) in &flips {
            let i = index.index(mutated.len());
            mutated[i] ^= xor;
        }
        let covered = mutated[..0x2A0 + 2 * 72] != report[..0x2A0 + 2 * 72];
        if let Some(cut) = cut {
            mutated.truncate(cut.index(mutated.len()));
        }
        let outcome = verifier.verify(&mutated, &data);
        if covered || mutated.len() != report.len() {
            prop_assert!(outcome.is_err());
        }
        Ok(())
    })?;
    Ok(())
}

// ------------------------------------------------- end to end (item 1) ----

/// A stand-in for an enclave: verifies the statute and "quotes" with the
/// test PKI's keys. `lie` makes it report a result other than the one it
/// quotes.
struct SoftwareEnclave {
    pki: SgxPki,
    lie: bool,
}

impl TeeBackend for SoftwareEnclave {
    fn kind(&self) -> TeeKind {
        TeeKind::SgxDcap
    }

    fn verify_in_enclave(&self, statute: &Statute) -> Result<EnclaveVerification, VerifierError> {
        let result = StatuteVerifier::new().verify(std::slice::from_ref(statute));
        let data = report_data_for(statute, &result)?;
        let quote = self
            .pki
            .quote(&SgxBody::new(data))
            .map_err(|e| VerifierError::invalid_input(e.to_string()))?;
        let reported = if self.lie {
            VerificationResult::pass().with_warning("forged")
        } else {
            result
        };
        Ok(EnclaveVerification::new(reported, quote))
    }
}

#[test]
fn tee_verification_accepts_only_evidence_that_binds_the_result() -> TestResult {
    let honest = SoftwareEnclave {
        pki: SgxPki::new()?,
        lie: false,
    };
    let verifier = honest.pki.verifier()?;
    let (result, report) = try_tee_verification(&statute(), &honest, &verifier, clock()?.as_ref())?;
    let expected = StatuteVerifier::new().verify(std::slice::from_ref(&statute()));
    assert_eq!(result.result.passed, expected.passed);
    assert_eq!(result.tee_config.tee_type, "SGX");
    assert!(!result.tee_config.attestation.is_empty());
    assert!(
        result
            .attestation_proof
            .contains("TCB status UpToDate by Intel's collateral")
    );
    assert_eq!(
        report.report_data,
        report_data_for(&statute(), &result.result)?.to_vec()
    );
    // The stored attestation verifies again against the same result.
    result
        .tee_config
        .verify_attestation_with(&verifier, &report_data_for(&statute(), &result.result)?)?;
    let text = result.report();
    assert!(text.contains("Attestation Evidence:"));
    assert!(!text.contains("Attestation: none"));

    let liar = SoftwareEnclave {
        pki: SgxPki::new()?,
        lie: true,
    };
    let liar_verifier = liar.pki.verifier()?;
    assert!(
        try_tee_verification(&statute(), &liar, &liar_verifier, clock()?.as_ref())
            .is_err_and(|e| matches!(e, VerifierError::Crypto(_)))
    );
    Ok(())
}

// ------------------------------------------------- real hardware ----

/// Evidence recorded on real hardware, with the certificates and collateral
/// the vendors issued for it, checked at a time when all were valid.
///
/// * `snp_milan_*`: an AMD Milan report with its VCEK, ASK and ARK, from
///   the test data of <https://github.com/google/go-sev-guest>
///   (Apache-2.0).
/// * `sgx_*`: an Intel SGX DCAP version 3 quote with Intel's collateral of
///   June 2025, from the samples of
///   <https://github.com/Phala-Network/dcap-qvl> (MIT, Copyright (c) Phala
///   Network).
mod real_evidence {
    use super::*;
    use legalis_net::x509::Certificate;

    fn at(rfc3339: &str) -> Result<Arc<FixedClock>, Box<dyn std::error::Error>> {
        let seconds = chrono::DateTime::parse_from_rfc3339(rfc3339)?.timestamp();
        Ok(Arc::new(
            FixedClock::from_unix_seconds(seconds).ok_or("clock")?,
        ))
    }

    fn snp(minimum: SnpTcbVersion) -> Result<SevSnpVerifier, Box<dyn std::error::Error>> {
        let report = include_bytes!("testdata/snp_milan_report.bin");
        let cas = Certificate::chain_from_pem(include_bytes!("testdata/snp_milan_ask_ark.pem"))?;
        let [ask, ark] = <[Certificate; 2]>::try_from(cas).map_err(|_| "two certificates")?;
        assert!(ark.subject().to_string().contains("ARK-Milan"));
        let validator = PathValidator::builder().trust_anchor(ark).build()?;
        Ok(SevSnpVerifier::new(
            validator,
            RevocationPolicy::None,
            at("2023-01-01T00:00:00Z")?,
        )
        .with_vcek(
            Certificate::from_der(include_bytes!("testdata/snp_milan_vcek.der"))?,
            vec![ask],
        )
        .expect_measurement(report[0x90..0xC0].try_into()?)
        .min_tcb(minimum))
    }

    /// Everything but the certificate path.
    #[test]
    fn a_report_of_an_amd_milan_is_signed_by_and_bound_to_its_vcek() -> TestResult {
        let report = include_bytes!("testdata/snp_milan_report.bin");
        let vcek = Certificate::from_der(include_bytes!("testdata/snp_milan_vcek.der"))?;
        let key = ExternalPublicKey::from_spki_der(vcek.public_key().as_der())?;
        let signature = sev_snp::signature(report)?;
        sev_snp::verify_signature(&key, report, &signature)?;
        let tcb = SnpTcbVersion::milan_genoa(2, 0, 5, 68);
        let established = vcek::bind(&vcek, report, Some(tcb))?;
        assert_eq!(established.reported, tcb);
        assert_eq!(established.product, "Milan-B0");
        let newer = SnpTcbVersion::milan_genoa(3, 0, 8, 115);
        assert!(vcek::bind(&vcek, report, Some(newer)).is_err());
        let mut tampered = *report;
        tampered[0x187] = 115; // microcode
        assert!(sev_snp::verify_signature(&key, &tampered, &signature).is_err());
        assert!(vcek::bind(&vcek, &tampered, None).is_err());
        Ok(())
    }

    #[test]
    fn a_report_of_an_amd_milan_verifies() -> TestResult {
        let report = include_bytes!("testdata/snp_milan_report.bin");
        let data: [u8; 64] = report[0x50..0x90].try_into()?;
        let tcb = SnpTcbVersion::milan_genoa(2, 0, 5, 68);
        // The recorded guest runs with the DEBUG policy bit: refused unless
        // the caller accepts debug guests.
        let refused = snp(tcb)?.verify(report, &data).err().ok_or("accepted")?;
        assert!(refused.to_string().contains("debug guest"), "{refused}");
        let checked = snp(tcb)?.allow_debug_guests().verify(report, &data)?;
        let TcbEvaluation::SevSnp(established) = checked.tcb else {
            return Err("no SEV-SNP evaluation".into());
        };
        assert_eq!(established.reported, tcb);
        assert_eq!(established.product, "Milan-B0");
        // A minimum that this old platform does not reach.
        assert!(
            snp(SnpTcbVersion::milan_genoa(3, 0, 8, 115))?
                .allow_debug_guests()
                .verify(report, &data)
                .is_err()
        );
        let mut tampered = *report;
        tampered[0x187] = 115; // microcode
        assert!(
            snp(tcb)?
                .allow_debug_guests()
                .verify(&tampered, &data)
                .is_err()
        );
        Ok(())
    }

    fn sgx(time: &str) -> Result<SgxDcapVerifier, Box<dyn std::error::Error>> {
        let all: serde_json::Value =
            serde_json::from_slice(include_bytes!("testdata/sgx_collateral.json"))?;
        let text = |key: &str| all[key].as_str().ok_or_else(|| format!("no {key}"));
        let document = |name: &str| -> Result<_, Box<dyn std::error::Error>> {
            Ok(SignedCollateral::from_parts(
                text(name)?,
                text(&format!("{name}_signature"))?,
                text(&format!("{name}_issuer_chain"))?.as_bytes(),
            )?)
        };
        let chain = Certificate::chain_from_pem(text("tcb_info_issuer_chain")?.as_bytes())?;
        let root = chain.last().ok_or("no root")?.clone();
        assert!(root.subject().to_string().contains("Intel SGX Root CA"));
        let quote = include_bytes!("testdata/sgx_v3_quote.bin");
        let validator = PathValidator::builder().trust_anchor(root).build()?;
        Ok(
            SgxDcapVerifier::new(validator, RevocationPolicy::None, at(time)?)
                .expect_mr_enclave(quote[48 + 64..48 + 96].try_into()?)
                .with_collateral(SgxCollateral::new(
                    document("tcb_info")?,
                    document("qe_identity")?,
                )),
        )
    }

    #[test]
    fn a_quote_of_an_intel_platform_is_judged_by_intels_collateral() -> TestResult {
        let quote = include_bytes!("testdata/sgx_v3_quote.bin");
        let data: [u8; 64] = quote[48 + 320..48 + 384].try_into()?;
        let time = "2025-06-20T00:00:00Z";
        // The platform needs a configuration change: refused by default.
        let error = sgx(time)?.verify(quote, &data).err().ok_or("accepted")?;
        assert!(
            error
                .to_string()
                .contains("ConfigurationAndSWHardeningNeeded"),
            "{error}"
        );
        let report = sgx(time)?
            .accept_tcb_status(SgxTcbStatus::ConfigurationAndSWHardeningNeeded)
            .verify(quote, &data)?;
        let TcbEvaluation::Sgx(tcb) = report.tcb else {
            return Err("no SGX evaluation".into());
        };
        assert_eq!(tcb.qe_status, SgxTcbStatus::UpToDate);
        assert_eq!(tcb.evaluation_data_number, 17);
        // After the collateral's next update.
        let error = sgx("2025-07-20T00:00:00Z")?
            .accept_tcb_status(SgxTcbStatus::ConfigurationAndSWHardeningNeeded)
            .verify(quote, &data)
            .err()
            .ok_or("accepted")?;
        assert!(error.to_string().contains("valid from"), "{error}");
        Ok(())
    }
}
