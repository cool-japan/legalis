//! Contracts written in Rust (WebAssembly, ink!, CosmWasm, Stylus, Solana,
//! NEAR) and in Sway.

use legalis_core::Statute;
use legalis_crypto::encoding::base58btc_decode;

use super::effects::description;
use super::rust_effects::{cosmwasm_effect, near_effect, stylus_effect, sway_effect};
use super::{Checks, contract, title, typed};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::{comment, contract_identifier, pascal_identifier, snake_identifier};
use crate::lowering::dialect::{Language, summed_inputs};
use crate::lowering::{Rule, lower};
use crate::types_19::{ChainError, GeneratedContract, TargetPlatform};

/// Statements that return `refusal` unless the checks hold.
pub(super) fn guard(checks: &Checks, refusal: &str) -> ChainResult<String> {
    checks.statements(|test, _| format!("        if !({test}) {{ return {refusal}; }}\n"))
}

pub(super) fn cosmwasm_guard(checks: &Checks) -> ChainResult<String> {
    checks.statements(|test, check| {
        format!(
            "            if !({test}) {{\n                return Err(cosmwasm_std::StdError::msg(\"{}\"));\n            }}\n",
            checks.refusal(check)
        )
    })
}

pub(super) fn sway_requires(checks: &Checks) -> ChainResult<String> {
    checks.statements(|test, check| {
        format!("        require({test}, \"{}\");\n", checks.refusal(check))
    })
}

/// `line` when the checks read the time.
fn clock(rule: &Rule, line: &str) -> String {
    if rule.uses_time() {
        format!("        {line}\n")
    } else {
        String::new()
    }
}

/// `, name: type` for every parameter after `self`.
fn after_self(parameters: &[(&str, &str)]) -> String {
    parameters
        .iter()
        .map(|(name, kind)| format!(", {name}: {kind}"))
        .collect()
}

/// The Anchor program with `program_id`, and a remark above it.
fn solana(statute: &Statute, note: &str, program_id: &str) -> ChainResult<GeneratedContract> {
    let rule = lower(statute, "Solana")?.with_age_and_income();
    let checks = Checks::new(Language::Rust, rule);
    let parameters: String = checks
        .parameters()
        .iter()
        .map(|(name, kind)| format!("        {name}: {kind},\n"))
        .collect();
    let source = format!(
        r#"// Solana program (Rust)
use anchor_lang::prelude::*;

{note}declare_id!("{program_id}");

/// {title}
#[program]
pub mod {module} {{
    use super::*;

    pub fn initialize(ctx: Context<Initialize>) -> Result<()> {{
        let account = &mut ctx.accounts.statute_account;
        account.owner = *ctx.accounts.owner.key;
        account.initialized = true;
        Ok(())
    }}

    /// Whether the statute applies to the stated facts:
    ///
{notes}    pub fn check_eligibility(
        _ctx: Context<CheckEligibility>,
{parameters}    ) -> Result<bool> {{
{clock}{checks}        Ok(true)
    }}
}}

#[derive(Accounts)]
pub struct Initialize<'info> {{
    #[account(init, payer = owner, space = 8 + 32 + 1)]
    pub statute_account: Account<'info, StatuteAccount>,
    #[account(mut)]
    pub owner: Signer<'info>,
    pub system_program: Program<'info, System>,
}}

#[derive(Accounts)]
pub struct CheckEligibility<'info> {{
    pub statute_account: Account<'info, StatuteAccount>,
}}

#[account]
pub struct StatuteAccount {{
    pub owner: Pubkey,
    pub initialized: bool,
}}
"#,
        title = title(statute),
        module = snake_identifier(&statute.id),
        notes = checks.input_notes("    /// * "),
        clock = clock(
            &checks.rule,
            "let current_time = u64::try_from(Clock::get()?.unix_timestamp)\n            \
             .map_err(|_| ProgramError::InvalidArgument)?;"
        ),
        checks = guard(&checks, "Ok(false)")?,
    );
    Ok(contract(
        contract_identifier(TargetPlatform::Solana, &statute.id),
        source,
        TargetPlatform::Solana,
        None,
    ))
}

