//! Known-answer tests from published vectors.
//!
//! * Addresses of private keys 1 and the web3.js documentation key.
//! * EIP-191: web3.js `eth.accounts.sign("Some data", key)` documentation
//!   example (message hash, r, s, v = 0x1c).
//! * RFC 6979 secp256k1 / SHA-256 vectors used by bitcoinjs-lib and
//!   python-ecdsa ("Satoshi Nakamoto", "Alan Turing", ...), low-S form.
//! * EIP-55 specification examples.
//!
//! All values were also cross-checked against an independent from-scratch
//! reference (Keccak-f, curve arithmetic, RFC 6979) before being recorded.

use super::*;
use crate::encoding::{hex_decode, hex_decode_array, hex_encode};
use crate::hash::sha256;
use crate::rand::DeterministicRng;

const WEB3_KEY: &str = "4c0883a69102937d6231471b5dbb6204fe5129617082792ae468d01a3f362318";
const N_MINUS_1: &str = "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140";
const N: &str = "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141";

fn key(hex: &str) -> Secp256k1SigningKey {
    let padded = format!("{hex:0>64}");
    Secp256k1SigningKey::from_bytes(&hex_decode_array::<32>(&padded).unwrap()).unwrap()
}

#[test]
fn addresses_of_known_keys() {
    assert_eq!(
        key("1").ethereum_address().to_string(),
        "0x7E5F4552091A69125d5DfCb7b8C2659029395Bdf"
    );
    assert_eq!(
        key(WEB3_KEY).ethereum_address().to_string(),
        "0x2c7536E3605D9C16a7a3D7b1898e529396a65c23"
    );
    let g = key("1").public_key();
    assert_eq!(
        hex_encode(&g.to_compressed()),
        "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
    );
    assert_eq!(
        Secp256k1PublicKey::from_sec1(&g.to_uncompressed()).unwrap(),
        g
    );
}

#[test]
fn eip191_web3_documentation_vector() {
    let k = key(WEB3_KEY);
    assert_eq!(
        hex_encode(&eip191_personal_digest(b"Some data")),
        "1da44b586eb0729ff70a73c326926f6ed5a25f5b056e7f47fbc6e58d86871655"
    );
    let sig = k.sign_eip191(b"Some data").unwrap();
    assert_eq!(
        hex_encode(&sig.to_ethereum_bytes()),
        "b91467e570a6466aa9e9876cbcd013baba02900b8979d43fe208a4a4f339f5fd\
         6007e74cd82e037b800186422fc2da167c747ef045e5d18a5f5d4300f8e1a029\
         1c"
    );
    assert_eq!(
        sig.recover_eip191_signer(b"Some data").unwrap(),
        k.ethereum_address()
    );
    // A different message recovers a different (unrelated) address.
    assert_ne!(
        sig.recover_eip191_signer(b"Some datA").unwrap(),
        k.ethereum_address()
    );
    // Further vectors from the independent reference.
    let hello = k.sign_eip191(b"hello").unwrap();
    assert_eq!(
        hex_encode(&hello.to_ethereum_bytes()),
        "a5d58782075bdf09490159d634d1aae66a8f6777c7247d2f233e9511cfd7c64c\
         34f288cdbcea5370e4863fdbe9f4d86654c2ba1d86589e9ebb64494c64900859\
         1b"
    );
    let empty = k.sign_eip191(b"").unwrap();
    assert_eq!(
        hex_encode(&empty.to_bytes()),
        "8a68b4e66cd2b575338e16069d7b65f6f67c7ceae8945dccf8cb7bdb06278d93\
         3dd9c888f3444ca4698464079a067ad3cfffe96d493b8ecf56885169d0fdfe7d\
         00"
    );
}

