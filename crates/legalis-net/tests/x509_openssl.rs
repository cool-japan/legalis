//! Interoperability of the x509 module with OpenSSL, an independent
//! implementation, in both directions:
//!
//! - certificates, CRLs and CMS messages made here are checked by
//!   `openssl verify`, `openssl crl` and `openssl cms -verify`;
//! - certificates, CRLs, PKCS #8 keys and CMS messages made by OpenSSL are
//!   validated, used and verified here.
//!
//! The tests are `#[ignore]`d: they need an `openssl` binary on `PATH`
//! (3.5 or later for ML-DSA) and skip cleanly, with a message, when there
//! is none. Run them with `cargo nextest run -p legalis-net --features
//! test-util --run-ignored only --test x509_openssl`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use legalis_net::test_util::x509::{KeyKind, TestCa};
use legalis_net::x509::cms::{CmsSigner, CmsVerifier, SignedData, SignedDataBuilder};
use legalis_net::x509::{
    Certificate, Crl, PathCheck, PathValidator, Purpose, RevocationPolicy, RevocationReason,
    RevocationStatus, SoftwareSigner, ValidationPolicy,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CONTENT: &[u8] = b"Article 2. Interoperability is a duty.\n";

/// The first `openssl` on `PATH` that lists ML-DSA among its signature
/// algorithms.
fn find_openssl() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|dir| dir.join("openssl"))
        .filter(|candidate| candidate.is_file())
        .find(|candidate| {
            Command::new(candidate)
                .args(["list", "-signature-algorithms"])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .is_ok_and(|out| {
                    out.status.success()
                        && String::from_utf8_lossy(&out.stdout).contains("ML-DSA-65")
                })
        })
}

/// A scratch directory under the system temporary directory, removed on
/// drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self, std::io::Error> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "legalis-x509-openssl-{}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn write(&self, name: &str, bytes: &[u8]) -> Result<PathBuf, std::io::Error> {
        let path = self.path(name);
        std::fs::write(&path, bytes)?;
        Ok(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Run `openssl args...` in `dir`; `Ok(stdout)` on success, `Err(text)`
/// with both streams on failure.
fn openssl(binary: &Path, dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new(binary)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!("openssl {}: {text}", args.join(" ")))
    }
}

macro_rules! require_openssl {
    () => {
        match find_openssl() {
            Some(binary) => binary,
            None => {
                eprintln!("skipping: no openssl with ML-DSA support (OpenSSL 3.5+) on PATH");
                return Ok(());
            }
        }
    };
}

fn policy(
    purpose: Purpose,
    revocation: RevocationPolicy,
) -> Result<ValidationPolicy, legalis_net::NetError> {
    ValidationPolicy::builder(purpose)
        .revocation(revocation)
        .build()
}

