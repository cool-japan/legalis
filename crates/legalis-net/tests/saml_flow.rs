//! SAML 2.0 Web Browser SSO end to end against the mock identity provider:
//! requests over both bindings, responses signed every way, encryption,
//! metadata, the state store and every validity check.
#![cfg(all(feature = "saml", feature = "test-util"))]

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use legalis_net::NetError;
use legalis_net::saml::{
    AuthnRequestOptions, Binding, IdentityProvider, InMemorySamlStore, RequestBinding,
    RsaOaepDecryptionKey, SamlError, SamlStateStore, ServiceProvider, SignatureRequirement,
    SignedElement, XmlSignatureAlgorithm,
};
use legalis_net::test_util::ManualClock;
use legalis_net::test_util::saml::{MockIdentityProvider, ResponseSpec, SignWhat};
use legalis_net::test_util::x509::KeyKind;
use legalis_net::x509::Purpose;

const SP: &str = ResponseSpec::DEFAULT_SP;
const ACS: &str = ResponseSpec::DEFAULT_ACS;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn saml_error(error: NetError) -> SamlError {
    match error.as_saml() {
        Some(saml) => saml.clone(),
        None => panic!("not a SAML error: {error:?}"),
    }
}

fn sp_for(idp: &MockIdentityProvider) -> Result<ServiceProvider, NetError> {
    ServiceProvider::builder(SP, ACS)
        .identity_provider(idp.identity_provider()?)
        .allow_unsolicited(true)
        .build()
}

#[test]
fn unsolicited_responses_verify_for_every_key_kind() -> TestResult {
    for (idp, algorithm) in [
        (
            MockIdentityProvider::rsa()?,
            XmlSignatureAlgorithm::RsaSha256,
        ),
        (
            MockIdentityProvider::rsa_pss()?,
            XmlSignatureAlgorithm::RsaPssSha256,
        ),
        (
            MockIdentityProvider::ecdsa_p256()?,
            XmlSignatureAlgorithm::EcdsaSha256,
        ),
        (
            MockIdentityProvider::ecdsa_p384()?,
            XmlSignatureAlgorithm::EcdsaSha384,
        ),
    ] {
        assert_eq!(idp.algorithm(), algorithm);
        let sp = sp_for(&idp)?;
        let store = InMemorySamlStore::default();
        for sign in [SignWhat::Assertion, SignWhat::Response, SignWhat::Both] {
            let response = idp.response(&ResponseSpec::new("alice@example.org").sign(sign))?;
            let login = sp.process_post_response(&store, &response, None)?;
            assert_eq!(login.name_id().value(), "alice@example.org");
            assert_eq!(login.issuer(), MockIdentityProvider::ENTITY_ID);
            assert_eq!(login.signature_algorithm(), algorithm);
            assert_eq!(login.signer(), idp.certificate());
            assert_eq!(
                login.signed_element(),
                match sign {
                    SignWhat::Response => SignedElement::Response,
                    SignWhat::Both => SignedElement::Both,
                    _ => SignedElement::Assertion,
                }
            );
            assert_eq!(login.audiences(), [SP.to_string()]);
            let map = login.attribute_map();
            assert_eq!(
                map.get("groups"),
                Some(&vec!["staff".to_string(), "judges".to_string()])
            );
            assert_eq!(map.get("mail"), Some(&vec!["user@example.org".to_string()]));
            assert!(login.authn_statement().session_index().is_some());
            assert!(login.verified_xml().starts_with("<saml:Assertion"));
            assert!(!login.was_encrypted());
        }
    }
    Ok(())
}

