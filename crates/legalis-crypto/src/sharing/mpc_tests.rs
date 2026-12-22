//! Tests of additive sharing, Beaver multiplication and the in-process
//! n-party harness.

use proptest::prelude::*;

use super::*;
use crate::rand::DeterministicRng;

fn session(parties: u8, seed: u8) -> MpcSession {
    MpcSession::with_dealer(
        TrustedDealer::with_rng(parties, Box::new(DeterministicRng::from_seed([seed; 32])))
            .unwrap(),
    )
    .unwrap()
}

#[test]
fn additive_split_and_combine() {
    let mut r = DeterministicRng::from_seed([1; 32]);
    let secret = FieldElement::from_i128(-77);
    let shares = split_additive_with(&mut r, secret, 4).unwrap();
    assert_eq!(shares.len(), 4);
    assert_eq!(combine_additive(&shares).unwrap(), secret);
    // Any n − 1 shares are uniformly random: they differ between splits of
    // the same secret and do not sum to it.
    let again = split_additive_with(&mut r, secret, 4).unwrap();
    assert_ne!(shares[..3], again[..3]);
    assert!(split_additive(secret, 1).unwrap_err().is_malformed());
    assert!(combine_additive(&[]).unwrap_err().is_malformed());
}

#[test]
fn dealer_triples_are_correct_and_consumed() {
    let mut dealer =
        TrustedDealer::with_rng(3, Box::new(DeterministicRng::from_seed([2; 32]))).unwrap();
    let triple = dealer.triple().unwrap();
    assert_eq!(triple.len(), 3);
    let (a, b, c) = BeaverTripleShare::open_for_tests(triple);
    assert_eq!(a * b, c);
    let bits = dealer.random_bit().unwrap();
    let bit = combine_additive(&bits).unwrap();
    assert!(bit == FieldElement::zero() || bit == FieldElement::one());
}

#[test]
fn sums_products_and_public_operations() {
    let mut s = session(3, 3);
    let x = s.input_u64(0, 1_000).unwrap();
    let y = s.input_u64(1, 2_345).unwrap();
    let z = s.input(2, FieldElement::from_i128(-45)).unwrap();
    let sum = s.sum(&[x, y, z]).unwrap();
    assert_eq!(s.open(sum).unwrap().to_i128().unwrap(), 3_300);
    let prod = s.mul(x, y).unwrap();
    assert_eq!(s.open(prod).unwrap().to_u128().unwrap(), 2_345_000);
    let p3 = s.product(&[x, y, z]).unwrap();
    assert_eq!(s.open(p3).unwrap().to_i128().unwrap(), -105_525_000);
    let lin = s.mul_public(x, FieldElement::from_u64(3)).unwrap();
    let lin = s.add_public(lin, FieldElement::from_i128(-1)).unwrap();
    let lin = s.sub(lin, y).unwrap();
    assert_eq!(s.open(lin).unwrap().to_i128().unwrap(), 3_000 - 1 - 2_345);
    assert!(s.input_u64(3, 1).unwrap_err().is_malformed());
    // Every multiplication consumed exactly one fresh triple.
    assert_eq!(s.triples_used(), 3);
}

#[test]
fn parties_hold_only_their_own_shares() {
    let mut s = session(3, 4);
    let x = s.input_u64(0, 42).unwrap();
    let views: Vec<FieldElement> = (0..3)
        .map(|p| s.party_share_for_tests(p, x).unwrap())
        .collect();
    // No single party's share equals the input, and they sum to it.
    assert!(views.iter().all(|v| *v != FieldElement::from_u64(42)));
    assert_eq!(
        combine_additive(&views).unwrap(),
        FieldElement::from_u64(42)
    );
    // A handle from another session is refused.
    let mut other = session(3, 5);
    let foreign = other.input_u64(0, 1).unwrap();
    let foreign2 = other.input_u64(0, 2).unwrap();
    let _ = foreign;
    assert!(s.open(foreign2).unwrap_err().is_malformed());
}

#[test]
fn comparisons_by_bit_decomposition() {
    let mut s = session(3, 6);
    let cases = [
        (0u64, 0u64),
        (0, 1),
        (1, 0),
        (5, 5),
        (41, 42),
        (u64::MAX, u64::MAX - 1),
        (u64::MAX - 1, u64::MAX),
        (1 << 63, (1 << 63) - 1),
        (123_456_789, 987_654_321),
    ];
    for (a, b) in cases {
        let x = s.input_u64(0, a).unwrap();
        let y = s.input_u64(1, b).unwrap();
        let lt = s.less_than(x, y).unwrap();
        let got = s.open(lt).unwrap();
        let expected = if a < b {
            FieldElement::one()
        } else {
            FieldElement::zero()
        };
        assert_eq!(got, expected, "{a} < {b}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn random_comparisons_and_products(a in any::<u64>(), b in any::<u64>(), seed in any::<u8>()) {
        let mut s = session(4, seed);
        let x = s.input_u64(2, a).unwrap();
        let y = s.input_u64(3, b).unwrap();
        let lt = s.less_than(x, y).unwrap();
        prop_assert_eq!(s.open(lt).unwrap().to_u128().unwrap(), u128::from(a < b));
        let p = s.mul(x, y).unwrap();
        prop_assert_eq!(s.open(p).unwrap().to_u128().unwrap(), u128::from(a) * u128::from(b));
    }
}
