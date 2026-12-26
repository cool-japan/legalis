//! Digests that the generated contracts computed in an EVM, compared with
//! those of `legalis-crypto`, and what is refused.

use legalis_crypto::hash;
use serde_json::Value;

use crate::generate::tests::evm::assert_sources;
use crate::*;

fn solidity() -> ContractGenerator {
    ContractGenerator::new(TargetPlatform::Solidity)
}

fn hashing(hash_function: QuantumSafeHash, output_length: u32) -> QuantumSafeHashConfig {
    QuantumSafeHashConfig {
        hash_function,
        output_length,
        use_salt: false,
        rounds: None,
    }
}

/// `(data, digest in hexadecimal digits)`.
fn rows(results: &Value, name: &str) -> Vec<(Vec<u8>, String)> {
    let rows: Vec<_> = results[name]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let data = (0..row[0].as_u64().unwrap()).map(|i| (i % 251) as u8);
            let digest = row[1].as_str().unwrap().strip_prefix("0x").unwrap();
            (data.collect(), digest.to_string())
        })
        .collect();
    assert!(rows.len() > 20, "{name}");
    rows
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn contracts_compute_the_named_functions() {
    let results: Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/hash_evm.json")).unwrap();
    assert_sources(&results, 12);
    let mut salt = [0_u8; 32];
    salt[..2].copy_from_slice(&[0x11, 0x11]);
    for (mut data, digest) in rows(&results, "hash_sha3") {
        data.extend(salt);
        assert_eq!(digest, hash::sha3_256(&data).to_hex());
    }
    for (data, digest) in rows(&results, "hash_shake256") {
        let wanted = hash::shake256(&data, 256).unwrap();
        assert_eq!(digest, hex(&wanted));
    }
    for (data, digest) in rows(&results, "hash_blake3") {
        let wanted = hash::blake3_xof(&data, 131).unwrap();
        assert_eq!(digest, hex(&wanted));
    }
    for (data, digest) in rows(&results, "hash_sha3_rounds") {
        let mut wanted = hash::sha3_256(&data);
        for _ in 0..2 {
            wanted = hash::sha3_256(wanted.as_bytes());
        }
        assert_eq!(digest, wanted.to_hex());
    }
    let same = |name: &str, digest: fn(&[u8]) -> String| {
        for (data, computed) in rows(&results, name) {
            assert_eq!(computed, digest(&data), "{name}, {} bytes", data.len());
        }
    };
    same("hash_sha3_224", |data| hash::sha3_224(data).to_hex());
    same("hash_sha3_384", |data| hash::sha3_384(data).to_hex());
    same("hash_sha3_512", |data| hash::sha3_512(data).to_hex());
    same("hash_whirlpool", |data| hash::whirlpool(data).to_hex());
    same("hash_groestl_224", |data| hash::groestl224(data).to_hex());
    same("hash_groestl_256", |data| hash::groestl256(data).to_hex());
    same("hash_groestl_384", |data| hash::groestl384(data).to_hex());
    same("hash_groestl_512", |data| hash::groestl512(data).to_hex());
}

#[test]
fn lengths_that_a_function_does_not_have_are_refused() {
    let generate = |config: &QuantumSafeHashConfig| {
        solidity().generate_quantum_safe_hash_contract("Register", config)
    };
    for (function, bits) in [
        (QuantumSafeHash::Sha3, 128),
        (QuantumSafeHash::Sha3, 257),
        (QuantumSafeHash::Shake256, 216),
        (QuantumSafeHash::Shake256, 257),
        (QuantumSafeHash::Blake3, 0),
        (QuantumSafeHash::Blake3, 4104),
        (QuantumSafeHash::Whirlpool, 256),
        (QuantumSafeHash::Groestl, 160),
    ] {
        let error = generate(&hashing(function, bits)).unwrap_err();
        assert!(!error.is_unsupported(), "{error}");
    }
    let rounds = |rounds| QuantumSafeHashConfig {
        rounds: Some(rounds),
        ..hashing(QuantumSafeHash::Sha3, 256)
    };
    assert!(
        generate(&rounds(16))
            .unwrap()
            .source
            .contains("hashed 16 more times")
    );
    assert!(generate(&rounds(17)).is_err());
}

#[test]
fn keys_that_do_not_exist_are_refused() {
    let generate = |pattern, security_parameter, key_size| {
        solidity().generate_lattice_crypto_contract(
            "Vault",
            &LatticeCryptoConfig {
                pattern,
                key_size,
                kem_mode: true,
                security_parameter,
            },
        )
    };
    let kyber = generate(LatticeCryptoPattern::ModuleLwe, 192, 9472).unwrap();
    assert!(kyber.source.contains("ML-KEM-768"));
    assert!(generate(LatticeCryptoPattern::ModuleLwe, 192, 9473).is_err());
    assert!(generate(LatticeCryptoPattern::ModuleLwe, 200, 0).is_err());
    assert!(generate(LatticeCryptoPattern::RingLwe, 192, 0).is_err());
}

#[test]
fn other_platforms_are_unsupported() {
    let vyper = ContractGenerator::new(TargetPlatform::Vyper);
    for contract in [
        vyper.generate_lattice_crypto_contract("A", &LatticeCryptoConfig::default()),
        vyper.generate_qkd_contract("A", &QkdConfig::default()),
        vyper.generate_quantum_safe_hash_contract("A", &QuantumSafeHashConfig::default()),
    ] {
        assert!(contract.unwrap_err().is_unsupported());
    }
}