#[test]
fn unsigned_responses_are_refused_under_every_requirement() -> TestResult {
    let idp = MockIdentityProvider::rsa()?;
    for requirement in [
        SignatureRequirement::Assertion,
        SignatureRequirement::Response,
        SignatureRequirement::AssertionOrResponse,
        SignatureRequirement::Both,
    ] {
        let sp = ServiceProvider::builder(SP, ACS)
            .identity_provider(idp.identity_provider()?)
            .allow_unsolicited(true)
            .signature_requirement(requirement)
            .build()?;
        let store = InMemorySamlStore::default();
        let response = idp.response(&ResponseSpec::new("a").sign(SignWhat::Nothing))?;
        let error = saml_error(
            sp.process_post_response(&store, &response, None)
                .err()
                .ok_or("accepted")?,
        );
        assert!(
            matches!(error, SamlError::SignatureMissing { .. }),
            "{error:?}"
        );
    }
    Ok(())
}

#[test]
fn signature_requirements_are_enforced() -> TestResult {
    let idp = MockIdentityProvider::rsa()?;
    let cases = [
        (SignatureRequirement::Assertion, SignWhat::Response, false),
        (SignatureRequirement::Assertion, SignWhat::Assertion, true),
        (SignatureRequirement::Response, SignWhat::Assertion, false),
        (SignatureRequirement::Response, SignWhat::Response, true),
        (SignatureRequirement::Both, SignWhat::Assertion, false),
        (SignatureRequirement::Both, SignWhat::Response, false),
        (SignatureRequirement::Both, SignWhat::Both, true),
    ];
    for (requirement, sign, accepted) in cases {
        let sp = ServiceProvider::builder(SP, ACS)
            .identity_provider(idp.identity_provider()?)
            .allow_unsolicited(true)
            .signature_requirement(requirement)
            .build()?;
        let store = InMemorySamlStore::default();
        let response = idp.response(&ResponseSpec::new("a").sign(sign))?;
        let result = sp.process_post_response(&store, &response, None);
        assert_eq!(
            result.is_ok(),
            accepted,
            "{requirement:?} {sign:?}: {result:?}"
        );
        if let Err(error) = result {
            assert!(matches!(
                saml_error(error),
                SamlError::SignatureMissing { .. }
            ));
        }
    }
    Ok(())
}

#[tokio::test]
async fn redirect_binding_round_trip_with_relay_state() -> TestResult {
    let idp = MockIdentityProvider::ecdsa_p256()?;
    let sp = ServiceProvider::builder(SP, ACS)
        .identity_provider(idp.identity_provider()?)
        .build()?;
    let store = InMemorySamlStore::default();
    let request = sp
        .authn_request(&store, &AuthnRequestOptions::new().relay_state("/cases/42"))
        .await?;
    assert_eq!(store.pending_requests(), 1);
    let url = request.redirect_url().ok_or("not a redirect")?;
    assert!(url.starts_with(MockIdentityProvider::SSO_URL));
    let received = idp.receive_redirect(url, None)?;
    assert_eq!(received.id, request.id());
    assert_eq!(received.issuer, SP);
    assert_eq!(received.acs_url, ACS);
    assert_eq!(received.relay_state.as_deref(), Some("/cases/42"));
    assert_eq!(received.signature, None);

    let (response, relay_state) = idp.respond_to_redirect(url, &ResponseSpec::new("carol"))?;
    // The wrong RelayState is refused and consumes the request.
    let error = saml_error(
        sp.process_post_response(&store, &response, Some("/elsewhere"))
            .err()
            .ok_or("accepted")?,
    );
    assert_eq!(error, SamlError::RelayStateMismatch);

    let request = sp
        .authn_request(&store, &AuthnRequestOptions::new().relay_state("/cases/42"))
        .await?;
    let url = request.redirect_url().ok_or("not a redirect")?;
    let (response, relay_state_2) = idp.respond_to_redirect(url, &ResponseSpec::new("carol"))?;
    assert_eq!(relay_state, relay_state_2);
    let login = sp.process_post_response(&store, &response, relay_state_2.as_deref())?;
    assert_eq!(login.in_response_to(), Some(request.id()));
    assert_eq!(login.relay_state(), Some("/cases/42"));
    assert_eq!(store.pending_requests(), 0);
    // A second use of the same response: the request is gone.
    let error = saml_error(
        sp.process_post_response(&store, &response, relay_state_2.as_deref())
            .err()
            .ok_or("accepted")?,
    );
    assert!(matches!(error, SamlError::InResponseTo { .. }), "{error:?}");
    Ok(())
}

