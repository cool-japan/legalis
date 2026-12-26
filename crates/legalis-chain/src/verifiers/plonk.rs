//! PLONK over BN254 (alt_bn128), as snarkjs proves it.

use std::ops::Range;

use num_bigint::BigUint;
use serde_json::Value;

use super::bn254::{G1, G2, P, R, constant, coordinate, g1, g2};
use crate::functions::ChainResult;
use crate::generate::{contract, insert};
use crate::ident::checked_name;
use crate::types_19::{ChainError, GeneratedContract, TargetPlatform};

/// As for Groth16: each costs an inversion of its own.
const MAX_PUBLIC_INPUTS: u64 = 256;
/// The groups of roots of unity have up to `2^28` elements.
const POWERS: Range<u64> = 1..29;
/// No square modulo [`R`], from which snarkjs takes the roots of unity.
const NON_RESIDUE: u8 = 5;
/// The point of G2 that the precompiled pairing is asked about, imaginary
/// parts second.
const GENERATOR: [&str; 4] = [
    "10857046999023057135944570762232829481370756359578518086990519993285655852781",
    "11559732032986387107991004021392285783925812861821192530917403151452391805634",
    "8495653923123431417604973247489272438418190587263600148770280649306958101930",
    "4082367875863433681332203403145435568316851327593401208105741076214120093531",
];
/// The commitments to the circuit, in the order of the transcript.
const COMMITMENTS: [&str; 8] = ["Qm", "Ql", "Qr", "Qo", "Qc", "S1", "S2", "S3"];

fn refuse(why: impl std::fmt::Display) -> ChainError {
    ChainError::GenerationError(format!("the PLONK verifying key is invalid: {why}"))
}

/// A verifying key whose points are known to lie on their curves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlonkVerifyingKey {
    public: usize,
    /// The circuit has `2^power` rows.
    power: u32,
    /// Generates the group of the rows.
    root: BigUint,
    /// With 1, the cosets of the three columns.
    cosets: [BigUint; 2],
    /// As [`COMMITMENTS`]; the point at infinity is `(0, 0)`.
    commitments: Vec<G1>,
    /// The secret of the setup times the generator of G2.
    secret: G2,
}

impl PlonkVerifyingKey {
    /// Reads the file that `snarkjs zkey export verificationkey` writes for a
    /// `snarkjs plonk setup`.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] when it is not such a file for PLONK
    /// over BN254, when a number is out of range or a point is not on its
    /// curve, when there is no public input, and for defects that let anybody
    /// forge proofs:
    ///
    /// * two of the three columns share a coset, or a commitment to the
    ///   wiring is the point at infinity (the wiring is not checked), or
    /// * the secret of the setup is 0 or 1.
    ///
    /// The key does not show whether somebody knows the secret of its setup,
    /// and can forge proofs with it: use the result of a ceremony.
    pub fn from_snarkjs(json: &str) -> ChainResult<Self> {
        let key: Value = serde_json::from_str(json).map_err(refuse)?;
        let text = |name: &str| key.get(name).and_then(Value::as_str);
        if text("protocol") != Some("plonk") {
            return Err(refuse("its protocol is not plonk"));
        }
        if !matches!(text("curve"), Some("bn128" | "bn254")) {
            return Err(refuse("its curve is not bn128"));
        }
        let (p, r) = (constant(P), constant(R));
        let one = BigUint::from(1_u8);
        let field = |name: &str| {
            key.get(name)
                .ok_or_else(|| refuse(format!("{name} is missing")))
        };
        let count = |name: &str, range: Range<u64>| {
            field(name)?
                .as_u64()
                .filter(|n| range.contains(n))
                .ok_or_else(|| {
                    refuse(format!(
                        "{name} is not a number from {} to {}",
                        range.start,
                        range.end - 1
                    ))
                })
        };
        let power = count("power", POWERS)?;
        let public = count("nPublic", 1..MAX_PUBLIC_INPUTS + 1)?;
        if public > 1 << power {
            return Err(refuse("it has more public inputs than rows"));
        }
        let rows = &one << power;
        let root = BigUint::from(NON_RESIDUE).modpow(&((&r - &one) / &rows), &r);
        let scalar = |name: &str| coordinate(Some(field(name)?), name, &r).map_err(refuse);
        if scalar("w")? != root {
            return Err(refuse(
                "w is not the root of unity of snarkjs for its power",
            ));
        }
        let cosets = [scalar("k1")?, scalar("k2")?];
        // Two columns share a coset when the quotient is one of the roots:
        // when both have the same power.
        let classes = [
            one.clone(),
            cosets[0].modpow(&rows, &r),
            cosets[1].modpow(&rows, &r),
        ];
        let zero = BigUint::default();
        if classes.contains(&zero)
            || classes[0] == classes[1]
            || classes[0] == classes[2]
            || classes[1] == classes[2]
        {
            return Err(refuse(
                "1, k1 and k2 are not in different cosets, and anyone can forge proofs",
            ));
        }
        let commitments = COMMITMENTS
            .iter()
            .map(|name| match g1(field(name)?, name, &p).map_err(refuse)? {
                Some(point) => Ok(point),
                // A column that is zero in every row.
                None if name.starts_with('Q') => Ok(G1 {
                    x: zero.clone(),
                    y: zero.clone(),
                }),
                None => Err(refuse(format!(
                    "{name} is the point at infinity, and anyone can forge proofs"
                ))),
            })
            .collect::<ChainResult<_>>()?;
        let secret = g2(field("X_2")?, "X_2", &p)
            .map_err(refuse)?
            .ok_or_else(|| refuse("X_2 is the point at infinity, and anyone can forge proofs"))?;
        let [x0, x1, y0, y1] = GENERATOR.map(constant);
        if secret
            == (G2 {
                x: [x0, x1],
                y: [y0, y1],
            })
        {
            return Err(refuse(
                "X_2 is the generator: the setup has no contribution, and anyone can forge proofs",
            ));
        }
        Ok(Self {
            public: usize::try_from(public).map_err(refuse)?,
            power: u32::try_from(power).map_err(refuse)?,
            root,
            cosets,
            commitments,
            secret,
        })
    }

