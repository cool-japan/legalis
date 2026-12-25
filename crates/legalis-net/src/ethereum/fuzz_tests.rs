//! Property tests of every Ethereum parser of peer input: RLP, signed
//! EIP-1559 transactions, anchor calldata, hex quantities and byte
//! strings, addresses, and the transaction / receipt / fee-history JSON a
//! node answers with. Each gets arbitrary input and mutated valid
//! encodings; where an encoder exists, decoding must round-trip.

use legalis_crypto::secp256k1::Secp256k1SigningKey;
use proptest::prelude::*;
use serde_json::{Value, json};

use super::anchor::{anchor_calldata, parse_anchor_calldata};
use super::quantity::{
    encode_data, encode_quantity, parse_data, parse_fixed, parse_quantity_u64, parse_quantity_u128,
};
use super::rlp::{self, Item};
use super::transaction::{Eip1559Transaction, SignedTransaction};
use super::types::{FeeHistory, TransactionInfo, TransactionReceipt, parse_address};
use crate::fuzz_support::{mutated_binary, one_mutated_binary, one_mutated_text};

/// RLP item trees up to a few levels deep.
fn item() -> impl Strategy<Value = Item> {
    let leaf = proptest::collection::vec(any::<u8>(), 0..70).prop_map(Item::Bytes);
    leaf.prop_recursive(4, 48, 6, |inner| {
        proptest::collection::vec(inner, 0..6).prop_map(Item::List)
    })
}

/// Signed transactions to mutate: a transfer, a contract creation with
/// calldata, and one with an access list.
fn signed_samples() -> Vec<Vec<u8>> {
    let Ok(key) = Secp256k1SigningKey::from_bytes(&[0x42; 32]) else {
        return Vec::new();
    };
    let address = key.ethereum_address();
    let transactions = [
        Eip1559Transaction::new(1)
            .nonce(7)
            .to(address)
            .value(1_000_000_000_000_000_000)
            .gas_limit(21_000)
            .max_priority_fee_per_gas(1_000_000_000)
            .max_fee_per_gas(30_000_000_000),
        Eip1559Transaction::new(11_155_111)
            .create()
            .data(vec![0x60, 0x80, 0x60, 0x40, 0x52])
            .gas_limit(100_000)
            .max_priority_fee_per_gas(2)
            .max_fee_per_gas(3),
        Eip1559Transaction::new(5)
            .to(address)
            .gas_limit(60_000)
            .max_priority_fee_per_gas(1)
            .max_fee_per_gas(1)
            .access_list_entry(address, vec![[1; 32], [2; 32]]),
    ];
    transactions
        .iter()
        .filter_map(|tx| tx.sign(&key).ok())
        .map(|signed| signed.raw().to_vec())
        .collect()
}

/// JSON answers to mutate (as text).
fn json_samples() -> Vec<Vec<u8>> {
    let receipt = json!({
        "status": "0x1",
        "transactionHash": format!("0x{}", "ab".repeat(32)),
        "blockHash": format!("0x{}", "cd".repeat(32)),
        "blockNumber": "0x10d4f",
        "from": "0x000000000000000000000000000000000000aaaa",
        "to": "0x000000000000000000000000000000000000bbbb",
        "gasUsed": "0x5208",
        "effectiveGasPrice": "0x3b9aca00",
        "logs": [{
            "address": "0x000000000000000000000000000000000000bbbb",
            "topics": [format!("0x{}", "ef".repeat(32))],
            "data": "0xdeadbeef",
            "logIndex": "0x0",
            "removed": false,
        }],
    });
    let info = json!({
        "hash": format!("0x{}", "ab".repeat(32)),
        "from": "0x000000000000000000000000000000000000aaaa",
        "to": null,
        "nonce": "0x7",
        "value": "0xde0b6b3a7640000",
        "input": "0x6080604052",
        "blockNumber": "0x10",
    });
    let history = json!({
        "oldestBlock": "0x10",
        "baseFeePerGas": ["0x3b9aca00", "0x3b9aca01"],
        "gasUsedRatio": [0.5],
        "reward": [["0x1", "0x2"]],
    });
    [receipt, info, history]
        .iter()
        .map(|v| v.to_string().into_bytes())
        .collect()
}