#[tokio::test]
async fn signed_redirect_and_post_requests() -> TestResult {
    let idp = MockIdentityProvider::rsa()?;
    let sp_pki = MockIdentityProvider::ecdsa_p256()?;
    let metadata = idp.identity_provider()?;
    let sp = ServiceProvider::builder(SP, ACS)
        .identity_provider(metadata)
        .request_signer(sp_pki.raw_signer()?, sp_pki.certificate().clone())?
        .build()?;
    let store = InMemorySamlStore::default();
    let request = sp
        .authn_request(&store, &AuthnRequestOptions::new().relay_state("rs"))
        .await?;
    let url = request.redirect_url().ok_or("not a redirect")?;
    let received = idp.receive_redirect(url, Some(sp_pki.certificate()))?;
    let (sig_alg, valid) = received.signature.ok_or("unsigned")?;
    assert_eq!(sig_alg, XmlSignatureAlgorithm::EcdsaSha256.uri());
    assert!(valid, "the detached signature does not verify");
    // Tampering with the query breaks it.
    let tampered = url.replacen("RelayState=rs", "RelayState=rt", 1);
    let received = idp.receive_redirect(&tampered, Some(sp_pki.certificate()))?;
    assert_eq!(received.signature.map(|(_, valid)| valid), Some(false));

    let request = sp
        .authn_request(
            &store,
            &AuthnRequestOptions::new()
                .binding(RequestBinding::Post)
                .force_authn(true)
                .relay_state("post-rs"),
        )
        .await?;
    let form = request.post_form().ok_or("not a form")?;
    assert_eq!(form.action(), MockIdentityProvider::SSO_URL);
    assert!(form.html().contains("SAMLRequest"));
    let received = idp.receive_post(form, Some(sp_pki.certificate()))?;
    assert!(received.xml.contains("ForceAuthn=\"true\""));
    // The enveloped request signature verifies with the SP certificate,
    // and not with another.
    assert_eq!(
        received.signature,
        Some((XmlSignatureAlgorithm::EcdsaSha256.uri().to_string(), true))
    );
    let received = idp.receive_post(form, Some(idp.certificate()))?;
    assert_eq!(received.signature.map(|(_, valid)| valid), Some(false));
    let (response, relay) = idp.respond_to_post(form, &ResponseSpec::new("dave"))?;
    let login = sp.process_post_response(&store, &response, relay.as_deref())?;
    assert_eq!(login.relay_state(), Some("post-rs"));
    Ok(())
}

#[tokio::test]
async fn identity_providers_that_want_signed_requests_need_a_signer() -> TestResult {
    let idp = MockIdentityProvider::rsa()?;
    let metadata = IdentityProvider::from_metadata(
        &idp.metadata_xml().replace(
            "WantAuthnRequestsSigned=\"false\"",
            "WantAuthnRequestsSigned=\"true\"",
        ),
        Some(MockIdentityProvider::ENTITY_ID),
    )?;
    assert!(metadata.wants_authn_requests_signed());
    let sp = ServiceProvider::builder(SP, ACS)
        .identity_provider(metadata)
        .build()?;
    let store = InMemorySamlStore::default();
    let error = sp
        .authn_request(&store, &AuthnRequestOptions::new())
        .await
        .err()
        .ok_or("unsigned request produced")?;
    assert!(matches!(error, NetError::NotConfigured { .. }), "{error:?}");
    Ok(())
}