/// Our certificates, CRLs and CMS messages, checked by OpenSSL.
#[tokio::test]
#[ignore = "needs an openssl binary (3.5+) on PATH"]
async fn openssl_accepts_what_we_make() -> TestResult {
    let binary = require_openssl!();
    for kind in [
        KeyKind::EcdsaP256,
        KeyKind::EcdsaP384,
        KeyKind::Ed25519,
        KeyKind::Rsa2048,
        KeyKind::Rsa2048Pkcs1,
        KeyKind::MlDsa44,
        KeyKind::MlDsa65,
        KeyKind::MlDsa87,
    ] {
        let dir = Scratch::new()?;
        let root = TestCa::new(kind)?;
        let issuing = root.issue_intermediate("CN=Issuing CA,O=legalis", kind)?;
        let leaf =
            issuing.issue_end_entity("CN=Signer,O=legalis", kind, Purpose::document_signing())?;
        let revoked =
            issuing.issue_end_entity("CN=Revoked,O=legalis", kind, Purpose::document_signing())?;
        dir.write("root.pem", root.certificate().to_pem().as_bytes())?;
        dir.write("issuing.pem", issuing.certificate().to_pem().as_bytes())?;
        dir.write("leaf.pem", leaf.certificate().to_pem().as_bytes())?;
        dir.write("revoked.pem", revoked.certificate().to_pem().as_bytes())?;
        let root_crl = root.crl().build()?;
        let issuing_crl = issuing
            .crl()
            .revoke(
                revoked.certificate(),
                SystemTime::now() - std::time::Duration::from_secs(60),
                Some(RevocationReason::KeyCompromise),
            )
            .build()?;
        dir.write(
            "crls.pem",
            format!("{}{}", root_crl.to_pem(), issuing_crl.to_pem()).as_bytes(),
        )?;
        dir.write("issuing.crl", issuing_crl.as_der())?;

        let verify = |cert: &str, crls: bool| {
            let mut args = vec![
                "verify",
                "-x509_strict",
                "-purpose",
                "any",
                "-CAfile",
                "root.pem",
                "-untrusted",
                "issuing.pem",
            ];
            if crls {
                args.extend(["-crl_check_all", "-CRLfile", "crls.pem"]);
            }
            args.push(cert);
            openssl(&binary, &dir.0, &args)
        };
        verify("leaf.pem", false).map_err(|e| format!("{kind:?}: {e}"))?;
        verify("leaf.pem", true).map_err(|e| format!("{kind:?}: {e}"))?;
        let err = verify("revoked.pem", true)
            .err()
            .ok_or_else(|| format!("{kind:?}: openssl accepted a revoked certificate"))?;
        assert!(err.contains("revoked"), "{kind:?}: {err}");
        openssl(
            &binary,
            &dir.0,
            &[
                "crl",
                "-inform",
                "DER",
                "-in",
                "issuing.crl",
                "-CAfile",
                "issuing.pem",
                "-noout",
            ],
        )
        .map_err(|e| format!("{kind:?}: {e}"))?;

        // CMS, attached and detached.
        let signer = CmsSigner::new(Arc::new(leaf.signer()?), leaf.certificate().clone())
            .chain([issuing.certificate().clone()]);
        let attached = SignedDataBuilder::new(CONTENT.to_vec())
            .signer(signer.clone())
            .build()
            .await?;
        dir.write("attached.der", attached.as_der())?;
        openssl(
            &binary,
            &dir.0,
            &[
                "cms",
                "-verify",
                "-binary",
                "-inform",
                "DER",
                "-in",
                "attached.der",
                "-CAfile",
                "root.pem",
                "-purpose",
                "any",
                "-out",
                "attached.out",
            ],
        )
        .map_err(|e| format!("{kind:?}: {e}"))?;
        assert_eq!(
            std::fs::read(dir.path("attached.out"))?,
            CONTENT,
            "{kind:?}"
        );
        let detached = SignedDataBuilder::new(CONTENT.to_vec())
            .detached()
            .signer(signer)
            .build()
            .await?;
        dir.write("detached.der", detached.as_der())?;
        dir.write("content.txt", CONTENT)?;
        openssl(
            &binary,
            &dir.0,
            &[
                "cms",
                "-verify",
                "-binary",
                "-inform",
                "DER",
                "-in",
                "detached.der",
                "-content",
                "content.txt",
                "-CAfile",
                "root.pem",
                "-purpose",
                "any",
                "-out",
                "detached.out",
            ],
        )
        .map_err(|e| format!("{kind:?}: {e}"))?;
        dir.write("content.txt", b"Article 2. Amended.\n")?;
        assert!(
            openssl(
                &binary,
                &dir.0,
                &[
                    "cms",
                    "-verify",
                    "-binary",
                    "-inform",
                    "DER",
                    "-in",
                    "detached.der",
                    "-content",
                    "content.txt",
                    "-CAfile",
                    "root.pem",
                    "-purpose",
                    "any",
                    "-out",
                    "detached.out",
                ],
            )
            .is_err(),
            "{kind:?}: openssl verified changed content"
        );
    }
    Ok(())
}

