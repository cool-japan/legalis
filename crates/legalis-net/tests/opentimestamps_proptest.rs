//! Property tests of the OpenTimestamps parser: arbitrary bytes never
//! panic, and whatever parses re-serializes to bytes that parse to the same
//! proof.

#![cfg(feature = "opentimestamps")]

use legalis_net::opentimestamps::{
    Attestation, DetachedTimestamp, FileHashOp, HEADER_MAGIC, Op, Timestamp,
};
use proptest::prelude::*;

fn hello() -> Vec<u8> {
    legalis_net::test_util::opentimestamps::HELLO_WORLD_OTS.to_vec()
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        Just(Op::Sha256),
        Just(Op::Sha1),
        Just(Op::Ripemd160),
        Just(Op::Keccak256),
        Just(Op::Reverse),
        Just(Op::Hexlify),
        proptest::collection::vec(any::<u8>(), 1..40).prop_map(Op::Append),
        proptest::collection::vec(any::<u8>(), 1..40).prop_map(Op::Prepend),
    ]
}

fn attestation_strategy() -> impl Strategy<Value = Attestation> {
    prop_oneof![
        "[a-z]{1,12}".prop_map(|host| Attestation::Pending {
            uri: format!("https://{host}.example")
        }),
        any::<u32>().prop_map(|height| Attestation::Bitcoin { height }),
        any::<u32>().prop_map(|height| Attestation::Litecoin { height }),
        (
            any::<[u8; 8]>(),
            proptest::collection::vec(any::<u8>(), 0..30)
        )
            .prop_filter("not a known tag", |(tag, _)| {
                ![
                    [0x83, 0xdf, 0xe3, 0x0d, 0x2e, 0xf9, 0x0c, 0x8e],
                    [0x05, 0x88, 0x96, 0x0d, 0x73, 0xd7, 0x19, 0x01],
                    [0x06, 0x86, 0x9a, 0x0d, 0x73, 0xd7, 0x1b, 0x45],
                    [0x30, 0xfe, 0x80, 0x87, 0xb5, 0xc7, 0xea, 0xd7],
                ]
                .contains(tag)
            })
            .prop_map(|(tag, payload)| Attestation::Unknown { tag, payload }),
    ]
}

/// A random tree: a list of (path of op indices, attestation).
fn tree_strategy() -> impl Strategy<Value = Vec<(Vec<Op>, Attestation)>> {
    proptest::collection::vec(
        (
            proptest::collection::vec(op_strategy(), 0..6),
            attestation_strategy(),
        ),
        1..8,
    )
}

fn build(digest: &[u8], leaves: &[(Vec<Op>, Attestation)]) -> Option<DetachedTimestamp> {
    let mut proof = DetachedTimestamp::for_digest(FileHashOp::Sha256, digest).ok()?;
    for (path, attestation) in leaves {
        let mut node = proof.timestamp_mut();
        for op in path {
            node = node.add_op(op.clone()).ok()?;
        }
        node.add_attestation(attestation.clone());
    }
    Some(proof)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..2048)) {
        let _ = DetachedTimestamp::parse(&bytes);
        let _ = Timestamp::parse(&bytes, &[0u8; 32]);
    }

    #[test]
    fn arbitrary_bodies_after_a_valid_header_never_panic(
        body in proptest::collection::vec(any::<u8>(), 0..1024),
        tag in prop_oneof![Just(0x02u8), Just(0x03), Just(0x08), any::<u8>()],
    ) {
        let mut bytes = HEADER_MAGIC.to_vec();
        bytes.push(1);
        bytes.push(tag);
        bytes.extend_from_slice(&body);
        if let Ok(proof) = DetachedTimestamp::parse(&bytes) {
            let again = DetachedTimestamp::parse(&proof.to_bytes().map_err(|e| TestCaseError::fail(e.to_string()))?)
                .map_err(|e| TestCaseError::fail(e.to_string()))?;
            prop_assert_eq!(again, proof);
        }
    }

    #[test]
    fn mutated_real_proofs_never_panic_and_stay_consistent(
        flips in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..6),
    ) {
        let mut bytes = hello();
        for (index, value) in flips {
            let i = index.index(bytes.len());
            bytes[i] = value;
        }
        if let Ok(proof) = DetachedTimestamp::parse(&bytes) {
            let written = proof.to_bytes().map_err(|e| TestCaseError::fail(e.to_string()))?;
            let again = DetachedTimestamp::parse(&written).map_err(|e| TestCaseError::fail(e.to_string()))?;
            prop_assert_eq!(again, proof);
        }
    }

    #[test]
    fn built_trees_round_trip(digest in any::<[u8; 32]>(), leaves in tree_strategy()) {
        if let Some(proof) = build(&digest, &leaves) {
            let bytes = proof.to_bytes().map_err(|e| TestCaseError::fail(e.to_string()))?;
            let parsed = DetachedTimestamp::parse(&bytes).map_err(|e| TestCaseError::fail(e.to_string()))?;
            prop_assert_eq!(&parsed, &proof);
            prop_assert_eq!(parsed.to_bytes().map_err(|e| TestCaseError::fail(e.to_string()))?, bytes);
        }
    }

    #[test]
    fn merging_is_idempotent_and_order_independent(
        digest in any::<[u8; 32]>(),
        left in tree_strategy(),
        right in tree_strategy(),
    ) {
        if let (Some(a), Some(b)) = (build(&digest, &left), build(&digest, &right)) {
            let mut ab = a.timestamp().clone();
            ab.merge(b.timestamp()).map_err(|e| TestCaseError::fail(e.to_string()))?;
            let mut ba = b.timestamp().clone();
            ba.merge(a.timestamp()).map_err(|e| TestCaseError::fail(e.to_string()))?;
            prop_assert_eq!(&ab, &ba);
            let mut twice = ab.clone();
            twice.merge(&ab).map_err(|e| TestCaseError::fail(e.to_string()))?;
            prop_assert_eq!(twice, ab);
        }
    }
}