#[test]
fn metadata_round_trip() -> TestResult {
    let idp = MockIdentityProvider::ecdsa_p384()?;
    let parsed = IdentityProvider::from_metadata(&idp.metadata_xml(), None)?;
    assert_eq!(parsed.entity_id(), MockIdentityProvider::ENTITY_ID);
    assert_eq!(parsed.signing_certificates(), [idp.certificate().clone()]);
    assert_eq!(
        parsed
            .sso_endpoint(&Binding::HttpRedirect)
            .map(|e| e.location()),
        Some(MockIdentityProvider::SSO_URL)
    );
    assert!(
        IdentityProvider::from_metadata(&idp.metadata_xml(), Some("https://other.example/"))
            .is_err()
    );

    // Signed metadata: verified with the trusted certificate, refused with
    // another, refused when modified.
    let signed = idp.sign_element(&idp.metadata_xml(), "_md1")?;
    let trusted = [idp.certificate().clone()];
    let verified =
        IdentityProvider::from_signed_metadata(&signed, None, &trusted, &Default::default())?;
    assert_eq!(
        verified.signing_certificates(),
        parsed.signing_certificates()
    );
    let other = MockIdentityProvider::ecdsa_p384()?;
    assert!(
        IdentityProvider::from_signed_metadata(
            &signed,
            None,
            &[other.certificate().clone()],
            &Default::default()
        )
        .is_err()
    );
    let modified = signed.replacen(MockIdentityProvider::SSO_URL, "https://evil.example/sso", 1);
    assert!(
        IdentityProvider::from_signed_metadata(&modified, None, &trusted, &Default::default())
            .is_err()
    );
    assert!(
        IdentityProvider::from_signed_metadata(
            &idp.metadata_xml(),
            None,
            &trusted,
            &Default::default()
        )
        .is_err()
    );

    // SP metadata.
    let sp = sp_for(&idp)?;
    let sp_metadata = sp.metadata_xml();
    assert!(sp_metadata.contains(&format!("entityID=\"{SP}\"")));
    assert!(sp_metadata.contains(&format!("Location=\"{ACS}\"")));
    legalis_net::saml::xml::XmlDocument::parse(&sp_metadata, &Default::default())?;
    Ok(())
}

#[test]
fn encrypted_assertions() -> TestResult {
    let idp = MockIdentityProvider::rsa()?;
    let sp_ca = legalis_net::test_util::x509::TestCa::new(KeyKind::Rsa2048Pkcs1)?;
    let sp_leaf =
        sp_ca.issue_end_entity("CN=SP encryption", KeyKind::Rsa2048Pkcs1, Purpose::any())?;
    let key = RsaOaepDecryptionKey::from_pkcs8_der(
        sp_leaf.key().pkcs8_der(),
        sp_leaf.certificate().clone(),
    )?;
    let sp = ServiceProvider::builder(SP, ACS)
        .identity_provider(idp.identity_provider()?)
        .allow_unsolicited(true)
        .decryption_key(Arc::new(key))
        .require_encrypted_assertions(true)
        .build()?;
    let store = InMemorySamlStore::default();
    for sign in [SignWhat::Assertion, SignWhat::Response, SignWhat::Both] {
        let response = idp.response(
            &ResponseSpec::new("erin")
                .sign(sign)
                .encrypt_for(sp_leaf.certificate().clone()),
        )?;
        let login = sp.process_post_response(&store, &response, None)?;
        assert_eq!(login.name_id().value(), "erin");
        assert!(login.was_encrypted());
    }
    // Plaintext refused when encryption is required.
    let plain = idp.response(&ResponseSpec::new("erin"))?;
    assert!(sp.process_post_response(&store, &plain, None).is_err());
    // Encrypted for someone else: a uniform decryption failure.
    let other = sp_ca.issue_end_entity("CN=other", KeyKind::Rsa2048Pkcs1, Purpose::any())?;
    let response =
        idp.response(&ResponseSpec::new("erin").encrypt_for(other.certificate().clone()))?;
    let error = saml_error(
        sp.process_post_response(&store, &response, None)
            .err()
            .ok_or("accepted")?,
    );
    assert_eq!(error, SamlError::DecryptionFailed);
    // Without a key: NotConfigured.
    let sp = sp_for(&idp)?;
    let response =
        idp.response(&ResponseSpec::new("erin").encrypt_for(sp_leaf.certificate().clone()))?;
    let error = sp
        .process_post_response(&store, &response, None)
        .err()
        .ok_or("accepted")?;
    assert!(matches!(error, NetError::NotConfigured { .. }), "{error:?}");
    Ok(())
}

