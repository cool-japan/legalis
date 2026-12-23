//! Property tests of the BER / DER reader itself and of the time-stamp
//! parsers built on it: every element of arbitrary and mutated input is
//! walked (lengths, long tags, nesting depth, INTEGERs, BOOLEANs, OIDs,
//! BIT STRINGs, times), and the encoders round-trip through the reader.
//! Certificates, CRLs, CMS and PKCS #8 are in `tests/x509_proptest.rs`.

use std::time::{Duration, UNIX_EPOCH};

use proptest::prelude::*;

use super::oid::{dotted, is_valid_oid, oid_from_arcs};
use super::reader::{Reader, Rules, integer_to_i64};
use super::time::{
    format_generalized_time, format_x509_time, parse_generalized_time, parse_utc_time,
    parse_x509_time,
};
use super::{Class, MAX_DEPTH, Tag, Writer};
use crate::fuzz_support::{one_mutated_binary, one_mutated_text};
use crate::tsa::{
    HashAlgorithm, MessageImprint, TimeStampRequest, TimeStampResponse, TimeStampToken,
};

/// Real DER to mutate: OpenSSL time-stamp responses and request, a PKITS
/// certificate and CRL, an RFC 9882 CMS message.
fn der_samples() -> Vec<Vec<u8>> {
    vec![
        include_bytes!("../../tests/data/tsa/openssl-rsa-sha256.tsr").to_vec(),
        include_bytes!("../../tests/data/tsa/openssl-ecdsa-p384-nocerts.tsr").to_vec(),
        include_bytes!("../../tests/data/tsa/openssl-rsa-sha512-esscertid-v1.tsr").to_vec(),
        include_bytes!("../../tests/data/tsa/openssl-sha256.tsq").to_vec(),
        include_bytes!("../../tests/data/x509/pkits/certs/nameConstraintsDN1CACert.crt").to_vec(),
        include_bytes!("../../tests/data/x509/pkits/crls/GoodCACRL.crl").to_vec(),
        include_bytes!("../../tests/data/x509/rfc9882/ml-dsa-44.der").to_vec(),
    ]
}

/// Walk every element of `input` (both rule sets), decoding each primitive
/// as every type the crate reads; returns how many elements were seen.
fn walk(input: &[u8], rules: Rules) -> usize {
    let mut seen = 0;
    let mut stack = vec![Reader::new(input, rules)];
    while let Some(mut reader) = stack.pop() {
        while !reader.is_empty() {
            let Ok(tlv) = reader.read_tlv() else { break };
            seen += 1;
            if tlv.tag.constructed {
                if let Ok(inner) = reader.enter(&tlv) {
                    stack.push(inner);
                }
                continue;
            }
            let mut one = Reader::new(tlv.raw, rules);
            let probe = |f: &mut dyn FnMut(&mut Reader<'_>)| {
                let mut r = one.clone();
                f(&mut r);
            };
            probe(&mut |r| {
                let _ = r.i64(tlv.tag, "i");
            });
            probe(&mut |r| {
                let _ = r.u32(tlv.tag, "u");
            });
            probe(&mut |r| {
                let _ = r.boolean(tlv.tag, "b");
            });
            probe(&mut |r| {
                let _ = r.null("n");
            });
            probe(&mut |r| {
                let _ = r.oid("o");
            });
            let _ = dotted(tlv.content);
            let _ = parse_x509_time(tlv.tag, tlv.content);
            let _ = parse_generalized_time(tlv.content);
            let _ = one.read_tlv();
        }
    }
    seen
}