/// One OpenSSL-made PKI: root, end entity (and key), a revoked end entity
/// and the root's CRL.
struct OpensslPki {
    root: Certificate,
    leaf: Certificate,
    revoked: Certificate,
    crl: Crl,
}

fn openssl_pki(
    binary: &Path,
    dir: &Scratch,
    newkey: &[&str],
    md: &str,
) -> Result<OpensslPki, String> {
    let run = |args: &[&str]| openssl(binary, &dir.0, args);
    let mut args = vec![
        "req",
        "-x509",
        "-nodes",
        "-days",
        "30",
        "-subj",
        "/O=OpenSSL/CN=OpenSSL Root",
    ];
    args.extend(newkey);
    args.extend([
        "-keyout",
        "ca.key",
        "-out",
        "ca.pem",
        "-addext",
        "basicConstraints=critical,CA:TRUE",
        "-addext",
        "keyUsage=critical,keyCertSign,cRLSign",
    ]);
    run(&args)?;
    std::fs::write(
        dir.path("leaf.ext"),
        "basicConstraints=critical,CA:FALSE\n\
         keyUsage=critical,digitalSignature,nonRepudiation\n\
         extendedKeyUsage=1.3.6.1.5.5.7.3.36\n\
         subjectKeyIdentifier=hash\n\
         authorityKeyIdentifier=keyid\n",
    )
    .map_err(|e| e.to_string())?;
    for name in ["leaf", "revoked"] {
        let mut args = vec!["req", "-new", "-nodes"];
        args.extend(newkey);
        let subj = format!("/O=OpenSSL/CN=OpenSSL {name}");
        let key = format!("{name}.key");
        let csr = format!("{name}.csr");
        args.extend(["-subj", &subj, "-keyout", &key, "-out", &csr]);
        run(&args)?;
        let pem = format!("{name}.pem");
        run(&[
            "x509", "-req", "-in", &csr, "-CA", "ca.pem", "-CAkey", "ca.key", "-days", "10",
            "-extfile", "leaf.ext", "-out", &pem,
        ])?;
    }
    std::fs::write(dir.path("index.txt"), "").map_err(|e| e.to_string())?;
    std::fs::write(dir.path("crlnumber"), "01\n").map_err(|e| e.to_string())?;
    std::fs::write(
        dir.path("ca.cnf"),
        format!(
            "[ca]\ndefault_ca = CA_default\n[CA_default]\ndatabase = index.txt\n\
             crlnumber = crlnumber\ndefault_md = {md}\ndefault_crl_days = 7\n\
             certificate = ca.pem\nprivate_key = ca.key\ncrl_extensions = crl_ext\n\
             [crl_ext]\nauthorityKeyIdentifier = keyid\n"
        ),
    )
    .map_err(|e| e.to_string())?;
    run(&[
        "ca",
        "-config",
        "ca.cnf",
        "-revoke",
        "revoked.pem",
        "-crl_reason",
        "keyCompromise",
    ])?;
    run(&["ca", "-config", "ca.cnf", "-gencrl", "-out", "ca.crl"])?;
    let read = |name: &str| std::fs::read(dir.path(name)).map_err(|e| e.to_string());
    Ok(OpensslPki {
        root: Certificate::from_pem(&read("ca.pem")?).map_err(|e| e.to_string())?,
        leaf: Certificate::from_pem(&read("leaf.pem")?).map_err(|e| e.to_string())?,
        revoked: Certificate::from_pem(&read("revoked.pem")?).map_err(|e| e.to_string())?,
        crl: Crl::from_der_or_pem(&read("ca.crl")?).map_err(|e| e.to_string())?,
    })
}

