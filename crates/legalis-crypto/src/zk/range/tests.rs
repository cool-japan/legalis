//! Tests of the two range proofs: completeness on every boundary, refusal
//! of false statements, cheating provers, binding, encodings, and the
//! cross-check of the logarithmic proof against the bit-decomposition
//! proof.

use curve25519_dalek::scalar::Scalar;
use proptest::prelude::*;

use super::*;
use crate::rand::{DeterministicRng, SecureRandom, SystemRandom};
use crate::zk::commitment::{Opening, commit_with};
use crate::zk::group::{Element, pedersen_commit, random_scalar};
use crate::zk::transcript::ProverRng;
use crate::zk::{AttributeValue, Commitment, ProofContext};

const ALL_WIDTHS: [RangeBits; 4] = [
    RangeBits::Bits8,
    RangeBits::Bits16,
    RangeBits::Bits32,
    RangeBits::Bits64,
];

fn rng(seed: u64) -> DeterministicRng {
    let mut bytes = [0u8; 32];
    bytes[..8].copy_from_slice(&seed.to_le_bytes());
    DeterministicRng::from_seed(bytes)
}

fn ctx() -> ProofContext {
    ProofContext::new("legalis/test/range/v1", "record-1").unwrap()
}

fn committed(seed: u64, value: impl Into<AttributeValue>) -> (Commitment, Opening) {
    commit_with(&mut rng(seed), &value.into()).unwrap()
}

fn max_of(bits: RangeBits) -> u64 {
    if bits.bits() == 64 {
        u64::MAX
    } else {
        (1u64 << bits.bits()) - 1
    }
}

/// A logarithmic proof from a prover that skips every check: it commits to
/// `scalar` and runs the protocol on the bits of `claimed`.
fn cheat_log(seed: u64, bits: RangeBits, scalar: Scalar, claimed: u64) -> (Commitment, RangeProof) {
    let blinding = random_scalar(&mut rng(seed)).unwrap();
    let element = Element::new(pedersen_commit(&scalar, &blinding).unwrap());
    let mut t = range_transcript("bulletproof", &ctx()).unwrap();
    let mut prng = ProverRng::new(&mut rng(seed + 1), &t, [&blinding]).unwrap();
    let body = bulletproof::prove(
        &mut t,
        &mut prng,
        bits.bits() as usize,
        &[element],
        &[claimed],
        &[blinding],
    )
    .unwrap();
    (
        Commitment::from_element(element),
        RangeProof::from_parts(bits, 1, body),
    )
}

/// The same for the bit-decomposition proof.
fn cheat_bitwise(
    seed: u64,
    bits: RangeBits,
    scalar: Scalar,
    claimed: u64,
) -> (Commitment, BitRangeProof) {
    let blinding = random_scalar(&mut rng(seed)).unwrap();
    let element = Element::new(pedersen_commit(&scalar, &blinding).unwrap());
    let mut t = range_transcript("bit-decomposition", &ctx()).unwrap();
    let mut prng = ProverRng::new(&mut rng(seed + 1), &t, [&blinding]).unwrap();
    let proof = bitwise::prove(&mut t, &mut prng, bits, &element, claimed, &blinding).unwrap();
    (Commitment::from_element(element), proof)
}

// ------------------------------------------------------------ completeness

#[test]
fn every_width_accepts_its_boundaries() {
    for bits in ALL_WIDTHS {
        let max = max_of(bits);
        for (i, value) in [0u64, 1, max / 2, max / 2 + 1, max - 1, max]
            .into_iter()
            .enumerate()
        {
            let (c, o) = committed(i as u64, value);
            let proof = prove_range(&mut rng(50), &ctx(), bits, &[(&c, &o)]).unwrap();
            verify_range(&ctx(), bits, &[c], &proof).unwrap();
            assert_eq!(proof.bits(), bits);
            assert_eq!(proof.value_count(), 1);
        }
    }
}

#[test]
fn signed_kinds_are_accepted_when_not_negative() {
    let values: Vec<AttributeValue> = vec![
        AttributeValue::Signed(200),
        AttributeValue::Date(255),
        AttributeValue::Amount {
            minor_units: 0,
            scale: 2,
        },
    ];
    for value in values {
        let (c, o) = committed(1, value);
        let proof = prove_range(&mut rng(2), &ctx(), RangeBits::Bits8, &[(&c, &o)]).unwrap();
        verify_range(&ctx(), RangeBits::Bits8, &[c], &proof).unwrap();
    }
}

