//! The `.ots` format against the OpenTimestamps project's published example
//! proofs (tests/data/opentimestamps, see SOURCE.txt there). The expected
//! digests and Merkle roots are those printed by the reference client
//! (`ots info`, opentimestamps-client 0.8.0).

#![cfg(feature = "opentimestamps")]

use std::path::PathBuf;

use legalis_net::NetError;
use legalis_net::opentimestamps::{
    Attestation, DetachedTimestamp, FileHashOp, MAX_DEPTH, Op, OtsError, Timestamp,
};

fn data(name: &str) -> Vec<u8> {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "tests",
        "data",
        "opentimestamps",
        name,
    ]
    .iter()
    .collect();
    std::fs::read(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

/// (proof, document or None, file hash, digest hex from `ots info`).
const EXAMPLES: &[(&str, Option<&str>, FileHashOp, &str)] = &[
    (
        "bad-stamp.txt.ots",
        None,
        FileHashOp::Sha256,
        "7e3717bbe020f53cdc6c40154a1a8e55bddc13a28c8bb3c82e9ee64b81b44872",
    ),
    (
        "bitcoin.pdf.ots",
        None,
        FileHashOp::Sha1Legacy,
        "8de2fdb04edce612738eb51e14ecc426381f8ed8",
    ),
    (
        "different-blockchains.txt.ots",
        Some("different-blockchains.txt"),
        FileHashOp::Sha256,
        "62c8b090faa21ee5f2e75399d4909e1e27a00ade7dca8f219c6fd34f54de3494",
    ),
    (
        "empty.ots",
        Some("empty"),
        FileHashOp::Sha256,
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
    ),
    (
        "gdp2q25-2nd.pdf.ots",
        None,
        FileHashOp::Sha256,
        "c70972a12908b73c2407d9cc6842ba2a02203a690f3090cd29f30c45f0cfd93d",
    ),
    (
        "hello-world.txt.ots",
        Some("hello-world.txt"),
        FileHashOp::Sha256,
        "03ba204e50d126e4674c005e04d82e84c21366780af1f43bd54a37816b6ab340",
    ),
    (
        "incomplete.txt.ots",
        Some("incomplete.txt"),
        FileHashOp::Sha256,
        "05c4f616a8e5310d19d938cfd769864d7f4ccdc2ca8b479b10af83564b097af9",
    ),
    (
        "known-and-unknown-notary.txt.ots",
        Some("known-and-unknown-notary.txt"),
        FileHashOp::Sha256,
        "d288b2ee212b01e3e5f6d333df3a4d53f292cc3f07b09013c0b40c8e7dcb9c03",
    ),
    (
        "merkle1.txt.ots",
        Some("merkle1.txt"),
        FileHashOp::Sha256,
        "d32fee9a827f5a0d580f80beb7edce662dd99fcd6591e4ef8a6244403df0b7c9",
    ),
    (
        "merkle2.txt.ots",
        Some("merkle2.txt"),
        FileHashOp::Sha256,
        "8bd5a5f07b4451c29756df5eb51d194fb5b20c7e89812d877bbad30d871c582f",
    ),
    (
        "merkle3.txt.ots",
        Some("merkle3.txt"),
        FileHashOp::Sha256,
        "3966a69fc344107bb4f30c574305d9b4508df2cb8e65dd46007a2cfb116b9579",
    ),
    (
        "two-calendars.txt.ots",
        Some("two-calendars.txt"),
        FileHashOp::Sha256,
        "efaa174f68e59705757460f4f7d204bd2b535cfd194d9d945418732129404ddb",
    ),
    (
        "unknown-notary.txt.ots",
        Some("unknown-notary.txt"),
        FileHashOp::Sha256,
        "dcc21d1d1f42a436a2a07fc915dec04db41b83c898845948c3d664b6660f4f91",
    ),
    (
        "sha1/a-or-b.ots",
        None,
        FileHashOp::Sha1Legacy,
        "f92d74e3874587aaf443d1db961d4e26dde13e9c",
    ),
];

/// (proof, height, Merkle root as `ots info` prints it: byte-reversed hex).
const BITCOIN_ROOTS: &[(&str, u32, &str)] = &[
    (
        "bad-stamp.txt.ots",
        358_391,
        "1bb49db87782170860c2e467994762f7f00c815d80d712e7eb9a7c14b9811f92",
    ),
    (
        "bitcoin.pdf.ots",
        465_751,
        "98989f8d2e522d52356cf14ade63bdab44687dd0c4c8e3722c3f39bf726b0876",
    ),
    (
        "different-blockchains.txt.ots",
        455_605,
        "2a19192cf00fb1baeea516b69b3a62195849589b4caafeb6ad6ebba58b9ae69a",
    ),
    (
        "empty.ots",
        129_405,
        "db29fdc2c27a1531ae08a9dff2d9e4dfedd9c902d16de542d8666a27367e5b71",
    ),
    (
        "gdp2q25-2nd.pdf.ots",
        912_095,
        "936131994129988e1932d8c1c6a9780fd42ae4c87204cfb0ac852be1250039ae",
    ),
    (
        "hello-world.txt.ots",
        358_391,
        "8a1b66ecb7cbd07d8139a7e7d7f2c41aab1f5009b8364aaf61d03ad245e47e00",
    ),
    (
        "sha1/a-or-b.ots",
        466_906,
        "40c9303a5cb0a8c4b2676f4c6b101d37f83e9413f3856f356849bfb9438a7c26",
    ),
];

#[test]
fn every_example_parses_and_reserializes_byte_identically() -> Result<(), NetError> {
    for (name, document, file_hash, digest) in EXAMPLES {
        let bytes = data(name);
        let proof = DetachedTimestamp::parse(&bytes)?;
        assert_eq!(proof.file_hash(), *file_hash, "{name}");
        assert_eq!(hex::encode(proof.digest()), *digest, "{name}");
        assert_eq!(proof.to_bytes()?, bytes, "{name} re-serialized");
        if let Some(document) = document {
            proof.check_document(&data(document))?;
            assert!(proof.check_document(b"not the document").is_err());
        }
    }
    Ok(())
}

#[test]
fn replay_reaches_the_merkle_roots_the_reference_client_prints() -> Result<(), NetError> {
    for (name, height, root) in BITCOIN_ROOTS {
        let proof = DetachedTimestamp::parse(&data(name))?;
        let found: Vec<String> = proof
            .timestamp()
            .all_attestations()
            .into_iter()
            .filter(|(_, a)| **a == Attestation::Bitcoin { height: *height })
            .map(|(msg, _)| {
                let mut reversed = msg.to_vec();
                reversed.reverse();
                hex::encode(reversed)
            })
            .collect();
        assert_eq!(found, vec![(*root).to_string()], "{name}");
    }
    Ok(())
}

#[test]
fn attestations_of_every_kind_are_kept() -> Result<(), NetError> {
    let unknown = DetachedTimestamp::parse(&data("unknown-notary.txt.ots"))?;
    let attestations: Vec<Attestation> = unknown
        .timestamp()
        .all_attestations()
        .into_iter()
        .map(|(_, a)| a.clone())
        .collect();
    assert_eq!(
        attestations,
        vec![Attestation::Unknown {
            tag: [1, 2, 3, 4, 5, 6, 7, 8],
            payload: b"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx".to_vec(),
        }]
    );

    let mixed = DetachedTimestamp::parse(&data("different-blockchains.txt.ots"))?;
    let kinds: Vec<Attestation> = mixed
        .timestamp()
        .all_attestations()
        .into_iter()
        .map(|(_, a)| a.clone())
        .collect();
    assert!(kinds.contains(&Attestation::Ethereum { height: 3_283_713 }));
    assert!(kinds.contains(&Attestation::Bitcoin { height: 455_605 }));
    assert!(kinds.contains(&Attestation::pending("https://ots.eternitywall.it")?));

    let incomplete = DetachedTimestamp::parse(&data("incomplete.txt.ots"))?;
    let pending = incomplete.timestamp().pending_commitments();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        pending[0].1,
        "https://alice.btc.calendar.opentimestamps.org"
    );
    assert!(!incomplete.timestamp().has_bitcoin_attestation());
    Ok(())
}

