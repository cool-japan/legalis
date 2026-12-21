//! Known-answer tests for RLP and signed EIP-1559 transactions.
//!
//! - RLP: `tests/data/rlptest.json` is `RLPTests/rlptest.json` of
//!   <https://github.com/ethereum/tests> at commit
//!   `b2dcd19973637ac05e17646378dac9cbb2927075`, unmodified. Integers
//!   written as `"#<decimal>"` are big integers.
//! - EIP-1559: the vectors below are copied from
//!   `packages/tx/test/testData/eip1559.ts` of
//!   <https://github.com/ethereumjs/ethereumjs-monorepo> at commit
//!   `5b81492d5fe6f70ab8f597b667beae28162b7b78` (chain id 4, empty data and
//!   access list). Their `signedTransactionRLP` is the typed transaction
//!   wrapped once more as an RLP string, as ethereumjs serialises it inside
//!   a block body; the tests unwrap it with the RLP decoder under test.

use legalis_crypto::secp256k1::{EthereumAddress, Secp256k1SigningKey};
use legalis_net::ethereum::rlp::{self, Item};
use legalis_net::ethereum::{Eip1559Transaction, SignedTransaction};

fn hex_bytes(text: &str) -> Vec<u8> {
    hex::decode(text.trim_start_matches("0x")).expect("vector hex")
}

/// Big-endian bytes of a decimal number, without leading zeros.
fn decimal_to_be(decimal: &str) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    for digit in decimal.bytes() {
        let mut carry = u32::from(digit - b'0');
        for byte in out.iter_mut().rev() {
            let value = u32::from(*byte) * 10 + carry;
            *byte = (value & 0xff) as u8;
            carry = value >> 8;
        }
        while carry > 0 {
            out.insert(0, (carry & 0xff) as u8);
            carry >>= 8;
        }
    }
    out
}

fn to_item(value: &serde_json::Value) -> Item {
    match value {
        serde_json::Value::String(text) => match text.strip_prefix('#') {
            Some(decimal) => Item::uint_be(&decimal_to_be(decimal)),
            None => Item::bytes(text.as_bytes()),
        },
        serde_json::Value::Number(number) => {
            Item::uint(u128::from(number.as_u64().expect("non-negative integer")))
        }
        serde_json::Value::Array(items) => Item::list(items.iter().map(to_item).collect()),
        other => panic!("unexpected vector input {other}"),
    }
}

#[test]
fn rlp_official_vectors_encode_and_decode() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/rlptest.json"
    ))
    .expect("read rlptest.json");
    let cases: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(&text).expect("parse rlptest.json");
    assert_eq!(cases.len(), 28);
    for (name, case) in &cases {
        let item = to_item(&case["in"]);
        let expected = hex_bytes(case["out"].as_str().expect("out"));
        assert_eq!(rlp::encode(&item), expected, "encode {name}");
        assert_eq!(rlp::decode(&expected).expect(name), item, "decode {name}");
    }
}

#[test]
fn rlp_rejects_non_canonical_and_truncated_input() {
    for bad in [
        "",           // nothing
        "8100",       // single byte below 0x80 wrapped in a string
        "817f",       // same
        "b80a",       // long form for a short string
        "b9000400",   // length with a leading zero
        "c3",         // truncated list
        "83646f",     // truncated string
        "83646f6767", // trailing byte
        "f800",       // long list form for a short list
    ] {
        assert!(rlp::decode(&hex_bytes(bad)).is_err(), "accepted {bad}");
    }
    // Integers must not carry leading zero bytes.
    let padded = rlp::decode(&hex_bytes("820001")).expect("a two-byte string");
    assert!(padded.to_u64().is_err());
    assert_eq!(Item::uint(0), Item::bytes(b""));
}

struct Vector {
    nonce: u64,
    value: u128,
    gas_limit: u64,
    max_priority_fee_per_gas: u128,
    max_fee_per_gas: u128,
    signed_transaction_rlp: &'static str,
}

const PRIVATE_KEY: &str = "8f2a55949038a9610f50fb23b5883af3b4ecb3c3bb792cbcefbd1542c692be63";
const TO: &str = "0x000000000000000000000000000000000000aaaa";

