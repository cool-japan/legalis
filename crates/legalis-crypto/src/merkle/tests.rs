use super::*;
use crate::error::CryptoError;

const VECTORS: &str = include_str!("../../tests/data/merkle_rfc6962.txt");

/// The leaves used by the reference script: the eight certificate
/// transparency test inputs, then `leaf-<i>`.
fn leaf(i: usize) -> Vec<u8> {
    let ct: [&[u8]; 8] = [
        b"",
        b"\x00",
        b"\x10",
        b"\x20\x21",
        b"\x30\x31",
        b"\x40\x41\x42\x43",
        &[0x50, 0x51, 0x52, 0x53, 0x54, 0x55, 0x56, 0x57],
        &[
            0x60, 0x61, 0x62, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x6b, 0x6c, 0x6d,
            0x6e, 0x6f,
        ],
    ];
    ct.get(i)
        .map_or_else(|| format!("leaf-{i}").into_bytes(), |l| l.to_vec())
}

fn tree(n: usize) -> MerkleTree {
    let mut t = MerkleTree::new();
    for i in 0..n {
        t.push(&leaf(i));
    }
    t
}

fn path_of(field: Option<&str>) -> Vec<Digest<32>> {
    match field {
        None | Some("") => Vec::new(),
        Some(s) => s.split(',').map(|h| Digest::from_hex(h).unwrap()).collect(),
    }
}

/// Roots and proofs computed by an independent Python implementation of the
/// RFC 6962 recursive definitions: `tests/data/merkle_rfc6962.py` writes
/// `tests/data/merkle_rfc6962.txt`.
#[test]
fn matches_independent_reference() {
    let full = tree(64);
    let (mut roots, mut incl, mut cons) = (0, 0, 0);
    for line in VECTORS.lines() {
        let mut f = line.split(' ');
        match f.next() {
            Some("root") => {
                let n: u64 = f.next().unwrap().parse().unwrap();
                let root = Digest::from_hex(f.next().unwrap()).unwrap();
                assert_eq!(full.root_at(n).unwrap(), root, "root {n}");
                assert_eq!(tree(n as usize).root(), root, "incremental root {n}");
                roots += 1;
            }
            Some("incl") => {
                let n: u64 = f.next().unwrap().parse().unwrap();
                let m: u64 = f.next().unwrap().parse().unwrap();
                let path = path_of(f.next());
                let proof = full.inclusion_proof(m, n).unwrap();
                assert_eq!(proof.path(), path.as_slice(), "inclusion {m} in {n}");
                proof
                    .verify(&leaf_hash(&leaf(m as usize)), &full.root_at(n).unwrap())
                    .unwrap();
                incl += 1;
            }
            Some("cons") => {
                let m: u64 = f.next().unwrap().parse().unwrap();
                let n: u64 = f.next().unwrap().parse().unwrap();
                let path = path_of(f.next());
                let proof = full.consistency_proof(m, n).unwrap();
                assert_eq!(proof.path(), path.as_slice(), "consistency {m} -> {n}");
                proof
                    .verify(&full.root_at(m).unwrap(), &full.root_at(n).unwrap())
                    .unwrap();
                cons += 1;
            }
            other => panic!("unexpected line kind {other:?}"),
        }
    }
    assert_eq!((roots, incl, cons), (65, 140, 125));
}

