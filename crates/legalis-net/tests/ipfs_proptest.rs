//! Property tests of the IPFS parsers: arbitrary input never panics, and
//! what is encoded decodes to the same value.
#![cfg(feature = "ipfs")]

use legalis_crypto::HashAlgorithm;
use legalis_crypto::multiformats::{Cid, CidVersion, Multicodec};
use legalis_net::ipfs::{
    AddOptions, PbLink, PbNode, UnixFsData, UnixFsImporter, block_to_dag_json, compute_cid,
    decode_car_header, encode_car_header, encode_car_section, parse_car,
};
use proptest::prelude::*;

fn cid_of(data: &[u8]) -> Option<Cid> {
    Cid::compute_v1(Multicodec::Raw, HashAlgorithm::Sha256, data).ok()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn dag_pb_arbitrary_bytes(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
        if let Ok(node) = PbNode::decode(&bytes) {
            // Strict decoding means canonical: re-encoding gives the input.
            prop_assert_eq!(node.encode(), bytes);
        }
    }

    #[test]
    fn dag_pb_round_trip(
        data in proptest::option::of(proptest::collection::vec(any::<u8>(), 0..64)),
        links in proptest::collection::vec(
            (proptest::collection::vec(any::<u8>(), 0..16), proptest::option::of("[a-z]{0,8}"), proptest::option::of(any::<u64>())),
            0..8,
        ),
    ) {
        let node = PbNode {
            links: links
                .iter()
                .filter_map(|(seed, name, tsize)| Some(PbLink { hash: cid_of(seed)?, name: name.clone(), tsize: *tsize }))
                .collect(),
            data,
        };
        let encoded = node.encode();
        prop_assert_eq!(PbNode::decode(&encoded).ok(), Some(node));
    }

    #[test]
    fn unixfs_arbitrary_bytes(bytes in proptest::collection::vec(any::<u8>(), 0..256)) {
        let _ = UnixFsData::decode(&bytes);
    }

    #[test]
    fn unixfs_round_trip(
        data in proptest::option::of(proptest::collection::vec(any::<u8>(), 0..64)),
        filesize in any::<u64>(),
        blocksizes in proptest::collection::vec(any::<u64>(), 0..16),
    ) {
        let value = UnixFsData::file(data, filesize, blocksizes);
        prop_assert_eq!(UnixFsData::decode(&value.encode()).ok(), Some(value));
    }

    #[test]
    fn car_arbitrary_bytes(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
        let _ = decode_car_header(&bytes);
        let _ = parse_car(&bytes, 1 << 20, 64);
    }

    #[test]
    fn car_round_trip(blocks in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..64), 0..8)) {
        let pairs: Vec<(Cid, Vec<u8>)> = blocks.iter().filter_map(|b| Some((cid_of(b)?, b.clone()))).collect();
        let roots: Vec<Cid> = pairs.iter().take(1).map(|(c, _)| c.clone()).collect();
        let mut bytes = encode_car_header(&roots);
        for (cid, data) in &pairs {
            bytes.extend_from_slice(&encode_car_section(cid, data));
        }
        let parsed = parse_car(&bytes, 1 << 20, 64);
        prop_assert!(parsed.is_ok());
        if let Ok(parsed) = parsed {
            prop_assert_eq!(parsed.roots, roots);
            prop_assert_eq!(parsed.blocks, pairs);
        }
    }

    #[test]
    fn dag_cbor_arbitrary_bytes(bytes in proptest::collection::vec(any::<u8>(), 0..256)) {
        if let Ok(cid) = Cid::compute_v1(Multicodec::DagCbor, HashAlgorithm::Sha256, &bytes)
            && let Ok(json) = block_to_dag_json(&cid, &bytes)
        {
            prop_assert!(serde_json::from_str::<serde_json::Value>(&json).is_ok(), "{}", json);
        }
    }

    #[test]
    fn dag_json_arbitrary_text(text in "[\\[\\]{}\":/,a-z0-9 ]{0,256}") {
        let bytes = text.as_bytes();
        if let Ok(cid) = Cid::compute_v1(Multicodec::DagJson, HashAlgorithm::Sha256, bytes)
            && let Ok(json) = block_to_dag_json(&cid, bytes)
        {
            prop_assert_eq!(json.as_bytes(), bytes);
        }
    }

    #[test]
    fn dag_json_arbitrary_bytes(bytes in proptest::collection::vec(any::<u8>(), 0..256)) {
        if let Ok(cid) = Cid::compute_v1(Multicodec::DagJson, HashAlgorithm::Sha256, &bytes) {
            let _ = block_to_dag_json(&cid, &bytes);
        }
    }

    #[test]
    fn importer_is_split_invariant(
        data in proptest::collection::vec(any::<u8>(), 0..5000),
        chunk in 1usize..700,
        split in 1usize..900,
        v1 in any::<bool>(),
    ) {
        let mut options = AddOptions::new().chunk_size(chunk).map_err(|e| TestCaseError::fail(e.to_string()))?;
        if v1 {
            options = options.cid_version(CidVersion::V1);
        }
        let whole = compute_cid(&data, &options).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let mut importer = UnixFsImporter::new(&options).map_err(|e| TestCaseError::fail(e.to_string()))?;
        for piece in data.chunks(split) {
            importer.push(piece).map_err(|e| TestCaseError::fail(e.to_string()))?;
        }
        let imported = importer.finish().map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(imported.root, whole);
        prop_assert_eq!(imported.file_size, data.len() as u64);
    }
}