#[test]
fn validity_checks_use_the_injected_clock() -> TestResult {
    let idp = MockIdentityProvider::rsa()?;
    let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let clock = Arc::new(ManualClock::starting_at(start));
    let sp = ServiceProvider::builder(SP, ACS)
        .identity_provider(idp.identity_provider()?)
        .allow_unsolicited(true)
        .clock(clock.clone())
        .clock_skew(Duration::from_secs(30))
        .build()?;
    let store = InMemorySamlStore::default();
    let spec = ResponseSpec::new("f")
        .issued_at(start)
        .validity(Duration::from_secs(120));
    // Fine now.
    sp.process_post_response(&store, &idp.response(&spec)?, None)?;
    // Expired after validity + skew.
    let late = idp.response(&spec)?;
    clock.advance(Duration::from_secs(151));
    let error = saml_error(
        sp.process_post_response(&store, &late, None)
            .err()
            .ok_or("accepted")?,
    );
    assert!(
        matches!(
            error,
            SamlError::Expired { .. } | SamlError::SubjectConfirmation { .. }
        ),
        "{error:?}"
    );
    // Not yet valid.
    let early = ResponseSpec::new("f")
        .issued_at(start)
        .not_before_in(Duration::from_secs(3600))
        .validity(Duration::from_secs(7200));
    let error = saml_error(
        sp.process_post_response_at(&store, &idp.response(&early)?, None, start)
            .err()
            .ok_or("accepted")?,
    );
    assert!(matches!(error, SamlError::NotYetValid { .. }), "{error:?}");
    // Issued in the future beyond the skew.
    let future = ResponseSpec::new("f").issued_at(start + Duration::from_secs(120));
    let error = saml_error(
        sp.process_post_response_at(&store, &idp.response(&future)?, None, start)
            .err()
            .ok_or("accepted")?,
    );
    assert!(matches!(error, SamlError::NotYetValid { .. }), "{error:?}");
    // Within the skew: accepted.
    let near = ResponseSpec::new("f").issued_at(start + Duration::from_secs(20));
    sp.process_post_response_at(&store, &idp.response(&near)?, None, start)?;
    // Too old (max response age 300 s by default).
    let old = ResponseSpec::new("f")
        .issued_at(start)
        .validity(Duration::from_secs(3600));
    let error = saml_error(
        sp.process_post_response_at(
            &store,
            &idp.response(&old)?,
            None,
            start + Duration::from_secs(400),
        )
        .err()
        .ok_or("accepted")?,
    );
    assert!(matches!(error, SamlError::Expired { .. }), "{error:?}");
    // Session over.
    let session = ResponseSpec::new("f")
        .issued_at(start)
        .session_not_on_or_after(start + Duration::from_secs(10));
    let error = saml_error(
        sp.process_post_response_at(
            &store,
            &idp.response(&session)?,
            None,
            start + Duration::from_secs(60),
        )
        .err()
        .ok_or("accepted")?,
    );
    assert!(matches!(error, SamlError::Expired { .. }), "{error:?}");
    Ok(())
}