impl ContractGenerator {
    /// Generates a Rust type for WebAssembly whose `check_eligibility`
    /// returns whether the statute applies to the stated facts.
    ///
    /// A module on its own has no trusted clock: a statute that depends on
    /// the date takes `current_time` as a parameter.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_rust_wasm(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        let checks = Checks::new(Language::Rust, lower(statute, "Rust")?.sorted());
        let name = pascal_identifier(&statute.id);
        let time_note = clock(
            &checks.rule,
            "// current_time: the current time in Unix seconds, UTC",
        );
        let source = format!(
            r#"//! Auto-generated from Legalis-RS

use wasm_bindgen::prelude::*;

/// {title}
#[wasm_bindgen]
pub struct {name} {{
    eligible: std::collections::HashSet<String>,
}}

#[wasm_bindgen]
impl {name} {{
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {{
        Self {{ eligible: std::collections::HashSet::new() }}
    }}

    /// Whether the statute applies to the stated facts:
    ///
{notes}    pub fn check_eligibility(&self{parameters}) -> bool {{
{time_note}{checks}        true
    }}
}}
"#,
            title = title(statute),
            notes = checks.input_notes("    /// * "),
            parameters = after_self(&checks.parameters_and_time()),
            checks = guard(&checks, "false")?,
        );
        Ok(contract(
            contract_identifier(TargetPlatform::RustWasm, &statute.id),
            source,
            TargetPlatform::RustWasm,
            None,
        ))
    }

    /// Generates an ink! contract whose `check_eligibility` returns whether
    /// the statute applies to the stated facts.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_ink(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        let checks = Checks::new(Language::Rust, lower(statute, "ink!")?.sorted());
        let name = contract_identifier(TargetPlatform::Ink, &statute.id);
        let strings = if checks
            .parameters()
            .iter()
            .any(|(_, kind)| *kind == "String")
        {
            "    use ink::prelude::string::String;\n\n"
        } else {
            ""
        };
        let source = format!(
            r#"#![cfg_attr(not(feature = "std"), no_std, no_main)]

#[ink::contract]
mod {name} {{
{strings}    #[ink(storage)]
    pub struct Contract {{
        owner: AccountId,
    }}

    impl Contract {{
        #[ink(constructor)]
        pub fn new() -> Self {{
            Self {{ owner: Self::env().caller() }}
        }}

        /// {title}
        ///
        /// Whether the statute applies to the stated facts:
        ///
{notes}        #[ink(message)]
        pub fn check_eligibility(&self{parameters}) -> bool {{
{clock}{checks}            true
        }}
    }}
}}
"#,
            title = title(statute),
            notes = checks.input_notes("        /// * "),
            parameters = after_self(&checks.parameters()),
            clock = clock(
                &checks.rule,
                "let current_time: u64 = self.env().block_timestamp() / 1000;"
            ),
            checks = guard(&checks, "false")?,
        );
        Ok(contract(name, source, TargetPlatform::Ink, None))
    }

    /// Generates an ink! contract for the Polkadot Asset Hub.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_polkadot_asset_hub(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        let mut contract = self.generate_ink(statute)?;
        contract.platform = TargetPlatform::PolkadotAssetHub;
        Ok(contract)
    }

    /// Generates a CosmWasm contract (cosmwasm-std 3) whose
    /// `CheckEligibility` query fails unless the statute applies to the
    /// stated facts, and whose `ApplyEffect` message lets the owner record the
    /// effect or make the payment.
    ///
    /// A payment is made in the denomination that the owner names once with
    /// `SetPayment` and attaches to the message.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_cosmwasm(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        let checks = Checks::new(Language::Rust, lower(statute, "CosmWasm")?.sorted());
        let effect = cosmwasm_effect(statute)?;
        let fields: String = checks
            .facts()
            .map(|input| {
                format!(
                    "        /// {}\n        {}: {},\n",
                    input.meaning,
                    input.name,
                    Language::Rust.type_of(input.kind)
                )
            })
            .collect();
        let names = checks
            .facts()
            .map(|input| input.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let env = if checks.rule.uses_time() {
            "env"
        } else {
            "_env"
        };
        let source = format!(
            r#"use cosmwasm_std::{{
    entry_point, from_json, to_json_binary, Addr, {imports}Binary, Deps, DepsMut, Env,
    MessageInfo, Response, StdError, StdResult, Storage,
}};
use serde::{{Deserialize, Serialize}};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct State {{
    pub owner: Addr,
{fields_of_state}}}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct InstantiateMsg {{}}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ExecuteMsg {{
    ApplyEffect {{ beneficiary: String }},
{messages}}}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum QueryMsg {{
    CheckEligibility {{
{fields}    }},
    /// {query_note}
    {query} {{ beneficiary: String }},
}}