#[test]
fn certificate_transparency_root_of_eight() {
    // Published root for the eight CT test leaves.
    assert_eq!(
        tree(8).root().to_hex(),
        "5dc9da79a70659a9ad559cb701ded9a2ab9d823aad2f4960cfe370eff4604328"
    );
    assert_eq!(
        MerkleTree::new().root().to_hex(),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

/// Every index of every tree up to 64 leaves: the proof verifies, and it
/// fails for any other leaf, index, size or root, and for any bit flip.
#[test]
fn exhaustive_inclusion_with_mutations() {
    let full = tree(64);
    for n in 1..=64u64 {
        let root = full.root_at(n).unwrap();
        for m in 0..n {
            let lh = leaf_hash(&leaf(m as usize));
            let proof = full.inclusion_proof(m, n).unwrap();
            verify_inclusion(&lh, m, n, proof.path(), &root).unwrap();

            let other_leaf = leaf_hash(b"not a leaf");
            assert!(verify_inclusion(&other_leaf, m, n, proof.path(), &root).is_err());
            if m + 1 < n {
                assert!(verify_inclusion(&lh, m + 1, n, proof.path(), &root).is_err());
            }
            // (The tree size is not checked by mutation: RFC 9162 paths can
            // legitimately verify under a neighbouring size whose hashing
            // directions coincide; the root is what binds the leaf.)
            for (i, _) in proof.path().iter().enumerate() {
                let mut bad = proof.path().to_vec();
                let mut bytes = *bad[i].as_bytes();
                bytes[i % 32] ^= 0x80;
                bad[i] = Digest::from_bytes(bytes);
                assert!(verify_inclusion(&lh, m, n, &bad, &root).is_err());
            }
            let mut longer = proof.path().to_vec();
            longer.push(root);
            assert!(verify_inclusion(&lh, m, n, &longer, &root).is_err());
            if !proof.path().is_empty() {
                let shorter = &proof.path()[..proof.path().len() - 1];
                assert!(verify_inclusion(&lh, m, n, shorter, &root).is_err());
            }
        }
    }
}

/// Every (old, new) pair up to 64 leaves.
#[test]
fn exhaustive_consistency_with_mutations() {
    let full = tree(64);
    for n in 1..=64u64 {
        let new_root = full.root_at(n).unwrap();
        for m in 0..=n {
            let old_root = full.root_at(m).unwrap();
            let proof = full.consistency_proof(m, n).unwrap();
            proof.verify(&old_root, &new_root).unwrap();

            if m > 0 && m < n {
                let wrong_old = full.root_at(m - 1).unwrap();
                assert!(verify_consistency(m, n, proof.path(), &wrong_old, &new_root).is_err());
                assert!(verify_consistency(m, n, proof.path(), &old_root, &old_root).is_err());
                assert!(verify_consistency(m, n, &[], &old_root, &new_root).is_err());
                for i in 0..proof.path().len() {
                    let mut bad = proof.path().to_vec();
                    let mut bytes = *bad[i].as_bytes();
                    bytes[0] ^= 1;
                    bad[i] = Digest::from_bytes(bytes);
                    assert!(verify_consistency(m, n, &bad, &old_root, &new_root).is_err());
                }
            }
        }
    }
}

#[test]
fn edge_cases_and_typed_errors() {
    let t = tree(5);
    assert!(t.inclusion_proof(5, 5).unwrap_err().is_malformed());
    assert!(t.inclusion_proof(0, 6).unwrap_err().is_malformed());
    assert!(t.consistency_proof(4, 3).unwrap_err().is_malformed());
    assert!(t.root_at(6).is_err());
    assert!(t.leaf_hash_at(5).is_err());
    assert_eq!(t.leaf_hash_at(4).unwrap(), leaf_hash(&leaf(4)));
    let root = t.root();
    assert!(matches!(
        verify_inclusion(&root, 3, 3, &[], &root),
        Err(CryptoError::Malformed { .. })
    ));
    // Equal sizes: empty proof, equal roots.
    verify_consistency(5, 5, &[], &root, &root).unwrap();
    assert!(verify_consistency(5, 5, &[root], &root, &root).is_err());
    // From the empty tree.
    verify_consistency(0, 5, &[], &empty_root(), &root).unwrap();
    assert!(verify_consistency(0, 5, &[], &root, &root).is_err());
    let too_long = vec![root; MAX_PROOF_LEN + 1];
    assert!(
        verify_inclusion(&root, 0, 5, &too_long, &root)
            .unwrap_err()
            .is_malformed()
    );
}

#[test]
fn reload_from_leaf_hashes_and_serde() {
    let t = tree(13);
    let hashes: Vec<_> = (0..13).map(|i| t.leaf_hash_at(i).unwrap()).collect();
    let reloaded = MerkleTree::from_leaf_hashes(hashes);
    assert_eq!(reloaded.root(), t.root());
    assert_eq!(reloaded.len(), 13);
    let proof = t.inclusion_proof(6, 13).unwrap();
    let json = serde_json::to_string(&proof).unwrap();
    assert!(json.starts_with("{\"leaf_index\":6,\"tree_size\":13,\"path\":[\""));
    let back: InclusionProof = serde_json::from_str(&json).unwrap();
    back.verify(&leaf_hash(&leaf(6)), &t.root()).unwrap();
}

#[test]
fn leaf_and_node_prefixes_are_distinct() {
    let a = leaf_hash(b"x");
    let b = leaf_hash(b"y");
    let node = node_hash(&a, &b);
    let mut concat = a.as_bytes().to_vec();
    concat.extend_from_slice(b.as_bytes());
    assert_ne!(node, leaf_hash(&concat));
}