#[test]
fn envelope_and_subject_checks() -> TestResult {
    let idp = MockIdentityProvider::rsa()?;
    let sp = sp_for(&idp)?;
    let store = InMemorySamlStore::default();
    let check = |spec: ResponseSpec| -> Result<SamlError, Box<dyn std::error::Error>> {
        Ok(saml_error(
            sp.process_post_response(&store, &idp.response(&spec)?, None)
                .err()
                .ok_or("accepted")?,
        ))
    };
    assert_eq!(
        check(ResponseSpec::new("g").audience("https://other.example/"))?,
        SamlError::AudienceMismatch
    );
    assert_eq!(
        check(ResponseSpec::new("g").destination("https://other.example/acs"))?,
        SamlError::DestinationMismatch
    );
    assert_eq!(
        check(
            ResponseSpec::new("g")
                .destination("https://other.example/acs")
                .sign(SignWhat::Response)
        )?,
        SamlError::DestinationMismatch
    );
    assert!(matches!(
        check(ResponseSpec::new("g").recipient("https://other.example/acs"))?,
        SamlError::SubjectConfirmation { .. }
    ));
    assert!(matches!(
        check(ResponseSpec::new("g").issuer("https://other-idp.example/"))?,
        SamlError::IssuerMismatch { .. }
    ));
    assert!(matches!(
        check(ResponseSpec::new("g").status("urn:oasis:names:tc:SAML:2.0:status:Responder"))?,
        SamlError::Status { .. }
    ));
    // InResponseTo that matches no request.
    assert!(matches!(
        check(ResponseSpec::new("g").in_response_to("_never_sent"))?,
        SamlError::InResponseTo { .. }
    ));
    // Unsolicited refused by default.
    let strict = ServiceProvider::builder(SP, ACS)
        .identity_provider(idp.identity_provider()?)
        .build()?;
    let error = saml_error(
        strict
            .process_post_response(&store, &idp.response(&ResponseSpec::new("g"))?, None)
            .err()
            .ok_or("accepted")?,
    );
    assert!(matches!(error, SamlError::InResponseTo { .. }), "{error:?}");
    Ok(())
}

#[tokio::test]
async fn in_response_to_must_name_a_request_of_this_sp() -> TestResult {
    let idp = MockIdentityProvider::rsa()?;
    let sp = ServiceProvider::builder(SP, ACS)
        .identity_provider(idp.identity_provider()?)
        .build()?;
    let store = InMemorySamlStore::default();
    let first = sp
        .authn_request(&store, &AuthnRequestOptions::new())
        .await?;
    let second = sp
        .authn_request(&store, &AuthnRequestOptions::new())
        .await?;
    // Requests are answered in any order, each once.
    let answer = ResponseSpec::new("h").in_response_to(first.id());
    let login = sp.process_post_response(&store, &idp.response(&answer)?, None)?;
    assert_eq!(login.in_response_to(), Some(first.id()));
    let error = saml_error(
        sp.process_post_response(&store, &idp.response(&answer)?, None)
            .err()
            .ok_or("answered twice")?,
    );
    assert!(matches!(error, SamlError::InResponseTo { .. }), "{error:?}");
    // A request of another service provider (same store, other
    // identity provider entity id) is not answered by this one.
    let other_idp = IdentityProvider::builder("https://other-idp.example/")
        .sso_endpoint(legalis_net::saml::Endpoint::new(
            Binding::HttpRedirect,
            "https://other-idp.example/sso",
        )?)
        .signing_certificate(idp.certificate().clone())
        .build()?;
    let other_sp = ServiceProvider::builder(SP, ACS)
        .identity_provider(other_idp)
        .build()?;
    let foreign = other_sp
        .authn_request(&store, &AuthnRequestOptions::new())
        .await?;
    let error = saml_error(
        sp.process_post_response(
            &store,
            &idp.response(&ResponseSpec::new("h").in_response_to(foreign.id()))?,
            None,
        )
        .err()
        .ok_or("accepted")?,
    );
    assert!(matches!(error, SamlError::InResponseTo { .. }), "{error:?}");
    // An expired request.
    let later = SystemTime::now() + Duration::from_secs(3600);
    let error = saml_error(
        sp.process_post_response_at(
            &store,
            &idp.response(
                &ResponseSpec::new("h")
                    .in_response_to(second.id())
                    .issued_at(later),
            )?,
            None,
            later,
        )
        .err()
        .ok_or("accepted")?,
    );
    assert!(matches!(error, SamlError::InResponseTo { .. }), "{error:?}");
    Ok(())
}