fn load_state(storage: &dyn Storage) -> StdResult<State> {{
    let stored = storage
        .get(b"state")
        .ok_or_else(|| StdError::msg("No state"))?;
    from_json(stored)
}}

fn record_key(beneficiary: &Addr) -> Vec<u8> {{
    [b"record/".as_slice(), beneficiary.as_bytes()].concat()
}}

{functions}/// {title}
#[entry_point]
pub fn instantiate(
    deps: DepsMut,
    _env: Env,
    info: MessageInfo,
    _msg: InstantiateMsg,
) -> StdResult<Response> {{
    let state = State {{
        owner: info.sender.clone(),
{initial}    }};
    deps.storage.set(b"state", &to_json_binary(&state)?);
    Ok(Response::new()
        .add_attribute("method", "instantiate")
        .add_attribute("owner", info.sender))
}}

#[entry_point]
pub fn execute(
    deps: DepsMut,
    _env: Env,
    info: MessageInfo,
    msg: ExecuteMsg,
) -> StdResult<Response> {{
    let {mutable}state = load_state(deps.storage)?;
    if info.sender != state.owner {{
        return Err(StdError::msg("Unauthorized"));
    }}
    match msg {{
        // {description}
        ExecuteMsg::ApplyEffect {{ beneficiary }} => {{
            let beneficiary = deps.api.addr_validate(&beneficiary)?;
            let key = record_key(&beneficiary);
{statements}                .add_attribute("method", "apply_effect")
                .add_attribute("beneficiary", beneficiary))
        }}
{arms}    }}
}}

