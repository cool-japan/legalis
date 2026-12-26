use proptest::prelude::*;
use serde_json::{Value, json};

use super::{Groth16VerifyingKey, PlonkVerifyingKey, groth16_verifier, plonk_verifier};
use crate::generate::tests::contracts::{KEY, plonk_key};

fn key() -> Value {
    serde_json::from_str(KEY).unwrap()
}

fn refusal(key: &Value) -> String {
    Groth16VerifyingKey::from_snarkjs(&key.to_string())
        .unwrap_err()
        .to_string()
}

#[test]
fn a_key_of_snarkjs_makes_a_verifier() {
    let key = Groth16VerifyingKey::from_snarkjs(KEY).unwrap();
    assert_eq!(key.public_inputs(), 5);
    let source = groth16_verifier("Verifier", &key).unwrap().source;
    assert!(source.contains("publicInputs.length != 5"));
    // The EVM takes the imaginary part first; snarkjs writes it second.
    let json = self::key();
    let part = |i: usize| json["vk_beta_2"][0][i].as_str().unwrap().to_string();
    assert!(source.contains(&format!("BETA_X1 = {};", part(1))));
    assert!(source.contains(&format!("BETA_X0 = {};", part(0))));
    // A precompiled contract that fails takes the gas it was given.
    assert!(!source.contains("gas()"));
    for (name, gas, precompile) in [
        ("ADD_GAS", 1_000, "0x06"),
        ("MUL_GAS", 12_000, "0x07"),
        ("PAIRING_GAS", 362_000, "0x08"),
    ] {
        assert!(source.contains(&format!("uint256 private constant {name} = {gas};")));
        assert!(source.contains(&format!("staticcall({name}, {precompile},")));
    }
}

#[test]
fn keys_that_would_accept_forgeries_are_refused() {
    let mut same = key();
    same["vk_delta_2"] = same["vk_gamma_2"].clone();
    assert!(refusal(&same).contains("forge"), "{}", refusal(&same));
    let mut unbound = key();
    unbound["IC"][2] = json!(["0", "1", "0"]);
    assert!(refusal(&unbound).contains("do not bind public input 1"));
    for name in ["vk_alpha_1", "vk_beta_2", "vk_gamma_2", "vk_delta_2"] {
        let mut infinite = key();
        infinite[name] = if name == "vk_alpha_1" {
            json!(["0", "1", "0"])
        } else {
            json!([["0", "0"], ["1", "0"], ["0", "0"]])
        };
        assert!(refusal(&infinite).contains("infinity"), "{name}");
    }
}

#[test]
fn malformed_keys_are_refused() {
    let p = "21888242871839275222246405745257275088696311157297823662689037894645226208583";
    let change = |edit: &dyn Fn(&mut Value)| {
        let mut key = key();
        edit(&mut key);
        refusal(&key)
    };
    assert!(change(&|k| k["protocol"] = json!("plonk")).contains("groth16"));
    assert!(change(&|k| k["curve"] = json!("bls12381")).contains("bn128"));
    assert!(change(&|k| k["nPublic"] = json!(4)).contains("nPublic"));
    assert!(change(&|k| k["nPublic"] = json!(u64::MAX)).contains("nPublic"));
    assert!(change(&|k| k["vk_alpha_1"][0] = json!(p)).contains("outside the field"));
    assert!(change(&|k| k["vk_alpha_1"][0] = json!("1; }")).contains("not a decimal"));
    assert!(change(&|k| k["vk_alpha_1"][0] = json!("")).contains("not a decimal"));
    assert!(change(&|k| k["vk_alpha_1"][0] = json!("5")).contains("not on the curve"));
    assert!(change(&|k| k["vk_beta_2"][1][1] = json!("5")).contains("not on the curve"));
    assert!(change(&|k| k["vk_alpha_1"][2] = json!("2")).contains("affine"));
    for text in ["", "{}", "[]", "null", "{\"protocol\":\"groth16\"}"] {
        assert!(Groth16VerifyingKey::from_snarkjs(text).is_err());
    }
    let mut many = key();
    many["IC"] = json!(vec![many["IC"][0].clone(); 258]);
    many["nPublic"] = json!(257);
    assert!(refusal(&many).contains("more than 256"));
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        rng_seed: proptest::test_runner::RngSeed::Fixed(17),
        ..ProptestConfig::default()
    })]

    /// Changing one byte of the key never panics, and a changed digit of a
    /// coordinate leaves its curve.
    #[test]
    fn mutated_keys_do_not_panic(at in 0..KEY.len(), byte in 0x20_u8..0x7f) {
        let mut bytes = KEY.as_bytes().to_vec();
        let changed = bytes[at] != byte;
        let digits = bytes[at].is_ascii_digit() && byte.is_ascii_digit();
        bytes[at] = byte;
        let text = String::from_utf8(bytes).unwrap();
        let parsed = Groth16VerifyingKey::from_snarkjs(&text);
        let original = Groth16VerifyingKey::from_snarkjs(KEY).unwrap();
        if changed && digits && let Ok(parsed) = parsed {
            // Fields that are not part of the key, such as vk_alphabeta_12.
            prop_assert_eq!(parsed, original);
        }
    }
}

/// What the message of a changed PLONK key says.
fn plonk_refusal(edit: impl Fn(&mut Value)) -> String {
    let mut key = serde_json::from_str(&plonk_key("small")).unwrap();
    edit(&mut key);
    PlonkVerifyingKey::from_snarkjs(&key.to_string())
        .unwrap_err()
        .to_string()
}

