#![allow(clippy::unwrap_used)]

use super::abi::*;
use crate::money::Decimal;
use proptest::prelude::*;

fn word_u(v: u128) -> [u8; 32] {
    let mut w = [0u8; 32];
    w[16..].copy_from_slice(&v.to_be_bytes());
    w
}

fn word_i(v: i128) -> [u8; 32] {
    let mut w = if v < 0 { [0xff; 32] } else { [0u8; 32] };
    w[16..].copy_from_slice(&v.to_be_bytes());
    w
}

fn concat(words: &[[u8; 32]]) -> Vec<u8> {
    words.iter().flatten().copied().collect()
}

pub(super) fn round_bytes(
    round: u128,
    answer: i128,
    started: u128,
    updated: u128,
    answered: u128,
) -> Vec<u8> {
    concat(&[
        word_u(round),
        word_i(answer),
        word_u(started),
        word_u(updated),
        word_u(answered),
    ])
}

#[test]
fn selectors_match_the_published_abis() {
    // Keccak-256 of the empty string, and published 4-byte selectors.
    assert_eq!(
        legalis_crypto::hash::keccak256(b"").to_hex(),
        "c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470"
    );
    assert_eq!(
        selector("transfer(address,uint256)"),
        [0xa9, 0x05, 0x9c, 0xbb]
    );
    assert_eq!(chainlink_decimals_call(), vec![0x31, 0x3c, 0xe5, 0x67]);
    assert_eq!(chainlink_latest_round_call(), vec![0xfe, 0xaf, 0x96, 0x8c]);
}

#[test]
fn band_call_layout() {
    let call = band_reference_call("ETH", "USD");
    let sel = selector("getReferenceData(string,string)");
    let mut expected = sel.to_vec();
    expected.extend(word_u(0x40));
    expected.extend(word_u(0x80));
    expected.extend(word_u(3));
    let mut eth = [0u8; 32];
    eth[..3].copy_from_slice(b"ETH");
    expected.extend(eth);
    expected.extend(word_u(3));
    let mut usd = [0u8; 32];
    usd[..3].copy_from_slice(b"USD");
    expected.extend(usd);
    assert_eq!(call, expected);
    // A 33-byte string takes two words.
    let long = "A".repeat(33);
    let call = band_reference_call(&long, "");
    assert_eq!(call.len(), 4 + 32 * 2 + 32 + 64 + 32);
    assert_eq!(&call[4 + 32..4 + 64], &word_u(64 + 32 + 64));
}

#[test]
fn chainlink_round_decodes_exactly() {
    // ETH / USD style feed with 8 decimals: 1234.56789012
    let data = round_bytes(
        (1u128 << 64) + 7,
        123_456_789_012,
        1_700_000_000,
        1_700_000_100,
        (1u128 << 64) + 7,
    );
    let r = decode_chainlink_round(&data, 8).unwrap();
    assert_eq!(r.answer, "1234.56789012".parse::<Decimal>().unwrap());
    assert_eq!(r.round_id, 18_446_744_073_709_551_623);
    assert_eq!(r.updated_at, 1_700_000_100);
    let neg = decode_chainlink_round(&round_bytes(1, -5, 0, 1, 1), 2).unwrap();
    assert_eq!(neg.answer, "-0.05".parse::<Decimal>().unwrap());
}

#[test]
fn malformed_results_are_rejected() {
    let good = round_bytes(1, 100, 1, 2, 1);
    assert!(decode_chainlink_round(&good[..159], 8).is_err());
    let mut longer = good.clone();
    longer.push(0);
    assert!(decode_chainlink_round(&longer, 8).is_err());
    // uint80 round id with a bit above 80 set.
    let mut bad = good.clone();
    bad[21] = 1;
    assert!(decode_chainlink_round(&bad, 8).is_err());
    // int256 answer that does not fit i128.
    let mut big = good.clone();
    big[32 + 15] = 1;
    assert!(decode_chainlink_round(&big, 8).is_err());
    // Non-canonical sign extension: high bytes 0xff, low half positive.
    let mut sign = good.clone();
    for b in &mut sign[32..48] {
        *b = 0xff;
    }
    assert!(decode_chainlink_round(&sign, 8).is_err());
    // Timestamp beyond i64.
    let mut t = good.clone();
    t[3 * 32 + 16] = 0x80;
    assert!(decode_chainlink_round(&t, 8).is_err());
    // decimals() above uint8 or above the supported scale.
    assert!(decode_chainlink_decimals(&word_u(256)).is_err());
    assert!(decode_chainlink_decimals(&word_u(31)).is_err());
    assert_eq!(decode_chainlink_decimals(&word_u(18)).unwrap(), 18);
}

#[test]
fn api3_and_band_results() {
    let data = concat(&[word_i(-1_500_000_000_000_000_000), word_u(1_700_000_000)]);
    let (v, t) = decode_api3_read(&data).unwrap();
    assert_eq!(v, "-1.5".parse::<Decimal>().unwrap());
    assert_eq!(t, 1_700_000_000);
    // uint32 timestamp with a higher bit set.
    let bad = concat(&[word_i(1), word_u(1u128 << 32)]);
    assert!(decode_api3_read(&bad).is_err());
    // int224 must be sign-extended in the top 32 bits.
    let mut bad = concat(&[word_i(1), word_u(1)]);
    bad[3] = 0x01;
    assert!(decode_api3_read(&bad).is_err());

    let data = concat(&[
        word_u(2_000_250_000_000_000_000_000),
        word_u(1_700_000_010),
        word_u(1_700_000_005),
    ]);
    let (rate, b, q) = decode_band_reference(&data).unwrap();
    assert_eq!(rate, "2000.25".parse::<Decimal>().unwrap());
    assert_eq!((b, q), (1_700_000_010, 1_700_000_005));
    assert!(decode_band_reference(&data[..64]).is_err());
}

proptest! {
    #[test]
    fn mutated_results_never_panic(
        round in any::<u64>(),
        answer in any::<i64>(),
        updated in 0u32..u32::MAX,
        flips in proptest::collection::vec((0usize..200, any::<u8>()), 0..6),
        cut in 0usize..200,
        extend in proptest::collection::vec(any::<u8>(), 0..40),
    ) {
        let mut data = round_bytes(u128::from(round), i128::from(answer), 0, u128::from(updated), u128::from(round));
        for (pos, byte) in flips {
            if let Some(b) = data.get_mut(pos) {
                *b ^= byte;
            }
        }
        if cut < data.len() && cut % 3 == 0 {
            data.truncate(cut);
        }
        data.extend(extend);
        let _ = decode_chainlink_round(&data, 8);
        let _ = decode_chainlink_decimals(&data);
        let _ = decode_api3_read(&data);
        let _ = decode_band_reference(&data);
        let n = data.len().min(64);
        let _ = decode_api3_read(&data[..n]);
        let n = data.len().min(96);
        let _ = decode_band_reference(&data[..n]);
    }

    #[test]
    fn canonical_rounds_round_trip(round in 0u128..(1 << 80), answer in any::<i128>(), updated in 1u64..(i64::MAX as u64)) {
        let data = round_bytes(round, answer, 0, u128::from(updated), round);
        let r = decode_chainlink_round(&data, 0).unwrap();
        prop_assert_eq!(r.round_id, round);
        prop_assert_eq!(r.answer.units(), answer);
        prop_assert_eq!(r.updated_at, i64::try_from(updated).unwrap());
    }
}
