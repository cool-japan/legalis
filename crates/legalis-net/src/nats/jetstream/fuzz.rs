//! Mutated-valid property tests of the JetStream parsers: acknowledgement
//! subjects (both layouts) and API answers (stream info, consumer info,
//! publish acknowledgements, error documents). Every truncation, bit flip
//! and number edit, and random structural mutations, return a value or an
//! error without a panic.

use proptest::prelude::*;

use super::message::JsMetadata;
use super::types::{ConsumerInfo, PubAck, RawConsumerInfo, RawStreamInfo, StreamInfo, api_reply};

fn subjects() -> Vec<Vec<u8>> {
    [
        "$JS.ACK.EVENTS.workers.2.15.7.1700000000000000000.3",
        "$JS.ACK.hub.ACCHASH.EVENTS.workers.1.2.3.4.5.rnd",
        "$JS.ACK._.ACCHASH.S.C.1.2.3.4.5",
    ]
    .iter()
    .map(|s| s.as_bytes().to_vec())
    .collect()
}

fn answers() -> Vec<Vec<u8>> {
    [
        &br#"{"stream":"S","seq":7,"duplicate":true}"#[..],
        br#"{"error":{"code":404,"err_code":10059,"description":"stream not found"}}"#,
        br#"{"type":"io.nats.jetstream.api.v1.stream_info_response","config":{"name":"S","subjects":["a.>"],"retention":"limits","max_consumers":-1,"max_msgs":-1,"max_bytes":-1,"max_age":0,"duplicate_window":120000000000,"storage":"file","num_replicas":1},"state":{"messages":3,"bytes":120,"first_seq":1,"last_seq":3,"consumer_count":1},"created":"2026-01-01T00:00:00Z"}"#,
        br#"{"type":"io.nats.jetstream.api.v1.consumer_info_response","stream_name":"S","name":"c","config":{"durable_name":"c","ack_policy":"explicit","ack_wait":30000000000,"max_deliver":-1,"filter_subject":"a.b"},"delivered":{"consumer_seq":2,"stream_seq":2},"ack_floor":{"consumer_seq":1,"stream_seq":1},"num_ack_pending":1,"num_redelivered":0,"num_waiting":0,"num_pending":4}"#,
    ]
    .iter()
    .map(|s| s.to_vec())
    .collect()
}

fn parse(data: &[u8]) {
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = JsMetadata::parse(text);
    }
    let _: Result<PubAck, _> = api_reply("fuzz", data);
    if let Ok(raw) = api_reply::<RawStreamInfo>("fuzz", data) {
        let _ = StreamInfo::from(raw);
    }
    if let Ok(raw) = api_reply::<RawConsumerInfo>("fuzz", data) {
        let _ = ConsumerInfo::from(raw);
    }
}

#[test]
fn every_truncation_flip_and_number_edit_returns() {
    for sample in subjects().into_iter().chain(answers()) {
        parse(&sample);
        for cut in crate::fuzz_support::every_truncation(&sample) {
            parse(cut);
        }
        for flipped in crate::fuzz_support::every_bit_flip(&sample) {
            parse(&flipped);
        }
        for edited in crate::fuzz_support::every_field_edit(&sample, true) {
            parse(&edited);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn mutated_subjects_and_answers_never_panic(
        data in crate::fuzz_support::one_mutated_text(subjects().into_iter().chain(answers()).collect()),
    ) {
        parse(&data);
    }
}