/// 0.1.6 wrote a contract that accepted what was not a proof, and then an
/// error took its place.
#[test]
fn a_plonk_key_of_snarkjs_makes_a_verifier() {
    for (circuit, inputs) in [("small", 3), ("tiny", 1), ("statute", 4)] {
        let key = PlonkVerifyingKey::from_snarkjs(&plonk_key(circuit)).unwrap();
        assert_eq!(key.public_inputs(), inputs);
        let source = plonk_verifier("Verifier", &key).unwrap().source;
        assert!(source.contains(&format!(
            "verifyProof(uint256[24] calldata proof, uint256[{inputs}] calldata publicInputs)"
        )));
        let json: Value = serde_json::from_str(&plonk_key(circuit)).unwrap();
        for (name, field) in [("QM_X", "Qm"), ("S3_X", "S3")] {
            let x = json[field][0].as_str().unwrap();
            assert!(source.contains(&format!("{name} = {x};")));
        }
        assert!(plonk_verifier("V { } contract W", &key).is_err());
    }
}

#[test]
fn plonk_keys_that_would_accept_forgeries_are_refused() {
    let infinity = json!(["0", "1", "0"]);
    for name in ["S1", "S2", "S3"] {
        assert!(plonk_refusal(|k| k[name] = infinity.clone()).contains("forge"));
    }
    let root = |k: &Value| k["w"].clone();
    assert!(plonk_refusal(|k| k["k1"] = json!("1")).contains("cosets"));
    assert!(plonk_refusal(|k| k["k2"] = k["k1"].clone()).contains("cosets"));
    assert!(plonk_refusal(|k| k["k2"] = root(k)).contains("cosets"));
    assert!(plonk_refusal(|k| k["k1"] = json!("0")).contains("cosets"));
    assert!(
        plonk_refusal(|k| k["X_2"] = json!([["0", "0"], ["1", "0"], ["0", "0"]]))
            .contains("infinity")
    );
    let generator = json!([
        [
            "10857046999023057135944570762232829481370756359578518086990519993285655852781",
            "11559732032986387107991004021392285783925812861821192530917403151452391805634"
        ],
        [
            "8495653923123431417604973247489272438418190587263600148770280649306958101930",
            "4082367875863433681332203403145435568316851327593401208105741076214120093531"
        ],
        ["1", "0"]
    ]);
    assert!(plonk_refusal(|k| k["X_2"] = generator.clone()).contains("no contribution"));
}

#[test]
fn malformed_plonk_keys_are_refused() {
    assert!(plonk_refusal(|k| k["protocol"] = json!("groth16")).contains("plonk"));
    assert!(plonk_refusal(|k| k["curve"] = json!("bls12381")).contains("bn128"));
    for wrong in [json!(0), json!(257), json!(-1), json!("3")] {
        assert!(plonk_refusal(|k| k["nPublic"] = wrong.clone()).contains("nPublic"));
    }
    assert!(plonk_refusal(|k| k["nPublic"] = json!(9)).contains("more public inputs than rows"));
    for wrong in [json!(0), json!(29), json!(u64::MAX), Value::Null] {
        assert!(plonk_refusal(|k| k["power"] = wrong.clone()).contains("power"));
    }
    assert!(plonk_refusal(|k| k["power"] = json!(4)).contains("w is not"));
    assert!(plonk_refusal(|k| k["w"] = json!("1")).contains("w is not"));
    assert!(plonk_refusal(|k| k["Qm"][0] = json!("5")).contains("Qm is not on the curve"));
    assert!(plonk_refusal(|k| k["X_2"][1][1] = json!("5")).contains("X_2 is not on the curve"));
    assert!(plonk_refusal(|k| k["k1"] = json!("1; }")).contains("not a decimal"));
    for text in ["", "{}", "[]", "null", "{\"protocol\":\"plonk\"}", KEY] {
        assert!(PlonkVerifyingKey::from_snarkjs(text).is_err());
    }
}

/// Points on no curve are refused at a bounded price.
#[test]
fn the_groth16_verifiers_did_what_they_say() {
    crate::generate::tests::evm::assert_passed(
        include_str!("../../tests/fixtures/groth16_evm.json"),
        include_str!("../../tests/fixtures/groth16.t.sol"),
        2,
    );
}

/// The proofs of the fixture were made for these keys: the results of the
/// EVM are in `plonk_evm.json`.
#[test]
fn the_plonk_verifiers_did_what_they_say() {
    crate::generate::tests::evm::assert_passed(
        include_str!("../../tests/fixtures/plonk_evm.json"),
        include_str!("../../tests/fixtures/plonk.t.sol"),
        4,
    );
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        cases: 128,
        rng_seed: proptest::test_runner::RngSeed::Fixed(18),
        ..ProptestConfig::default()
    })]

    /// As for Groth16; every field of a PLONK key is checked.
    #[test]
    fn mutated_plonk_keys_do_not_panic(at in any::<prop::sample::Index>(), byte in 0x20_u8..0x7f) {
        let key = plonk_key("small");
        let mut bytes = key.as_bytes().to_vec();
        let at = at.index(bytes.len());
        let digits = bytes[at] != byte && bytes[at].is_ascii_digit() && byte.is_ascii_digit();
        bytes[at] = byte;
        let parsed = PlonkVerifyingKey::from_snarkjs(&String::from_utf8(bytes).unwrap());
        if digits && let Ok(parsed) = parsed {
            // The number of public inputs and the cosets have more than one right value.
            let original = PlonkVerifyingKey::from_snarkjs(&key).unwrap();
            prop_assert_eq!(parsed.commitments(), original.commitments());
        }
    }
}
