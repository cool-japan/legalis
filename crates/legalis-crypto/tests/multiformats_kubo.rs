//! CIDs produced by a real IPFS node (kubo; see `tests/data/kubo_cids.sh`
//! for the commands and `tests/data/kubo_cids.txt` for the frozen output):
//! the crate must compute, parse, format and verify the same identifiers.

use legalis_crypto::HashAlgorithm;
use legalis_crypto::encoding::hex_decode;
use legalis_crypto::multiformats::{Cid, CidVersion, Multibase, Multicodec};

const KUBO: &str = include_str!("data/kubo_cids.txt");

fn hash_of(name: &str) -> HashAlgorithm {
    match name {
        "sha2-256" => HashAlgorithm::Sha256,
        "sha2-512" => HashAlgorithm::Sha512,
        "sha3-256" => HashAlgorithm::Sha3_256,
        "keccak-256" => HashAlgorithm::Keccak256,
        "blake3" => HashAlgorithm::Blake3,
        other => panic!("unexpected multihash {other}"),
    }
}

fn base_of(name: &str) -> Multibase {
    *Multibase::ALL
        .iter()
        .find(|b| b.name() == name)
        .unwrap_or_else(|| panic!("unexpected base {name}"))
}

#[test]
fn kubo_cids_match() {
    let mut kinds = std::collections::BTreeMap::new();
    for line in KUBO.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split('\t').collect();
        *kinds.entry(f[0]).or_insert(0) += 1;
        match f[0] {
            "block" => {
                let content = hex_decode(f[2]).unwrap();
                let codec = Multicodec::from_name(f[3]).unwrap();
                let cid = Cid::compute_v1(codec, hash_of(f[4]), &content).unwrap();
                assert_eq!(cid.to_string(), f[5], "{line}");
                let parsed: Cid = f[5].parse().unwrap();
                assert_eq!(parsed, cid);
                parsed.verify(&content).unwrap();
                let mut tampered = content.clone();
                tampered.push(0);
                assert!(parsed.verify(&tampered).is_err());
            }
            "dagpb" => {
                let node = hex_decode(f[2]).unwrap();
                let v0 = Cid::compute_v0(&node).unwrap();
                assert_eq!(v0.version(), CidVersion::V0);
                assert_eq!(v0.to_string(), f[3]);
                assert_eq!(f[3].parse::<Cid>().unwrap(), v0);
                assert_eq!(v0.to_v1().to_string(), f[4]);
                f[4].parse::<Cid>().unwrap().verify(&node).unwrap();
            }
            "rawleaf" => {
                // `ipfs add --raw-leaves` of a one-block file is the raw CID
                // of its bytes.
                let cid = Cid::compute_v1(Multicodec::Raw, HashAlgorithm::Sha256, b"hello world\n")
                    .unwrap();
                assert_eq!(cid.to_string(), f[2]);
            }
            "format" => {
                let cid: Cid = f[1].parse().unwrap();
                let base = base_of(f[2]);
                assert_eq!(cid.to_string_of_base(base).unwrap(), f[3], "{line}");
                assert_eq!(f[3].parse::<Cid>().unwrap(), cid);
            }
            other => panic!("unknown line kind {other}"),
        }
    }
    assert_eq!(kinds.len(), 4, "{kinds:?}");
    assert!(kinds["block"] >= 13 && kinds["format"] >= 9, "{kinds:?}");
}

/// Regenerates the CIDs with a live kubo container (`docker` on PATH) and
/// compares them with the frozen file.
#[test]
#[ignore = "needs docker and the ipfs/kubo image"]
fn live_kubo_matches_frozen_cids() {
    use std::process::Command;
    if Command::new("docker").arg("version").output().is_err() {
        eprintln!("docker not on PATH: skipped");
        return;
    }
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/kubo_cids.sh");
    let out = Command::new("sh").arg(script).output().unwrap();
    if !out.status.success() {
        eprintln!(
            "kubo container unavailable: skipped ({})",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    let live = String::from_utf8(out.stdout).unwrap();
    let body = |t: &str| {
        t.lines()
            .filter(|l| !l.starts_with('#'))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(body(&live), body(KUBO));
}