#[test]
fn replayed_assertions_are_refused() -> TestResult {
    let idp = MockIdentityProvider::rsa()?;
    let sp = sp_for(&idp)?;
    let store = InMemorySamlStore::default();
    let response = idp.response(&ResponseSpec::new("i"))?;
    sp.process_post_response(&store, &response, None)?;
    let error = saml_error(
        sp.process_post_response(&store, &response, None)
            .err()
            .ok_or("accepted")?,
    );
    assert!(matches!(error, SamlError::Replayed { .. }), "{error:?}");
    // The same assertion ID in a fresh response.
    let fresh = idp.response(&ResponseSpec::new("i").assertion_id("_fixed_assertion"))?;
    sp.process_post_response(&store, &fresh, None)?;
    let again = idp.response(&ResponseSpec::new("i").assertion_id("_fixed_assertion"))?;
    let error = saml_error(
        sp.process_post_response(&store, &again, None)
            .err()
            .ok_or("accepted")?,
    );
    assert!(matches!(error, SamlError::Replayed { .. }), "{error:?}");
    assert_eq!(store.recorded_assertions(), 2);
    Ok(())
}

#[tokio::test]
async fn metadata_is_fetched_and_its_signature_checked() -> TestResult {
    use legalis_net::http::HttpClient;
    use legalis_net::test_util::{MockHttpServer, MockResponse};
    let idp = MockIdentityProvider::rsa()?;
    let signed = idp.sign_element(&idp.metadata_xml(), "_md1")?;
    let server = MockHttpServer::start()?;
    server
        .on("GET", "/metadata")
        .respond(MockResponse::text(200, &signed));
    server
        .on("GET", "/tampered")
        .respond(MockResponse::text(200, signed.replacen("/sso", "/evil", 1)));
    server.on("GET", "/missing").respond(MockResponse::new(404));
    let http = HttpClient::builder(server.client_options())
        .attempt_timeout(Duration::from_secs(10))
        .build()?;
    let trusted = [idp.certificate().clone()];
    let policy = Default::default();
    let fetched = tokio::time::timeout(
        Duration::from_secs(30),
        IdentityProvider::fetch_metadata(&http, &server.url("/metadata"), None, &trusted, &policy),
    )
    .await??;
    assert_eq!(fetched.entity_id(), MockIdentityProvider::ENTITY_ID);
    for path in ["/tampered", "/missing"] {
        let result = tokio::time::timeout(
            Duration::from_secs(30),
            IdentityProvider::fetch_metadata(&http, &server.url(path), None, &trusted, &policy),
        )
        .await?;
        assert!(result.is_err(), "{path} accepted");
    }
    // Plain HTTP only to the loopback.
    assert!(
        IdentityProvider::fetch_metadata(
            &http,
            "http://idp.example/metadata",
            None,
            &trusted,
            &policy
        )
        .await
        .is_err()
    );
    Ok(())
}

#[test]
fn the_store_is_bounded() -> TestResult {
    let store = InMemorySamlStore::new(2);
    let now = SystemTime::now();
    let until = now + Duration::from_secs(60);
    assert!(store.record_assertion("idp", "a", until, now)?);
    assert!(store.record_assertion("idp", "b", until, now)?);
    let error = store
        .record_assertion("idp", "c", until, now)
        .err()
        .ok_or("accepted")?;
    assert!(matches!(saml_error(error), SamlError::StoreFull { .. }));
    // Expired entries make room.
    assert!(store.record_assertion("idp", "c", until, until + Duration::from_secs(1))?);
    Ok(())
}