const VECTORS: &[Vector] = &[
    Vector {
        nonce: 819,
        value: 43203529,
        gas_limit: 35552,
        max_priority_fee_per_gas: 75853,
        max_fee_per_gas: 121212,
        signed_transaction_rlp: "0xb87102f86e048203338301284d8301d97c828ae094000000000000000000000000000000000000aaaa8402933bc980c080a00f924cb68412c8f1cfd74d9b581c71eeaf94fff6abdde3e5b02ca6b2931dcf47a07dd1c50027c3e31f8b565e25ce68a5072110f61fce5eee81b195dd51273c2f83",
    },
    Vector {
        nonce: 353,
        value: 61901619,
        gas_limit: 32593,
        max_priority_fee_per_gas: 38850,
        max_fee_per_gas: 136295,
        signed_transaction_rlp: "0xb87002f86d048201618297c283021467827f5194000000000000000000000000000000000000aaaa8403b08b3380c080a08caf712f72489da6f1a634b651b4b1c7d9be7d1e8d05ea76c1eccee3bdfb86a5a06aecc106f588ce51e112f5e9ea7aba3e089dc7511718821d0e0cd52f52af4e45",
    },
    Vector {
        nonce: 985,
        value: 32531825,
        gas_limit: 68541,
        max_priority_fee_per_gas: 66377,
        max_fee_per_gas: 136097,
        signed_transaction_rlp: "0xb87202f86f048203d983010349830213a183010bbd94000000000000000000000000000000000000aaaa8401f0657180c001a08c03a86e85789ee9a1b42fa0a86d316fca262694f8c198df11f194678c2c2d35a028f8e7de02b35014a17b6d28ff8c7e7be6860e7265ac162fb721f1aeae75643c",
    },
    Vector {
        nonce: 623,
        value: 21649799,
        gas_limit: 57725,
        max_priority_fee_per_gas: 74140,
        max_fee_per_gas: 81173,
        signed_transaction_rlp: "0xb87102f86e0482026f8301219c83013d1582e17d94000000000000000000000000000000000000aaaa84014a598780c001a0b87c4c8c505d2d692ac77ba466547e79dd60fe7ecd303d520bf6e8c7085e3182a06dc7d00f5e68c3f3ebe8ae35a90d46051afde620ac12e43cae9560a29b13e7fb",
    },
    Vector {
        nonce: 972,
        value: 94563383,
        gas_limit: 65254,
        max_priority_fee_per_gas: 42798,
        max_fee_per_gas: 103466,
        signed_transaction_rlp: "0xb87002f86d048203cc82a72e8301942a82fee694000000000000000000000000000000000000aaaa8405a2ec3780c001a006cf07af78c187db104496c58d679f37fcd2d5790970cecf9a59fe4a5321b375a039f3faafc71479d283a5b1e66a86b19c4bdc516655d89dbe57d9747747c01dfe",
    },
    Vector {
        nonce: 588,
        value: 99359647,
        gas_limit: 37274,
        max_priority_fee_per_gas: 87890,
        max_fee_per_gas: 130273,
        signed_transaction_rlp: "0xb87102f86e0482024c830157528301fce182919a94000000000000000000000000000000000000aaaa8405ec1b9f80c080a03e2f59ac9ca852034c2c1da35a742ca19fdd910aa5d2ed49ab8ad27a2fcb2b10a03ac1c29c26723c58f91400fb6dfb5f5b837467b1c377541b47dae474dddbe469",
    },
    Vector {
        nonce: 900,
        value: 30402257,
        gas_limit: 76053,
        max_priority_fee_per_gas: 8714,
        max_fee_per_gas: 112705,
        signed_transaction_rlp: "0xb87102f86e0482038482220a8301b8418301291594000000000000000000000000000000000000aaaa8401cfe6d180c001a0f7ffc5bca2512860f8236360159bf303dcfab71546b6a0032df0306f3739d0c4a05d38fe2c4edebdc1edc157034f780c53a0e5ae089e57220745bd48bcb10cdf87",
    },
    Vector {
        nonce: 709,
        value: 6478043,
        gas_limit: 28335,
        max_priority_fee_per_gas: 86252,
        max_fee_per_gas: 94636,
        signed_transaction_rlp: "0xb87002f86d048202c5830150ec830171ac826eaf94000000000000000000000000000000000000aaaa8362d8db80c001a0a61a5710512f346c9996377f7b564ccb64c73a5fdb615499adb1250498f3e01aa002d10429572cecfaa911a58bbe05f2b26e4c3aee3402202153a93692849add11",
    },
    Vector {
        nonce: 939,
        value: 2782905,
        gas_limit: 45047,
        max_priority_fee_per_gas: 45216,
        max_fee_per_gas: 91648,
        signed_transaction_rlp: "0xb86f02f86c048203ab82b0a08301660082aff794000000000000000000000000000000000000aaaa832a76b980c001a0191f0f6667a20cefc0b454e344cc01108aafbdc4e4e5ed88fdd1b5d108495b31a020879042b0f8d3807609f18fe42a9820de53c8a0ea1d0a2d50f8f5e92a94f00d",
    },
    Vector {
        nonce: 119,
        value: 65456115,
        gas_limit: 62341,
        max_priority_fee_per_gas: 24721,
        max_fee_per_gas: 107729,
        signed_transaction_rlp: "0xb86e02f86b04778260918301a4d182f38594000000000000000000000000000000000000aaaa8403e6c7f380c001a05e40977f4064a2bc08785e422ed8a47b56aa219abe93251d2b3b4d0cf937b8c0a071e600cd15589c3607bd9627314b99e9b5976bd427b774aa685bd0d036b1771e",
    },
];

