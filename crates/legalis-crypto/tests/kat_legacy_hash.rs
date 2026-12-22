//! Known answers for the legacy digests and the reader-based digests.
//!
//! * MD5: RFC 1321, Appendix A.5 (the complete test suite).
//! * SHA-1: RFC 3174, section 7.3 (TEST1 to TEST4) and the empty string
//!   from FIPS 180-4's example set.
//! * RIPEMD-160: the test vectors published with the algorithm by
//!   Dobbertin, Bosselaers and Preneel (there is no RFC for RIPEMD-160).
//! * HASH160: RIPEMD-160(SHA-256(x)), the Bitcoin public-key hash; the
//!   value for the compressed public key of private key 1 is the one quoted
//!   in BIP-143 / the Bitcoin wiki (address 1BgGZ9tcN4rm9KBzDn7KprQz87SZ26SAMH).
//!
//! Every value was also recomputed with Python `hashlib` (md5, sha1,
//! ripemd160 through OpenSSL).

use legalis_crypto::HashAlgorithm;
use legalis_crypto::hash::legacy::{
    LegacyDigest, LegacyHashAlgorithm, LegacyHasher, digest_reader_multi, legacy_digest,
    legacy_digest_reader, legacy_hash160, legacy_md5, legacy_ripemd160, legacy_sha1,
};
use legalis_crypto::hash::{self, PrefixedDigest, digest_reader};

#[test]
fn md5_rfc1321_appendix_a5() {
    let cases: [(&[u8], &str); 7] = [
        (b"", "d41d8cd98f00b204e9800998ecf8427e"),
        (b"a", "0cc175b9c0f1b6a831c399e269772661"),
        (b"abc", "900150983cd24fb0d6963f7d28e17f72"),
        (b"message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
        (
            b"abcdefghijklmnopqrstuvwxyz",
            "c3fcd3d76192e4007dfb496cca67e13b",
        ),
        (
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
            "d174ab98d277d9f5a5611c2c9f419d9f",
        ),
        (
            b"12345678901234567890123456789012345678901234567890123456789012345678901234567890",
            "57edf4a22be3c955ac49da2e2107b67a",
        ),
    ];
    for (input, want) in cases {
        assert_eq!(legacy_md5(input).to_hex(), want);
        let d = legacy_digest(LegacyHashAlgorithm::Md5, input);
        assert_eq!(d.to_string(), format!("md5:{want}"));
        d.verify(input).unwrap();
    }
}

#[test]
fn sha1_rfc3174_section_7_3() {
    assert_eq!(
        legacy_sha1(b"").to_hex(),
        "da39a3ee5e6b4b0d3255bfef95601890afd80709"
    );
    assert_eq!(
        legacy_sha1(b"abc").to_hex(),
        "a9993e364706816aba3e25717850c26c9cd0d89d"
    );
    assert_eq!(
        legacy_sha1(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq").to_hex(),
        "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
    );
    // TEST3: one million 'a', fed in uneven pieces.
    let mut h = LegacyHasher::new(LegacyHashAlgorithm::Sha1);
    let block = vec![b'a'; 999];
    let mut fed = 0usize;
    while fed < 1_000_000 {
        let n = (1_000_000 - fed).min(block.len());
        h.update(&block[..n]);
        fed += n;
    }
    assert_eq!(
        h.finalize().to_string(),
        "sha1:34aa973cd4c4daa4f61eeb2bdbad27316534016f"
    );
    // TEST4: "01234567" * 80.
    let test4 = b"0123456701234567012345670123456701234567012345670123456701234567".repeat(10);
    assert_eq!(
        legacy_sha1(&test4).to_hex(),
        "dea356a2cddd90c7a7ecedc5ebb563934f460452"
    );
}

#[test]
fn ripemd160_published_vectors() {
    let cases: [(&[u8], &str); 8] = [
        (b"", "9c1185a5c5e9fc54612808977ee8f548b2258d31"),
        (b"a", "0bdc9d2d256b3ee9daae347be6f4dc835a467ffe"),
        (b"abc", "8eb208f7e05d987a9b044a8e98c6b087f15a0bfc"),
        (
            b"message digest",
            "5d0689ef49d2fae572b881b123a85ffa21595f36",
        ),
        (
            b"abcdefghijklmnopqrstuvwxyz",
            "f71c27109c692c1b56bbdceb5b9d2865b3708dbc",
        ),
        (
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
            "12a053384a9c0c88e405a06c27dcf49ada62eb2b",
        ),
        (
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
            "b0e20b6e3116640286ed3a87a5713079b21f5189",
        ),
        (
            b"12345678901234567890123456789012345678901234567890123456789012345678901234567890",
            "9b752e45573d4b39f4dbd3323cab82bf63326bfb",
        ),
    ];
    for (input, want) in cases {
        assert_eq!(legacy_ripemd160(input).to_hex(), want);
    }
    assert_eq!(
        legacy_ripemd160(&vec![b'a'; 1_000_000]).to_hex(),
        "52783243c1697bdbe16d37f97f68f08325dc1528"
    );
}

#[test]
fn hash160_of_the_generator_point() {
    // Compressed SEC1 encoding of secp256k1's generator (private key 1).
    let g = legalis_crypto::encoding::hex_decode(
        "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
    )
    .unwrap();
    assert_eq!(
        legacy_hash160(&g).to_hex(),
        "751e76e8199196d454941c45d1b3a323f1433bd6"
    );
}

#[test]
fn legacy_digest_text_is_strict_and_separate_from_secure_digests() {
    let d: LegacyDigest = "sha1:a9993e364706816aba3e25717850c26c9cd0d89d"
        .parse()
        .unwrap();
    assert_eq!(d.algorithm(), LegacyHashAlgorithm::Sha1);
    d.verify(b"abc").unwrap();
    assert!(d.verify(b"abd").unwrap_err().is_verification_failure());
    // Upper case, wrong length and unknown names are refused.
    assert!(
        "sha1:A9993E364706816ABA3E25717850C26C9CD0D89D"
            .parse::<LegacyDigest>()
            .is_err()
    );
    assert!("md5:00".parse::<LegacyDigest>().is_err());
    assert!(
        "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            .parse::<LegacyDigest>()
            .unwrap_err()
            .is_unsupported()
    );
    // ... and the secure types never accept a legacy name.
    for name in ["sha1", "md5", "ripemd160"] {
        assert!(name.parse::<HashAlgorithm>().is_err());
        let text = format!("{name}:{}", "00".repeat(20));
        assert!(text.parse::<PrefixedDigest>().is_err());
    }
    let json = serde_json::to_string(&d).unwrap();
    assert_eq!(json, "\"sha1:a9993e364706816aba3e25717850c26c9cd0d89d\"");
    let back: LegacyDigest = serde_json::from_str(&json).unwrap();
    assert_eq!(back, d);
}

/// A reader that hands out at most 7 bytes per call, to exercise the loop.
struct Trickle<'a>(&'a [u8]);

impl std::io::Read for Trickle<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.0.len().min(buf.len()).min(7);
        buf[..n].copy_from_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        Ok(n)
    }
}