#[test]
fn the_prover_refuses_values_outside_the_range() {
    for bits in [RangeBits::Bits8, RangeBits::Bits16, RangeBits::Bits32] {
        let max = max_of(bits);
        for value in [max + 1, max + 2, u64::MAX] {
            let (c, o) = committed(1, value);
            assert!(
                prove_range(&mut rng(2), &ctx(), bits, &[(&c, &o)])
                    .unwrap_err()
                    .is_not_satisfied()
            );
            assert!(
                prove_range_bitwise(&mut rng(2), &ctx(), bits, &c, &o)
                    .unwrap_err()
                    .is_not_satisfied()
            );
        }
    }
    for bits in ALL_WIDTHS {
        for value in [-1i64, i64::MIN] {
            let (c, o) = committed(1, value);
            assert!(
                prove_range(&mut rng(2), &ctx(), bits, &[(&c, &o)])
                    .unwrap_err()
                    .is_not_satisfied()
            );
            assert!(
                prove_range_bitwise(&mut rng(2), &ctx(), bits, &c, &o)
                    .unwrap_err()
                    .is_not_satisfied()
            );
        }
    }
    // Kinds without an order have no range.
    for value in [AttributeValue::from("x"), AttributeValue::from(true)] {
        let (c, o) = committed(1, value);
        assert!(
            prove_range(&mut rng(2), &ctx(), RangeBits::Bits8, &[(&c, &o)])
                .unwrap_err()
                .is_unsupported()
        );
        assert!(
            prove_range_bitwise(&mut rng(2), &ctx(), RangeBits::Bits8, &c, &o)
                .unwrap_err()
                .is_unsupported()
        );
    }
    // An opening of another commitment.
    let (c, _) = committed(1, 5u64);
    let (_, other) = committed(2, 5u64);
    assert!(
        prove_range(&mut rng(2), &ctx(), RangeBits::Bits8, &[(&c, &other)])
            .unwrap_err()
            .is_not_satisfied()
    );
    assert!(
        prove_range_bitwise(&mut rng(2), &ctx(), RangeBits::Bits8, &c, &other)
            .unwrap_err()
            .is_not_satisfied()
    );
    // No commitment at all, or too many.
    assert!(prove_range(&mut rng(2), &ctx(), RangeBits::Bits8, &[]).is_err());
    let (c, o) = committed(1, 5u64);
    let many: Vec<(&Commitment, &Opening)> = vec![(&c, &o); MAX_RANGE_VALUES + 1];
    assert!(
        prove_range(&mut rng(2), &ctx(), RangeBits::Bits8, &many)
            .unwrap_err()
            .is_limit_exceeded()
    );
}

#[test]
fn aggregated_proofs_cover_several_commitments() {
    let bits = RangeBits::Bits8;
    let pairs: Vec<(Commitment, Opening)> = [0u64, 255, 17, 128, 1]
        .into_iter()
        .enumerate()
        .map(|(i, v)| committed(i as u64, v))
        .collect();
    for count in 1..=pairs.len() {
        let refs: Vec<(&Commitment, &Opening)> =
            pairs[..count].iter().map(|(c, o)| (c, o)).collect();
        let commitments: Vec<Commitment> = pairs[..count].iter().map(|(c, _)| *c).collect();
        let proof = prove_range(&mut rng(9), &ctx(), bits, &refs).unwrap();
        verify_range(&ctx(), bits, &commitments, &proof).unwrap();
        assert_eq!(proof.value_count(), count);

        // 8 bytes of framing, 9 elements, 2 per halving of bits * padded.
        let rounds = (8 * count.next_power_of_two()).trailing_zeros() as usize;
        assert_eq!(proof.to_bytes().len(), 8 + 32 * (9 + 2 * rounds));

        // One commitment fewer, one more, two swapped, one replaced.
        if count > 1 {
            assert!(verify_range(&ctx(), bits, &commitments[..count - 1], &proof).is_err());
            let mut swapped = commitments.clone();
            swapped.swap(0, 1);
            assert!(verify_range(&ctx(), bits, &swapped, &proof).is_err());
        }
        let mut more = commitments.clone();
        more.push(committed(77, 3u64).0);
        assert!(verify_range(&ctx(), bits, &more, &proof).is_err());
        let mut replaced = commitments.clone();
        replaced[count - 1] = committed(78, 3u64).0;
        assert!(verify_range(&ctx(), bits, &replaced, &proof).is_err());
    }
    // One value out of range spoils the whole proof.
    let (bad_c, bad_o) = committed(40, 256u64);
    let refs = vec![(&pairs[0].0, &pairs[0].1), (&bad_c, &bad_o)];
    assert!(
        prove_range(&mut rng(9), &ctx(), bits, &refs)
            .unwrap_err()
            .is_not_satisfied()
    );
}

