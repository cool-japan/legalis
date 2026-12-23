//! Mutated-valid property tests of the small text parsers that read what a
//! peer sent: URL redaction, `Retry-After`, the line reader, the webhook
//! signature header and verifier, the OIDC callback query, form decoding
//! and discovery document, and the SigV4 canonicalisation helpers. Each
//! gets every truncation, bit flip and number edit of valid samples, and
//! random structural mutations (CR / LF / NUL / multi-byte UTF-8
//! inserted, segments duplicated or dropped), and must return a value or
//! an error without a panic.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use proptest::prelude::*;

use crate::fuzz_support::{
    every_bit_flip, every_field_edit, every_truncation, mutated_text, one_mutated_text,
};

fn as_text(data: &[u8]) -> String {
    String::from_utf8_lossy(data).into_owned()
}

/// Run `parse` over every truncation, bit flip and number edit of every
/// sample (as text, invalid UTF-8 replaced).
fn exhaust(samples: &[&[u8]], parse: impl Fn(&str)) {
    for sample in samples {
        parse(&as_text(sample));
        for cut in every_truncation(sample) {
            parse(&as_text(cut));
        }
        for flipped in every_bit_flip(sample) {
            parse(&as_text(&flipped));
        }
        for edited in every_field_edit(sample, true) {
            parse(&as_text(&edited));
        }
    }
}

fn owned(samples: &[&[u8]]) -> Vec<Vec<u8>> {
    samples.iter().map(|s| s.to_vec()).collect()
}

// ---- URL redaction --------------------------------------------------------

const URLS: [&[u8]; 4] = [
    b"https://user:pa%73s@host.example:8443/a/b?token=SECRET&x=1&access_token=t#frag",
    b"https://only-user@host/",
    b"postgres://u:p@[::1]:5432/db?sslmode=require&password=pw",
    "https://h\u{e9}st/\u{1F600}?Signature=abc&X-Amz-Signature=def".as_bytes(),
];

fn redact(text: &str) {
    let shown = crate::redact::redact_url(text);
    // The fragment never survives.
    assert!(!shown.contains('#'), "{text:?} -> {shown:?}");
}

#[test]
fn redact_url_every_mutation_returns() {
    exhaust(&URLS, redact);
}

// ---- Retry-After ------------------------------------------------------------

const RETRY_AFTER: [&[u8]; 4] = [
    b"120",
    b"Wed, 21 Oct 2015 07:28:00 GMT",
    b"Sunday, 06-Nov-94 08:49:37 GMT",
    b"Sun Nov  6 08:49:37 1994",
];

fn retry_after(text: &str) {
    let now = UNIX_EPOCH + Duration::from_secs(1_445_412_470);
    let _ = crate::http::parse_retry_after(text, now);
    let _ = crate::http::parse_retry_after(text, UNIX_EPOCH);
    let _ = crate::http::parse_retry_after(text, SystemTime::UNIX_EPOCH + Duration::MAX / 4);
}

#[test]
fn retry_after_every_mutation_returns() {
    exhaust(&RETRY_AFTER, retry_after);
}

// ---- The line reader ------------------------------------------------------

fn read_lines(data: &[u8], limit: usize) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().build() else {
        return;
    };
    runtime.block_on(async {
        let mut rest = data;
        for _ in 0..=data.len() {
            let before = rest.len();
            match crate::stream::read_line(&mut rest, limit).await {
                Ok(Some(line)) => {
                    assert!(line.len() <= limit);
                    assert!(rest.len() < before);
                }
                Ok(None) | Err(_) => break,
            }
        }
    });
}

#[test]
fn read_line_every_mutation_returns() {
    let sample: &[u8] = b"one\r\ntwo\nthree\r\n\r\n\xff\xfe\0\r\nlast";
    for limit in [0, 1, 3, 5, 64] {
        read_lines(sample, limit);
        for cut in every_truncation(sample) {
            read_lines(cut, limit);
        }
        for flipped in every_bit_flip(sample) {
            read_lines(&flipped, limit);
        }
    }
}

// ---- Webhook signatures -----------------------------------------------------

fn webhook_samples() -> Vec<Vec<u8>> {
    let secret = crate::webhook::WebhookSecret::new(vec![7_u8; 32]);
    let header = secret
        .ok()
        .and_then(|s| crate::webhook::sign(&s, 1_700_000_000, "evt_1", b"{}").ok())
        .unwrap_or_default();
    vec![
        header.into_bytes(),
        format!(
            "t=1700000000,v1={},v1={},v0=x",
            "ab".repeat(32),
            "cd".repeat(32)
        )
        .into_bytes(),
    ]
}

