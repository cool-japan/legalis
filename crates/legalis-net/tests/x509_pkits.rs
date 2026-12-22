//! NIST PKITS (Public Key Interoperability Test Suite, version 1.0.1):
//! section 4 path validation cases run against the published certificates
//! and CRLs, with CRL checking required as the suite's default settings
//! ask.
//!
//! `tests/data/x509/pkits/cases.txt` was generated from PKITS.pdf section 4
//! (expected result, initial settings of each recommended input) and the
//! PKITS_data certificates (the path is the chain of authority / subject
//! key identifiers from the end entity to the trust anchor; the CRLs are
//! those issued by a name on the path). Cases this implementation decides
//! differently by design are listed in `DEVIATIONS` with the reason; the
//! test fails if one of them starts to agree with PKITS (so the list
//! stays exact) or if any other case disagrees.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use legalis_net::x509::{
    Certificate, Crl, PathValidator, Purpose, RevocationPolicy, ValidationPolicy,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Cases whose outcome differs from PKITS by design, with the reason.
const DEVIATIONS: &[(&str, &str)] = &[
    (
        "4.1.4",
        "DSA is not implemented (no maintained pure-Rust DSA in the dependency set; DSA is withdrawn by FIPS 186-5): the path fails the algorithm check",
    ),
    (
        "4.1.5",
        "DSA is not implemented (no maintained pure-Rust DSA in the dependency set; DSA is withdrawn by FIPS 186-5): the path fails the algorithm check",
    ),
    (
        "4.4.19",
        "the CRL is signed by a key certified outside the validated path; only the issuer's key and same-name keys of the same path (key rollover) are tried, so no status can be established",
    ),
    (
        "4.5.4",
        "the CRL is signed by a key certified outside the validated path; only the issuer's key and same-name keys of the same path (key rollover) are tried, so no status can be established",
    ),
    (
        "4.5.6",
        "the CRL is signed by a key certified outside the validated path; only the issuer's key and same-name keys of the same path (key rollover) are tried, so no status can be established",
    ),
    (
        "4.14.22",
        "indirect CRLs (issued by another entity than the certificate issuer) are not supported, so no status can be established",
    ),
    (
        "4.14.24",
        "indirect CRLs (issued by another entity than the certificate issuer) are not supported, so no status can be established",
    ),
    (
        "4.14.25",
        "indirect CRLs (issued by another entity than the certificate issuer) are not supported, so no status can be established",
    ),
    (
        "4.14.28",
        "indirect CRLs (issued by another entity than the certificate issuer) are not supported, so no status can be established",
    ),
    (
        "4.14.29",
        "indirect CRLs (issued by another entity than the certificate issuer) are not supported, so no status can be established",
    ),
    (
        "4.14.30",
        "indirect CRLs (issued by another entity than the certificate issuer) are not supported, so no status can be established",
    ),
    (
        "4.14.33",
        "indirect CRLs (issued by another entity than the certificate issuer) are not supported, so no status can be established",
    ),
    (
        "4.15.4",
        "delta CRLs are not processed (optional, RFC 5280 section 6.3.3): the complete CRL, which does not list the certificate, establishes Good as of its thisUpdate; the revocation appears only in the delta CRL",
    ),
    (
        "4.15.5",
        "delta CRLs are not processed (optional, RFC 5280 section 6.3.3): the complete CRL's status stands, here certificateHold, which the delta CRL would remove",
    ),
];

struct Case {
    id: String,
    title: String,
    valid: bool,
    settings: String,
    end_entity: String,
    intermediates: Vec<String>,
    crls: Vec<String>,
}

fn data_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/x509/pkits")
}

fn list(field: &str) -> Vec<String> {
    field
        .split(' ')
        .filter(|s| !s.is_empty() && *s != "-")
        .map(str::to_string)
        .collect()
}

fn cases() -> Result<Vec<Case>, Box<dyn std::error::Error>> {
    let text = std::fs::read_to_string(data_dir().join("cases.txt"))?;
    let mut out = Vec::new();
    for line in text
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
    {
        let f: Vec<&str> = line.split('\t').collect();
        let [id, title, expected, settings, ee, inter, crls] = f[..] else {
            return Err(format!("bad case line: {line}").into());
        };
        out.push(Case {
            id: id.to_string(),
            title: title.to_string(),
            valid: expected == "valid",
            settings: settings.to_string(),
            end_entity: ee.to_string(),
            intermediates: list(inter),
            crls: list(crls),
        });
    }
    Ok(out)
}

