//! Groth16 over BN254 (alt_bn128).

use num_bigint::BigUint;
use serde_json::Value;

use super::bn254::{G1, G2, P, R, constant, g1, g2};
use crate::functions::ChainResult;
use crate::generate::contract;
use crate::ident::checked_name;
use crate::types_19::{ChainError, GeneratedContract, TargetPlatform};

/// More public inputs than a transaction can pay for (each costs a scalar
/// multiplication).
const MAX_PUBLIC_INPUTS: usize = 256;

fn refuse(why: impl std::fmt::Display) -> ChainError {
    ChainError::GenerationError(format!("the Groth16 verifying key is invalid: {why}"))
}

/// A verifying key whose points are known to lie on their curves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Groth16VerifyingKey {
    alpha: G1,
    beta: G2,
    gamma: G2,
    delta: G2,
    /// One point per public input after the constant one.
    ic: Vec<G1>,
}

impl Groth16VerifyingKey {
    /// Reads the file that `snarkjs zkey export verificationkey` writes.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] when it is not such a file for Groth16
    /// over BN254, when a coordinate is out of range or a point is not on its
    /// curve, and when the key would let proofs be forged or altered:
    ///
    /// * `gamma` equals `delta` (the circuit-specific phase of the setup was
    ///   never contributed to), or
    /// * the point of a public input is the point at infinity (the proof does
    ///   not depend on that input).
    pub fn from_snarkjs(json: &str) -> ChainResult<Self> {
        let key: Value = serde_json::from_str(json).map_err(refuse)?;
        let text = |name: &str| key.get(name).and_then(Value::as_str);
        if text("protocol") != Some("groth16") {
            return Err(refuse("its protocol is not groth16"));
        }
        if !matches!(text("curve"), Some("bn128" | "bn254")) {
            return Err(refuse("its curve is not bn128"));
        }
        let p = constant(P);
        let field = |name: &str| {
            key.get(name)
                .ok_or_else(|| refuse(format!("{name} is missing")))
        };
        let ic = field("IC")?
            .as_array()
            .ok_or_else(|| refuse("IC is not a list"))?;
        let public = key.get("nPublic").and_then(Value::as_u64);
        if public.and_then(|n| n.checked_add(1)) != u64::try_from(ic.len()).ok() {
            return Err(refuse("IC does not have nPublic + 1 points"));
        }
        if ic.len() > MAX_PUBLIC_INPUTS + 1 {
            return Err(refuse(format!(
                "more than {MAX_PUBLIC_INPUTS} public inputs"
            )));
        }
        let required = |name: &str| {
            g2(field(name)?, name, &p)
                .map_err(refuse)?
                .ok_or_else(|| refuse(format!("{name} is the point at infinity")))
        };
        let key = Self {
            alpha: g1(field("vk_alpha_1")?, "vk_alpha_1", &p)
                .map_err(refuse)?
                .ok_or_else(|| refuse("vk_alpha_1 is the point at infinity"))?,
            beta: required("vk_beta_2")?,
            gamma: required("vk_gamma_2")?,
            delta: required("vk_delta_2")?,
            ic: ic
                .iter()
                .enumerate()
                .map(|(index, point)| {
                    let name = format!("IC[{index}]");
                    match g1(point, &name, &p).map_err(refuse)? {
                        Some(point) => Ok(point),
                        // The precompiled contracts write infinity as (0, 0).
                        None if index == 0 => Ok(G1 {
                            x: BigUint::default(),
                            y: BigUint::default(),
                        }),
                        None => Err(refuse(format!(
                            "{name} is the point at infinity, so proofs do not bind public \
                             input {}",
                            index - 1
                        ))),
                    }
                })
                .collect::<ChainResult<_>>()?,
        };
        if key.gamma == key.delta {
            return Err(refuse(
                "gamma equals delta: the setup has no circuit-specific contribution, and anyone \
                 can forge proofs",
            ));
        }
        Ok(key)
    }

    /// The number of public inputs of a proof.
    #[must_use]
    pub fn public_inputs(&self) -> usize {
        self.ic.len().saturating_sub(1)
    }
}