#[test]
fn certificate_validation_when_configured() -> TestResult {
    use legalis_net::x509::{PathValidator, RevocationPolicy, ValidationPolicy};
    let policy = || {
        ValidationPolicy::builder(Purpose::any())
            .revocation(RevocationPolicy::None)
            .build()
    };
    let idp = MockIdentityProvider::rsa()?;
    let validator = PathValidator::builder()
        .trust_anchor(idp.ca().certificate().clone())
        .build()?;
    let sp = ServiceProvider::builder(SP, ACS)
        .identity_provider(idp.identity_provider()?)
        .allow_unsolicited(true)
        .validate_certificates(validator, policy()?)
        .build()?;
    let store = InMemorySamlStore::default();
    sp.process_post_response(&store, &idp.response(&ResponseSpec::new("j"))?, None)?;
    // Anchored elsewhere: refused although the key is configured.
    let other = MockIdentityProvider::rsa()?;
    let validator = PathValidator::builder()
        .trust_anchor(other.ca().certificate().clone())
        .build()?;
    let sp = ServiceProvider::builder(SP, ACS)
        .identity_provider(idp.identity_provider()?)
        .allow_unsolicited(true)
        .validate_certificates(validator, policy()?)
        .build()?;
    let error = saml_error(
        sp.process_post_response(&store, &idp.response(&ResponseSpec::new("j"))?, None)
            .err()
            .ok_or("accepted")?,
    );
    assert!(matches!(error, SamlError::Certificate { .. }), "{error:?}");
    Ok(())
}

/// Login CSRF: an attacker starts a login, signs in at the identity
/// provider as himself and makes the victim's browser post that response.
/// `process_post_response_for` binds the response to the request the
/// victim's own session started, and refuses it before consuming anything.
#[tokio::test]
async fn a_response_is_bound_to_the_session_that_started_the_login() -> TestResult {
    let idp = MockIdentityProvider::rsa()?;
    let sp = ServiceProvider::builder(SP, ACS)
        .identity_provider(idp.identity_provider()?)
        .build()?;
    let store = InMemorySamlStore::default();
    let options = AuthnRequestOptions::new();
    let attacker = sp.authn_request(&store, &options).await?;
    let victim = sp.authn_request(&store, &options).await?;
    let (attacker_response, attacker_relay) = idp.respond_to_redirect(
        attacker.redirect_url().ok_or("not a redirect")?,
        &ResponseSpec::new("mallory"),
    )?;
    // Posted into the victim's session (which remembers its own request).
    let error = saml_error(
        sp.process_post_response_for(
            &store,
            &attacker_response,
            attacker_relay.as_deref(),
            victim.id(),
        )
        .err()
        .ok_or("logged the victim in as the attacker")?,
    );
    assert!(matches!(error, SamlError::InResponseTo { .. }), "{error:?}");
    // Nothing was consumed: both requests are still pending.
    assert_eq!(store.pending_requests(), 2);

    // An unsolicited response never matches a session's request, even
    // when unsolicited responses are allowed.
    let open = ServiceProvider::builder(SP, ACS)
        .identity_provider(idp.identity_provider()?)
        .allow_unsolicited(true)
        .build()?;
    let unsolicited = idp.response(&ResponseSpec::new("mallory"))?;
    let error = saml_error(
        open.process_post_response_for(&store, &unsolicited, None, victim.id())
            .err()
            .ok_or("accepted an unsolicited response for a session")?,
    );
    assert!(matches!(error, SamlError::InResponseTo { .. }), "{error:?}");

    // The victim's own response, in the victim's session.
    let (victim_response, victim_relay) = idp.respond_to_redirect(
        victim.redirect_url().ok_or("not a redirect")?,
        &ResponseSpec::new("victim"),
    )?;
    let login = sp.process_post_response_for(
        &store,
        &victim_response,
        victim_relay.as_deref(),
        victim.id(),
    )?;
    assert_eq!(login.name_id().value(), "victim");
    assert_eq!(login.in_response_to(), Some(victim.id()));
    Ok(())
}