#[test]
fn proof_size_is_logarithmic_and_the_cross_check_is_linear() {
    let (c, o) = committed(1, 1_000_000u64);
    let one = prove_range(&mut rng(2), &ctx(), RangeBits::Bits64, &[(&c, &o)]).unwrap();
    assert_eq!(one.to_bytes().len(), 8 + 32 * (9 + 2 * 6));
    let two = prove_range(
        &mut rng(2),
        &ctx(),
        RangeBits::Bits64,
        &[(&c, &o), (&c, &o)],
    )
    .unwrap();
    assert_eq!(two.to_bytes().len(), one.to_bytes().len() + 64);
    verify_range(&ctx(), RangeBits::Bits64, &[c, c], &two).unwrap();

    let bitwise = prove_range_bitwise(&mut rng(2), &ctx(), RangeBits::Bits64, &c, &o).unwrap();
    verify_range_bitwise(&ctx(), RangeBits::Bits64, &c, &bitwise).unwrap();
    // 64 bit commitments, one challenge, 64 branch challenges, 129 responses.
    assert_eq!(
        bitwise.to_bytes().len(),
        6 + 32 * 64 + 32 + 2 + 32 * 64 + 2 + 32 * 129
    );
    assert!(bitwise.to_bytes().len() > 12 * one.to_bytes().len());
}

// --------------------------------------------------------------- soundness

#[test]
fn cheating_provers_are_rejected() {
    for bits in [RangeBits::Bits8, RangeBits::Bits64] {
        let n = bits.bits();
        let max = Scalar::from(max_of(bits));
        // The helpers are not vacuous: an in-range value passes.
        let (c, proof) = cheat_log(1, bits, Scalar::from(200u64), 200);
        verify_range(&ctx(), bits, &[c], &proof).unwrap();
        let (c, proof) = cheat_bitwise(1, bits, Scalar::from(200u64), 200);
        verify_range_bitwise(&ctx(), bits, &c, &proof).unwrap();

        let attempts: Vec<(Scalar, u64)> = vec![
            // 2^n + 5, proven as 5 (the low bits).
            (max + Scalar::from(6u64), 5),
            // 2^n, proven as 0 and as the maximum.
            (max + Scalar::ONE, 0),
            (max + Scalar::ONE, max_of(bits)),
            // -1 (the group order minus one), proven as all ones.
            (-Scalar::ONE, max_of(bits)),
            (-Scalar::ONE, 0),
            // -2^(n-1): what a signed reading of the top bit would give.
            (-Scalar::from(1u64 << (n - 1)), 1u64 << (n - 1)),
            // An in-range value proven with the bits of another.
            (Scalar::from(7u64), 8),
        ];
        for (i, (scalar, claimed)) in attempts.into_iter().enumerate() {
            let (c, proof) = cheat_log(10 + i as u64, bits, scalar, claimed);
            assert!(
                verify_range(&ctx(), bits, &[c], &proof)
                    .unwrap_err()
                    .is_verification_failure(),
                "logarithmic proof, attempt {i}"
            );
            let (c, proof) = cheat_bitwise(10 + i as u64, bits, scalar, claimed);
            assert!(
                verify_range_bitwise(&ctx(), bits, &c, &proof)
                    .unwrap_err()
                    .is_verification_failure(),
                "bit-decomposition proof, attempt {i}"
            );
        }
    }
}

