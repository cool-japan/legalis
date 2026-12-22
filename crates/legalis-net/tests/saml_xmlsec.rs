//! Interoperability with xmlsec1 (libxml2 / OpenSSL), in both directions,
//! and the exclusive canonicalization of subtrees (without comments, with
//! an InclusiveNamespaces PrefixList, under the WithComments transform)
//! checked against the digests xmlsec1 computed, and encrypted assertions
//! in both directions. These tests are ignored and skip cleanly when
//! `xmlsec1` is not on PATH. `frozen_xmlsec1_signatures_verify` runs
//! always, on responses xmlsec1 signed once (tests/data/saml/xmlsec).
#![cfg(all(feature = "saml", feature = "test-util"))]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use legalis_net::saml::xml::{ExclusiveC14n, XmlDocument, XmlLimits};
use legalis_net::saml::{
    IdentityProvider, InMemorySamlStore, ServiceProvider, XmlSignatureAlgorithm,
};
use legalis_net::test_util::saml::{MockIdentityProvider, ResponseSpec, SignWhat};
use legalis_net::x509::Certificate;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ASSERTION: &str = "urn:oasis:names:tc:SAML:2.0:assertion:Assertion";
const RESPONSE: &str = "urn:oasis:names:tc:SAML:2.0:protocol:Response";