    #[cfg(test)]
    pub(super) fn commitments(&self) -> (&[G1], &G2) {
        (&self.commitments, &self.secret)
    }

    /// The number of public inputs of a proof.
    #[must_use]
    pub fn public_inputs(&self) -> usize {
        self.public
    }
}

/// Writes a Solidity contract that verifies the PLONK proofs of one circuit,
/// with the interface of the verifiers that snarkjs exports:
/// `verifyProof(uint256[24] proof, uint256[n] publicInputs)`, where the proof
/// is what `snarkjs zkey export soliditycalldata` writes.
///
/// `verifyProof` returns `false`, and never reverts, for a public input or an
/// evaluation outside the field, a point that is not on the curve, and a
/// proof that does not satisfy the equation. The points are checked before a
/// precompiled contract gets them, so that none fails and takes the gas that
/// was forwarded to it.
///
/// # Errors
///
/// [`ChainError::GenerationError`] when `name` is not an identifier.
pub fn plonk_verifier(name: &str, key: &PlonkVerifyingKey) -> ChainResult<GeneratedContract> {
    checked_name("contract name", name)?;
    let commitments: String = COMMITMENTS
        .iter()
        .zip(&key.commitments)
        .map(|(name, point)| {
            let name = name.to_ascii_uppercase();
            format!(
                "    uint256 private constant {name}_X = {};\n    \
                 uint256 private constant {name}_Y = {};\n",
                point.x, point.y
            )
        })
        .collect();
    let words: String = COMMITMENTS
        .iter()
        .enumerate()
        .map(|(at, name)| {
            let name = name.to_ascii_uppercase();
            format!(
                "        words[{}] = {name}_X;\n        words[{}] = {name}_Y;\n",
                2 * at,
                2 * at + 1
            )
        })
        .collect();
    let [x0, x1, y0, y1] = GENERATOR;
    let source = insert(
        include_str!("plonk.sol"),
        &[
            ("__NAME__", name),
            ("__INPUTS__", &key.public.to_string()),
            ("__POWER__", &key.power.to_string()),
            ("__ROOT__", &key.root.to_string()),
            ("__K1__", &key.cosets[0].to_string()),
            ("__K2__", &key.cosets[1].to_string()),
            ("__COMMITMENTS__", &commitments),
            ("__WORDS__", &words),
            ("__X2_X0__", &key.secret.x[0].to_string()),
            ("__X2_X1__", &key.secret.x[1].to_string()),
            ("__X2_Y0__", &key.secret.y[0].to_string()),
            ("__X2_Y1__", &key.secret.y[1].to_string()),
            ("__G2_X0__", x0),
            ("__G2_X1__", x1),
            ("__G2_Y0__", y0),
            ("__G2_Y1__", y1),
            ("__R__", R),
            ("__P__", P),
        ],
    );
    Ok(contract(
        name.to_string(),
        source,
        TargetPlatform::Solidity,
        None,
    ))
}
