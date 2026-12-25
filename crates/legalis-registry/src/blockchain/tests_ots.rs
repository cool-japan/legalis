//! Tests of OpenTimestamps for Bitcoin timestamp records (feature
//! `opentimestamps`), against legalis-net's mock calendar and Esplora.

use super::*;
use crate::ServiceError;
use legalis_net::http::HttpClient;
use legalis_net::opentimestamps::{BlockHeader, CalendarClient, HeaderSource};
use legalis_net::test_util::opentimestamps::{
    HEADER_358391, HELLO_WORLD_OTS, HELLO_WORLD_TXT, MockCalendar, MockEsplora,
};

/// The published hash of Bitcoin block 358391.
const BLOCK_358391: &str = "000000000000000003e892881a8cdcdc117c06d444057c98b6f04a9ee75a2319";
/// Its header time.
const TIME_358391: i64 = 1_432_827_678;

fn esplora_with_358391() -> MockEsplora {
    let esplora = MockEsplora::start().unwrap_or_else(|e| panic!("{e}"));
    let header = BlockHeader::from_hex(HEADER_358391).unwrap_or_else(|e| panic!("{e}"));
    esplora.add_header(358_391, header);
    esplora
}

fn sources(esplora: &MockEsplora) -> Vec<HeaderSource> {
    let http = HttpClient::new(&esplora.client_options()).unwrap_or_else(|e| panic!("{e}"));
    vec![HeaderSource::esplora(http, &esplora.base_url()).unwrap_or_else(|e| panic!("{e}"))]
}

fn hello_record() -> BitcoinTimestamp {
    let time = DateTime::from_timestamp(TIME_358391, 0).unwrap_or_default();
    BitcoinTimestamp::new(
        "S-1",
        1,
        legalis_crypto::hash::sha256(HELLO_WORLD_TXT).to_hex(),
        BitcoinNetwork::Mainnet,
        BitcoinTxId::new(""),
        358_391,
        BLOCK_358391,
        time,
    )
    .with_ots_proof(HELLO_WORLD_OTS.to_vec())
}

#[test]
fn the_real_hello_world_proof_verifies_against_its_block() {
    let esplora = esplora_with_358391();
    let sources = sources(&esplora);
    let status = hello_record().verify_ots_proof(&sources, 1);
    let confirmed = match status {
        Ok(OtsRecordStatus::Confirmed(c)) => c,
        other => panic!("{other:?}"),
    };
    assert_eq!(confirmed.height, 358_391);
    assert_eq!(confirmed.block_hash.to_display_hex(), BLOCK_358391);
}

#[test]
fn records_that_misstate_the_proof_are_rejected() {
    let esplora = esplora_with_358391();
    let sources = sources(&esplora);

    let mut height = hello_record();
    height.block_height = 358_392;
    assert!(matches!(
        height.verify_ots_proof(&sources, 1),
        Err(ServiceError::Integrity(_))
    ));

    let mut hash = hello_record();
    hash.block_hash = "00".repeat(32);
    assert!(matches!(
        hash.verify_ots_proof(&sources, 1),
        Err(ServiceError::Integrity(_))
    ));

    let mut time = hello_record();
    time.block_time = DateTime::from_timestamp(TIME_358391 + 1, 0).unwrap_or_default();
    assert!(matches!(
        time.verify_ots_proof(&sources, 1),
        Err(ServiceError::Integrity(_))
    ));

    let mut event = hello_record();
    event.event_hash = legalis_crypto::hash::sha256(b"another record").to_hex();
    assert!(matches!(
        event.verify_ots_proof(&sources, 1),
        Err(ServiceError::Integrity(_))
    ));

    let garbage = hello_record().with_ots_proof(vec![1, 2, 3]);
    assert!(garbage.has_ots_proof());
    assert!(matches!(
        garbage.verify_ots_proof(&sources, 1),
        Err(ServiceError::InvalidInput(_))
    ));

    let mut none = hello_record();
    none.ots_proof = None;
    assert!(!none.has_ots_proof());
    assert!(none.verify_ots_proof(&sources, 1).is_err());

    // A proof whose Bitcoin attestation cannot be checked without a source.
    let unchecked = hello_record().verify_ots_proof(&[], 1);
    assert!(
        unchecked
            .as_ref()
            .is_err_and(ServiceError::is_not_configured),
        "{unchecked:?}"
    );

    // Flipping any byte of the proof never confirms the record.
    for index in (0..HELLO_WORLD_OTS.len()).step_by(7) {
        let mut bytes = HELLO_WORLD_OTS.to_vec();
        bytes[index] ^= 0x01;
        let record = hello_record().with_ots_proof(bytes);
        assert!(
            !matches!(
                record.verify_ots_proof(&sources, 1),
                Ok(OtsRecordStatus::Confirmed(_))
            ),
            "byte {index}"
        );
    }
}

