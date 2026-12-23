//! Mutated valid inputs for the OpenTimestamps parsers of peer answers
//! (the `.ots` file itself is in `tests/opentimestamps_proptest.rs`): a
//! calendar's answer (a serialized timestamp for the submitted
//! commitment), an Esplora / Bitcoin Core block hash and header in hex,
//! an Esplora tip height, and calendar URIs checked by the allow list.

use proptest::prelude::*;

use super::allow::CalendarAllowList;
use super::attestation::Attestation;
use super::bitcoin::{BlockHash, BlockHeader};
use super::op::Op;
use super::timestamp::Timestamp;
use crate::fuzz_support::{one_mutated_binary, one_mutated_text};

const COMMITMENT: [u8; 32] = [0x5a; 32];

const GENESIS: &str = concat!(
    "0100000000000000000000000000000000000000000000000000000000000000",
    "000000003ba3edfd7a7b12b27ac72c3e67768f617fc81bc3888a51323a9fb8aa",
    "4b1e5e4a29ab5f49ffff001d1dac2b7c",
);

/// What a calendar answers to a submission: the commitment, a nonce
/// appended, hashed, and a pending attestation (plus, for an upgrade, a
/// Bitcoin one).
fn calendar_answers() -> Vec<Vec<u8>> {
    let build = |bitcoin: bool| -> Option<Vec<u8>> {
        let mut timestamp = Timestamp::new(COMMITMENT.to_vec()).ok()?;
        let leaf = timestamp
            .add_op(Op::append(vec![0xa1; 16]).ok()?)
            .ok()?
            .add_op(Op::Sha256)
            .ok()?;
        leaf.add_attestation(Attestation::Pending {
            uri: "https://alice.btc.calendar.opentimestamps.org".to_string(),
        });
        if bitcoin {
            let deeper = leaf.add_op(Op::prepend(vec![0x01; 32]).ok()?).ok()?;
            let deeper = deeper.add_op(Op::Sha256).ok()?;
            deeper.add_attestation(Attestation::Bitcoin { height: 358_391 });
        }
        timestamp.serialize().ok()
    };
    [build(false), build(true)].into_iter().flatten().collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn mutated_calendar_answers_never_panic(bytes in one_mutated_binary(calendar_answers())) {
        if let Ok(timestamp) = Timestamp::parse(&bytes, &COMMITMENT) {
            // Whatever is accepted serializes and parses back to itself.
            let again = timestamp.serialize().map_err(|e| TestCaseError::fail(e.to_string()))?;
            prop_assert_eq!(Timestamp::parse(&again, &COMMITMENT).ok(), Some(timestamp));
        }
    }

    #[test]
    fn arbitrary_calendar_answers_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..1024)) {
        let _ = Timestamp::parse(&bytes, &COMMITMENT);
    }

    #[test]
    fn mutated_header_source_answers_never_panic(bytes in one_mutated_text(vec![
        GENESIS.as_bytes().to_vec(),
        b"000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f".to_vec(),
        b"871234".to_vec(),
    ])) {
        let text = String::from_utf8_lossy(&bytes);
        if let Ok(header) = BlockHeader::from_hex(&text) {
            prop_assert_eq!(BlockHeader::from_bytes(header.as_bytes()).ok(), Some(header.clone()));
            let _ = header.time();
        }
        if let Ok(hash) = BlockHash::from_display_hex(&text) {
            prop_assert_eq!(BlockHash::from_display_hex(&hash.to_display_hex()).ok(), Some(hash));
        }
        let _ = text.trim().parse::<u64>();
    }

    #[test]
    fn mutated_calendar_uris_never_panic(bytes in one_mutated_text(vec![
        b"https://alice.btc.calendar.opentimestamps.org".to_vec(),
        b"https://finney.calendar.eternitywall.com/".to_vec(),
    ])) {
        let allow = CalendarAllowList::default();
        let _ = allow.allows(&String::from_utf8_lossy(&bytes));
    }
}

#[test]
fn calendar_answer_samples_parse() {
    let samples = calendar_answers();
    assert_eq!(samples.len(), 2);
    for sample in samples {
        assert!(Timestamp::parse(&sample, &COMMITMENT).is_ok());
    }
    assert!(BlockHeader::from_hex(GENESIS).is_ok());
}