/// Run every JSON answer parser over `value`.
fn parse_answers(value: &Value) {
    let _ = TransactionReceipt::from_json(value);
    let _ = TransactionInfo::from_json(value);
    let _ = FeeHistory::from_json(value);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn rlp_arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
        if let Ok(item) = rlp::decode(&bytes) {
            // Only the canonical form is accepted: re-encoding is identity.
            prop_assert_eq!(rlp::encode(&item), bytes);
        }
    }

    #[test]
    fn rlp_round_trips(item in item()) {
        let encoded = rlp::encode(&item);
        prop_assert_eq!(rlp::decode(&encoded).ok(), Some(item));
    }

    #[test]
    fn rlp_mutated_encodings_never_panic(bytes in item().prop_flat_map(|i| mutated_binary(rlp::encode(&i)))) {
        if let Ok(item) = rlp::decode(&bytes) {
            prop_assert_eq!(rlp::encode(&item), bytes);
        }
    }

    #[test]
    fn signed_transactions_arbitrary_bytes(bytes in proptest::collection::vec(any::<u8>(), 0..400)) {
        let mut typed = vec![0x02];
        typed.extend_from_slice(&bytes);
        let _ = SignedTransaction::decode(&bytes);
        let _ = SignedTransaction::decode(&typed);
    }

    #[test]
    fn signed_transactions_mutated(bytes in one_mutated_binary(signed_samples())) {
        if let Ok(decoded) = SignedTransaction::decode(&bytes) {
            // Whatever is accepted re-encodes to the same bytes.
            prop_assert_eq!(decoded.raw(), &bytes[..]);
        }
    }

    #[test]
    fn anchor_calldata_round_trips_and_never_panics(
        digest in proptest::collection::vec(any::<u8>(), 0..80),
        noise in proptest::collection::vec(any::<u8>(), 0..80),
    ) {
        let _ = parse_anchor_calldata(&noise);
        if let Ok(calldata) = anchor_calldata(&digest) {
            prop_assert_eq!(parse_anchor_calldata(&calldata).ok(), Some(digest));
        }
    }

    #[test]
    fn quantities_round_trip(value in any::<u128>()) {
        let text = encode_quantity(value);
        prop_assert_eq!(parse_quantity_u128("q", &text).ok(), Some(value));
        prop_assert_eq!(parse_quantity_u64("q", &text).ok(), u64::try_from(value).ok());
    }

    #[test]
    fn hex_text_never_panics(text in "\\PC{0,80}", hexish in "(0x)?[0-9a-fA-F]{0,80}") {
        for t in [&text, &hexish] {
            let _ = parse_quantity_u128("q", t);
            let _ = parse_quantity_u64("q", t);
            let _ = parse_data("d", t);
            let _ = parse_fixed::<32>("h", t);
            let _ = parse_address("a", t);
        }
    }

    #[test]
    fn mutated_hex_never_panics(bytes in one_mutated_text(vec![
        b"0x3b9aca00".to_vec(),
        encode_data(&[0xab; 32]).into_bytes(),
        b"0x000000000000000000000000000000000000aAaA".to_vec(),
    ])) {
        let text = String::from_utf8_lossy(&bytes);
        let _ = parse_quantity_u128("q", &text);
        let _ = parse_data("d", &text);
        let _ = parse_fixed::<32>("h", &text);
        let _ = parse_address("a", &text);
    }

    #[test]
    fn data_round_trips(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
        prop_assert_eq!(parse_data("d", &encode_data(&bytes)).ok(), Some(bytes));
    }

    #[test]
    fn answers_arbitrary_json_never_panic(text in "\\PC{0,300}") {
        if let Ok(value) = serde_json::from_str::<Value>(&text) {
            parse_answers(&value);
        }
    }

    #[test]
    fn answers_mutated_json_never_panic(bytes in one_mutated_text(json_samples())) {
        if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
            parse_answers(&value);
        }
    }
}

#[test]
fn json_samples_parse() {
    let samples = json_samples();
    let parsed: Vec<Value> = samples
        .iter()
        .filter_map(|s| serde_json::from_slice(s).ok())
        .collect();
    assert_eq!(parsed.len(), 3);
    assert!(TransactionReceipt::from_json(&parsed[0]).is_ok());
    assert!(TransactionInfo::from_json(&parsed[1]).is_ok());
    assert!(FeeHistory::from_json(&parsed[2]).is_ok());
    assert_eq!(signed_samples().len(), 3);
}

#[test]
fn rlp_deep_nesting_is_refused() {
    let mut item = Item::list(Vec::new());
    for _ in 0..=rlp::MAX_DEPTH {
        item = Item::list(vec![item]);
    }
    assert!(rlp::decode(&rlp::encode(&item)).is_err());
    // A list whose header claims nesting far deeper than the input holds.
    let bomb = vec![0xc1; 10_000];
    assert!(rlp::decode(&bomb).is_err());
}
