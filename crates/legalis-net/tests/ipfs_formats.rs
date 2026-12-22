//! IPFS formats against output of Kubo 0.43.2 (see tests/data/ipfs/SOURCE.txt):
//! the importer's CIDs, CAR archives, dag-pb / UnixFS nodes and dag-json.
#![cfg(feature = "ipfs")]

use legalis_crypto::HashAlgorithm;
use legalis_crypto::multiformats::CidVersion;
use legalis_net::NetError;
use legalis_net::ipfs::{
    AddOptions, IpfsError, PbNode, UnixFsData, UnixFsImporter, UnixFsType, block_to_dag_json,
    compute_cid, decode_car_header, encode_car_header, encode_car_section, parse_car, parse_cid,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn pattern(n: usize) -> Vec<u8> {
    (0..n).map(|i| ((i * 31 + 7) % 251) as u8).collect()
}

#[derive(Clone, Copy)]
enum Opt {
    V1,
    RawLeaves(bool),
    Chunk(usize),
    Hash(HashAlgorithm),
}

fn options(opts: &[Opt]) -> Result<AddOptions, NetError> {
    let mut options = AddOptions::new();
    for opt in opts {
        options = match *opt {
            Opt::V1 => options.cid_version(CidVersion::V1),
            Opt::RawLeaves(raw) => options.raw_leaves(raw),
            Opt::Chunk(size) => options.chunk_size(size)?,
            Opt::Hash(hash) => options.hash(hash),
        };
    }
    Ok(options)
}

const SHA3: HashAlgorithm = HashAlgorithm::Sha3_256;
const BLAKE3: HashAlgorithm = HashAlgorithm::Blake3;

/// (input length, options, CID printed by `ipfs add -Q --only-hash`).
const KUBO_VECTORS: &[(usize, &[Opt], &str)] = &[
    (0, &[], "QmbFMke1KXqnYyBBWxB74N4c5SBnJMVAiMNRcGu6x1AwQH"),
    (
        0,
        &[Opt::V1],
        "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
    ),
    (
        0,
        &[Opt::RawLeaves(true)],
        "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
    ),
    (
        0,
        &[Opt::V1, Opt::RawLeaves(false)],
        "bafybeif7ztnhq65lumvvtr4ekcwd2ifwgm3awq4zfr3srh462rwyinlb4y",
    ),
    (
        0,
        &[Opt::V1, Opt::Hash(SHA3), Opt::Chunk(1024)],
        "bafkrmifh77dprpy625tfdqkhk2qgdvtc6wap6tpehne7vawybjfyb6cdji",
    ),
    (
        0,
        &[Opt::V1, Opt::Hash(BLAKE3)],
        "bafkr4ifpcne3t5pzugtkaqcn5i3nzskjtpfslsnnyejlpte2spfoihzsmi",
    ),
    (1000, &[], "Qmeg4t1d1Smno7xVHW3AWmtmjU3ouXvCiLegmHdQztLGmY"),
    (
        1000,
        &[Opt::V1],
        "bafkreiaaqve5st5hdz5ausb5qq4a2bnjeoslddtzxipyvdo2zerzk3js54",
    ),
    (
        1000,
        &[Opt::V1, Opt::RawLeaves(false)],
        "bafybeihswrns4sxj5lfqz6r3hvelsiflro7jmsys5goih5lcn62aclqqxm",
    ),
    (
        1000,
        &[Opt::V1, Opt::Hash(SHA3), Opt::Chunk(1024)],
        "bafkrmidu4mhjn55z3tlbjwl4kjbi3njctq2h46gfqljw6hvh2hxtkwo4v4",
    ),
    (
        1000,
        &[Opt::V1, Opt::Hash(BLAKE3)],
        "bafkr4if6wfwepagoxbgoy3htiscowkanrv72vjmxbwrjwkvpbc6c57oxsu",
    ),
    (
        262_145,
        &[],
        "QmP8yTqWQcb3qVoBcdE4pTUzxh9kazndg5ELrbXBmdj17M",
    ),
    (
        262_145,
        &[Opt::V1],
        "bafybeich6cqd6yabw3cku6edwmz4rvwe275nx2l6ootvc2bpbt5bdvarua",
    ),
    (
        262_145,
        &[Opt::RawLeaves(true)],
        "QmTBUU2vD5aadLAHYu6Am4HXA4WguMin8URi83dNoZkkkX",
    ),
    (
        262_145,
        &[Opt::V1, Opt::RawLeaves(false)],
        "bafybeicc3wze2dhix6s4s2d7tns24dkrnjbso5oxcheiobndssqv54rfga",
    ),
    (
        262_145,
        &[Opt::Chunk(1024)],
        "QmNRbM69eRYQWdWMCGq6vvh1BMFwZfLD27DnosWNpMC7W6",
    ),
    (
        262_145,
        &[Opt::Chunk(1024), Opt::V1],
        "bafybeiesr5ib3d55echm6r6d6je76liqhedufsycivvay7nrpn6sufhidq",
    ),
    (
        262_145,
        &[Opt::V1, Opt::Hash(SHA3), Opt::Chunk(1024)],
        "bafybmiad7dlmccx7dadj3dp5ney6cpicsaiejrt2uksbfnawb3isnqgr2u",
    ),
    (
        262_145,
        &[Opt::V1, Opt::Hash(BLAKE3)],
        "bafyb4ihgcfaqoeea734tb5t6rg6ctjlpaagkop4pjfbswdidby26e5vd3y",
    ),
    (
        178_181,
        &[],
        "QmUFEyWx67eLpdgMs97inm7erNjc1UAbQ7F6qDJj1qnkUF",
    ),
    (
        178_181,
        &[Opt::V1, Opt::RawLeaves(false)],
        "bafybeicxynqyzndphmouo4kjlc7wjnmnsvaiegolzkh77walgv4cxggqia",
    ),
    // 175 chunks of 1 KiB: two levels of the balanced layout.
    (
        178_181,
        &[Opt::Chunk(1024)],
        "QmddJq4CNenoj1uqb2tw2xREBVCv9cyJwu75VaxWFRcTyv",
    ),
    (
        178_181,
        &[Opt::Chunk(1024), Opt::V1],
        "bafybeiesjbaamvaferlcsx3cinb3eq56i7jqp75kg477uuwqip4vfztqoe",
    ),
    (
        178_181,
        &[Opt::V1, Opt::Hash(SHA3), Opt::Chunk(1024)],
        "bafybmientemtyf5eghdm55g7nn47srg43sgzxxzgd5m35tahhwglawjyce",
    ),
    (12, &[], "QmT78zSuBmuS4z925WZfrqQ1qHaJ56DQaTfyMUF7F8ff5o"),
];

#[test]
fn importer_matches_kubo() -> TestResult {
    for (len, opts, expected) in KUBO_VECTORS {
        let data = if *len == 12 {
            b"hello world\n".to_vec()
        } else {
            pattern(*len)
        };
        let options = options(opts)?;
        let cid = compute_cid(&data, &options)?;
        assert_eq!(cid.to_string(), *expected, "length {len}");
        // Any split of the input gives the same root.
        let mut importer = UnixFsImporter::new(&options)?;
        for piece in data.chunks(777) {
            importer.push(piece)?;
        }
        assert_eq!(importer.finish()?.root.to_string(), *expected);
    }
    Ok(())
}

#[test]
fn cidv0_with_another_hash_is_refused() {
    let options = AddOptions::new().hash(HashAlgorithm::Sha3_256);
    assert!(matches!(
        compute_cid(b"x", &options),
        Err(NetError::InvalidRequest { .. })
    ));
}

#[test]
fn kubo_car_files_parse_verify_and_reencode() -> TestResult {
    for (file, root) in [
        (
            "small-size256.car",
            "Qmf3BVyw4ba3GWnKy2w3GJYgbi3LB2tKedf4P8nck8KH8T",
        ),
        (
            "small-size256-v1.car",
            "bafybeiadr4jfe643eksvtddjovlx64x2egq7n4pf6dyptpsbsqcewsjdke",
        ),
    ] {
        let bytes = std::fs::read(format!(
            "{}/tests/data/ipfs/{file}",
            env!("CARGO_MANIFEST_DIR")
        ))?;
        let car = parse_car(&bytes, 1 << 20, 100)?;
        assert_eq!(car.roots, vec![parse_cid(root)?]);
        assert_eq!(car.blocks.len(), 5, "{file}: root and four leaves");
        let mut again = encode_car_header(&car.roots);
        for (cid, data) in &car.blocks {
            again.extend_from_slice(&encode_car_section(cid, data));
        }
        assert_eq!(again, bytes, "{file} re-encodes byte-identically");
        // The importer produces the same blocks in the same (DFS) order.
        let options = if file.contains("v1") {
            AddOptions::new()
                .cid_version(CidVersion::V1)
                .chunk_size(256)?
        } else {
            AddOptions::new().chunk_size(256)?
        };
        let mut importer = UnixFsImporter::new(&options)?.collect_blocks();
        importer.push(&pattern(1000))?;
        let imported = importer.finish()?;
        let mut ours: Vec<_> = imported
            .blocks
            .iter()
            .map(|b| (b.cid.clone(), b.data.clone()))
            .collect();
        ours.rotate_right(1); // root first, as in a DFS export
        assert_eq!(ours, car.blocks);
        // A flipped byte in any block is caught.
        let mut bad = bytes.clone();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        let error = parse_car(&bad, 1 << 20, 100).err();
        assert!(
            matches!(
                error.as_ref().and_then(NetError::as_ipfs),
                Some(IpfsError::CidMismatch { .. })
            ),
            "{error:?}"
        );
        // Truncation is caught.
        assert!(parse_car(&bytes[..bytes.len() - 3], 1 << 20, 100).is_err());
        // Limits.
        assert!(parse_car(&bytes, 1 << 20, 4).is_err());
        assert!(parse_car(&bytes, 100, 100).is_err());
    }
    Ok(())
}

#[test]
fn car_header_is_strict() -> TestResult {
    let root = parse_cid("bafkreifjjcie6lypi6ny7amxnfftagclbuxndqonfipmb64f2km2devei4")?;
    let encoded = encode_car_header(std::slice::from_ref(&root));
    let header = &encoded[1..];
    assert_eq!(decode_car_header(header)?, vec![root]);
    // Keys in another order.
    let mut swapped = header.to_vec();
    if let Some(pos) = swapped.windows(5).position(|w| w == b"roots") {
        swapped[pos] = b'R';
    }
    assert!(decode_car_header(&swapped).is_err());
    // Version 2.
    let mut v2 = header.to_vec();
    if let Some(last) = v2.last_mut() {
        *last = 0x02;
    }
    assert!(decode_car_header(&v2).is_err());
    Ok(())
}

#[test]
fn dag_pb_and_unixfs_match_kubo() -> TestResult {
    let dir = format!("{}/tests/data/ipfs", env!("CARGO_MANIFEST_DIR"));
    let block = std::fs::read(format!("{dir}/small-root.dag-pb"))?;
    let cid = parse_cid("bafybeih4dqkvucttuvkv2fzkrrha22ejg3gj7ldshnozsanjsha7w252nm")?;
    let node = PbNode::decode(&block)?;
    assert_eq!(node.encode(), block, "dag-pb re-encodes byte-identically");
    assert_eq!(node.links.len(), 4);
    assert_eq!(node.links[3].tsize, Some(243));
    let data = UnixFsData::decode(node.data.as_deref().unwrap_or_default())?;
    assert_eq!(data.kind, UnixFsType::File);
    assert_eq!(data.filesize, Some(1000));
    assert_eq!(data.blocksizes, vec![256, 256, 256, 232]);
    assert_eq!(data.encode(), node.data.unwrap_or_default());
    let json = std::fs::read_to_string(format!("{dir}/small-root.dag-json"))?;
    assert_eq!(block_to_dag_json(&cid, &block)?, json);
    Ok(())
}

#[test]
fn dag_cbor_transcodes_like_kubo() -> TestResult {
    let dir = format!("{}/tests/data/ipfs", env!("CARGO_MANIFEST_DIR"));
    let block = std::fs::read(format!("{dir}/doc.dag-cbor"))?;
    let json = std::fs::read_to_string(format!("{dir}/doc.dag-json"))?;
    let cid = parse_cid("bafyreie4ydb4jv3fh32g6nnpk4gza7rk4oqk5onpaorxsqjq4hz24yluka")?;
    assert_eq!(block_to_dag_json(&cid, &block)?, json);
    // The block must match its CID.
    let mut bad = block.clone();
    bad[1] ^= 1;
    assert!(block_to_dag_json(&cid, &bad).is_err());
    Ok(())
}

#[test]
fn unverifiable_hashes_are_typed() {
    // blake2b-256 (0xb220), which this crate does not provide (Kubo:
    // `ipfs add --cid-version=1 --hash=blake2b-256` of "hello world\n").
    let error = parse_cid("bafk2bzaceddrwbp5duohx57jfd7rrzmnwumt5eywifwme25jzsijjwua24ar4").err();
    assert!(
        matches!(
            error.as_ref().and_then(NetError::as_ipfs),
            Some(IpfsError::Unverifiable { .. })
        ),
        "{error:?}"
    );
    let error = parse_cid("not a cid").err();
    assert!(
        matches!(
            error.as_ref().and_then(NetError::as_ipfs),
            Some(IpfsError::Malformed { .. })
        ),
        "{error:?}"
    );
}
