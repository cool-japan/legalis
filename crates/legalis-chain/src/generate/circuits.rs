//! Zero-knowledge programs: Noir, Leo and Circom.
//!
//! A proof shows that the prover knows inputs for which the statute applies.
//! It does not show that the inputs are true: a verifier who needs that binds
//! them to a commitment or a signature of whoever attests them.

use legalis_core::Statute;

use super::effects::{Coin, Outcome, coin_only, description, outcome};
use super::{Checks, contract, title};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::contract_identifier;
use crate::lowering::circom::Circuit;
use crate::lowering::dialect::{Language, decimal, field_digest, fit_names};
use crate::lowering::{InputKind, lower};
use crate::types::ZkCircuitConfig;
use crate::types_19::{ChainError, GeneratedContract, TargetPlatform, ZkProofSystem};

const TEXT_NOTE: &str =
    "a text is the first 31 bytes of the Keccak-256 digest of its UTF-8 bytes, big-endian";

const CREDITS: Coin = Coin {
    symbol: "ALEO",
    decimals: 6,
    limit: u64::MAX as u128,
};

/// The import, the mapping, and the statements before and inside the part of
/// `apply_effect` that runs on chain.
fn leo_effect(outcome: &Outcome) -> ChainResult<[String; 4]> {
    Ok(match outcome {
        Outcome::Granted | Outcome::Applied { .. } => {
            let record = outcome.record();
            [
                String::new(),
                format!("    mapping {record}: address => bool;\n"),
                String::new(),
                format!("            {record}.set(applicant, true);\n"),
            ]
        }
        Outcome::Paid(payment) => {
            let amount = coin_only(payment, CREDITS, "Leo")?;
            [
                format!(
                    "import credits.aleo;\n\n\
                     // What one application of the effect pays, in microcredits\n\
                     const PAYMENT: u64 = {amount}u64;\n\n"
                ),
                "    // Total paid to each beneficiary, in microcredits\n    \
                 mapping paid: address => u64;\n"
                    .to_string(),
                "        // The payment comes from the account that signs\n        \
                 assert_eq(caller, std::ctx::signer());\n        \
                 let payment: Final = credits.aleo::transfer_public_as_signer(applicant, PAYMENT);\n"
                    .to_string(),
                "            payment.run();\n            \
                 paid.set(applicant, paid.get_or_use(applicant, 0u64) + PAYMENT);\n"
                    .to_string(),
            ]
        }
    })
}

pub(super) fn leo_asserts(checks: &Checks) -> ChainResult<String> {
    checks.statements(|test, _| format!("        assert({test});\n"))
}