#[test]
fn digits_that_are_not_bits_are_rejected() {
    // The value 2^8 written with eight "bits", the top one being 2: the
    // weighted sum of the digits is right, the digits are not bits.
    let bits = RangeBits::Bits8;
    let run_with = |a_l: Vec<Scalar>, a_r: Vec<Scalar>, value: Scalar, force: bool| {
        let blinding = random_scalar(&mut rng(3)).unwrap();
        let element = Element::new(pedersen_commit(&value, &blinding).unwrap());
        let mut t = range_transcript("bulletproof", &ctx()).unwrap();
        let mut prng = ProverRng::new(&mut rng(4), &t, [&blinding]).unwrap();
        let committed = [value];
        let body = bulletproof::prove_with_digits(
            &mut t,
            &mut prng,
            8,
            &[element],
            a_l,
            a_r,
            &[blinding],
            force.then_some(&committed[..]),
        )
        .unwrap();
        verify_range(
            &ctx(),
            bits,
            &[Commitment::from_element(element)],
            &RangeProof::from_parts(bits, 1, body),
        )
    };
    let run = |a_l: Vec<Scalar>, a_r: Vec<Scalar>, value: Scalar| run_with(a_l, a_r, value, false);
    let honest_l: Vec<Scalar> = (0..8).map(|k| Scalar::from((200u64 >> k) & 1)).collect();
    let minus_one = |l: &[Scalar]| l.iter().map(|d| d - Scalar::ONE).collect::<Vec<_>>();
    // The digit-level prover with honest digits is accepted.
    run(honest_l.clone(), minus_one(&honest_l), Scalar::from(200u64)).unwrap();

    // A digit 2 in the top position.
    let mut two_on_top = vec![Scalar::ZERO; 8];
    two_on_top[7] = Scalar::from(2u64);
    assert!(
        run(
            two_on_top.clone(),
            minus_one(&two_on_top),
            Scalar::from(256u64)
        )
        .is_err()
    );
    // The same digits with a_R chosen so that a_L * a_R = 0 everywhere
    // (then a_R is not a_L - 1).
    let mut a_r = minus_one(&two_on_top);
    a_r[7] = Scalar::ZERO;
    assert!(run(two_on_top, a_r, Scalar::from(256u64)).is_err());
    // A digit -1: 255 = 256 - 1.
    let mut negative = vec![Scalar::ZERO; 8];
    negative[0] = -Scalar::ONE;
    assert!(run(negative.clone(), minus_one(&negative), -Scalar::ONE).is_err());
    // Honest a_L, a_R all zero.
    assert!(
        run(
            honest_l.clone(),
            vec![Scalar::ZERO; 8],
            Scalar::from(200u64)
        )
        .is_err()
    );
    // Honest digits for another value than the committed one.
    assert!(run(honest_l.clone(), minus_one(&honest_l), Scalar::from(201u64)).is_err());

    // The same attempts by a prover that announces the t_x the first
    // verification equation expects for the committed value, instead of the
    // inner product of its vectors. The first equation then holds for any
    // commitment; the inner-product argument is what stops it.
    run_with(
        honest_l.clone(),
        minus_one(&honest_l),
        Scalar::from(200u64),
        true,
    )
    .unwrap();
    let mut two_on_top = vec![Scalar::ZERO; 8];
    two_on_top[7] = Scalar::from(2u64);
    for (a_l, value) in [
        (two_on_top, Scalar::from(256u64)),
        (honest_l.clone(), Scalar::from(201u64)),
        (honest_l.clone(), Scalar::from(200u64 + 256)),
        (honest_l.clone(), -Scalar::ONE),
        (vec![Scalar::ZERO; 8], Scalar::from(u64::MAX)),
    ] {
        let a_r = minus_one(&a_l);
        let error = run_with(a_l, a_r, value, true).unwrap_err();
        assert!(error.is_verification_failure(), "{error}");
    }
}

#[test]
fn proofs_are_bound_to_width_context_and_commitment() {
    let (c, o) = committed(1, 100u64);
    let proof = prove_range(&mut rng(2), &ctx(), RangeBits::Bits8, &[(&c, &o)]).unwrap();
    verify_range(&ctx(), RangeBits::Bits8, &[c], &proof).unwrap();
    // A proof for 8 bits is not a proof for 16, although the value fits.
    for other in [RangeBits::Bits16, RangeBits::Bits32, RangeBits::Bits64] {
        assert!(
            verify_range(&ctx(), other, &[c], &proof)
                .unwrap_err()
                .is_verification_failure()
        );
    }
    let contexts = [
        ProofContext::new("legalis/test/other/v1", "record-1").unwrap(),
        ProofContext::new("legalis/test/range/v1", "record-2").unwrap(),
        ctx().with_nonce([3u8; 16]).unwrap(),
    ];
    for context in &contexts {
        assert!(verify_range(context, RangeBits::Bits8, &[c], &proof).is_err());
    }
    // Another commitment to the same value.
    let (other, _) = committed(5, 100u64);
    assert!(verify_range(&ctx(), RangeBits::Bits8, &[other], &proof).is_err());

    let bitwise = prove_range_bitwise(&mut rng(2), &ctx(), RangeBits::Bits8, &c, &o).unwrap();
    verify_range_bitwise(&ctx(), RangeBits::Bits8, &c, &bitwise).unwrap();
    assert!(verify_range_bitwise(&ctx(), RangeBits::Bits16, &c, &bitwise).is_err());
    assert!(verify_range_bitwise(&ctx(), RangeBits::Bits8, &other, &bitwise).is_err());
    for context in &contexts {
        assert!(verify_range_bitwise(context, RangeBits::Bits8, &c, &bitwise).is_err());
    }
    // With a verifier nonce.
    let fresh = ctx().with_nonce([9u8; 32]).unwrap();
    let proof = prove_range(&mut rng(2), &fresh, RangeBits::Bits8, &[(&c, &o)]).unwrap();
    verify_range(&fresh, RangeBits::Bits8, &[c], &proof).unwrap();
    assert!(verify_range(&ctx(), RangeBits::Bits8, &[c], &proof).is_err());
}