fn key() -> Secp256k1SigningKey {
    let bytes: [u8; 32] = hex_bytes(PRIVATE_KEY).try_into().expect("32 bytes");
    Secp256k1SigningKey::from_bytes(&bytes).expect("vector key")
}

fn unwrap_block_body_encoding(text: &str) -> Vec<u8> {
    match rlp::decode(&hex_bytes(text)).expect("outer RLP string") {
        Item::Bytes(inner) => inner,
        other => panic!("expected an RLP string, got {other:?}"),
    }
}

#[test]
fn eip1559_published_vectors_sign_byte_for_byte() {
    let key = key();
    let to: EthereumAddress = TO.parse().expect("to");
    assert_eq!(VECTORS.len(), 10);
    for v in VECTORS {
        let tx = Eip1559Transaction::new(4)
            .nonce(v.nonce)
            .to(to)
            .value(v.value)
            .gas_limit(v.gas_limit)
            .max_priority_fee_per_gas(v.max_priority_fee_per_gas)
            .max_fee_per_gas(v.max_fee_per_gas);
        let signed = tx.sign(&key).expect("sign");
        let expected = unwrap_block_body_encoding(v.signed_transaction_rlp);
        assert_eq!(
            hex::encode(signed.raw()),
            hex::encode(&expected),
            "nonce {}",
            v.nonce
        );
        // The transaction hash is keccak256 of the typed envelope.
        assert_eq!(
            signed.hash().as_bytes(),
            legalis_crypto::hash::keccak256(&expected).as_bytes()
        );
    }
}

#[test]
fn eip1559_published_vectors_decode_and_recover_the_sender() {
    let key = key();
    for v in VECTORS {
        let raw = unwrap_block_body_encoding(v.signed_transaction_rlp);
        let decoded = SignedTransaction::decode(&raw).expect("decode");
        let tx = decoded.transaction();
        assert_eq!(tx.chain_id_value(), 4);
        assert_eq!(tx.nonce_value(), v.nonce);
        assert_eq!(tx.value_value(), v.value);
        assert_eq!(tx.gas_limit_value(), v.gas_limit);
        assert_eq!(tx.max_fee_per_gas_value(), v.max_fee_per_gas);
        assert_eq!(
            tx.max_priority_fee_per_gas_value(),
            v.max_priority_fee_per_gas
        );
        assert!(tx.data_value().is_empty());
        assert_eq!(decoded.sender(), key.ethereum_address());
        assert_eq!(decoded.raw(), raw.as_slice());
    }
}

#[test]
fn signed_transactions_with_data_and_access_lists_round_trip() {
    let key = key();
    let to: EthereumAddress = TO.parse().expect("to");
    let tx = Eip1559Transaction::new(11155111)
        .nonce(7)
        .to(to)
        .gas_limit(60_000)
        .max_priority_fee_per_gas(1_500_000_000)
        .max_fee_per_gas(30_000_000_000)
        .data(vec![0xde, 0xad, 0xbe, 0xef])
        .access_list_entry(to, vec![[1u8; 32], [2u8; 32]]);
    let signed = tx.sign(&key).expect("sign");
    let decoded = SignedTransaction::decode(signed.raw()).expect("decode");
    assert_eq!(decoded.transaction(), &tx);
    assert_eq!(decoded.sender(), key.ethereum_address());
    assert_eq!(decoded.hash(), signed.hash());

    // Tampering with any byte breaks decoding or changes the sender.
    let mut tampered = signed.raw().to_vec();
    let index = tampered.len() - 40;
    tampered[index] ^= 1;
    if let Ok(other) = SignedTransaction::decode(&tampered) {
        assert_ne!(other.sender(), key.ethereum_address());
    }
    // Legacy and other typed envelopes are refused.
    assert!(SignedTransaction::decode(&[0x01, 0xc0]).is_err());
    assert!(SignedTransaction::decode(&[]).is_err());
}

#[test]
fn fee_ordering_is_validated_before_signing() {
    let tx = Eip1559Transaction::new(1)
        .max_priority_fee_per_gas(10)
        .max_fee_per_gas(5)
        .gas_limit(21_000);
    assert!(tx.sign(&key()).is_err());
}