/// A reader that fails after some bytes.
struct Broken(usize);

impl std::io::Read for Broken {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.0 == 0 {
            return Err(std::io::Error::other("disk gone"));
        }
        let n = self.0.min(buf.len());
        buf[..n].fill(0);
        self.0 -= n;
        Ok(n)
    }
}

#[test]
fn reader_digests_match_one_shot_for_every_algorithm() {
    let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    for alg in HashAlgorithm::ALL {
        let streamed = digest_reader(alg, &mut Trickle(&data)).unwrap();
        assert_eq!(streamed, hash::digest(alg, &data).unwrap(), "{alg}");
    }
    for &alg in LegacyHashAlgorithm::ALL {
        let streamed = legacy_digest_reader(alg, &mut Trickle(&data)).unwrap();
        assert_eq!(streamed, legacy_digest(alg, &data), "{alg}");
    }
    // One pass, several digests (forensic images: SHA-256 plus MD5/SHA-1).
    let (secure, legacy) = digest_reader_multi(
        &mut Trickle(&data),
        &[HashAlgorithm::Sha256, HashAlgorithm::Blake3],
        &[LegacyHashAlgorithm::Md5, LegacyHashAlgorithm::Sha1],
    )
    .unwrap();
    assert_eq!(secure.len(), 2);
    assert_eq!(legacy.len(), 2);
    assert_eq!(
        secure[0],
        hash::digest(HashAlgorithm::Sha256, &data).unwrap()
    );
    assert_eq!(legacy[1], legacy_digest(LegacyHashAlgorithm::Sha1, &data));
}

#[test]
fn reader_errors_are_typed() {
    let err = digest_reader(HashAlgorithm::Sha256, &mut Broken(100_000)).unwrap_err();
    assert!(err.is_io());
    let err = legacy_digest_reader(LegacyHashAlgorithm::Md5, &mut Broken(3)).unwrap_err();
    assert!(err.is_io());
    assert!(
        digest_reader_multi(&mut Trickle(b"x"), &[], &[])
            .unwrap_err()
            .is_malformed()
    );
}

#[test]
fn reader_digest_of_a_file_on_disk() {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    let data = vec![0x5au8; 3 * 1024 * 1024 + 17];
    std::io::Write::write_all(&mut file, &data).unwrap();
    let mut f = std::fs::File::open(file.path()).unwrap();
    let d = digest_reader(HashAlgorithm::Sha256, &mut f).unwrap();
    assert_eq!(d.as_bytes(), hash::sha256(&data).as_bytes());
}
