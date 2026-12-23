//! Mutated valid inputs for every SAML parser of peer input (arbitrary
//! text is in `tests/saml_proptest.rs`): whole signed responses, responses
//! with an encrypted assertion, identity-provider metadata, the base64 of a
//! POST, redirect-binding messages (base64 of DEFLATE, the inflated size
//! bounded), ECDSA signature values and `xs:dateTime`.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use proptest::prelude::*;

use super::binding::{decode_redirect, deflate_decode, deflate_encode};
use super::codec::{decode_base64, ecdsa_der_to_fixed, ecdsa_fixed_to_der, encode_base64};
use super::time::{format_datetime, parse_datetime};
use super::{IdentityProvider, InMemorySamlStore, RsaOaepDecryptionKey, ServiceProvider};
use crate::fuzz_support::{mutated_binary, one_mutated_text};
use crate::test_util::saml::{MockIdentityProvider, ResponseSpec};
use crate::test_util::x509::{KeyKind, TestCa};
use crate::x509::Purpose;

struct Fixture {
    sp: ServiceProvider,
    encrypted_sp: ServiceProvider,
    /// The XML of a signed response, of one whose assertion is encrypted,
    /// and the identity provider's metadata.
    texts: Vec<Vec<u8>>,
}

fn build() -> Result<Fixture, crate::NetError> {
    let idp = MockIdentityProvider::rsa()?;
    let validity = ResponseSpec::new("fuzz@example.org").validity(Duration::from_secs(86_400));
    let sp = ServiceProvider::builder(ResponseSpec::DEFAULT_SP, ResponseSpec::DEFAULT_ACS)
        .identity_provider(idp.identity_provider()?)
        .allow_unsolicited(true)
        .max_response_age(Duration::from_secs(86_400))
        .build()?;
    let ca = TestCa::new(KeyKind::Rsa2048Pkcs1)?;
    let leaf = ca.issue_end_entity("CN=SP encryption", KeyKind::Rsa2048Pkcs1, Purpose::any())?;
    let key =
        RsaOaepDecryptionKey::from_pkcs8_der(leaf.key().pkcs8_der(), leaf.certificate().clone())?;
    let encrypted_sp =
        ServiceProvider::builder(ResponseSpec::DEFAULT_SP, ResponseSpec::DEFAULT_ACS)
            .identity_provider(idp.identity_provider()?)
            .allow_unsolicited(true)
            .max_response_age(Duration::from_secs(86_400))
            .decryption_key(Arc::new(key))
            .build()?;
    let plain = idp.response_xml(&validity)?;
    let encrypted = idp.response_xml(&validity.clone().encrypt_for(leaf.certificate().clone()))?;
    // Both unmutated responses are accepted (each case uses a fresh store).
    sp.process_post_response(
        &InMemorySamlStore::default(),
        &encode_base64(plain.as_bytes()),
        None,
    )?;
    encrypted_sp.process_post_response(
        &InMemorySamlStore::default(),
        &encode_base64(encrypted.as_bytes()),
        None,
    )?;
    Ok(Fixture {
        sp,
        encrypted_sp,
        texts: vec![
            plain.into_bytes(),
            encrypted.into_bytes(),
            idp.metadata_xml().into_bytes(),
        ],
    })
}

fn fixture() -> &'static Result<Fixture, String> {
    static FIXTURE: OnceLock<Result<Fixture, String>> = OnceLock::new();
    FIXTURE.get_or_init(|| build().map_err(|e| e.to_string()))
}