#[test]
fn every_single_byte_mutation_of_a_logarithmic_proof_is_rejected() {
    let (c, o) = committed(1, 77u64);
    let proof = prove_range(&mut rng(2), &ctx(), RangeBits::Bits8, &[(&c, &o)]).unwrap();
    let bytes = proof.to_bytes();
    assert_eq!(RangeProof::from_bytes(&bytes).unwrap(), proof);
    for index in 0..bytes.len() {
        let mut mutated = bytes.clone();
        mutated[index] ^= 1 << (index % 8);
        let accepted = RangeProof::from_bytes(&mutated)
            .and_then(|p| verify_range(&ctx(), RangeBits::Bits8, &[c], &p))
            .is_ok();
        assert!(!accepted, "byte {index}");
    }
    for cut in 0..bytes.len() {
        assert!(RangeProof::from_bytes(&bytes[..cut]).is_err(), "cut {cut}");
    }
    let mut longer = bytes.clone();
    longer.push(0);
    assert!(RangeProof::from_bytes(&longer).unwrap_err().is_malformed());
}

#[test]
fn mutations_of_an_aggregated_64_bit_proof_are_rejected() {
    let (c1, o1) = committed(1, u64::MAX);
    let (c2, o2) = committed(2, 0u64);
    let proof = prove_range(
        &mut rng(3),
        &ctx(),
        RangeBits::Bits64,
        &[(&c1, &o1), (&c2, &o2)],
    )
    .unwrap();
    let bytes = proof.to_bytes();
    verify_range(&ctx(), RangeBits::Bits64, &[c1, c2], &proof).unwrap();
    // One byte in every 32-byte field, plus the framing bytes.
    let mut positions: Vec<usize> = (0..8).collect();
    positions.extend((8..bytes.len()).step_by(13));
    for index in positions {
        let mut mutated = bytes.clone();
        mutated[index] ^= 0x04;
        let accepted = RangeProof::from_bytes(&mutated)
            .and_then(|p| verify_range(&ctx(), RangeBits::Bits64, &[c1, c2], &p))
            .is_ok();
        assert!(!accepted, "byte {index}");
    }
}

#[test]
fn every_single_byte_mutation_of_a_bit_decomposition_proof_is_rejected() {
    let (c, o) = committed(1, 77u64);
    let proof = prove_range_bitwise(&mut rng(2), &ctx(), RangeBits::Bits8, &c, &o).unwrap();
    let bytes = proof.to_bytes();
    assert_eq!(BitRangeProof::from_bytes(&bytes).unwrap(), proof);
    assert_eq!(&bytes[..6], b"LGZB\x01\x08");
    for index in 0..bytes.len() {
        let mut mutated = bytes.clone();
        mutated[index] ^= 1 << (index % 8);
        let accepted = BitRangeProof::from_bytes(&mutated)
            .and_then(|p| verify_range_bitwise(&ctx(), RangeBits::Bits8, &c, &p))
            .is_ok();
        assert!(!accepted, "byte {index}");
    }
    for cut in 0..bytes.len() {
        assert!(
            BitRangeProof::from_bytes(&bytes[..cut]).is_err(),
            "cut {cut}"
        );
    }
}