/// Writes a Solidity contract that verifies the Groth16 proofs of one
/// circuit. It implements [`super::GROTH16_INTERFACE`].
///
/// `verifyProof` returns `false`, and never reverts, for a wrong number of
/// public inputs, a public input outside the field, a point that is not on
/// its curve or in its group, and a proof that does not satisfy the pairing
/// equation. The coordinates of `b` come in the order of the EVM and of
/// `snarkjs zkey export soliditycalldata`: imaginary part first.
///
/// A precompiled contract that fails takes all the gas it was given, so the
/// contract gives each a fixed amount: a proof with points that are on no
/// curve costs less than two valid ones, and the caller goes on. The amounts
/// are at least twice the prices of EIP-1108 (150, 6,000 and 181,000 for four
/// pairs), which Ethereum has had since 2019. On a chain where these
/// operations cost more than that, and for a caller with too little gas left,
/// a valid proof is refused as well; no invalid one is accepted.
///
/// # Errors
///
/// [`ChainError::GenerationError`] when `name` is not an identifier.
pub fn groth16_verifier(name: &str, key: &Groth16VerifyingKey) -> ChainResult<GeneratedContract> {
    checked_name("contract name", name)?;
    let g2_constants = |label: &str, point: &G2| {
        format!(
            "    uint256 private constant {label}_X1 = {};\n    \
             uint256 private constant {label}_X0 = {};\n    \
             uint256 private constant {label}_Y1 = {};\n    \
             uint256 private constant {label}_Y0 = {};\n",
            point.x[1], point.x[0], point.y[1], point.y[0]
        )
    };
    let (first, rest) = key.ic.split_first().ok_or_else(|| refuse("IC is empty"))?;
    let accumulate: String = rest
        .iter()
        .enumerate()
        .map(|(index, point)| {
            format!(
                "        if (!_addScaled(sum, {}, {}, publicInputs[{index}])) return false;\n",
                point.x, point.y
            )
        })
        .collect();
    let source = format!(
        r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.0;

/// @title {name}
/// @notice Verifies Groth16 proofs over BN254 with {inputs} public inputs
/// @dev Checks e(-A, B) * e(alpha, beta) * e(vk_x, gamma) * e(C, delta) == 1.
/// The precompiled contracts get fixed amounts of gas, at least twice the prices of EIP-1108,
/// because one that fails takes all it was given. Where they cost more, no proof is accepted
contract {name} {{
    /// @dev Order of the groups; public inputs are below it
    uint256 private constant R = {R};
    /// @dev Field of the coordinates
    uint256 private constant P = {P};
    uint256 private constant ADD_GAS = 1000;
    uint256 private constant MUL_GAS = 12000;
    uint256 private constant PAIRING_GAS = 362000;

    uint256 private constant ALPHA_X = {alpha_x};
    uint256 private constant ALPHA_Y = {alpha_y};
{beta}{gamma}{delta}
    /// @notice Whether the proof is valid for the public inputs
    /// @param a Point A
    /// @param b Point B, imaginary parts first
    /// @param c Point C
    /// @param publicInputs Public inputs in the order of the circuit
    function verifyProof(
        uint256[2] calldata a,
        uint256[2][2] calldata b,
        uint256[2] calldata c,
        uint256[] calldata publicInputs
    ) external view returns (bool) {{
        if (publicInputs.length != {inputs}) return false;
        if (a[0] >= P || a[1] >= P) return false;

        uint256[2] memory sum = [
            uint256({first_x}),
            uint256({first_y})
        ];
{accumulate}
        uint256[24] memory pairs;
        pairs[0] = a[0];
        pairs[1] = a[1] == 0 ? 0 : P - a[1];
        pairs[2] = b[0][0];
        pairs[3] = b[0][1];
        pairs[4] = b[1][0];
        pairs[5] = b[1][1];
        pairs[6] = ALPHA_X;
        pairs[7] = ALPHA_Y;
        pairs[8] = BETA_X1;
        pairs[9] = BETA_X0;
        pairs[10] = BETA_Y1;
        pairs[11] = BETA_Y0;
        pairs[12] = sum[0];
        pairs[13] = sum[1];
        pairs[14] = GAMMA_X1;
        pairs[15] = GAMMA_X0;
        pairs[16] = GAMMA_Y1;
        pairs[17] = GAMMA_Y0;
        pairs[18] = c[0];
        pairs[19] = c[1];
        pairs[20] = DELTA_X1;
        pairs[21] = DELTA_X0;
        pairs[22] = DELTA_Y1;
        pairs[23] = DELTA_Y0;

        uint256[1] memory result;
        bool success;
        assembly {{
            success := staticcall(PAIRING_GAS, 0x08, pairs, 768, result, 32)
        }}
        return success && result[0] == 1;
    }}

    /// @dev sum += scalar * (x, y); false when the scalar is out of range
    function _addScaled(uint256[2] memory sum, uint256 x, uint256 y, uint256 scalar)
        private view returns (bool success)
    {{
        if (scalar >= R) return false;
        uint256[3] memory product = [x, y, scalar];
        uint256[4] memory addends;
        assembly {{
            success := staticcall(MUL_GAS, 0x07, product, 96, addends, 64)
        }}
        if (!success) return false;
        addends[2] = sum[0];
        addends[3] = sum[1];
        assembly {{
            success := staticcall(ADD_GAS, 0x06, addends, 128, sum, 64)
        }}
    }}
}}
"#,
        inputs = rest.len(),
        alpha_x = key.alpha.x,
        alpha_y = key.alpha.y,
        beta = g2_constants("BETA", &key.beta),
        gamma = g2_constants("GAMMA", &key.gamma),
        delta = g2_constants("DELTA", &key.delta),
        first_x = first.x,
        first_y = first.y,
    );
    Ok(contract(
        name.to_string(),
        source,
        TargetPlatform::Solidity,
        None,
    ))
}