/// OpenSSL's certificates, CRLs, keys and CMS messages, used here.
#[tokio::test]
#[ignore = "needs an openssl binary (3.5+) on PATH"]
async fn we_accept_what_openssl_makes() -> TestResult {
    let binary = require_openssl!();
    let setups: [(&str, &[&str], &str); 5] = [
        (
            "ECDSA P-384",
            &["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-384"],
            "sha384",
        ),
        ("Ed25519", &["-newkey", "ed25519"], "default"),
        (
            "RSA-PSS",
            &["-newkey", "rsa:3072", "-sigopt", "rsa_padding_mode:pss"],
            "sha256",
        ),
        ("RSA PKCS#1", &["-newkey", "rsa:2048"], "sha512"),
        ("ML-DSA-65", &["-newkey", "ML-DSA-65"], "default"),
    ];
    for (label, newkey, md) in setups {
        let dir = Scratch::new()?;
        let pki = openssl_pki(&binary, &dir, newkey, md).map_err(|e| format!("{label}: {e}"))?;
        assert_eq!(pki.crl.revoked_certificates().len(), 1, "{label}");

        let validator = PathValidator::builder()
            .trust_anchor(pki.root.clone())
            .crl(pki.crl.clone())
            .build()?;
        let required = policy(Purpose::document_signing(), RevocationPolicy::Required)?;
        let path = validator
            .validate_offline(&pki.leaf, &[], SystemTime::now(), &required)
            .map_err(|e| format!("{label}: {e}"))?;
        assert!(
            matches!(path.revocation()[0], RevocationStatus::Good { .. }),
            "{label}"
        );
        let err = validator
            .validate_offline(&pki.revoked, &[], SystemTime::now(), &required)
            .err()
            .ok_or_else(|| format!("{label}: a revoked certificate validated"))?;
        assert_eq!(
            err.as_x509()
                .and_then(|e| e.path_error())
                .map(|p| p.check()),
            Some(PathCheck::Revoked),
            "{label}: {err}"
        );

        // OpenSSL's CMS messages (attached and detached), verified here.
        dir.write("content.txt", CONTENT)?;
        for (detach, out) in [(false, "attached.der"), (true, "detached.der")] {
            let mut args = vec![
                "cms",
                "-sign",
                "-binary",
                "-in",
                "content.txt",
                "-signer",
                "leaf.pem",
                "-inkey",
                "leaf.key",
                "-outform",
                "DER",
                "-out",
                out,
            ];
            if !detach {
                args.push("-nodetach");
            }
            openssl(&binary, &dir.0, &args).map_err(|e| format!("{label}: {e}"))?;
            let message = SignedData::from_der(&std::fs::read(dir.path(out))?)?;
            let verifier = CmsVerifier::new(
                PathValidator::builder()
                    .trust_anchor(pki.root.clone())
                    .build()?,
                policy(Purpose::document_signing(), RevocationPolicy::None)?,
            );
            let verified = verifier
                .verify_offline(&message, detach.then_some(CONTENT))
                .map_err(|e| format!("{label} {out}: {e}"))?;
            assert_eq!(verified.content(), CONTENT);
            assert_eq!(verified.signers()[0].certificate(), &pki.leaf);
        }

        // OpenSSL's PKCS #8 key signs here; OpenSSL verifies the result.
        let key = std::fs::read(dir.path("leaf.key"))?;
        let signer = SoftwareSigner::from_pkcs8_pem(&key).map_err(|e| format!("{label}: {e}"))?;
        signer.check_certificate(&pki.leaf)?;
        let message = SignedDataBuilder::new(CONTENT.to_vec())
            .signer(CmsSigner::new(Arc::new(signer), pki.leaf.clone()))
            .build()
            .await?;
        dir.write("ours.der", message.as_der())?;
        openssl(
            &binary,
            &dir.0,
            &[
                "cms", "-verify", "-binary", "-inform", "DER", "-in", "ours.der", "-CAfile",
                "ca.pem", "-purpose", "any", "-out", "ours.out",
            ],
        )
        .map_err(|e| format!("{label}: {e}"))?;
        assert_eq!(std::fs::read(dir.path("ours.out"))?, CONTENT, "{label}");
    }
    Ok(())
}