#[test]
fn encodings_are_versioned_strict_and_have_text_forms() {
    let (c, o) = committed(1, 9u64);
    let proof = prove_range(&mut rng(2), &ctx(), RangeBits::Bits16, &[(&c, &o)]).unwrap();
    let bytes = proof.to_bytes();
    assert_eq!(&bytes[..7], b"LGZR\x01\x10\x01");
    assert_eq!(proof.to_string().parse::<RangeProof>().unwrap(), proof);
    let json = serde_json::to_string(&proof).unwrap();
    assert_eq!(serde_json::from_str::<RangeProof>(&json).unwrap(), proof);

    let with = |index: usize, value: u8| {
        let mut b = bytes.clone();
        b[index] = value;
        RangeProof::from_bytes(&b)
    };
    assert!(with(0, b'X').unwrap_err().is_malformed());
    assert!(with(4, 2).unwrap_err().is_unsupported());
    // Widths other than 8, 16, 32, 64; counts 0 and above the limit.
    for width in [0u8, 1, 7, 9, 24, 63, 65, 128] {
        assert!(with(5, width).unwrap_err().is_malformed(), "width {width}");
    }
    assert!(with(6, 0).unwrap_err().is_malformed());
    assert!(with(6, 65).unwrap_err().is_malformed());
    // The number of rounds must be the one the width and count imply.
    let rounds_at = 7 + 7 * 32;
    assert_eq!(bytes[rounds_at], 4);
    for rounds in [0u8, 3, 5, 12, 13, 255] {
        assert!(with(rounds_at, rounds).is_err(), "rounds {rounds}");
    }
    // A point that is not a ristretto255 encoding, a scalar that is not
    // canonical.
    let mut bad_point = bytes.clone();
    bad_point[7..39].copy_from_slice(&[0xff; 32]);
    assert!(
        RangeProof::from_bytes(&bad_point)
            .unwrap_err()
            .is_malformed()
    );
    let mut bad_scalar = bytes.clone();
    bad_scalar[7 + 4 * 32..7 + 5 * 32].copy_from_slice(&[0xff; 32]);
    assert!(
        RangeProof::from_bytes(&bad_scalar)
            .unwrap_err()
            .is_malformed()
    );

    let bitwise = prove_range_bitwise(&mut rng(2), &ctx(), RangeBits::Bits8, &c, &o).unwrap();
    assert_eq!(
        bitwise.to_string().parse::<BitRangeProof>().unwrap(),
        bitwise
    );
    let json = serde_json::to_string(&bitwise).unwrap();
    assert_eq!(
        serde_json::from_str::<BitRangeProof>(&json).unwrap(),
        bitwise
    );
    assert_eq!(bitwise.bits(), RangeBits::Bits8);

    assert_eq!(RangeBits::from_bits(32).unwrap(), RangeBits::Bits32);
    assert!(RangeBits::from_bits(12).unwrap_err().is_malformed());
    assert_eq!(RangeBits::Bits64.bits(), 64);
}

// ---------------------------------------------------------- zero knowledge

#[test]
fn two_proofs_of_the_same_statement_differ_and_hide_the_witness() {
    let secret = 0xC0FF_EE11_2233_4455u64;
    let (c, o) = committed(1, secret);
    let a = prove_range(&mut SystemRandom, &ctx(), RangeBits::Bits64, &[(&c, &o)]).unwrap();
    let b = prove_range(&mut SystemRandom, &ctx(), RangeBits::Bits64, &[(&c, &o)]).unwrap();
    assert_ne!(a, b);
    verify_range(&ctx(), RangeBits::Bits64, &[c], &a).unwrap();
    verify_range(&ctx(), RangeBits::Bits64, &[c], &b).unwrap();
    // Deterministic under a seeded generator.
    let d1 = prove_range(&mut rng(7), &ctx(), RangeBits::Bits64, &[(&c, &o)]).unwrap();
    let d2 = prove_range(&mut rng(7), &ctx(), RangeBits::Bits64, &[(&c, &o)]).unwrap();
    assert_eq!(d1, d2);

    let x = prove_range_bitwise(&mut SystemRandom, &ctx(), RangeBits::Bits64, &c, &o).unwrap();
    let y = prove_range_bitwise(&mut SystemRandom, &ctx(), RangeBits::Bits64, &c, &o).unwrap();
    assert_ne!(x, y);

    let needles: [Vec<u8>; 4] = [
        secret.to_le_bytes().to_vec(),
        secret.to_be_bytes().to_vec(),
        o.value_scalar.to_bytes().to_vec(),
        o.blinding.to_bytes().to_vec(),
    ];
    for bytes in [a.to_bytes(), b.to_bytes(), x.to_bytes(), y.to_bytes()] {
        for needle in &needles {
            assert!(!bytes.windows(needle.len()).any(|w| w == needle.as_slice()));
        }
    }
    assert!(!format!("{a:?}").contains("c0ff"));
    // Two values, two proofs: the same length whatever the values.
    let (c0, o0) = committed(2, 0u64);
    let z = prove_range(&mut rng(7), &ctx(), RangeBits::Bits64, &[(&c0, &o0)]).unwrap();
    assert_eq!(z.to_bytes().len(), a.to_bytes().len());
}

// ------------------------------------------------------------- cross-check

