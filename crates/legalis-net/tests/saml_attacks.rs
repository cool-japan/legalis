//! The attack corpus: XML Signature wrapping (XSW1-8) under both the
//! signed-response and the signed-assertion policy, comment truncation,
//! identifier and reference tricks, forbidden transforms, document type
//! declarations, modified and foreign-key signatures, SHA-1, and misplaced
//! or extra assertions.
#![cfg(all(feature = "saml", feature = "test-util"))]

use legalis_net::NetError;
use legalis_net::saml::{
    InMemorySamlStore, SamlError, ServiceProvider, SignatureRequirement, XmlSignaturePolicy,
};
use legalis_net::test_util::saml::{Attack, MockIdentityProvider, ResponseSpec, SignWhat};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NAME: &str = "user@example.org";

fn sp(
    idp: &MockIdentityProvider,
    requirement: SignatureRequirement,
) -> Result<ServiceProvider, NetError> {
    ServiceProvider::builder(ResponseSpec::DEFAULT_SP, ResponseSpec::DEFAULT_ACS)
        .identity_provider(idp.identity_provider()?)
        .allow_unsolicited(true)
        .signature_requirement(requirement)
        .build()
}

fn refused(sp: &ServiceProvider, response: &str) -> SamlError {
    let store = InMemorySamlStore::default();
    match sp.process_post_response(&store, response, None) {
        Ok(login) => panic!(
            "accepted, subject {:?}, from {}",
            login.name_id().value(),
            login.verified_xml()
        ),
        Err(error) => match error.as_saml() {
            Some(saml) => saml.clone(),
            None => panic!("not a SAML error: {error:?}"),
        },
    }
}

fn policies() -> [(SignWhat, SignatureRequirement); 4] {
    [
        (SignWhat::Assertion, SignatureRequirement::Assertion),
        (
            SignWhat::Assertion,
            SignatureRequirement::AssertionOrResponse,
        ),
        (SignWhat::Response, SignatureRequirement::Response),
        (
            SignWhat::Response,
            SignatureRequirement::AssertionOrResponse,
        ),
    ]
}

#[test]
fn honest_baseline_is_accepted_under_each_policy() -> TestResult {
    for idp in [
        MockIdentityProvider::rsa()?,
        MockIdentityProvider::ecdsa_p256()?,
    ] {
        for (sign, requirement) in policies() {
            let sp = sp(&idp, requirement)?;
            let store = InMemorySamlStore::default();
            let login = sp.process_post_response(
                &store,
                &idp.response(&ResponseSpec::new(NAME).sign(sign))?,
                None,
            )?;
            assert_eq!(login.name_id().value(), NAME);
        }
    }
    Ok(())
}