#[test]
fn rfc6979_bitcoin_vectors() {
    let cases: [(&str, &[u8], &str, &str, u8); 4] = [
        (
            "1",
            b"Satoshi Nakamoto",
            "934b1ea10a4b3c1757e2b0c017d0b6143ce3c9a7e6a4a49860d7a6ab210ee3d8",
            "2442ce9d2b916064108014783e923ec36b49743e2ffa1c4496f01a512aafd9e5",
            1,
        ),
        (
            "1",
            b"All those moments will be lost in time, like tears in rain. Time to die...",
            "8600dbd41e348fe5c9465ab92d23e3db8b98b873beecd930736488696438cb6b",
            "547fe64427496db33bf66019dacbf0039c04199abb0122918601db38a72cfc21",
            0,
        ),
        (
            N_MINUS_1,
            b"Satoshi Nakamoto",
            "fd567d121db66e382991534ada77a6bd3106f0a1098c231e47993447cd6af2d0",
            "6b39cd0eb1bc8603e159ef5c20a5c8ad685a45b06ce9bebed3f153d10d93bed5",
            0,
        ),
        (
            "f8b8af8ce3c7cca5e300d33939540c10d45ce001b8f252bfbc57ba0342904181",
            b"Alan Turing",
            "7063ae83e7f62bbb171798131b4a0564b956930092b33b07b395615d9ec7e15c",
            "58dfcc1e00a35e1572f366ffe34ba0fc47db1e7189759b9fb233c5b05ab388ea",
            0,
        ),
    ];
    for (sk, msg, r, s, recid) in cases {
        let k = key(sk);
        let h = sha256(msg).into_bytes();
        let sig = k.sign_prehash(&h).unwrap();
        assert_eq!(hex_encode(&sig.r()), r);
        assert_eq!(hex_encode(&sig.s()), s);
        assert_eq!(sig.recovery_id(), recid);
        k.public_key().verify_prehash(&h, &sig).unwrap();
        assert_eq!(sig.recover_prehash(&h).unwrap(), k.public_key());
        // Deterministic.
        assert_eq!(k.sign_prehash(&h).unwrap(), sig);
    }
}

fn high_s_variant(sig: &RecoverableSignature) -> [u8; 65] {
    // s' = n − s, recid parity flipped.
    let n = hex_decode_array::<32>(N).unwrap();
    let s = sig.s();
    let mut out = sig.to_bytes();
    let mut borrow = 0i16;
    for i in (0..32).rev() {
        let mut d = i16::from(n[i]) - i16::from(s[i]) - borrow;
        borrow = 0;
        if d < 0 {
            d += 256;
            borrow = 1;
        }
        out[32 + i] = d as u8;
    }
    out[64] ^= 1;
    out
}

#[test]
fn low_s_normalisation_keeps_recovery_correct() {
    // Over many signatures roughly half had high S before normalisation;
    // every recovery id must still recover the signer.
    let mut rng = DeterministicRng::from_seed([3u8; 32]);
    let mut parities = [0usize; 2];
    for i in 0..64u32 {
        let k = Secp256k1SigningKey::generate_with(&mut rng).unwrap();
        let h = sha256(&i.to_be_bytes()).into_bytes();
        let sig = k.sign_prehash(&h).unwrap();
        assert!(sig.s()[0] < 0x80, "low-S");
        parities[usize::from(sig.recovery_id() & 1)] += 1;
        assert_eq!(sig.recover_prehash(&h).unwrap(), k.public_key());
        // The high-S twin is rejected everywhere.
        let twin = high_s_variant(&sig);
        assert!(
            RecoverableSignature::from_bytes(&twin)
                .unwrap_err()
                .is_malformed()
        );
    }
    assert!(parities[0] > 10 && parities[1] > 10, "{parities:?}");
}