/// One sample of the cross-check: the value, and whether it lies in range.
fn sample(source: &mut DeterministicRng, bits: RangeBits) -> (Scalar, u64, bool) {
    let mut raw = [0u8; 9];
    source.fill_bytes(&mut raw).unwrap();
    let word = u64::from_le_bytes([
        raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7], raw[8],
    ]);
    let max = max_of(bits);
    let low = word & max;
    match raw[0] % 8 {
        // In range: uniform, and the two ends.
        0..=2 => (Scalar::from(low), low, true),
        3 => (Scalar::ZERO, 0, true),
        4 => (Scalar::from(max), max, true),
        // Just above the range, by a small or by a random amount.
        5 => (
            Scalar::from(max) + Scalar::from(1 + (word & 0xff)),
            word & 0xff,
            false,
        ),
        6 => (
            Scalar::from(max)
                + Scalar::ONE
                + Scalar::from(low) * Scalar::from(3u64)
                + Scalar::from(max),
            low,
            false,
        ),
        // Negative: the group order minus a small number.
        _ => (-Scalar::from(1 + (word & 0xffff)), low, false),
    }
}

#[test]
fn logarithmic_and_bit_decomposition_proofs_agree_on_a_random_sample() {
    let mut source = rng(0xA11CE);
    let mut in_range = 0;
    let mut out_of_range = 0;
    for (bits, rounds) in [
        (RangeBits::Bits8, 220u64),
        (RangeBits::Bits16, 40),
        (RangeBits::Bits64, 12),
    ] {
        for round in 0..rounds {
            let (scalar, claimed, expected) = sample(&mut source, bits);
            let (c1, log) = cheat_log(1000 + round, bits, scalar, claimed);
            let (c2, bitwise) = cheat_bitwise(1000 + round, bits, scalar, claimed);
            assert_eq!(c1, c2);
            let log_ok = verify_range(&ctx(), bits, &[c1], &log).is_ok();
            let bitwise_ok = verify_range_bitwise(&ctx(), bits, &c2, &bitwise).is_ok();
            assert_eq!(log_ok, bitwise_ok, "{bits:?} round {round}");
            assert_eq!(log_ok, expected, "{bits:?} round {round}");
            if expected {
                in_range += 1;
            } else {
                out_of_range += 1;
            }
        }
    }
    // The sample exercised both outcomes many times.
    assert!(
        in_range > 80 && out_of_range > 60,
        "{in_range} / {out_of_range}"
    );
}

#[test]
fn honest_provers_agree_on_typed_values() {
    let mut source = rng(0xB0B);
    for round in 0..40u64 {
        let mut raw = [0u8; 8];
        source.fill_bytes(&mut raw).unwrap();
        let word = i64::from_le_bytes(raw) >> (round % 56);
        let value = AttributeValue::Signed(word);
        let (c, o) = committed(round, value);
        let expected = (0..=65_535).contains(&word);
        let log = prove_range(&mut rng(round), &ctx(), RangeBits::Bits16, &[(&c, &o)]);
        let bitwise = prove_range_bitwise(&mut rng(round), &ctx(), RangeBits::Bits16, &c, &o);
        assert_eq!(log.is_ok(), expected, "value {word}");
        assert_eq!(bitwise.is_ok(), expected, "value {word}");
        if let (Ok(log), Ok(bitwise)) = (log, bitwise) {
            verify_range(&ctx(), RangeBits::Bits16, &[c], &log).unwrap();
            verify_range_bitwise(&ctx(), RangeBits::Bits16, &c, &bitwise).unwrap();
        }
    }
}

