//! XML signatures with an ECDSA P-521 key: the signature value is the
//! fixed-width `r || s` of 2 x 66 bytes, and verification goes through the
//! same X.509 key path as P-256 / P-384. XML Signature methods offered for
//! ECDSA are `ecdsa-sha256` and `ecdsa-sha384` (not `ecdsa-sha512`), on any
//! of the three curves. The key and the self-signed
//! certificate (made by OpenSSL 4.1.0) are the fixtures of
//! `tests/data/x509/signer_spki/p521.pk8.der` and
//! `tests/data/x509/p521/p521-self-sha512.der`.

use super::algorithms::XmlSignaturePolicy;
use super::sign::sign_enveloped;
use super::verify::{signature_child, verify_enveloped};
use crate::saml::codec::decode_base64;
use crate::saml::xml::parse::parse;
use crate::saml::xml::{XmlLimits, find_by_id};
use crate::x509::{Certificate, SignatureAlgorithm, SoftwareSigner};

const KEY: &[u8] = include_bytes!("../../../tests/data/x509/signer_spki/p521.pk8.der");
const CERTIFICATE: &[u8] = include_bytes!("../../../tests/data/x509/p521/p521-self-sha512.der");
const REQUEST: &str = "<samlp:AuthnRequest xmlns:samlp=\"urn:oasis:names:tc:SAML:2.0:protocol\" \
     xmlns:saml=\"urn:oasis:names:tc:SAML:2.0:assertion\" ID=\"_p521\" Version=\"2.0\" \
     IssueInstant=\"2026-12-01T00:00:00Z\"><saml:Issuer>https://sp.example</saml:Issuer>\
     </samlp:AuthnRequest>";

fn verifies(xml: &str, certificate: &Certificate) -> bool {
    let limits = XmlLimits::default();
    let Ok(document) = parse(xml, &limits, &[]) else {
        return false;
    };
    let Ok(element) = find_by_id(&document, "_p521") else {
        return false;
    };
    let Ok(Some(signature)) = signature_child(&document, element) else {
        return false;
    };
    verify_enveloped(
        &document,
        element,
        signature,
        std::slice::from_ref(certificate),
        &XmlSignaturePolicy::default(),
        &limits,
    )
    .is_ok()
}

#[tokio::test]
async fn p521_keys_make_and_verify_ecdsa_sha384_signatures()
-> Result<(), Box<dyn std::error::Error>> {
    let signer =
        SoftwareSigner::from_pkcs8_der(KEY)?.with_algorithm(SignatureAlgorithm::EcdsaSha384)?;
    let certificate = Certificate::from_der(CERTIFICATE)?;
    let signed = sign_enveloped(
        REQUEST,
        "_p521",
        &signer,
        &certificate,
        &XmlLimits::default(),
    )
    .await?;
    assert!(signed.contains("http://www.w3.org/2001/04/xmldsig-more#ecdsa-sha384"));
    let value = signed
        .split("<ds:SignatureValue>")
        .nth(1)
        .and_then(|rest| rest.split("</ds:SignatureValue>").next())
        .ok_or("no SignatureValue")?;
    assert_eq!(
        decode_base64(value, "SignatureValue", 1024)?.len(),
        132,
        "r || s, 66 bytes each"
    );
    assert!(verifies(&signed, &certificate));
    // A changed signed element no longer verifies.
    let altered = signed.replace("https://sp.example", "https://sp.example.evil");
    assert!(!verifies(&altered, &certificate));
    Ok(())
}

#[tokio::test]
async fn ecdsa_sha512_has_no_xml_signature_method() -> Result<(), Box<dyn std::error::Error>> {
    // The P-521 key's default algorithm is ECDSA with SHA-512, which this
    // module does not offer: a typed refusal, not a signature.
    let signer = SoftwareSigner::from_pkcs8_der(KEY)?;
    let certificate = Certificate::from_der(CERTIFICATE)?;
    let refused = sign_enveloped(
        REQUEST,
        "_p521",
        &signer,
        &certificate,
        &XmlLimits::default(),
    )
    .await
    .err()
    .ok_or("signed")?;
    assert!(
        refused
            .to_string()
            .contains("XML Signature offers no method"),
        "{refused}"
    );
    Ok(())
}