#[test]
fn tampering_and_malformed_inputs() {
    let k = key(WEB3_KEY);
    let h = sha256(b"m").into_bytes();
    let sig = k.sign_prehash(&h).unwrap();
    let other = sha256(b"n").into_bytes();
    assert!(
        k.public_key()
            .verify_prehash(&other, &sig)
            .unwrap_err()
            .is_verification_failure()
    );
    assert!(key("2").public_key().verify_prehash(&h, &sig).is_err());
    // Wrong recovery id recovers a different key or fails.
    let mut flipped = sig.to_bytes();
    flipped[64] ^= 1;
    let f = RecoverableSignature::from_bytes(&flipped).unwrap();
    assert!(
        f.recover_prehash(&h)
            .map_or(true, |pk| pk != k.public_key())
    );
    // Scalars: zero, n, recid out of range, Ethereum v.
    let mut b = sig.to_bytes();
    b[..32].fill(0);
    assert!(RecoverableSignature::from_bytes(&b).is_err());
    let mut b = sig.to_bytes();
    b[32..64].copy_from_slice(&hex_decode(N).unwrap());
    assert!(RecoverableSignature::from_bytes(&b).is_err());
    let mut b = sig.to_bytes();
    b[64] = 4;
    assert!(RecoverableSignature::from_bytes(&b).is_err());
    for v in [0u8, 1, 26, 29, 37] {
        let mut b = sig.to_ethereum_bytes();
        b[64] = v;
        assert!(
            RecoverableSignature::from_ethereum_bytes(&b).is_err(),
            "{v}"
        );
    }
    // Keys.
    assert!(Secp256k1SigningKey::from_bytes(&[0u8; 32]).is_err());
    assert!(Secp256k1SigningKey::from_bytes(&hex_decode_array::<32>(N).unwrap()).is_err());
    assert!(Secp256k1PublicKey::from_sec1(&[0u8; 33]).is_err());
    assert!(Secp256k1PublicKey::from_sec1(&k.public_key().to_compressed()[..32]).is_err());
    let mut off = k.public_key().to_uncompressed();
    off[64] ^= 1;
    assert!(Secp256k1PublicKey::from_sec1(&off).is_err());
    // Export round trip and Debug redaction.
    let exported = k.export_secret();
    assert_eq!(hex_encode(exported.expose()), WEB3_KEY);
    let dbg = format!("{k:?}");
    assert!(dbg.contains("0x2c7536E3605D9C16a7a3D7b1898e529396a65c23"));
    assert!(!dbg.contains("4c0883"));
}

#[test]
fn eip55_specification_examples() {
    for a in [
        "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed",
        "0xfB6916095ca1df60bB79Ce92cE3Ea74c37c5d359",
        "0xdbF03B407c01E7cD3CBea99509d93f8DDDC8C6FB",
        "0xD1220A0cf47c7B9Be7A2E6BA89F429762e7b9aDb",
    ] {
        let parsed: EthereumAddress = a.parse().unwrap();
        assert_eq!(parsed.to_string(), a);
        assert_eq!(a.to_lowercase().parse::<EthereumAddress>().unwrap(), parsed);
        let upper = format!("0x{}", a[2..].to_uppercase());
        assert_eq!(upper.parse::<EthereumAddress>().unwrap(), parsed);
        // Flip the case of one letter: checksum mismatch.
        let pos = a[2..].find(|c: char| c.is_ascii_alphabetic()).unwrap() + 2;
        let mut bad: Vec<char> = a.chars().collect();
        bad[pos] = if bad[pos].is_ascii_uppercase() {
            bad[pos].to_ascii_lowercase()
        } else {
            bad[pos].to_ascii_uppercase()
        };
        let bad: String = bad.into_iter().collect();
        assert!(
            bad.parse::<EthereumAddress>().unwrap_err().is_malformed(),
            "{bad}"
        );
        let json = serde_json::to_string(&parsed).unwrap();
        assert_eq!(json, format!("\"{a}\""));
        assert_eq!(
            serde_json::from_str::<EthereumAddress>(&json).unwrap(),
            parsed
        );
    }
    for bad in [
        "5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed",
        "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAe",
        "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAedd",
        "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAeg",
        "0X5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed",
    ] {
        assert!(bad.parse::<EthereumAddress>().is_err(), "{bad}");
    }
}