fn webhook(text: &str) {
    let _ = crate::webhook::SignatureHeader::parse(text);
    if let Ok(secret) = crate::webhook::WebhookSecret::new(vec![7_u8; 32]) {
        let now = UNIX_EPOCH + Duration::from_secs(1_700_000_010);
        for tolerance in [Duration::ZERO, Duration::from_secs(300), Duration::MAX] {
            let _ = crate::webhook::verify(text, "evt_1", b"{}", &secret, tolerance, now);
            let _ = crate::webhook::verify(text, "evt_1", b"{}", &secret, tolerance, UNIX_EPOCH);
        }
    }
}

#[test]
fn webhook_signature_every_mutation_returns() {
    let samples = webhook_samples();
    assert!(!samples[0].is_empty(), "signing failed");
    let refs: Vec<&[u8]> = samples.iter().map(Vec::as_slice).collect();
    exhaust(&refs, webhook);
}

// ---- OIDC -------------------------------------------------------------------

const CALLBACKS: [&[u8]; 3] = [
    b"https://app.example/cb?code=SplxlOBeZQQYbYS6WxSbIA&state=af0ifjsldkj&iss=https%3A%2F%2Fop.example",
    b"https://app.example/cb?error=access_denied&error_description=the+user+said+no%21&state=s",
    b"code=a%2Bb&state=%E2%9C%93&iss=x#frag",
];

fn callback(text: &str) {
    let _ = crate::oidc::AuthorizationResponse::from_redirect_url(text);
    let _ = crate::oidc::AuthorizationResponse::from_query(text);
    let pairs = crate::oidc::form::decode(text);
    // Encoding what was decoded and decoding again is stable.
    let borrowed: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(n, v)| (n.as_str(), v.as_str()))
        .collect();
    let again = crate::oidc::form::decode(&crate::oidc::form::encode(&borrowed));
    let kept: Vec<(String, String)> = pairs.into_iter().filter(|(n, _)| !n.is_empty()).collect();
    let again: Vec<(String, String)> = again.into_iter().filter(|(n, _)| !n.is_empty()).collect();
    assert_eq!(kept, again, "{text:?}");
}

#[test]
fn oidc_callback_every_mutation_returns() {
    exhaust(&CALLBACKS, callback);
}

const DISCOVERY: &[u8] = br#"{"issuer":"https://op.example","authorization_endpoint":"https://op.example/authorize","token_endpoint":"https://op.example/token","jwks_uri":"https://op.example/jwks","userinfo_endpoint":"https://op.example/userinfo","end_session_endpoint":"https://op.example/logout","id_token_signing_alg_values_supported":["ES256","EdDSA"],"response_types_supported":["code"],"subject_types_supported":["public"],"code_challenge_methods_supported":["S256"]}"#;

fn discovery(text: &str) {
    for allow_http in [false, true] {
        let _ = crate::oidc::ProviderMetadata::from_json(
            text.as_bytes(),
            "https://op.example",
            allow_http,
        );
    }
}

#[test]
fn oidc_discovery_every_mutation_returns() {
    assert!(
        crate::oidc::ProviderMetadata::from_json(DISCOVERY, "https://op.example", false).is_ok()
    );
    exhaust(&[DISCOVERY], discovery);
}

// ---- SigV4 canonicalisation ------------------------------------------------

const SIGV4: [&[u8]; 3] = [
    b"/a/./b/../c//d%2Fe%20f/%E2%9C%93",
    b"Action=ListUsers&Version=2010-05-08&x=%zz&empty=&=v&k",
    b"  multiple   spaces\tand tabs  ",
];

fn sigv4(text: &str) {
    use crate::sigv4::canonical;
    let _ = canonical::percent_decode(text);
    let _ = canonical::normalize_path(text);
    let _ = canonical::canonical_uri(text, true);
    let _ = canonical::canonical_uri(text, false);
    let pairs = canonical::query_pairs(Some(text));
    let _ = canonical::canonical_query(&pairs);
    let _ = canonical::canonical_header_value(text);
    let _ = canonical::uri_encode(text.as_bytes(), true);
}

#[test]
fn sigv4_helpers_every_mutation_returns() {
    exhaust(&SIGV4, sigv4);
}

fn all_samples() -> Vec<Vec<u8>> {
    let mut samples = owned(&URLS);
    samples.extend(owned(&RETRY_AFTER));
    samples.extend(webhook_samples());
    samples.extend(owned(&CALLBACKS));
    samples.push(DISCOVERY.to_vec());
    samples.extend(owned(&SIGV4));
    samples
}

fn every_parser(data: &[u8]) {
    let text = as_text(data);
    redact(&text);
    retry_after(&text);
    webhook(&text);
    callback(&text);
    discovery(&text);
    sigv4(&text);
    read_lines(data, 16);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn structurally_mutated_text_never_panics(data in one_mutated_text(all_samples())) {
        every_parser(&data);
    }

    #[test]
    fn mutated_discovery_documents_never_panic(data in mutated_text(DISCOVERY.to_vec())) {
        discovery(&as_text(&data));
    }

    #[test]
    fn arbitrary_text_never_panics(text in "\\PC{0,200}") {
        every_parser(text.as_bytes());
    }
}