#[test]
fn signature_wrapping_1_to_8_is_refused() -> TestResult {
    for idp in [
        MockIdentityProvider::rsa()?,
        MockIdentityProvider::ecdsa_p384()?,
    ] {
        for (sign, requirement) in policies() {
            let sp = sp(&idp, requirement)?;
            for n in 1..=8 {
                let spec = ResponseSpec::new(NAME).sign(sign).attack(Attack::Xsw(n));
                let response = idp.response(&spec)?;
                let error = refused(&sp, &response);
                // Each arrangement is refused structurally or by the
                // signature check; never accepted for anyone.
                assert!(
                    matches!(
                        error,
                        SamlError::Structure { .. }
                            | SamlError::SignatureStructure { .. }
                            | SamlError::SignatureMissing { .. }
                            | SamlError::Reference { .. }
                            | SamlError::DuplicateId { .. }
                            | SamlError::DigestMismatch
                    ),
                    "XSW{n} {sign:?}/{requirement:?}: {error:?}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn xsw_arrangements_out_of_range_are_rejected_by_the_mock() -> TestResult {
    let idp = MockIdentityProvider::rsa()?;
    assert!(
        idp.response(&ResponseSpec::new(NAME).attack(Attack::Xsw(9)))
            .is_err()
    );
    Ok(())
}

#[test]
fn comments_never_truncate_values() -> TestResult {
    let idp = MockIdentityProvider::rsa()?;
    for (sign, requirement) in policies() {
        let sp = sp(&idp, requirement)?;
        let store = InMemorySamlStore::default();
        let response = idp.response(
            &ResponseSpec::new(NAME)
                .sign(sign)
                .attack(Attack::CommentInNameId),
        )?;
        assert!(response_xml_contains(&response, "<!---->"));
        let login = sp.process_post_response(&store, &response, None)?;
        assert_eq!(login.name_id().value(), "user@example.org.evil.example");
        let response = idp.response(
            &ResponseSpec::new(NAME)
                .sign(sign)
                .attack(Attack::CommentInAttributeValue),
        )?;
        assert!(response_xml_contains(&response, "<!-- split -->"));
        let login = sp.process_post_response(&store, &response, None)?;
        let mail = login.attribute("mail").ok_or("no mail")?;
        assert_eq!(
            mail.text_values().collect::<Vec<_>>(),
            ["user@example.org.evil.example"]
        );
        assert!(!login.verified_xml().contains("<!--"));
    }
    Ok(())
}

#[test]
fn identifier_and_reference_tricks_are_refused() -> TestResult {
    let idp = MockIdentityProvider::rsa()?;
    let sp = sp(&idp, SignatureRequirement::AssertionOrResponse)?;
    let cases = [
        (Attack::DuplicateId, "duplicate"),
        (Attack::ReferenceToOtherElement, "reference"),
        (Attack::ReferenceToNothing, "reference"),
        (Attack::ExternalReference, "reference"),
        (Attack::EmptyReference, "reference"),
        (Attack::MissingReferenceUri, "reference"),
    ];
    for (attack, kind) in cases {
        let error = refused(&sp, &idp.response(&ResponseSpec::new(NAME).attack(attack))?);
        match kind {
            "duplicate" => assert!(
                matches!(error, SamlError::DuplicateId { .. }),
                "{attack:?}: {error:?}"
            ),
            _ => assert!(
                matches!(
                    error,
                    SamlError::Reference { .. } | SamlError::DuplicateId { .. }
                ),
                "{attack:?}: {error:?}"
            ),
        }
    }
    Ok(())
}

#[test]
fn forbidden_transforms_are_refused() -> TestResult {
    let idp = MockIdentityProvider::ecdsa_p256()?;
    let sp = sp(&idp, SignatureRequirement::AssertionOrResponse)?;
    for attack in [
        Attack::XsltTransform,
        Attack::XpathTransform,
        Attack::Base64Transform,
    ] {
        let error = refused(&sp, &idp.response(&ResponseSpec::new(NAME).attack(attack))?);
        assert!(
            matches!(error, SamlError::AlgorithmRefused { .. }),
            "{attack:?}: {error:?}"
        );
    }
    Ok(())
}

#[test]
fn document_type_declarations_and_entities_are_refused() -> TestResult {
    let idp = MockIdentityProvider::rsa()?;
    let sp = sp(&idp, SignatureRequirement::AssertionOrResponse)?;
    for attack in [Attack::Doctype, Attack::EntityBomb, Attack::ExternalEntity] {
        let error = refused(&sp, &idp.response(&ResponseSpec::new(NAME).attack(attack))?);
        assert_eq!(error, SamlError::DoctypeRefused, "{attack:?}");
    }
    Ok(())
}

#[test]
fn an_unsigned_assertion_replaced_inside_a_signed_response_is_refused() -> TestResult {
    let idp = MockIdentityProvider::rsa()?;
    for requirement in [
        SignatureRequirement::Response,
        SignatureRequirement::AssertionOrResponse,
    ] {
        let sp = sp(&idp, requirement)?;
        let error = refused(
            &sp,
            &idp.response(&ResponseSpec::new(NAME).attack(Attack::ModifiedAfterSigning))?,
        );
        assert_eq!(error, SamlError::DigestMismatch);
    }
    Ok(())
}

#[test]
fn a_key_in_key_info_but_not_in_metadata_is_refused() -> TestResult {
    for idp in [
        MockIdentityProvider::rsa()?,
        MockIdentityProvider::ecdsa_p256()?,
    ] {
        for (sign, requirement) in policies() {
            let sp = sp(&idp, requirement)?;
            let error = refused(
                &sp,
                &idp.response(
                    &ResponseSpec::new(NAME)
                        .sign(sign)
                        .attack(Attack::UntrustedKeyInfo),
                )?,
            );
            assert_eq!(error, SamlError::KeyNotTrusted);
        }
    }
    Ok(())
}

#[test]
fn sha1_is_refused_unless_the_legacy_policy_is_chosen() -> TestResult {
    let idp = MockIdentityProvider::rsa()?;
    let sp = sp(&idp, SignatureRequirement::AssertionOrResponse)?;
    for attack in [Attack::Sha1Digest, Attack::Sha1Signature] {
        let error = refused(&sp, &idp.response(&ResponseSpec::new(NAME).attack(attack))?);
        assert!(
            matches!(error, SamlError::AlgorithmRefused { .. }),
            "{attack:?}: {error:?}"
        );
    }
    // The legacy policy accepts a SHA-1 digest under an RSA-SHA-256
    // signature.
    let legacy = ServiceProvider::builder(ResponseSpec::DEFAULT_SP, ResponseSpec::DEFAULT_ACS)
        .identity_provider(idp.identity_provider()?)
        .allow_unsolicited(true)
        .signature_policy(XmlSignaturePolicy::legacy_allow_sha1())
        .build()?;
    let store = InMemorySamlStore::default();
    let login = legacy.process_post_response(
        &store,
        &idp.response(&ResponseSpec::new(NAME).attack(Attack::Sha1Digest))?,
        None,
    )?;
    assert_eq!(login.name_id().value(), NAME);
    Ok(())
}

#[test]
fn extra_and_misplaced_assertions_are_refused() -> TestResult {
    let idp = MockIdentityProvider::rsa()?;
    for requirement in [
        SignatureRequirement::Assertion,
        SignatureRequirement::AssertionOrResponse,
    ] {
        let sp = sp(&idp, requirement)?;
        for attack in [
            Attack::TwoAssertions,
            Attack::AssertionInExtensions,
            Attack::AssertionInObject,
        ] {
            let error = refused(&sp, &idp.response(&ResponseSpec::new(NAME).attack(attack))?);
            assert!(
                matches!(
                    error,
                    SamlError::Structure { .. } | SamlError::SignatureStructure { .. }
                ),
                "{attack:?}: {error:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn a_confirmation_answering_another_request_is_refused() -> TestResult {
    // Assertion signed with a confirmation InResponseTo that differs from
    // the response's InResponseTo.
    let idp = MockIdentityProvider::rsa()?;
    let sp = sp(&idp, SignatureRequirement::Assertion)?;
    let xml = idp.response_xml(
        &ResponseSpec::new(NAME)
            .sign(SignWhat::Nothing)
            .in_response_to("_request_a"),
    )?;
    let xml = xml.replacen(
        "SubjectConfirmationData InResponseTo=\"_request_a\"",
        "SubjectConfirmationData InResponseTo=\"_request_b\"",
        1,
    );
    let start = xml.find("<saml:Assertion").ok_or("no assertion")?;
    let id_start = xml[start..].find("ID=\"").ok_or("no id")? + start + 4;
    let id_end = xml[id_start..].find('"').ok_or("no id end")? + id_start;
    let id = xml[id_start..id_end].to_string();
    let signed = idp.sign_element(&xml, &id)?;
    let response = base64_encode(signed.as_bytes());
    let error = refused(&sp, &response);
    assert!(
        matches!(error, SamlError::SubjectConfirmation { .. }),
        "{error:?}"
    );
    Ok(())
}

fn response_xml_contains(response: &str, needle: &str) -> bool {
    base64_decode(response).is_some_and(|xml| xml.contains(needle))
}

fn base64_decode(text: &str) -> Option<String> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bits = 0u32;
    let mut count = 0;
    let mut out = Vec::new();
    for c in text.bytes().filter(|c| *c != b'=') {
        let v = TABLE.iter().position(|t| *t == c)? as u32;
        bits = (bits << 6) | v;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    String::from_utf8(out).ok()
}

fn base64_encode(bytes: &[u8]) -> String {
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

/// The value of the first `name="..."` attribute in `xml` and its range.
fn first_attribute(xml: &str, name: &str) -> Option<(std::ops::Range<usize>, String)> {
    let needle = format!("{name}=\"");
    let start = xml.find(&needle)? + needle.len();
    let end = xml[start..].find('"')? + start;
    Some((start..end, xml[start..end].to_string()))
}

/// The Response's `IssueInstant` is not signed when only the assertion
/// is: refreshing it must not make an old signed assertion fresh again.
#[test]
fn a_refreshed_unsigned_response_issue_instant_does_not_rejuvenate_the_assertion() -> TestResult {
    use std::time::{Duration, SystemTime};
    let idp = MockIdentityProvider::rsa()?;
    let sp = sp(&idp, SignatureRequirement::AssertionOrResponse)?;
    let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let later = start + Duration::from_secs(400);
    let old = idp.response_xml(
        &ResponseSpec::new(NAME)
            .sign(SignWhat::Assertion)
            .issued_at(start)
            .validity(Duration::from_secs(3600)),
    )?;
    // A timestamp string for `later`, taken from a response issued then.
    let fresh = idp.response_xml(&ResponseSpec::new(NAME).issued_at(later))?;
    let (_, fresh_instant) = first_attribute(&fresh, "IssueInstant").ok_or("no instant")?;
    // The first IssueInstant is the Response's (unsigned here).
    let (range, old_instant) = first_attribute(&old, "IssueInstant").ok_or("no instant")?;
    assert!(old.find("<samlp:Response").ok_or("no response")? < range.start);
    assert!(range.start < old.find("<saml:Assertion").ok_or("no assertion")?);
    let mut refreshed = old.clone();
    refreshed.replace_range(range, &fresh_instant);
    assert_ne!(old_instant, fresh_instant);
    let store = InMemorySamlStore::default();
    let error = match sp.process_post_response_at(
        &store,
        &base64_encode(refreshed.as_bytes()),
        None,
        later,
    ) {
        Ok(login) => {
            return Err(format!(
                "accepted an assertion issued {old_instant} at {fresh_instant}: {}",
                login.assertion_id()
            )
            .into());
        }
        Err(error) => error.as_saml().cloned().ok_or("not a SAML error")?,
    };
    assert!(
        matches!(&error, SamlError::Expired { what, .. } if what.contains("assertion")),
        "{error:?}"
    );
    Ok(())
}

/// The Response's `ID` is attacker-controlled when only the assertion is
/// signed, so it is not handed out; it is when the response is signed.
#[test]
fn the_response_id_is_delivered_only_when_the_response_is_signed() -> TestResult {
    let idp = MockIdentityProvider::rsa()?;
    let sp = sp(&idp, SignatureRequirement::AssertionOrResponse)?;
    let store = InMemorySamlStore::default();
    let xml = idp.response_xml(&ResponseSpec::new(NAME).sign(SignWhat::Assertion))?;
    let (range, _) = first_attribute(&xml, "ID").ok_or("no ID")?;
    let mut changed = xml.clone();
    changed.replace_range(range, "attacker-chosen-response-id");
    let login = sp.process_post_response(&store, &base64_encode(changed.as_bytes()), None)?;
    assert_eq!(login.response_id(), None);
    for sign in [SignWhat::Response, SignWhat::Both] {
        let xml = idp.response_xml(&ResponseSpec::new(NAME).sign(sign))?;
        let (_, id) = first_attribute(&xml, "ID").ok_or("no ID")?;
        let login = sp.process_post_response(&store, &base64_encode(xml.as_bytes()), None)?;
        assert_eq!(login.response_id(), Some(id.as_str()), "{sign:?}");
    }
    Ok(())
}

/// `payload` inserted into the first `SignedInfo` of a signed response,
/// just before `marker` (the closing tag of SignedInfo or Reference).
fn with_payload_before(xml: &str, marker: &str, payload: &str) -> Option<String> {
    let at = xml.find(marker)?;
    let mut out = xml.to_string();
    out.insert_str(at, payload);
    Some(out)
}

/// 56 nested elements with 32 namespace declarations each, then 19,000
/// empty elements: about 108 KB, within the parser's global limits.
fn canonicalization_bomb() -> String {
    let mut payload = String::new();
    for depth in 0..56 {
        payload.push_str(&format!("<n{depth}"));
        for k in 0..32 {
            payload.push_str(&format!(" xmlns:p{k}=\"urn:x:{depth}:{k}\""));
        }
        payload.push('>');
    }
    for _ in 0..19_000 {
        payload.push_str("<e/>");
    }
    for depth in (0..56).rev() {
        payload.push_str(&format!("</n{depth}>"));
    }
    payload
}

/// An unauthenticated response whose SignedInfo is stuffed with markup is
/// refused before anything is canonicalized: the work done before the
/// signature is checked is bounded by the size of a normal SignedInfo.
#[test]
fn an_oversized_signed_info_is_refused_before_canonicalization() -> TestResult {
    use std::time::{Duration, Instant};
    let idp = MockIdentityProvider::rsa()?;
    let sp = ServiceProvider::builder(ResponseSpec::DEFAULT_SP, ResponseSpec::DEFAULT_ACS)
        .identity_provider(idp.identity_provider()?)
        .allow_unsolicited(true)
        .signature_requirement(SignatureRequirement::Response)
        .xml_limits(legalis_net::saml::xml::XmlLimits::default().max_depth(80))
        .build()?;
    let honest = idp.response_xml(&ResponseSpec::new(NAME).sign(SignWhat::Response))?;
    let bomb = canonicalization_bomb();
    // A release build refuses it in about 15 ms (parsing included), an
    // unoptimised one in about a second; canonicalizing it before the
    // signature check took over ten seconds in a release build.
    let budget = if cfg!(debug_assertions) {
        Duration::from_secs(6)
    } else {
        Duration::from_millis(500)
    };
    for (what, marker) in [
        ("extra SignedInfo children", "</ds:SignedInfo>"),
        ("inside Reference", "</ds:Reference>"),
    ] {
        let attacked =
            with_payload_before(&honest, marker, &bomb).ok_or("no SignedInfo in the response")?;
        assert!(attacked.len() > 100_000);
        let start = Instant::now();
        let error = refused(&sp, &base64_encode(attacked.as_bytes()));
        let elapsed = start.elapsed();
        assert!(
            elapsed < budget,
            "{what}: refused after {elapsed:?}: {error:?}"
        );
        assert!(
            matches!(
                error,
                SamlError::SignatureStructure { .. }
                    | SamlError::LimitExceeded { .. }
                    | SamlError::Reference { .. }
            ),
            "{what}: {error:?}"
        );
    }
    Ok(())
}