fn xmlsec1() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("xmlsec1"))
        .find(|candidate| candidate.is_file())
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> std::io::Result<Self> {
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!(
            "legalis-saml-xmlsec-{tag}-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    fn write(&self, name: &str, contents: &[u8]) -> std::io::Result<PathBuf> {
        let path = self.0.join(name);
        std::fs::write(&path, contents)?;
        Ok(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(tool: &Path, args: &[&std::ffi::OsStr]) -> std::io::Result<(bool, String)> {
    let output = Command::new(tool).args(args).output()?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    Ok((output.status.success(), text))
}

fn base64(text: &str) -> String {
    base64_bytes(text.as_bytes())
}

fn base64_bytes(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(TABLE[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn sp_for(certificate: &Certificate) -> Result<ServiceProvider, legalis_net::NetError> {
    let idp = IdentityProvider::builder(MockIdentityProvider::ENTITY_ID)
        .signing_certificate(certificate.clone())
        .build()?;
    ServiceProvider::builder(ResponseSpec::DEFAULT_SP, ResponseSpec::DEFAULT_ACS)
        .identity_provider(idp)
        .allow_unsolicited(true)
        .build()
}

/// A signature template for xmlsec1 (`--sign` fills in the values).
fn template(id: &str, method: &str, digest: &str, c14n: &str, inclusive: Option<&str>) -> String {
    let inclusive = inclusive
        .map(|list| {
            format!("<ec:InclusiveNamespaces xmlns:ec=\"http://www.w3.org/2001/10/xml-exc-c14n#\" PrefixList=\"{list}\"/>")
        })
        .unwrap_or_default();
    format!(
        "<ds:Signature xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\"><ds:SignedInfo>\
         <ds:CanonicalizationMethod Algorithm=\"http://www.w3.org/2001/10/xml-exc-c14n#\"/>\
         <ds:SignatureMethod Algorithm=\"{method}\"/><ds:Reference URI=\"#{id}\"><ds:Transforms>\
         <ds:Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#enveloped-signature\"/>\
         <ds:Transform Algorithm=\"{c14n}\">{inclusive}</ds:Transform></ds:Transforms>\
         <ds:DigestMethod Algorithm=\"{digest}\"/><ds:DigestValue/></ds:Reference></ds:SignedInfo>\
         <ds:SignatureValue/><ds:KeyInfo><ds:X509Data/></ds:KeyInfo></ds:Signature>"
    )
}

/// An unsigned response whose assertion holds a signature template, with
/// comments and namespace declarations that exercise canonicalization.
fn unsigned_with_template(
    idp: &MockIdentityProvider,
    spec: &ResponseSpec,
    id: &str,
    template: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let xml = idp.response_xml(&spec.clone().sign(SignWhat::Nothing).assertion_id(id))?;
    let start = xml.find("<saml:Assertion").ok_or("no assertion")?;
    let issuer_end =
        xml[start..].find("</saml:Issuer>").ok_or("no issuer")? + start + "</saml:Issuer>".len();
    let mut out = String::new();
    out.push_str(&xml[..issuer_end]);
    out.push_str(template);
    out.push_str("<!-- a comment the signature does not cover -->");
    out.push_str(&xml[issuer_end..]);
    Ok(out)
}

const EXC: &str = "http://www.w3.org/2001/10/xml-exc-c14n#";
const EXC_COMMENTS: &str = "http://www.w3.org/2001/10/xml-exc-c14n#WithComments";
const SHA256: &str = "http://www.w3.org/2001/04/xmlenc#sha256";
const SHA384: &str = "http://www.w3.org/2001/04/xmldsig-more#sha384";
const SHA512: &str = "http://www.w3.org/2001/04/xmlenc#sha512";

/// Identity provider, canonicalization method, inclusive prefixes, digest.
/// Identity provider, signature method, canonicalization method,
/// inclusive prefixes, digest.
type Case = (
    MockIdentityProvider,
    XmlSignatureAlgorithm,
    &'static str,
    Option<&'static str>,
    &'static str,
);

fn cases() -> Result<Vec<Case>, legalis_net::NetError> {
    use XmlSignatureAlgorithm as A;
    let rsa = || MockIdentityProvider::rsa();
    Ok(vec![
        (rsa()?, A::RsaSha256, EXC, None, SHA256),
        (rsa()?, A::RsaSha256, EXC, Some("xs #default"), SHA512),
        (rsa()?, A::RsaSha384, EXC, None, SHA384),
        (rsa()?, A::RsaSha512, EXC_COMMENTS, Some("xsi"), SHA512),
        // RSASSA-PSS with the same (PKCS #1-certified) RSA keys: xmlsec1
        // chooses the salt length (the digest length).
        (rsa()?, A::RsaPssSha256, EXC_COMMENTS, None, SHA256),
        (rsa()?, A::RsaPssSha384, EXC, None, SHA384),
        (rsa()?, A::RsaPssSha512, EXC, Some("saml"), SHA512),
        (
            MockIdentityProvider::rsa_pss()?,
            A::RsaPssSha256,
            EXC,
            None,
            SHA256,
        ),
        (
            MockIdentityProvider::ecdsa_p256()?,
            A::EcdsaSha256,
            EXC,
            Some("xsi"),
            SHA256,
        ),
        (
            MockIdentityProvider::ecdsa_p384()?,
            A::EcdsaSha384,
            EXC_COMMENTS,
            Some("saml xs"),
            SHA384,
        ),
    ])
}

/// xmlsec1 signs; legalis verifies and delivers the subject. The digest
/// xmlsec1 put in the signature must equal an openssl digest of legalis's
/// exclusive canonicalization of the same subtree.
#[test]
#[ignore = "interop: needs xmlsec1 on PATH"]
fn xmlsec1_signs_legalis_verifies() -> TestResult {
    let Some(tool) = xmlsec1() else {
        eprintln!("xmlsec1 not on PATH: skipped");
        return Ok(());
    };
    for (n, (idp, method, c14n, inclusive, digest)) in cases()?.into_iter().enumerate() {
        let scratch = Scratch::new(&format!("sign{n}"))?;
        let id = format!("_xmlsec_assertion_{n}");
        let spec = ResponseSpec::new("interop@example.org");
        let unsigned = unsigned_with_template(
            &idp,
            &spec,
            &id,
            &template(&id, method.uri(), digest, c14n, inclusive),
        )?;
        let input = scratch.write("in.xml", unsigned.as_bytes())?;
        let key = scratch.write("key.pem", idp.private_key_pem().as_bytes())?;
        let cert = scratch.write("cert.pem", idp.certificate().to_pem().as_bytes())?;
        let output = scratch.0.join("out.xml");
        let key_arg = format!("{},{}", key.display(), cert.display());
        let (ok, log) = run(
            &tool,
            &[
                "--sign".as_ref(),
                "--lax-key-search".as_ref(),
                "--privkey-pem".as_ref(),
                key_arg.as_ref(),
                "--id-attr:ID".as_ref(),
                ASSERTION.as_ref(),
                "--output".as_ref(),
                output.as_os_str(),
                input.as_os_str(),
            ],
        )?;
        assert!(ok, "xmlsec1 --sign failed: {log}");
        let signed = std::fs::read_to_string(&output)?;
        let sp = sp_for(idp.certificate())?;
        let login =
            sp.process_post_response(&InMemorySamlStore::default(), &base64(&signed), None)?;
        assert_eq!(login.name_id().value(), "interop@example.org");
        assert_eq!(login.signature_algorithm(), method, "case {n}");

        // The digest xmlsec1 computed over its canonical form equals an
        // independent (openssl) digest of legalis's canonical form of the
        // same subtree without its signature.
        let sig_start = signed.find("<ds:Signature").ok_or("no signature")?;
        let sig_end =
            signed.find("</ds:Signature>").ok_or("no signature end")? + "</ds:Signature>".len();
        let stripped = format!("{}{}", &signed[..sig_start], &signed[sig_end..]);
        let document = XmlDocument::parse(&stripped, &XmlLimits::default())?;
        let mut options = ExclusiveC14n::new();
        if let Some(list) = inclusive {
            options = options.inclusive_prefixes(list);
        }
        // A same-document bare-name reference drops comments even under
        // the WithComments transform.
        let ours = document.canonicalize_element(&id, &options)?;
        let canonical = scratch.write("canonical.xml", &ours)?;
        let algorithm = match digest {
            SHA384 => "-sha384",
            SHA512 => "-sha512",
            _ => "-sha256",
        };
        let output = Command::new("openssl")
            .args(["dgst", algorithm, "-binary"])
            .arg(&canonical)
            .output();
        let Ok(output) = output else {
            eprintln!("openssl not on PATH: digest comparison skipped");
            continue;
        };
        assert!(output.status.success());
        let theirs = signed
            .split("<ds:DigestValue>")
            .nth(1)
            .and_then(|rest| rest.split("</ds:DigestValue>").next())
            .ok_or("no DigestValue")?
            .split_whitespace()
            .collect::<String>();
        assert_eq!(
            base64_bytes(&output.stdout),
            theirs,
            "case {n}: {c14n} {inclusive:?}"
        );
    }
    Ok(())
}

/// legalis (the mock identity provider) signs; xmlsec1 verifies, for the
/// assertion and the response signatures.
#[test]
#[ignore = "interop: needs xmlsec1 on PATH"]
fn legalis_signs_xmlsec1_verifies() -> TestResult {
    let Some(tool) = xmlsec1() else {
        eprintln!("xmlsec1 not on PATH: skipped");
        return Ok(());
    };
    for (n, idp) in [
        MockIdentityProvider::rsa()?,
        MockIdentityProvider::rsa_pss()?,
        MockIdentityProvider::ecdsa_p256()?,
        MockIdentityProvider::ecdsa_p384()?,
    ]
    .into_iter()
    .enumerate()
    {
        let scratch = Scratch::new(&format!("verify{n}"))?;
        let cert = scratch.write("cert.pem", idp.certificate().to_pem().as_bytes())?;
        for (sign, id_attr, node) in [
            (SignWhat::Assertion, ASSERTION, "Assertion"),
            (SignWhat::Response, RESPONSE, "Response"),
        ] {
            let xml = idp.response_xml(&ResponseSpec::new("x").sign(sign))?;
            let file = scratch.write(&format!("{node}.xml"), xml.as_bytes())?;
            let (ok, log) = run(
                &tool,
                &[
                    "--verify".as_ref(),
                    "--lax-key-search".as_ref(),
                    "--pubkey-cert-pem".as_ref(),
                    cert.as_os_str(),
                    "--id-attr:ID".as_ref(),
                    id_attr.as_ref(),
                    file.as_os_str(),
                ],
            )?;
            assert!(ok, "{:?} {node}: xmlsec1 refused: {log}", idp.algorithm());
            // And a tampered one is refused by xmlsec1 too.
            let tampered = xml.replacen(">x</saml:NameID>", ">y</saml:NameID>", 1);
            let file = scratch.write(&format!("{node}-tampered.xml"), tampered.as_bytes())?;
            let (ok, _) = run(
                &tool,
                &[
                    "--verify".as_ref(),
                    "--lax-key-search".as_ref(),
                    "--pubkey-cert-pem".as_ref(),
                    cert.as_os_str(),
                    "--id-attr:ID".as_ref(),
                    id_attr.as_ref(),
                    file.as_os_str(),
                ],
            )?;
            assert!(!ok, "xmlsec1 accepted a tampered {node}");
        }
    }
    Ok(())
}

/// Regenerate the frozen fixtures (run once by hand with
/// `LEGALIS_SAML_WRITE_FIXTURES=<dir>`).
#[test]
#[ignore = "interop: writes the frozen xmlsec1 fixtures"]
fn write_frozen_fixtures() -> TestResult {
    let (Some(tool), Some(dir)) = (xmlsec1(), std::env::var_os("LEGALIS_SAML_WRITE_FIXTURES"))
    else {
        eprintln!("xmlsec1 or LEGALIS_SAML_WRITE_FIXTURES missing: skipped");
        return Ok(());
    };
    let dir = PathBuf::from(dir);
    let issued = SystemTime::UNIX_EPOCH + Duration::from_secs(FROZEN_INSTANT);
    for (name, idp, c14n, inclusive, digest) in [
        (
            "rsa-sha256",
            MockIdentityProvider::rsa()?,
            EXC,
            None,
            SHA256,
        ),
        (
            "rsa-pss-sha256",
            MockIdentityProvider::rsa_pss()?,
            EXC,
            Some("xs"),
            SHA256,
        ),
        (
            "ecdsa-p256",
            MockIdentityProvider::ecdsa_p256()?,
            EXC_COMMENTS,
            None,
            SHA256,
        ),
        (
            "ecdsa-p384",
            MockIdentityProvider::ecdsa_p384()?,
            EXC,
            Some("#default saml"),
            SHA384,
        ),
    ] {
        let scratch = Scratch::new(name)?;
        let id = format!("_frozen_{}", name.replace('-', "_"));
        let spec = ResponseSpec::new(format!("{name}@example.org")).issued_at(issued);
        let unsigned = unsigned_with_template(
            &idp,
            &spec,
            &id,
            &template(&id, idp.algorithm().uri(), digest, c14n, inclusive),
        )?;
        let input = scratch.write("in.xml", unsigned.as_bytes())?;
        let key = scratch.write("key.pem", idp.private_key_pem().as_bytes())?;
        let cert = scratch.write("cert.pem", idp.certificate().to_pem().as_bytes())?;
        let output = dir.join(format!("{name}.xml"));
        let key_arg = format!("{},{}", key.display(), cert.display());
        let (ok, log) = run(
            &tool,
            &[
                "--sign".as_ref(),
                "--lax-key-search".as_ref(),
                "--privkey-pem".as_ref(),
                key_arg.as_ref(),
                "--id-attr:ID".as_ref(),
                ASSERTION.as_ref(),
                "--output".as_ref(),
                output.as_os_str(),
                input.as_os_str(),
            ],
        )?;
        assert!(ok, "{log}");
        std::fs::write(dir.join(format!("{name}.pem")), idp.certificate().to_pem())?;
    }
    Ok(())
}

/// 2026-12-22T00:00:00Z.
const FROZEN_INSTANT: u64 = 1_797_897_600;

const FROZEN: [(&str, XmlSignatureAlgorithm); 4] = [
    ("rsa-sha256", XmlSignatureAlgorithm::RsaSha256),
    ("rsa-pss-sha256", XmlSignatureAlgorithm::RsaPssSha256),
    ("ecdsa-p256", XmlSignatureAlgorithm::EcdsaSha256),
    ("ecdsa-p384", XmlSignatureAlgorithm::EcdsaSha384),
];

#[test]
fn frozen_xmlsec1_signatures_verify() -> TestResult {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/saml/xmlsec");
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(FROZEN_INSTANT + 10);
    for (name, algorithm) in FROZEN {
        let xml = std::fs::read_to_string(dir.join(format!("{name}.xml")))?;
        let certificate = Certificate::from_pem(&std::fs::read(dir.join(format!("{name}.pem")))?)?;
        let sp = sp_for(&certificate)?;
        let login =
            sp.process_post_response_at(&InMemorySamlStore::default(), &base64(&xml), None, now)?;
        assert_eq!(login.name_id().value(), format!("{name}@example.org"));
        assert_eq!(login.signature_algorithm(), algorithm);
        // One flipped character in the signed assertion breaks it.
        let tampered = xml.replacen(
            "@example.org</saml:NameID>",
            "@example.com</saml:NameID>",
            1,
        );
        assert!(
            sp.process_post_response_at(
                &InMemorySamlStore::default(),
                &base64(&tampered),
                None,
                now
            )
            .is_err()
        );
        // Out of its validity window it is refused.
        let late = now + Duration::from_secs(3600);
        assert!(
            sp.process_post_response_at(&InMemorySamlStore::default(), &base64(&xml), None, late)
                .is_err()
        );
    }
    Ok(())
}

/// The mock identity provider encrypts an assertion (RSA-OAEP-SHA-256 key
/// transport, AES-256-GCM); xmlsec1 decrypts it with the service
/// provider's key, then xmlsec1 encrypts an assertion with the service
/// provider's certificate and legalis decrypts it.
#[test]
#[ignore = "interop: needs xmlsec1 on PATH"]
fn encrypted_assertions_interoperate_with_xmlsec1() -> TestResult {
    use legalis_net::saml::RsaOaepDecryptionKey;
    use legalis_net::test_util::x509::{KeyKind, TestCa};
    use legalis_net::x509::Purpose;
    use std::sync::Arc;

    let Some(tool) = xmlsec1() else {
        eprintln!("xmlsec1 not on PATH: skipped");
        return Ok(());
    };
    let idp = MockIdentityProvider::rsa()?;
    let ca = TestCa::new(KeyKind::Rsa2048Pkcs1)?;
    let sp_leaf = ca.issue_end_entity("CN=SP encryption", KeyKind::Rsa2048Pkcs1, Purpose::any())?;
    let scratch = Scratch::new("decrypt")?;
    let key = scratch.write("sp-key.pem", sp_leaf.key().pkcs8_pem().as_bytes())?;
    let cert = scratch.write("sp-cert.pem", sp_leaf.certificate().to_pem().as_bytes())?;

    // legalis encrypts, xmlsec1 decrypts.
    let xml = idp.response_xml(
        &ResponseSpec::new("secret@example.org").encrypt_for(sp_leaf.certificate().clone()),
    )?;
    assert!(!xml.contains("secret@example.org"));
    let file = scratch.write("encrypted.xml", xml.as_bytes())?;
    let (ok, log) = run(
        &tool,
        &[
            "--decrypt".as_ref(),
            "--lax-key-search".as_ref(),
            "--privkey-pem".as_ref(),
            key.as_os_str(),
            file.as_os_str(),
        ],
    )?;
    assert!(ok, "xmlsec1 --decrypt failed: {log}");
    assert!(log.contains("secret@example.org"), "{log}");

    // xmlsec1 encrypts (from a template), legalis decrypts.
    let id = "_xmlsec_encrypted";
    let signed =
        idp.response_xml(&ResponseSpec::new("from-xmlsec@example.org").assertion_id(id))?;
    let start = signed.find("<saml:Assertion").ok_or("no assertion")?;
    let end = signed
        .rfind("</saml:Assertion>")
        .ok_or("no assertion end")?
        + "</saml:Assertion>".len();
    let placeholder = "<xenc:EncryptedData xmlns:xenc=\"http://www.w3.org/2001/04/xmlenc#\" \
         Type=\"http://www.w3.org/2001/04/xmlenc#Element\">\
         <xenc:EncryptionMethod Algorithm=\"http://www.w3.org/2009/xmlenc11#aes256-gcm\"/>\
         <ds:KeyInfo xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\"><xenc:EncryptedKey>\
         <xenc:EncryptionMethod Algorithm=\"http://www.w3.org/2009/xmlenc11#rsa-oaep\">\
         <ds:DigestMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#sha256\"/>\
         <xenc11:MGF xmlns:xenc11=\"http://www.w3.org/2009/xmlenc11#\" Algorithm=\"http://www.w3.org/2009/xmlenc11#mgf1sha256\"/>\
         </xenc:EncryptionMethod><xenc:CipherData><xenc:CipherValue/></xenc:CipherData></xenc:EncryptedKey></ds:KeyInfo>\
         <xenc:CipherData><xenc:CipherValue/></xenc:CipherData></xenc:EncryptedData>";
    // xmlsec1 replaces the data document's assertion with the filled-in
    // template, so the data wraps it in EncryptedAssertion beforehand.
    let data = format!(
        "{}<saml:EncryptedAssertion>{}</saml:EncryptedAssertion>{}",
        &signed[..start],
        &signed[start..end],
        &signed[end..]
    );
    let template_file = scratch.write("template.xml", placeholder.as_bytes())?;
    let data_file = scratch.write("data.xml", data.as_bytes())?;
    let output = scratch.0.join("xmlsec-encrypted.xml");
    let (ok, log) = run(
        &tool,
        &[
            "--encrypt".as_ref(),
            "--lax-key-search".as_ref(),
            "--pubkey-cert-pem".as_ref(),
            cert.as_os_str(),
            "--session-key".as_ref(),
            "aes-256".as_ref(),
            "--xml-data".as_ref(),
            data_file.as_os_str(),
            "--node-name".as_ref(),
            ASSERTION.as_ref(),
            "--output".as_ref(),
            output.as_os_str(),
            template_file.as_os_str(),
        ],
    )?;
    assert!(ok, "xmlsec1 --encrypt failed: {log}");
    let encrypted = std::fs::read_to_string(&output)?;
    assert!(!encrypted.contains("from-xmlsec@example.org"));
    let decryption = RsaOaepDecryptionKey::from_pkcs8_der(
        sp_leaf.key().pkcs8_der(),
        sp_leaf.certificate().clone(),
    )?;
    let idp_metadata = IdentityProvider::builder(MockIdentityProvider::ENTITY_ID)
        .signing_certificate(idp.certificate().clone())
        .build()?;
    let sp = ServiceProvider::builder(ResponseSpec::DEFAULT_SP, ResponseSpec::DEFAULT_ACS)
        .identity_provider(idp_metadata)
        .allow_unsolicited(true)
        .decryption_key(Arc::new(decryption))
        .build()?;
    let login =
        sp.process_post_response(&InMemorySamlStore::default(), &base64(&encrypted), None)?;
    assert_eq!(login.name_id().value(), "from-xmlsec@example.org");
    assert!(login.was_encrypted());
    Ok(())
}