#[test]
fn stamping_upgrading_and_verifying_through_a_calendar() {
    let calendar = MockCalendar::start().unwrap_or_else(|e| panic!("{e}"));
    let esplora = MockEsplora::start().unwrap_or_else(|e| panic!("{e}"));
    let sources = sources(&esplora);
    let http = HttpClient::new(&calendar.client_options()).unwrap_or_else(|e| panic!("{e}"));
    let client = CalendarClient::new(http)
        .and_then(|c| c.calendars([calendar.url()]))
        .map(|c| c.min_accepted(1))
        .unwrap_or_else(|e| panic!("{e}"));

    let mut manager = BitcoinTimestampManager::new(BitcoinNetwork::Regtest);
    let event = legalis_crypto::hash::sha256(b"amendment of S-1").to_hex();
    let mut pending = manager
        .stamp(&client, "S-1", 2, &event)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(calendar.submissions().len(), 1);
    // The calendar learns only a nonce-blinded commitment.
    assert!(
        !calendar.submissions()[0]
            .windows(32)
            .any(|w| w == legalis_crypto::hash::sha256(b"amendment of S-1").as_ref())
    );

    // Not in a block yet.
    let early = manager.upgrade(&client, &sources, 1, &mut pending);
    assert!(matches!(early, Ok(None)), "{early:?}");
    assert_eq!(manager.total_timestamps(), 0);

    // A stored pending proof can be resumed, but only for its digest.
    let bytes = pending.proof_bytes().unwrap_or_default();
    assert!(
        PendingOtsTimestamp::from_proof_bytes(
            "S-1",
            2,
            event.clone(),
            BitcoinNetwork::Regtest,
            &bytes
        )
        .is_ok()
    );
    let other = legalis_crypto::hash::sha256(b"other").to_hex();
    assert!(matches!(
        PendingOtsTimestamp::from_proof_bytes("S-1", 2, other, BitcoinNetwork::Regtest, &bytes),
        Err(ServiceError::Integrity(_))
    ));

    let header = calendar
        .mine_block(101, 1_700_000_000)
        .unwrap_or_else(|e| panic!("{e}"))
        .unwrap_or_else(|| panic!("nothing pending"));
    let header_hash = header.block_hash().to_display_hex();
    esplora.add_header(101, header);
    let record = manager
        .upgrade(&client, &sources, 1, &mut pending)
        .unwrap_or_else(|e| panic!("{e}"))
        .unwrap_or_else(|| panic!("still pending"));
    assert_eq!(record.block_height, 101);
    assert_eq!(record.block_time.timestamp(), 1_700_000_000);
    assert_eq!(record.block_hash, header_hash);
    assert_eq!(record.txid.as_str(), "");
    assert_eq!(manager.total_timestamps(), 1);
    assert!(
        record
            .verify_ots_proof(&sources, 1)
            .is_ok_and(|s| s.is_confirmed())
    );

    // More confirmations than the source's tip: pending, not confirmed.
    esplora.set_tip(101);
    assert!(matches!(
        record.verify_ots_proof(&sources, 6),
        Ok(OtsRecordStatus::Pending)
    ));

    // A mainnet record is checked against mainnet's proof-of-work rules.
    let mut mainnet = record.clone();
    mainnet.network = BitcoinNetwork::Mainnet;
    assert!(mainnet.verify_ots_proof(&sources, 1).is_err());
}