#[test]
fn the_invalid_examples_are_refused() {
    let bad_version = DetachedTimestamp::parse(&data("invalid/bad-major-version.ots"));
    assert!(
        matches!(
            bad_version
                .as_ref()
                .err()
                .and_then(NetError::as_opentimestamps),
            Some(OtsError::Unsupported { .. })
        ),
        "{bad_version:?}"
    );
    let too_long = DetachedTimestamp::parse(&data("invalid/exceeds-max-msg-length.ots"));
    assert!(
        matches!(
            too_long
                .as_ref()
                .err()
                .and_then(NetError::as_opentimestamps),
            Some(OtsError::Malformed { .. })
        ),
        "{too_long:?}"
    );
    let bad_hash = DetachedTimestamp::parse(&data("invalid/invalid-file-digest-type.ots"));
    assert!(
        matches!(
            bad_hash
                .as_ref()
                .err()
                .and_then(NetError::as_opentimestamps),
            Some(OtsError::Unsupported { .. })
        ),
        "{bad_hash:?}"
    );
}

#[test]
fn every_truncation_and_every_extension_is_refused() -> Result<(), NetError> {
    let bytes = data("hello-world.txt.ots");
    for len in 0..bytes.len() {
        assert!(
            DetachedTimestamp::parse(&bytes[..len]).is_err(),
            "prefix {len}"
        );
    }
    let mut longer = bytes.clone();
    longer.push(0);
    assert!(DetachedTimestamp::parse(&longer).is_err());
    Ok(())
}