impl ContractGenerator {
    /// Generates a Noir program that proves whether the statute applies to
    /// private inputs. The current time, where the statute needs it, is
    /// public: the verifier has to check it.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_noir(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        let checks = Checks::new(
            Language::Noir,
            lower(statute, "Noir")?.with_age_and_income(),
        );
        let name = contract_identifier(TargetPlatform::Noir, &statute.id);
        let parameters: String = checks
            .parameters_and_time()
            .iter()
            .map(|(name, kind)| format!("    {name}: {kind},\n"))
            .collect();
        let inputs: String = checks
            .rule
            .inputs
            .iter()
            .map(|input| {
                let visibility = if input.kind == InputKind::Time {
                    "pub "
                } else {
                    ""
                };
                let kind = Language::Noir.type_of(input.kind);
                format!("    {}: {visibility}{kind},\n", input.name)
            })
            .collect();
        let arguments = checks
            .rule
            .inputs
            .iter()
            .map(|input| input.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let source = format!(
            r#"// {title}
// Contract: {name}
//
// Inputs ({TEXT_NOTE}):
{notes}
// Check eligibility based on private inputs
fn check_eligibility(
{parameters}) -> bool {{
    let mut eligible = true;
{checks}    eligible
}}

// Main circuit: proves whether the statute applies to inputs the prover knows
fn main(
{inputs}    result: pub bool,
) {{
    let eligible = check_eligibility({arguments});
    assert(eligible == result);
}}
"#,
            title = title(statute),
            notes = checks.input_notes("//   "),
            checks =
                checks.statements(|test, _| format!("    eligible = eligible & ({test});\n"))?,
        );
        Ok(contract(name, source, TargetPlatform::Noir, None))
    }

    /// Generates a Leo program (Leo 4) whose `check_eligibility` fails
    /// unless the statute applies to its inputs, all of them public, and
    /// whose `apply_effect` lets the owner (the account that deploys the
    /// program) record the effect or make the payment from its own public
    /// balance of Aleo credits. A payment in another currency is refused.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_leo(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        let rule = fit_names(lower(statute, "Leo")?.with_age_and_income())?;
        let checks = Checks::new(Language::Leo, rule);
        let name = contract_identifier(TargetPlatform::Leo, &statute.id);
        let [import, mapping, before, on_chain] = leo_effect(&outcome(statute, Some(CREDITS))?)?;
        let parameters = checks
            .parameters_and_time()
            .iter()
            .map(|(name, kind)| format!("        public {name}: {kind}"))
            .collect::<Vec<_>>()
            .join(",\n");
        let source = format!(
            r#"// {title}
// Contract: {name}
//
// Inputs ({TEXT_NOTE};
// current_time is Unix seconds, UTC, and has to be checked by the verifier):
{notes}
{import}program statute.aleo {{
{mapping}
    // The program cannot be changed after its deployment
    @noupgrade
    constructor() {{}}

    // Check eligibility transition
    fn check_eligibility(
{parameters}
    ) -> bool {{
{checks}        return true;
    }}

    // Apply effect transition (only owner). {effect}
    fn apply_effect(public applicant: address) -> Final {{
        let caller: address = std::ctx::caller();
{before}        return final {{
            assert_eq(caller, std::ctx::program_owner());
{on_chain}        }};
    }}
}}
"#,
            title = title(statute),
            notes = checks.input_notes("//   "),
            checks = leo_asserts(&checks)?,
            effect = description(statute),
        );
        Ok(contract(name, source, TargetPlatform::Leo, None))
    }

    /// Generates a Circom circuit whose public output `eligible` is 1 when
    /// the statute applies to the private inputs and 0 when it does not. The
    /// current time, where the statute needs it, is public.
    ///
    /// The circuit includes the comparators of circomlib.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_circom(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        let name = contract_identifier(TargetPlatform::Circom, &statute.id);
        let source = circuit(
            statute,
            &Heading {
                name: &name,
                template: "StatuteChecker",
                output: "eligible",
                proof_system: None,
                options: None,
            },
        )?;
        Ok(contract(name, source, TargetPlatform::Circom, None))
    }

    /// Generates the circuit of a statute for a proof system that takes
    /// Circom circuits (Groth16 or PLONK, both in snarkjs). The output
    /// `result` is 1 when the statute applies to the inputs.
    ///
    /// With `public_inputs` the proof also states which statute it is about
    /// (`publicStatuteId`, the first 31 bytes of the Keccak-256 digest of the
    /// id) and at what time (`publicTimestamp`). Without `private_inputs`
    /// every fact is public.
    ///
    /// The verifier contract is generated from the verifying key of the
    /// circuit: [`crate::verifiers::groth16_verifier`].
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`], and an error that
    /// [`ChainError::is_unsupported`] recognises for STARKs, which do not
    /// prove Circom circuits, and for `recursive`.
    pub fn generate_zksnark_circuit(
        &self,
        statute: &Statute,
        config: &ZkCircuitConfig,
    ) -> ChainResult<GeneratedContract> {
        refuse_recursion(config)?;
        let proof_system = match config.proof_system {
            ZkProofSystem::Groth16 => "Groth16",
            ZkProofSystem::Plonk => "PLONK",
            ZkProofSystem::Stark => {
                return Err(ChainError::unsupported(
                    "a Circom circuit for a STARK (Groth16 and PLONK prove Circom circuits)",
                ));
            }
        };
        named_circuit(statute, "Circuit", proof_system, config)
    }

    /// Generates the circuit of a statute for PLONK, which needs no trusted
    /// setup per circuit: the circuit of
    /// [`ContractGenerator::generate_zksnark_circuit`].
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_plonk_circuit(
        &self,
        statute: &Statute,
        config: &ZkCircuitConfig,
    ) -> ChainResult<GeneratedContract> {
        refuse_recursion(config)?;
        named_circuit(statute, "PlonkCircuit", "PLONK", config)
    }

    /// Always an error: a STARK verifier needs the algebraic description of
    /// a particular computation (an AIR) and the parameters of its prover,
    /// and this crate has neither. (Up to 0.1.6 this returned a contract that
    /// accepted any proof with a non-empty array in every field.)
    ///
    /// # Errors
    ///
    /// [`ChainError::DiscretionaryStatute`], else an error that
    /// [`ChainError::is_unsupported`] recognises.
    pub fn generate_zkstark_verifier(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        if statute.discretion_logic.is_some() {
            return Err(ChainError::DiscretionaryStatute(statute.id.clone()));
        }
        Err(ChainError::unsupported(
            "a zkSTARK verifier: use generate_zksnark_circuit with Groth16 and \
             verifiers::groth16_verifier",
        ))
    }
}

fn refuse_recursion(config: &ZkCircuitConfig) -> ChainResult<()> {
    if config.recursive {
        return Err(ChainError::unsupported(
            "a circuit that verifies proofs of itself (recursive)",
        ));
    }
    Ok(())
}

struct Heading<'a> {
    name: &'a str,
    template: &'a str,
    output: &'a str,
    proof_system: Option<&'a str>,
    options: Option<&'a ZkCircuitConfig>,
}

fn named_circuit(
    statute: &Statute,
    suffix: &str,
    proof_system: &str,
    config: &ZkCircuitConfig,
) -> ChainResult<GeneratedContract> {
    let name = format!(
        "{}{suffix}",
        contract_identifier(TargetPlatform::Circom, &statute.id)
    );
    let source = circuit(
        statute,
        &Heading {
            name: &name,
            template: &name,
            output: "result",
            proof_system: Some(proof_system),
            options: Some(config),
        },
    )?;
    Ok(contract(name, source, TargetPlatform::Circom, None))
}

/// The circuit of a statute.
fn circuit(statute: &Statute, heading: &Heading<'_>) -> ChainResult<String> {
    let Heading {
        name,
        template,
        output,
        proof_system,
        options,
    } = heading;
    let rule = lower(statute, "Circom")?.with_age_and_income();
    let mut circuit = Circuit::new(&rule.inputs, "s");
    circuit.range_checks();
    let mut conditions = Vec::new();
    for (index, check) in rule.checks.iter().enumerate() {
        let condition = format!("condition_{}", index + 1);
        circuit.define(&condition, check)?;
        conditions.push(condition);
    }
    circuit.conclude(output, conditions);
    let mut code = circuit.into_code();
    let mut signals: String = rule
        .inputs
        .iter()
        .map(|input| format!("    signal input {};\n", input.name))
        .collect();
    let facts_public = options.is_some_and(|o| !o.private_inputs);
    let mut public: Vec<&str> = rule
        .inputs
        .iter()
        .filter(|input| facts_public || input.kind == InputKind::Time)
        .map(|input| input.name.as_str())
        .collect();
    if options.is_some_and(|o| o.public_inputs) {
        signals.push_str("    signal input publicStatuteId;\n    signal input publicTimestamp;\n");
        code.push_str(&format!(
            "    publicStatuteId === {};\n    component publicTimestamp_bits = Num2Bits(64);\n    \
             publicTimestamp_bits.in <== publicTimestamp;\n",
            decimal(&field_digest(&statute.id))
        ));
        if rule.uses_time() {
            code.push_str("    publicTimestamp === current_time;\n");
        }
        public.extend(["publicStatuteId", "publicTimestamp"]);
    }
    let public = if public.is_empty() {
        String::new()
    } else {
        format!(" {{public [{}]}}", public.join(", "))
    };
    let proof_system = proof_system
        .map(|system| format!("// Proof system: {system}\n"))
        .unwrap_or_default();
    let title = title(statute);
    let notes = Checks::new(Language::Noir, rule).input_notes("//   ");
    Ok(format!(
        r#"pragma circom 2.0.0;

include "circomlib/circuits/bitify.circom";
include "circomlib/circuits/comparators.circom";

// {title}
// Circuit: {name}
{proof_system}//
// Inputs ({TEXT_NOTE}):
{notes}
template {template}() {{
    // Input signals (private unless named as public below)
{signals}
    // Output signal (public)
    signal output {output};

    // Range checks, then one signal per condition; all must be 1
{code}}}

component main{public} = {template}();
"#
    ))
}