#[entry_point]
pub fn query(
    deps: Deps,
    {env}: Env,
    msg: QueryMsg,
) -> StdResult<Binary> {{
    match msg {{
        QueryMsg::CheckEligibility {{ {names} }} => {{
{clock}{checks}            to_json_binary(&true)
        }}
        QueryMsg::{query} {{ beneficiary }} => {{
            let beneficiary = deps.api.addr_validate(&beneficiary)?;
            {answer}
        }}
    }}
}}
"#,
            title = title(statute),
            clock = clock(
                &checks.rule,
                "    let current_time: u64 = env.block.time.seconds();"
            ),
            checks = cosmwasm_guard(&checks)?,
            description = description(statute),
            imports = effect.imports,
            fields_of_state = effect.fields,
            messages = effect.messages,
            query_note = effect.query_note,
            query = effect.query,
            functions = effect.functions,
            initial = effect.initial,
            mutable = effect.mutable,
            statements = effect.statements,
            arms = effect.arms,
            answer = effect.answer,
        );
        Ok(contract(
            contract_identifier(TargetPlatform::CosmWasm, &statute.id),
            source,
            TargetPlatform::CosmWasm,
            None,
        ))
    }

    /// Generates an Arbitrum Stylus contract whose `check_eligibility`
    /// returns whether the statute applies to the stated facts, and whose
    /// `apply` lets the owner (the deployer) record the effect or make the
    /// payment: in ether, or for any other currency in an ERC-20 token that
    /// the owner names and pays from its own balance.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_arbitrum_stylus(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        let rule = lower(statute, "Stylus")?.with_age_and_income();
        let checks = Checks::new(Language::Stylus, rule);
        let name = contract_identifier(TargetPlatform::ArbitrumStylus, &statute.id);
        let effect = stylus_effect(statute)?;
        // `U256` arithmetic wraps, so what enters a sum stays below 2^64.
        let bounds: String = summed_inputs(&checks.rule)
            .into_iter()
            .filter_map(|index| checks.rule.inputs.get(index))
            .map(|input| {
                format!(
                    "        if {} > U256::from(u64::MAX) {{ return false; }}\n",
                    input.name
                )
            })
            .collect();
        let strings = if checks
            .parameters()
            .iter()
            .any(|(_, kind)| *kind == "String")
        {
            "use alloc::string::String;\n"
        } else {
            ""
        };
        let source = format!(
            r#"// Arbitrum Stylus contract (Rust)
#![no_main]
#![no_std]

extern crate alloc;
{strings}use alloc::vec::Vec;
use stylus_sdk::{{alloy_primitives::{{Address, U256}}, {call}prelude::*}};
{interface}
// {title}
sol_storage! {{
    #[entrypoint]
    pub struct {name} {{
        address owner;
        mapping(address => {value}) record;
{storage}    }}
}}

#[public]
impl {name} {{
    #[constructor]
    pub fn constructor(&mut self) {{
        // The deployer may be a factory contract; the signer is the owner.
        self.owner.set(self.vm().tx_origin());
    }}

    /// Whether the statute applies to the stated facts:
    ///
{notes}    pub fn check_eligibility(&self{parameters}) -> bool {{
{clock}{bounds}{checks}        true
    }}

    /// Only the owner. {description}
{payable}    pub fn apply(&mut self, beneficiary: Address) -> Result<bool, Vec<u8>> {{
        if self.vm().msg_sender() != self.owner.get() {{
            return Err(b"Only owner".to_vec());
        }}
        if beneficiary == Address::ZERO {{
            return Err(b"Invalid beneficiary".to_vec());
        }}
{statements}        Ok(true)
    }}
{functions}}}
"#,
            title = title(statute),
            notes = checks.input_notes("    /// * "),
            parameters = after_self(&checks.parameters()),
            clock = clock(
                &checks.rule,
                "let current_time = U256::from(self.vm().block_timestamp());"
            ),
            checks = guard(&checks, "false")?,
            description = description(statute),
            call = effect.call,
            interface = effect.interface,
            value = effect.value,
            storage = effect.storage,
            payable = effect.payable,
            statements = effect.statements,
            functions = effect.functions,
        );
        Ok(contract(name, source, TargetPlatform::ArbitrumStylus, None))
    }

    /// Generates a Solana (Anchor) program whose `check_eligibility` returns
    /// whether the statute applies to the stated facts.
    ///
    /// The program id is the public key of the deployer's program key pair,
    /// so the source does not compile until `anchor keys sync` (or the
    /// deployer) has put it into `declare_id!`; the script of
    /// [`Self::generate_deployment_script`] does so.
    /// [`Self::generate_solana_with_id`] writes an id that is known.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_solana(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        solana(
            statute,
            "// Run `anchor keys sync` to write the id of your program key pair here.\n",
            "REPLACE_WITH_PROGRAM_ID",
        )
    }

    /// [`Self::generate_solana`] with the id of the program: the public key of
    /// its key pair (`solana address -k target/deploy/<program>-keypair.json`).
    ///
    /// # Errors
    ///
    /// As [`Self::generate_solana`], and [`ChainError::GenerationError`] for
    /// an id that is not the base58 form of 32 bytes.
    pub fn generate_solana_with_id(
        &self,
        statute: &Statute,
        program_id: &str,
    ) -> ChainResult<GeneratedContract> {
        let key = base58btc_decode(program_id).ok().filter(|k| k.len() == 32);
        if key.is_none() {
            return Err(ChainError::GenerationError(format!(
                "'{}' is not a program id (32 bytes in base58)",
                comment(program_id)
            )));
        }
        solana(statute, "", program_id)
    }

    /// Generates a NEAR contract whose `check_eligibility` returns whether
    /// the statute applies to the stated facts, and whose `apply` lets the
    /// owner record the effect or make the payment in NEAR, which the owner
    /// attaches to the call. A payment in another currency is refused.
    ///
    /// NEAR makes a payment after the call has ended, so it is recorded by a
    /// callback once it has succeeded, and returned to the owner if it failed.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_near(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        let rule = lower(statute, "NEAR")?.with_age_and_income();
        let checks = Checks::new(Language::Rust, rule);
        let name = contract_identifier(TargetPlatform::Near, &statute.id);
        let effect = near_effect(statute)?;
        let source = format!(
            r#"// NEAR Protocol contract (Rust)
use near_sdk::store::LookupMap;
use near_sdk::{{env, near, require, AccountId, {imports}PanicOnDefault}};

/// {title}
#[near(contract_state)]
#[derive(PanicOnDefault)]
pub struct {name} {{
    owner: AccountId,
    record: LookupMap<AccountId, {value}>,
}}

#[near]
impl {name} {{
    #[init]
    pub fn new(owner: AccountId) -> Self {{
        Self {{
            owner,
            record: LookupMap::new(b"r"),
        }}
    }}

    /// Whether the statute applies to the stated facts:
    ///
{notes}    pub fn check_eligibility(&self{parameters}) -> bool {{
{clock}{checks}        true
    }}

    /// Only the owner. {description}
{apply}}}
"#,
            title = title(statute),
            notes = checks.input_notes("    /// * "),
            parameters = after_self(&checks.parameters()),
            clock = clock(
                &checks.rule,
                "let current_time: u64 = env::block_timestamp() / 1_000_000_000;"
            ),
            checks = guard(&checks, "false")?,
            description = description(statute),
            imports = effect.imports,
            value = effect.value,
            apply = effect.apply,
        );
        Ok(contract(name, source, TargetPlatform::Near, None))
    }

    /// Generates a Sway contract whose `check_eligibility` reverts unless
    /// the statute applies to the stated facts, and whose `apply_effect` lets
    /// the owner record the effect or make the payment.
    ///
    /// The owner is the configurable constant `OWNER`; a contract deployed
    /// without it has no owner, and nobody can apply the effect. The owner
    /// sends the money with the call: ether, or for any other currency the
    /// asset `PAYMENT_ASSET`.
    ///
    /// Texts are passed as the SHA-256 digest of their UTF-8 bytes.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_sway(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        let checks = Checks::new(
            Language::Sway,
            lower(statute, "Sway")?.with_age_and_income(),
        );
        let name = contract_identifier(TargetPlatform::Sway, &statute.id);
        let effect = sway_effect(statute)?;
        let source = format!(
            r#"contract;

// {title}
// Contract: {name}

use std::{{{imports}hash::Hash}};

configurable {{
    /// The only account that can apply the effect: set it for the deployment
    OWNER: Address = Address::zero(),
{configurable}}}

storage {{
    record: StorageMap<Identity, {value}> = StorageMap {{}},
}}

// Inputs (a text is the SHA-256 digest of its UTF-8 bytes):
{notes}abi Statute {{
    fn check_eligibility({parameters}) -> bool;

    #[storage({access})]{payable}
    fn apply_effect(applicant: Identity) -> bool;

    #[storage(read)]
    fn {getter}(applicant: Identity) -> {value};
}}

impl Statute for Contract {{
    fn check_eligibility({parameters}) -> bool {{
{clock}{checks}        true
    }}

    /// {description}
    #[storage({access})]{payable}
    fn apply_effect(applicant: Identity) -> bool {{
        require(
            msg_sender().unwrap() == Identity::Address(OWNER),
            "Only owner can apply effect",
        );
{statements}        true
    }}

    #[storage(read)]
    fn {getter}(applicant: Identity) -> {value} {{
        storage.record.get(applicant).try_read().unwrap_or({nothing})
    }}
}}
"#,
            title = title(statute),
            notes = checks.input_notes("//   "),
            parameters = typed(&checks.parameters(), ", "),
            clock = clock(
                &checks.rule,
                "// timestamp() is TAI64: Unix seconds + 2^62 + 10\n        \
                 let current_time: u64 = timestamp() - 4611686018427387914;"
            ),
            checks = sway_requires(&checks)?,
            description = description(statute),
            imports = effect.imports(checks.rule.uses_time()),
            configurable = effect.configurable,
            value = effect.value,
            access = effect.access,
            payable = effect.payable,
            getter = effect.getter,
            statements = effect.statements,
            nothing = effect.nothing,
        );
        Ok(contract(name, source, TargetPlatform::Sway, None))
    }
}