fn policy_oid(n: &str) -> String {
    format!("2.16.840.1.101.3.2.1.48.{n}")
}

fn policy_for(settings: &str) -> Result<ValidationPolicy, legalis_net::NetError> {
    let mut b = ValidationPolicy::builder(Purpose::any().allow_absent_eku())
        .revocation(RevocationPolicy::Required);
    for s in settings.split(';') {
        match s {
            "default" => {}
            "explicit" => b = b.require_explicit_policy(),
            "inhibit-mapping" => b = b.inhibit_policy_mapping(),
            "inhibit-any" => b = b.inhibit_any_policy(),
            other => {
                if let Some(list) = other.strip_prefix("policies=") {
                    b = b.initial_policies(list.split(',').map(policy_oid));
                }
            }
        }
    }
    b.build()
}

fn run(case: &Case) -> Result<Result<(), String>, Box<dyn std::error::Error>> {
    let dir = data_dir();
    let cert = |name: &str| -> Result<Certificate, Box<dyn std::error::Error>> {
        Ok(Certificate::from_der(&std::fs::read(
            dir.join("certs").join(name),
        )?)?)
    };
    let anchor = cert("TrustAnchorRootCertificate.crt")?;
    // Some PKITS CRLs are deliberately malformed; those are left out, as an
    // application that cannot parse a CRL cannot use it.
    let mut crls = Vec::new();
    for name in &case.crls {
        if let Ok(crl) = Crl::from_der(&std::fs::read(dir.join("crls").join(name))?) {
            crls.push(crl);
        }
    }
    // Likewise a malformed intermediate cannot be used (PKITS's bad
    // signatures include one whose BIT STRING has unused bits, which DER
    // parsing already refuses).
    let mut intermediates = Vec::new();
    for name in &case.intermediates {
        if let Ok(c) = cert(name) {
            intermediates.push(c);
        }
    }
    // A malformed end entity is an invalid path.
    let end_entity = match cert(&case.end_entity) {
        Ok(c) => c,
        Err(e) => return Ok(Err(format!("unparseable end entity: {e}"))),
    };
    let validator = PathValidator::builder()
        .trust_anchor(anchor)
        .intermediates(intermediates)
        .crls(crls)
        .build()?;
    // PKITS certificates are valid from 2010 to 2030; validate in 2020.
    let at = UNIX_EPOCH + Duration::from_secs(1_577_836_800);
    Ok(validator
        .validate_offline(&end_entity, &[], at, &policy_for(&case.settings)?)
        .map(|_| ())
        .map_err(|e| e.to_string()))
}

#[test]
fn pkits_section_4() -> TestResult {
    let deviations: BTreeMap<&str, &str> = DEVIATIONS.iter().copied().collect();
    let mut disagreements = Vec::new();
    let mut fixed = Vec::new();
    let mut passed = 0_usize;
    let all = cases()?;
    for case in &all {
        let outcome = run(case)?;
        let agrees = outcome.is_ok() == case.valid;
        let base = case.id.split('/').next().unwrap_or(&case.id);
        match (agrees, deviations.get(base)) {
            (true, None) => passed += 1,
            (true, Some(_)) => fixed.push(case.id.clone()),
            (false, Some(_)) => {}
            (false, None) => disagreements.push(format!(
                "{} {} (expected {}): {:?}",
                case.id,
                case.title,
                if case.valid { "valid" } else { "invalid" },
                outcome
            )),
        }
    }
    assert!(all.len() > 200, "only {} cases", all.len());
    assert!(
        disagreements.is_empty(),
        "{} of {} PKITS cases disagree:\n{}",
        disagreements.len(),
        all.len(),
        disagreements.join("\n")
    );
    assert!(
        fixed.is_empty(),
        "listed deviations now agree with PKITS, remove them: {fixed:?}"
    );
    assert!(passed + deviations.len() >= all.len() - deviations.len());
    Ok(())
}
