//! Mutated valid encodings for every IPFS parser of peer input (the
//! arbitrary-byte properties and round trips are in
//! `tests/ipfs_proptest.rs`): dag-pb, UnixFS, CAR headers and whole CARs,
//! dag-cbor and dag-json blocks, and CIDs in text (Kubo's JSON answers,
//! `add` included, are in `rpc.rs`).

use legalis_crypto::HashAlgorithm;
use legalis_crypto::multiformats::{Cid, Multicodec};
use proptest::prelude::*;

use super::car::{decode_car_header, encode_car_header, encode_car_section, parse_car};
use super::dagjson::to_dag_json;
use super::dagpb::{PbLink, PbNode};
use super::reader::verify_block;
use super::rpc::parse_cid;
use super::unixfs::UnixFsData;
use crate::fuzz_support::{one_mutated_binary, one_mutated_text};

fn raw_cid(data: &[u8]) -> Option<Cid> {
    Cid::compute_v1(Multicodec::Raw, HashAlgorithm::Sha256, data).ok()
}

/// dag-pb nodes: a UnixFS file root with links and a leaf with data.
fn dag_pb_samples() -> Vec<Vec<u8>> {
    let links: Vec<PbLink> = [b"a".as_slice(), b"bb", b"ccc"]
        .iter()
        .filter_map(|d| {
            Some(PbLink {
                hash: raw_cid(d)?,
                name: Some(String::new()),
                tsize: Some(d.len() as u64),
            })
        })
        .collect();
    let root = PbNode {
        links,
        data: Some(UnixFsData::file(None, 6, vec![1, 2, 3]).encode()),
    };
    let leaf = PbNode {
        links: Vec::new(),
        data: Some(UnixFsData::file(Some(b"hello".to_vec()), 5, Vec::new()).encode()),
    };
    vec![root.encode(), leaf.encode()]
}

fn unixfs_samples() -> Vec<Vec<u8>> {
    vec![
        UnixFsData::file(Some(b"hello world".to_vec()), 11, Vec::new()).encode(),
        UnixFsData::file(None, 1 << 40, vec![262_144, 262_144, 7]).encode(),
    ]
}

fn car_samples() -> Vec<Vec<u8>> {
    let blocks: Vec<(Cid, Vec<u8>)> = [b"one".to_vec(), b"two".to_vec(), Vec::new()]
        .into_iter()
        .filter_map(|d| Some((raw_cid(&d)?, d)))
        .collect();
    let roots: Vec<Cid> = blocks.iter().take(2).map(|(c, _)| c.clone()).collect();
    let mut car = encode_car_header(&roots);
    for (cid, data) in &blocks {
        car.extend_from_slice(&encode_car_section(cid, data));
    }
    vec![car]
}

/// dag-cbor: `{"a": [1, -2, "x", h'00ff', true, null, 1.5], "l": <link>}`.
fn dag_cbor_sample() -> Vec<u8> {
    let mut out = vec![0xa2, 0x61, b'a', 0x87, 0x01, 0x21, 0x61, b'x'];
    out.extend_from_slice(&[0x42, 0x00, 0xff, 0xf5, 0xf6]);
    out.extend_from_slice(&[0xfb, 0x3f, 0xf8, 0, 0, 0, 0, 0, 0]);
    out.extend_from_slice(&[0x61, b'l', 0xd8, 0x2a]);
    let link = raw_cid(b"x").map(|c| c.to_bytes()).unwrap_or_default();
    out.push(0x58);
    out.push(u8::try_from(link.len() + 1).unwrap_or(0));
    out.push(0);
    out.extend_from_slice(&link);
    out
}

fn dag_json_sample() -> Vec<u8> {
    let link = raw_cid(b"x").map(|c| c.to_string()).unwrap_or_default();
    format!(r#"{{"a":[1,-2,"x",{{"/":{{"bytes":"AP8"}}}},true,null],"l":{{"/":"{link}"}}}}"#)
        .into_bytes()
}

fn cid_text_samples() -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    if let Some(cid) = raw_cid(b"x") {
        out.push(cid.to_string().into_bytes());
    }
    out.push(b"QmPZ9gcCEpqKTo6aq61g2nXGUhM4iCL3ewB6LDXZCtioEB".to_vec());
    out
}

/// Transcode `data` as a block of `codec` (after computing its CID, so the
/// parser, not the hash check, sees the bytes).
fn transcode(codec: Multicodec, data: &[u8]) {
    if let Ok(cid) = Cid::compute_v1(codec, HashAlgorithm::Sha256, data) {
        let _ = verify_block(&cid, data);
        let _ = to_dag_json(&cid, data);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn mutated_dag_pb(bytes in one_mutated_binary(dag_pb_samples())) {
        if let Ok(node) = PbNode::decode(&bytes) {
            prop_assert_eq!(node.encode(), bytes.clone());
        }
        transcode(Multicodec::DagPb, &bytes);
    }

    #[test]
    fn mutated_unixfs(bytes in one_mutated_binary(unixfs_samples())) {
        if let Ok(value) = UnixFsData::decode(&bytes) {
            // What decodes re-encodes and decodes to the same value.
            prop_assert_eq!(UnixFsData::decode(&value.encode()).ok(), Some(value));
        }
    }

    #[test]
    fn mutated_car(bytes in one_mutated_binary(car_samples())) {
        let _ = parse_car(&bytes, 1 << 20, 64);
        let _ = decode_car_header(&bytes);
        if bytes.len() > 1 {
            let _ = decode_car_header(&bytes[1..]);
        }
    }

    #[test]
    fn mutated_dag_cbor(bytes in one_mutated_binary(vec![dag_cbor_sample()])) {
        transcode(Multicodec::DagCbor, &bytes);
    }

    #[test]
    fn mutated_dag_json(bytes in one_mutated_text(vec![dag_json_sample()])) {
        transcode(Multicodec::DagJson, &bytes);
    }

    #[test]
    fn mutated_cid_text(bytes in one_mutated_text(cid_text_samples())) {
        let text = String::from_utf8_lossy(&bytes);
        let _ = parse_cid(&text, "t");
        let _ = super::parse_cid(&format!("/ipfs/{text}"));
    }
}

#[test]
fn samples_are_valid() {
    for sample in dag_pb_samples() {
        assert!(PbNode::decode(&sample).is_ok());
    }
    for sample in unixfs_samples() {
        assert!(UnixFsData::decode(&sample).is_ok());
    }
    for sample in car_samples() {
        assert!(parse_car(&sample, 1 << 20, 64).is_ok());
    }
    let cbor = dag_cbor_sample();
    let cbor_cid = Cid::compute_v1(Multicodec::DagCbor, HashAlgorithm::Sha256, &cbor);
    assert!(cbor_cid.is_ok_and(|cid| to_dag_json(&cid, &cbor).is_ok()));
    let json = dag_json_sample();
    let json_cid = Cid::compute_v1(Multicodec::DagJson, HashAlgorithm::Sha256, &json);
    assert!(json_cid.is_ok_and(|cid| to_dag_json(&cid, &json).is_ok()));
    for text in cid_text_samples() {
        assert!(parse_cid(&String::from_utf8_lossy(&text), "t").is_ok());
    }
}

#[test]
fn deep_dag_cbor_is_refused_without_recursion() {
    // 100 000 nested one-element arrays.
    let mut bytes = vec![0x81; 100_000];
    bytes.push(0x00);
    let cid = Cid::compute_v1(Multicodec::DagCbor, HashAlgorithm::Sha256, &bytes);
    assert!(cid.is_ok_and(|cid| to_dag_json(&cid, &bytes).is_err()));
}