#[test]
fn repeated_items_and_non_minimal_integers_are_refused() -> Result<(), NetError> {
    let msg = [7u8; 32];
    // ff 00 <pending a> 00 <pending a>: the same attestation twice.
    let pending = {
        let mut t = Timestamp::new(msg.to_vec())?;
        t.add_attestation(Attestation::pending("https://a.example")?);
        t.serialize()?
    };
    let mut twice = vec![0xff];
    twice.extend_from_slice(&pending);
    twice.extend_from_slice(&pending);
    assert!(Timestamp::parse(&twice, &msg).is_err());

    // The same operation twice: ff 08 <tree> 08 <tree>.
    let child = {
        let mut t = Timestamp::new(msg.to_vec())?;
        t.add_attestation(Attestation::Bitcoin { height: 1 });
        t.serialize()?
    };
    let mut op_twice = vec![0xff, 0x08];
    op_twice.extend_from_slice(&child);
    op_twice.push(0x08);
    op_twice.extend_from_slice(&child);
    assert!(Timestamp::parse(&op_twice, &msg).is_err());

    // Bitcoin attestation with height 1 encoded as 0x81 0x00.
    let mut non_minimal = vec![0x00];
    non_minimal.extend_from_slice(&[0x05, 0x88, 0x96, 0x0d, 0x73, 0xd7, 0x19, 0x01]);
    non_minimal.extend_from_slice(&[0x02, 0x81, 0x00]);
    assert!(Timestamp::parse(&non_minimal, &msg).is_err());
    // A known attestation with trailing payload bytes.
    let mut trailing = vec![0x00];
    trailing.extend_from_slice(&[0x05, 0x88, 0x96, 0x0d, 0x73, 0xd7, 0x19, 0x01]);
    trailing.extend_from_slice(&[0x02, 0x01, 0x00]);
    assert!(Timestamp::parse(&trailing, &msg).is_err());
    // A pending URI with a forbidden character.
    assert!(Attestation::pending("https://a.example/?x").is_err());
    Ok(())
}

#[test]
fn non_canonical_order_is_read_and_written_canonically() -> Result<(), NetError> {
    let msg = [9u8; 32];
    let a = Attestation::pending("https://a.example")?;
    let b = Attestation::pending("https://b.example")?;
    let mut canonical = Timestamp::new(msg.to_vec())?;
    canonical.add_attestation(a.clone());
    canonical.add_attestation(b.clone());
    let canonical_bytes = canonical.serialize()?;
    // Hand-written with b before a.
    let mut reversed = vec![0xff, 0x00];
    let mut single_b = Timestamp::new(msg.to_vec())?;
    single_b.add_attestation(b);
    reversed.extend_from_slice(&single_b.serialize()?[1..]);
    let mut single_a = Timestamp::new(msg.to_vec())?;
    single_a.add_attestation(a);
    reversed.extend_from_slice(&single_a.serialize()?);
    assert_ne!(reversed, canonical_bytes);
    let parsed = Timestamp::parse(&reversed, &msg)?;
    assert_eq!(parsed, canonical);
    assert_eq!(parsed.serialize()?, canonical_bytes);
    Ok(())
}

#[test]
fn depth_and_size_limits() -> Result<(), NetError> {
    // A chain of MAX_DEPTH messages is fine, one more is not.
    let build = |depth: usize| -> Result<Vec<u8>, NetError> {
        let mut bytes = vec![0x08; depth - 1];
        bytes.push(0x00);
        bytes.extend_from_slice(&[0x05, 0x88, 0x96, 0x0d, 0x73, 0xd7, 0x19, 0x01, 0x01, 0x01]);
        Ok(bytes)
    };
    Timestamp::parse(&build(MAX_DEPTH)?, b"x")?;
    let too_deep = Timestamp::parse(&build(MAX_DEPTH + 1)?, b"x");
    assert!(matches!(
        too_deep
            .as_ref()
            .err()
            .and_then(NetError::as_opentimestamps),
        Some(OtsError::LimitExceeded { .. })
    ));
    // An empty node cannot be written.
    assert!(Timestamp::new(vec![1])?.serialize().is_err());
    // Merging trees for different messages is refused.
    let mut one = Timestamp::new(vec![1])?;
    assert!(one.merge(&Timestamp::new(vec![2])?).is_err());
    // Digest length must match the file hash.
    assert!(DetachedTimestamp::for_digest(FileHashOp::Sha256, &[0u8; 20]).is_err());
    let _ = Op::Sha256;
    Ok(())
}

/// Merging two trees that are each within the limits but together exceed
/// them is refused, and the target is left as it was.
#[test]
fn merge_checks_the_limits_of_the_result() -> Result<(), Box<dyn std::error::Error>> {
    let unknown = |salt: u8, index: usize| Attestation::Unknown {
        tag: [0xee; 8],
        payload: [&[salt][..], &(index as u32).to_be_bytes()].concat(),
    };
    let mut ours = Timestamp::new(vec![7u8; 32])?;
    let mut theirs = Timestamp::new(vec![7u8; 32])?;
    for index in 0..600 {
        ours.add_attestation(unknown(1, index));
        theirs.add_attestation(unknown(2, index));
    }
    ours.serialize()?;
    theirs.serialize()?;
    let before = ours.clone();
    let error = ours.merge(&theirs).err().ok_or("merged past the limit")?;
    assert!(
        matches!(
            error.as_opentimestamps(),
            Some(OtsError::LimitExceeded { .. })
        ),
        "{error}"
    );
    assert_eq!(ours, before, "the target is unchanged");
    ours.serialize()?;
    Ok(())
}