// ---------------------------------------------------------------- proptest

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn random_values_are_proven_exactly_when_in_range(value in any::<u64>(), seed in any::<u64>()) {
        let value = value >> (seed % 60);
        let (c, o) = committed(seed, value);
        let result = prove_range(&mut rng(seed ^ 1), &ctx(), RangeBits::Bits16, &[(&c, &o)]);
        if value <= 65_535 {
            let proof = result.unwrap();
            prop_assert!(verify_range(&ctx(), RangeBits::Bits16, &[c], &proof).is_ok());
        } else {
            prop_assert!(result.unwrap_err().is_not_satisfied());
        }
    }

    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..900)) {
        let (c, _) = committed(1, 3u64);
        if let Ok(proof) = RangeProof::from_bytes(&bytes) {
            prop_assert!(verify_range(&ctx(), proof.bits(), &[c], &proof).is_err());
        }
        if let Ok(proof) = BitRangeProof::from_bytes(&bytes) {
            prop_assert!(verify_range_bitwise(&ctx(), proof.bits(), &c, &proof).is_err());
        }
    }

    #[test]
    fn well_framed_random_proofs_never_verify(seed in any::<u64>(), count in 1usize..3) {
        // Valid points and canonical scalars in a correct frame: the
        // parser accepts the bytes, the verifier must not.
        let mut source = rng(seed);
        let mut point = || {
            let s = random_scalar(&mut source).unwrap();
            pedersen_commit(&s, &Scalar::ONE).unwrap().compress().to_bytes()
        };
        let rounds = (8 * count.next_power_of_two()).trailing_zeros() as usize;
        let mut bytes = b"LGZR\x01\x08".to_vec();
        bytes.push(count as u8);
        for _ in 0..4 {
            bytes.extend_from_slice(&point());
        }
        let mut scalars = rng(seed ^ 0xffff);
        for _ in 0..3 {
            bytes.extend_from_slice(random_scalar(&mut scalars).unwrap().as_bytes());
        }
        bytes.push(rounds as u8);
        for _ in 0..2 * rounds {
            bytes.extend_from_slice(&point());
        }
        for _ in 0..2 {
            bytes.extend_from_slice(random_scalar(&mut scalars).unwrap().as_bytes());
        }
        let proof = RangeProof::from_bytes(&bytes).unwrap();
        let commitments: Vec<Commitment> = (0..count).map(|i| committed(i as u64, 3u64).0).collect();
        prop_assert!(verify_range(&ctx(), RangeBits::Bits8, &commitments, &proof).is_err());
    }
}

#[test]
fn a_repeating_rng_does_not_repeat_nonces_across_widths() {
    // Regression: the hedged nonce generator was keyed before the width and
    // the commitments entered the transcript, so with a repeating RNG the
    // same opening under another width reused alpha, rho, tau1, tau2 (and
    // the bit blindings of the bit-decomposition proof) under different
    // challenges, which leaks the blinding factor.
    use curve25519_dalek::ristretto::CompressedRistretto;
    let (c, o) = committed(70, 5u64);
    let point = |bytes: &[u8]| {
        CompressedRistretto::from_slice(bytes)
            .unwrap()
            .decompress()
            .unwrap()
    };

    // Logarithmic proof. With one value, A = alpha*H + sum_k (bit_k ? G_k :
    // -H_k) over the width; the generators of the narrower width are a
    // prefix of the wider one, so A16 - A8 = -(H_8 + ... + H_15) exactly
    // when alpha repeats.
    let p8 = prove_range(&mut rng(71), &ctx(), RangeBits::Bits8, &[(&c, &o)]).unwrap();
    let p16 = prove_range(&mut rng(71), &ctx(), RangeBits::Bits16, &[(&c, &o)]).unwrap();
    let a8 = point(&p8.to_bytes()[7..39]);
    let a16 = point(&p16.to_bytes()[7..39]);
    let (_, h_vec) = crate::zk::group::vector_generators(16).unwrap();
    let upper: curve25519_dalek::ristretto::RistrettoPoint = h_vec[8..16].iter().sum();
    assert_ne!(a16 - a8, -upper, "alpha repeated across widths");

    // Bit-decomposition proof: the first bit commitment is b_0*G + r_0*H
    // with r_0 the first nonce; it must differ across widths.
    let b8 = prove_range_bitwise(&mut rng(72), &ctx(), RangeBits::Bits8, &c, &o).unwrap();
    let b16 = prove_range_bitwise(&mut rng(72), &ctx(), RangeBits::Bits16, &c, &o).unwrap();
    assert_ne!(
        b8.to_bytes()[6..38],
        b16.to_bytes()[6..38],
        "bit blinding repeated across widths"
    );
    // Another commitment to the same value under the same context: the
    // nonces must differ as well (the commitment is part of the key).
    let (c2, o2) = committed(73, 5u64);
    let b8_other = prove_range_bitwise(&mut rng(72), &ctx(), RangeBits::Bits8, &c2, &o2).unwrap();
    assert_ne!(b8.to_bytes()[6..38], b8_other.to_bytes()[6..38]);

    // Determinism is kept: the same inputs and the same RNG give the same
    // proof, and every proof verifies.
    let again = prove_range(&mut rng(71), &ctx(), RangeBits::Bits8, &[(&c, &o)]).unwrap();
    assert_eq!(again.to_bytes(), p8.to_bytes());
    verify_range(&ctx(), RangeBits::Bits8, &[c], &p8).unwrap();
    verify_range(&ctx(), RangeBits::Bits16, &[c], &p16).unwrap();
    verify_range_bitwise(&ctx(), RangeBits::Bits8, &c, &b8).unwrap();
    verify_range_bitwise(&ctx(), RangeBits::Bits16, &c, &b16).unwrap();
}
