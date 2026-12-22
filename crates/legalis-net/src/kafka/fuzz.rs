//! Property tests: every parser of peer input returns a value or an error
//! for arbitrary bytes, and never panics.

use proptest::prelude::*;

use super::compression::Compression;
use super::protocol::admin::CreateTopicsResponse;
use super::protocol::fetch::{FetchResponse, ListOffsetsResponse};
use super::protocol::group::{
    Assignment, ErrorOnlyResponse, FindCoordinatorResponse, JoinGroupResponse, LeaveGroupResponse,
    OffsetCommitResponse, OffsetFetchResponse, Subscription, SyncGroupResponse,
};
use super::protocol::metadata::MetadataResponse;
use super::protocol::produce::{InitProducerIdResponse, ProduceResponse};
use super::protocol::{
    ApiVersionsResponse, Message, SaslAuthenticateResponse, SaslHandshakeResponse,
    decode_request_header, first_flexible_version,
};
use super::record::{DecodeLimits, decode_batches};
use super::sasl::{SaslCredentials, ScramClient, attributes};
use super::wire::Reader;
use crate::http::OsRandom;

const LIMITS: DecodeLimits = DecodeLimits {
    max_batch_bytes: 1 << 16,
    max_records: 1 << 12,
};

fn decode_all<M: Message>(data: &[u8], versions: std::ops::RangeInclusive<i16>) {
    for version in versions {
        let mut r = Reader::new(data);
        if M::decode(&mut r, version).is_ok() {
            let _ = r.finish("fuzz");
        }
    }
}

/// A batch header followed by arbitrary bytes, so that the decoder gets
/// past the length checks more often.
fn batch_like() -> impl Strategy<Value = Vec<u8>> {
    (
        any::<i64>(),
        0_i32..400,
        any::<i16>(),
        proptest::collection::vec(any::<u8>(), 0..400),
    )
        .prop_map(|(base, len, attributes, rest)| {
            let mut out = Vec::new();
            out.extend_from_slice(&base.to_be_bytes());
            out.extend_from_slice(&len.to_be_bytes());
            out.extend_from_slice(&0_i32.to_be_bytes());
            out.push(2);
            out.extend_from_slice(&0_u32.to_be_bytes());
            out.extend_from_slice(&attributes.to_be_bytes());
            out.extend_from_slice(&rest);
            out
        })
}

proptest! {
    #[test]
    fn wire_reader_never_panics(data in proptest::collection::vec(any::<u8>(), 0..64)) {
        let mut r = Reader::new(&data);
        let _ = r.uvarint();
        let _ = r.varlong();
        let _ = r.compact_string();
        let _ = r.nullable_string();
        let _ = r.compact_nullable_bytes();
        let _ = r.array_len(true, 1);
        let _ = r.array_len(false, 4);
        let _ = r.tags(true);
    }

    #[test]
    fn record_batches_never_panic(data in proptest::collection::vec(any::<u8>(), 0..600)) {
        let _ = decode_batches(&data, LIMITS);
    }

    #[test]
    fn batch_like_input_never_panics(data in batch_like()) {
        let _ = decode_batches(&data, LIMITS);
    }

    #[test]
    fn decompression_never_panics(data in proptest::collection::vec(any::<u8>(), 0..400)) {
        for codec in [Compression::Gzip, Compression::Snappy, Compression::Lz4, Compression::Zstd] {
            if let Ok(out) = codec.decompress(&data, 1 << 16) {
                prop_assert!(out.len() <= 1 << 16);
            }
        }
    }

    #[test]
    fn responses_never_panic(data in proptest::collection::vec(any::<u8>(), 0..300)) {
        decode_all::<ApiVersionsResponse>(&data, 0..=3);
        decode_all::<SaslHandshakeResponse>(&data, 1..=1);
        decode_all::<SaslAuthenticateResponse>(&data, 2..=2);
        decode_all::<MetadataResponse>(&data, 9..=12);
        decode_all::<ProduceResponse>(&data, 9..=12);
        decode_all::<InitProducerIdResponse>(&data, 2..=4);
        decode_all::<FetchResponse>(&data, 12..=12);
        decode_all::<ListOffsetsResponse>(&data, 6..=9);
        decode_all::<FindCoordinatorResponse>(&data, 3..=4);
        decode_all::<JoinGroupResponse>(&data, 6..=9);
        decode_all::<SyncGroupResponse>(&data, 4..=5);
        decode_all::<ErrorOnlyResponse>(&data, 4..=4);
        decode_all::<LeaveGroupResponse>(&data, 4..=5);
        decode_all::<OffsetCommitResponse>(&data, 8..=9);
        decode_all::<OffsetFetchResponse>(&data, 6..=7);
        decode_all::<CreateTopicsResponse>(&data, 5..=7);
        let _ = Subscription::decode(&data);
        let _ = Assignment::decode(&data);
    }

    #[test]
    fn request_headers_never_panic(data in proptest::collection::vec(any::<u8>(), 0..64)) {
        let mut r = Reader::new(&data);
        let _ = decode_request_header(&mut r, first_flexible_version);
    }

    #[test]
    fn scram_server_messages_never_panic(
        data in proptest::collection::vec(any::<u8>(), 0..120),
        salt in "[A-Za-z0-9+/]{0,12}",
        iterations in any::<u32>(),
    ) {
        let credentials = SaslCredentials::scram_sha256("user", "pencil");
        if let Ok(text) = std::str::from_utf8(&data) {
            let _ = attributes(text);
        }
        let Ok(mut client) = ScramClient::new(&credentials, &OsRandom) else {
            return Ok(());
        };
        let _ = client.client_final(&data);
        let _ = client.verify_server_final(&data);
        // Well-formed but hostile: a nonce that does not extend ours, any
        // salt, any iteration count (only 4096..=100000 is computed).
        let hostile = format!("r=x,s={salt},i={}", iterations % 200_000);
        let _ = client.client_final(hostile.as_bytes());
    }
}