fn parse_time_stamps(bytes: &[u8]) {
    if let Ok(response) = TimeStampResponse::from_der(bytes) {
        let _ = response.into_token();
    }
    let _ = TimeStampToken::from_der(bytes);
    let _ = TimeStampRequest::from_der(bytes);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn arbitrary_der_is_walked_without_panic(bytes in proptest::collection::vec(any::<u8>(), 0..1024)) {
        walk(&bytes, Rules::Der);
        walk(&bytes, Rules::Ber);
    }

    #[test]
    fn mutated_der_is_walked_without_panic(bytes in one_mutated_binary(der_samples())) {
        walk(&bytes, Rules::Der);
        walk(&bytes, Rules::Ber);
        parse_time_stamps(&bytes);
    }

    #[test]
    fn integers_round_trip(value in any::<i64>()) {
        let mut writer = Writer::new();
        writer.integer_i64(Tag::INTEGER, value);
        let der = writer.into_bytes();
        prop_assert_eq!(Reader::new(&der, Rules::Der).i64(Tag::INTEGER, "i").ok(), Some(value));
    }

    #[test]
    fn redundant_ber_integers_decode(value in any::<i64>(), pad in 0usize..4) {
        let mut bytes = value.to_be_bytes().to_vec();
        let sign = if value < 0 { 0xff } else { 0x00 };
        for _ in 0..pad {
            bytes.insert(0, sign);
        }
        prop_assert_eq!(integer_to_i64(&bytes), Some(value));
    }

    #[test]
    fn oids_round_trip(arcs in (0u64..3, 0u64..40, proptest::collection::vec(0u64..(1 << 63), 0..8))) {
        let (first, second, rest) = arcs;
        let mut all = vec![first, second];
        all.extend(rest);
        if let Some(content) = oid_from_arcs(&all) {
            prop_assert!(is_valid_oid(&content));
            let text: Vec<String> = all.iter().map(u64::to_string).collect();
            prop_assert_eq!(dotted(&content), text.join("."));
        }
    }

    #[test]
    fn octets_and_tags_round_trip(
        number in 0u32..(1 << 28),
        class in 0u8..4,
        content in proptest::collection::vec(any::<u8>(), 0..300),
    ) {
        let class = match class {
            0 => Class::Universal,
            1 => Class::Application,
            2 => Class::Context,
            _ => Class::Private,
        };
        // Universal 16 / 17 must be constructed; skip them.
        prop_assume!(!(class == Class::Universal && matches!(number, 16 | 17)));
        let tag = Tag::new(class, false, number);
        let mut writer = Writer::new();
        writer.tlv(tag, &content);
        let der = writer.into_bytes();
        let mut reader = Reader::new(&der, Rules::Der);
        let tlv = reader.read_tlv().map_err(|e| TestCaseError::fail(e.reason))?;
        prop_assert_eq!(tlv.tag, tag);
        prop_assert_eq!(tlv.content, &content[..]);
        prop_assert!(reader.is_empty());
    }

    #[test]
    fn time_stamp_requests_round_trip(
        algorithm in prop::sample::select(vec![HashAlgorithm::Sha256, HashAlgorithm::Sha384, HashAlgorithm::Sha512]),
        seed in any::<u8>(),
        nonce in proptest::option::of(proptest::collection::vec(any::<u8>(), 1..20)),
        policy in proptest::option::of((1u64..3, 0u64..40, proptest::collection::vec(0u64..1_000_000, 0..5))),
        cert_req in any::<bool>(),
    ) {
        let digest = vec![seed; algorithm.output_len()];
        let imprint = MessageImprint::from_digest(algorithm, &digest)
            .map_err(|e| TestCaseError::fail(e.to_string()))?;
        let mut request = TimeStampRequest::new(imprint).with_cert_req(cert_req);
        if let Some(nonce) = &nonce {
            request = request.with_nonce(nonce);
        }
        if let Some((first, second, rest)) = &policy {
            let mut arcs = vec![first.to_string(), second.to_string()];
            arcs.extend(rest.iter().map(u64::to_string));
            request = request
                .with_policy(&arcs.join("."))
                .map_err(|e| TestCaseError::fail(e.to_string()))?;
        }
        let der = request.to_der();
        let decoded = TimeStampRequest::from_der(&der).map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(decoded.to_der(), der);
        prop_assert_eq!(decoded.message_imprint(), request.message_imprint());
        prop_assert_eq!(decoded.policy(), request.policy());
        prop_assert_eq!(decoded.cert_req(), cert_req);
    }

    #[test]
    fn x509_times_round_trip(seconds in 0u64..253_402_300_799) {
        let time = UNIX_EPOCH + Duration::from_secs(seconds);
        let (tag, text) = format_x509_time(time).map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(parse_x509_time(tag, text.as_bytes()), Some(time));
    }

    #[test]
    fn generalized_times_round_trip(seconds in 0u64..253_402_300_799, micros in 0u32..1_000_000) {
        let time = UNIX_EPOCH + Duration::new(seconds, micros * 1000);
        let text = format_generalized_time(time).map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(parse_generalized_time(text.as_bytes()), Some(time));
    }

    #[test]
    fn mutated_times_never_panic(bytes in one_mutated_text(vec![
        b"20261222120000Z".to_vec(),
        b"20261222120000.123456789Z".to_vec(),
        b"99991231235959Z".to_vec(),
        b"00000101000000Z".to_vec(),
        b"261222120000Z".to_vec(),
    ])) {
        let _ = parse_generalized_time(&bytes);
        let _ = parse_utc_time(&bytes);
    }
}

#[test]
fn samples_are_walked() {
    for sample in der_samples() {
        assert!(walk(&sample, Rules::Der) > 5);
    }
}

#[test]
fn deep_nesting_is_refused_at_the_limit() {
    // MAX_DEPTH + 2 nested indefinite-free SEQUENCEs built inside out.
    let mut der = vec![0x05, 0x00];
    for _ in 0..MAX_DEPTH + 2 {
        let mut writer = Writer::new();
        writer.tlv(Tag::SEQUENCE, &der);
        der = writer.into_bytes();
    }
    let mut depth = 0;
    let mut reader = Reader::new(&der, Rules::Der);
    loop {
        match reader.sequence("level") {
            Ok(inner) => {
                depth += 1;
                reader = inner;
            }
            Err(e) => {
                assert!(e.reason.contains("too deep") || e.reason.contains("expected"));
                break;
            }
        }
    }
    assert_eq!(depth, MAX_DEPTH);
}

#[test]
fn year_zero_and_far_times_do_not_overflow() {
    // Before the Unix epoch and at the edges of the four-digit year.
    assert!(parse_generalized_time(b"00000101000000Z").is_some());
    assert!(parse_generalized_time(b"99991231235959.999999999Z").is_some());
    assert_eq!(parse_generalized_time(b"99991231235960Z"), None);
}
