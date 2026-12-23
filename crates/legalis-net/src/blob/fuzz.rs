//! Mutated-valid property tests of what the object stores send back that
//! the facade parses itself: `Content-Range` and `Content-Length`, the
//! Azure `EnumerationResults` listing, and error-message scrubbing. (The
//! S3 XML documents are covered in `s3_xml`, GCS times and error documents
//! in `gcs`.) Every truncation, bit flip and number edit of valid input,
//! random structural mutations and arbitrary bytes return a value or a
//! typed error, never panic.

use proptest::prelude::*;

use crate::http::{Headers, Response};

fn response(headers: &[(&str, &str)], body: &[u8]) -> Option<Response> {
    let mut map = Headers::new();
    for (name, value) in headers {
        map.insert(name, value).ok()?;
    }
    Some(Response::new(
        206,
        map,
        body.to_vec(),
        "http://store.test/k",
        1,
    ))
}

/// `Content-Range` / `Content-Length` text as a store would send it.
const HEADERS: [&[u8]; 3] = [b"bytes 0-4/10", b"bytes 5-9/10", b"10"];

fn headers(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    for start in [0, 5, u64::MAX] {
        if let Some(r) = response(&[("content-range", &text)], b"hello") {
            let _ = super::common::partial_content(r, start);
        }
    }
    if let Some(r) = response(&[("content-length", &text)], b"") {
        let _ = super::common::head_info(&r, "k");
    }
    let _ = super::error::scrub(&text);
}

#[cfg(feature = "blob-azure")]
const AZURE_LIST: &[u8] = b"<?xml version=\"1.0\" encoding=\"utf-8\"?><EnumerationResults ServiceEndpoint=\"x\" ContainerName=\"c\"><Blobs><Blob><Name>a&amp;1&#x41;</Name></Blob><Blob><Name>a2</Name></Blob></Blobs><NextMarker>m1</NextMarker></EnumerationResults>";

fn listing(data: &[u8]) {
    #[cfg(feature = "blob-azure")]
    {
        let _ = super::azure::parse_list(&String::from_utf8_lossy(data));
    }
    let _ = data;
}

fn samples() -> Vec<Vec<u8>> {
    #[allow(unused_mut)]
    let mut samples: Vec<Vec<u8>> = HEADERS.iter().map(|s| s.to_vec()).collect();
    #[cfg(feature = "blob-azure")]
    samples.push(AZURE_LIST.to_vec());
    samples
}

#[test]
fn every_mutation_of_valid_answers_returns() {
    for sample in samples() {
        for cut in crate::fuzz_support::every_truncation(&sample) {
            headers(cut);
            listing(cut);
        }
        for flipped in crate::fuzz_support::every_bit_flip(&sample) {
            headers(&flipped);
            listing(&flipped);
        }
        for edited in crate::fuzz_support::every_field_edit(&sample, true) {
            headers(&edited);
            listing(&edited);
        }
    }
    // The extreme ranges: a last byte at u64::MAX, a total of 0.
    for range in [
        "bytes 0-18446744073709551615/18446744073709551615",
        "bytes 18446744073709551615-0/1",
        "bytes 0-0/0",
    ] {
        headers(range.as_bytes());
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn structurally_mutated_answers_never_panic(
        data in crate::fuzz_support::one_mutated_text(samples()),
    ) {
        headers(&data);
        listing(&data);
    }

    #[test]
    fn arbitrary_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..400)) {
        headers(&data);
        listing(&data);
    }
}
