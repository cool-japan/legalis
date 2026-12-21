//! Known-answer tests for the hash functions.
//!
//! * SHA-256 / SHA-512: FIPS 180-4 examples ("abc", the 448- and 896-bit
//!   messages, one million 'a').
//! * SHA3-256: FIPS 202 examples (same messages).
//! * Keccak-256: published Ethereum values.
//! * BLAKE3: the official test vectors (input byte i = i mod 251).
//!
//! All SHA-2 / SHA-3 values were also recomputed with Python `hashlib`.

use legalis_crypto::HashAlgorithm;
use legalis_crypto::hash::{self, Hasher, blake3, keccak256, sha3_256, sha256, sha512};

const M448: &[u8] = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
const M896: &[u8] = b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu";

fn million_a() -> Vec<u8> {
    vec![b'a'; 1_000_000]
}

#[test]
fn sha256_fips180_4() {
    assert_eq!(
        sha256(b"").to_hex(),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256(b"abc").to_hex(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256(M448).to_hex(),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
    assert_eq!(
        sha256(M896).to_hex(),
        "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1"
    );
    assert_eq!(
        sha256(&million_a()).to_hex(),
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
    );
}

#[test]
fn sha512_fips180_4() {
    assert_eq!(
        sha512(b"abc").to_hex(),
        "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
    );
    assert_eq!(
        sha512(M896).to_hex(),
        "8e959b75dae313da8cf4f72814fc143f8f7779c6eb9f7fa17299aeadb6889018501d289e4900f7e4331b99dec4b5433ac7d329eeb6dd26545e96e55b874be909"
    );
    assert_eq!(
        sha512(&million_a()).to_hex(),
        "e718483d0ce769644e2e42c7bc15b4638e1f98b13b2044285632a803afa973ebde0ff244877ea60a4cb0432ce577c31beb009c5c2c49aa2e4eadb217ad8cc09b"
    );
    assert_eq!(
        sha512(b"").to_hex(),
        "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e"
    );
}

#[test]
fn sha3_256_fips202() {
    assert_eq!(
        sha3_256(b"").to_hex(),
        "a7ffc6f8bf1ed76651c14756a061d662f580ff4de43b49fa82d80a4b80f8434a"
    );
    assert_eq!(
        sha3_256(b"abc").to_hex(),
        "3a985da74fe225b2045c172d6bd390bd855f086e3e9d525b46bfe24511431532"
    );
    assert_eq!(
        sha3_256(M448).to_hex(),
        "41c0dba2a9d6240849100376a8235e2c82e1b9998a999e21db32dd97496d3376"
    );
    assert_eq!(
        sha3_256(M896).to_hex(),
        "916f6061fe879741ca6469b43971dfdb28b1a32dc36cb3254e812be27aad1d18"
    );
    assert_eq!(
        sha3_256(&million_a()).to_hex(),
        "5c8875ae474a3634ba4fd55ec85bffd661f32aca75c6d699d0cdcb6c115891c1"
    );
}

#[test]
fn keccak256_ethereum_values() {
    assert_eq!(
        keccak256(b"").to_hex(),
        "c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470"
    );
    assert_eq!(
        keccak256(b"abc").to_hex(),
        "4e03657aea45a94fc7d47ba826c8d667c0d1e6e33a64a036ec44f58fa12d6c45"
    );
    assert_eq!(
        keccak256(b"hello world").to_hex(),
        "47173285a8d7341e5e972fc677286384f802f8ef42a5ec5f03bbfa254cb01fad"
    );
    // ERC-20 function selectors and the Transfer event topic.
    assert_eq!(
        &keccak256(b"transfer(address,uint256)").to_hex()[..8],
        "a9059cbb"
    );
    assert_eq!(&keccak256(b"balanceOf(address)").to_hex()[..8], "70a08231");
    assert_eq!(
        keccak256(b"Transfer(address,address,uint256)").to_hex(),
        "ddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef"
    );
    // Keccak-256 is not SHA3-256.
    assert_ne!(keccak256(b""), sha3_256(b""));
}

fn blake3_input(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 251) as u8).collect()
}

#[test]
fn blake3_official_vectors() {
    let cases: &[(usize, &str)] = &[
        (
            0,
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262",
        ),
        (
            1,
            "2d3adedff11b61f14c886e35afa036736dcd87a74d27b5c1510225d0f592e213",
        ),
        (
            1023,
            "10108970eeda3eb932baac1428c7a2163b0e924c9a9e25b35bba72b28f70bd11",
        ),
        (
            1024,
            "42214739f095a406f3fc83deb889744ac00df831c10daa55189b5d121c855af7",
        ),
        (
            1025,
            "d00278ae47eb27b34faecf67b4fe263f82d5412916c1ffd97c8cb7fb814b8444",
        ),
    ];
    for (n, expected) in cases {
        assert_eq!(blake3(&blake3_input(*n)).to_hex(), *expected, "len {n}");
    }
}

#[test]
fn tagged_digests_agree_with_one_shot_functions() {
    let data = b"legalis";
    let pairs: [(HashAlgorithm, Vec<u8>); 5] = [
        (HashAlgorithm::Sha256, sha256(data).as_bytes().to_vec()),
        (HashAlgorithm::Sha512, sha512(data).as_bytes().to_vec()),
        (HashAlgorithm::Sha3_256, sha3_256(data).as_bytes().to_vec()),
        (
            HashAlgorithm::Keccak256,
            keccak256(data).as_bytes().to_vec(),
        ),
        (HashAlgorithm::Blake3, blake3(data).as_bytes().to_vec()),
    ];
    for (alg, bytes) in pairs {
        let d = hash::digest(alg, data).unwrap();
        assert_eq!(d.as_bytes(), bytes.as_slice(), "{alg}");
        assert_eq!(d.algorithm(), alg);
    }
}

#[test]
fn io_write_streaming_on_large_input() {
    let data = million_a();
    for alg in HashAlgorithm::ALL {
        let mut h = Hasher::new(alg);
        let mut reader: &[u8] = &data;
        std::io::copy(&mut reader, &mut h).unwrap();
        assert_eq!(
            h.finalize().unwrap(),
            hash::digest(alg, &data).unwrap(),
            "{alg}"
        );
    }
}