fn texts() -> Vec<Vec<u8>> {
    match fixture() {
        Ok(fixture) => fixture.texts.clone(),
        Err(_) => vec![b"<x/>".to_vec()],
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn mutated_documents_never_panic(bytes in one_mutated_text(texts())) {
        let fixture = fixture().as_ref().map_err(|e| TestCaseError::fail(e.clone()))?;
        let text = String::from_utf8_lossy(&bytes);
        let encoded = encode_base64(text.as_bytes());
        let _ = fixture.sp.process_post_response(&InMemorySamlStore::default(), &encoded, None);
        let _ = fixture.encrypted_sp.process_post_response(&InMemorySamlStore::default(), &encoded, None);
        let _ = IdentityProvider::from_metadata(&text, None);
    }

    #[test]
    fn mutated_base64_never_panics(bytes in one_mutated_text(
        texts().iter().take(2).map(|t| encode_base64(t).into_bytes()).collect()
    )) {
        let fixture = fixture().as_ref().map_err(|e| TestCaseError::fail(e.clone()))?;
        let text = String::from_utf8_lossy(&bytes);
        let _ = decode_base64(&text, "t", 1 << 20);
        let _ = fixture.encrypted_sp.process_post_response(&InMemorySamlStore::default(), &text, None);
    }

    #[test]
    fn base64_round_trips(bytes in proptest::collection::vec(any::<u8>(), 0..200)) {
        prop_assert_eq!(decode_base64(&encode_base64(&bytes), "t", 1 << 20).ok(), Some(bytes));
    }

    #[test]
    fn deflate_round_trips_and_is_bounded(text in "\\PC{0,300}") {
        let encoded = deflate_encode(&text).map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(deflate_decode(&encoded, 4096).ok(), Some(text.clone()));
        if text.len() > 1 {
            // One byte under the inflated size is refused, not truncated.
            prop_assert!(deflate_decode(&encoded, text.len() - 1).is_err());
        }
    }

    #[test]
    fn mutated_deflate_never_panics(raw in mutated_binary(
        oxiarc_deflate::deflate(&texts().first().cloned().unwrap_or_default(), 6).unwrap_or_default()
    )) {
        let value = encode_base64(&raw);
        if let Ok(text) = deflate_decode(&value, 64 * 1024) {
            prop_assert!(text.len() <= 64 * 1024);
        }
        let _ = decode_redirect(&format!("https://idp.example/sso?SAMLRequest={value}&RelayState=r"), 64 * 1024);
    }

    #[test]
    fn ecdsa_values_round_trip(fixed in proptest::collection::vec(any::<u8>(), 64)) {
        if let Ok(der) = ecdsa_fixed_to_der(&fixed, 32) {
            prop_assert_eq!(ecdsa_der_to_fixed(&der, 32).ok(), Some(fixed));
        }
    }

    #[test]
    fn ecdsa_values_never_panic(der in proptest::collection::vec(any::<u8>(), 0..80)) {
        let _ = ecdsa_der_to_fixed(&der, 32);
        let _ = ecdsa_fixed_to_der(&der, 32);
    }

    #[test]
    fn datetimes_round_trip(seconds in 0u64..253_402_300_799) {
        let time = UNIX_EPOCH + Duration::from_secs(seconds);
        let text = format_datetime(time).map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(parse_datetime(&text).ok(), Some(time));
    }

    #[test]
    fn datetimes_never_panic(text in "\\PC{0,40}", mutated in one_mutated_text(vec![
        b"2026-12-22T09:05:07Z".to_vec(),
        b"2026-12-22T09:05:07.123456789012Z".to_vec(),
        b"9999-12-31T23:59:59.999Z".to_vec(),
    ])) {
        let _ = parse_datetime(&text);
        if let Ok(time) = parse_datetime(&String::from_utf8_lossy(&mutated)) {
            prop_assert!(time >= UNIX_EPOCH);
            prop_assert!(time < SystemTime::UNIX_EPOCH + Duration::from_secs(253_402_300_800));
        }
    }
}

#[test]
fn fixture_builds() {
    assert!(fixture().is_ok(), "{:?}", fixture().as_ref().err());
}

#[test]
fn fraction_digits_beyond_nanoseconds_are_validated() {
    // Gatekeeper finding: characters 10 to 12 of the fraction must be
    // digits too.
    for bad in [
        "2026-12-22T09:05:07.123456789x12Z",
        "2026-12-22T09:05:07.1234567890x2Z",
        "2026-12-22T09:05:07.12345678901xZ",
        "2026-12-22T09:05:07.1234567890123Z",
    ] {
        assert!(parse_datetime(bad).is_err(), "{bad}");
    }
    assert!(parse_datetime("2026-12-22T09:05:07.123456789012Z").is_ok());
}
