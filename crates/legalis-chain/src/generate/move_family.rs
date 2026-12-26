//! Move (Aptos) and Cairo (Starknet) contracts.

use legalis_core::Statute;

use super::effects::{Coin, Outcome, Payment, description, outcome};
use super::{Checks, contract, title, typed};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::contract_identifier;
use crate::lowering::dialect::Language;
use crate::lowering::lower;
use crate::types_19::{GeneratedContract, TargetPlatform};

pub(super) fn move_asserts(checks: &Checks) -> ChainResult<String> {
    checks.statements(|test, check| format!("        assert!({test}, {});\n", checks.code(check)))
}

pub(super) fn cairo_asserts(checks: &Checks) -> ChainResult<String> {
    checks
        .statements(|test, check| format!("        assert({test}, '{}');\n", checks.refusal(check)))
}

const APTOS: Coin = Coin {
    symbol: "APT",
    decimals: 8,
    limit: u64::MAX as u128,
};

/// What the effect adds to a Move module.
struct MoveEffect {
    imports: &'static str,
    constants: String,
    value: &'static str,
    fields: &'static str,
    initial: &'static str,
    statements: &'static str,
    functions: String,
}

fn move_effect(outcome: &Outcome) -> MoveEffect {
    let record = outcome.record();
    let recorded = MoveEffect {
        imports: "",
        constants: String::new(),
        value: "bool",
        fields: "",
        initial: "",
        statements: "        table::upsert(&mut contract.record, beneficiary, true);\n",
        functions: format!(
            r#"
    #[view]
    /// Whether the owner has applied the effect to a beneficiary
    public fun is_{record}(beneficiary: address): bool acquires StatuteContract {{
        *table::borrow_with_default(&borrow_global<StatuteContract>(@legalis).record, beneficiary, &false)
    }}
"#
        ),
    };
    let paid = r#"
    #[view]
    /// Total paid to a beneficiary, in the smallest units
    public fun paid(beneficiary: address): u64 acquires StatuteContract {
        *table::borrow_with_default(&borrow_global<StatuteContract>(@legalis).record, beneficiary, &0)
    }
"#;
    match outcome {
        Outcome::Granted | Outcome::Applied { .. } => recorded,
        Outcome::Paid(Payment::Coin { amount }) => MoveEffect {
            imports: "    use aptos_framework::aptos_account;\n",
            constants: format!(
                "    /// What one application of the effect pays, in octas\n    const PAYMENT: u64 = {amount};\n\n"
            ),
            value: "u64",
            statements: "        let total = table::borrow_mut_with_default(&mut contract.record, beneficiary, 0);\n        \
                 *total = *total + PAYMENT;\n        \
                 aptos_account::transfer(account, beneficiary, PAYMENT);\n",
            functions: paid.to_string(),
            ..recorded
        },
        Outcome::Paid(Payment::Token { units, divisor }) => MoveEffect {
            imports: "    use std::option::{Self, Option};\n    \
                      use aptos_framework::fungible_asset::{Self, Metadata};\n    \
                      use aptos_framework::object::Object;\n    \
                      use aptos_framework::primary_fungible_store;\n",
            value: "u64",
            fields: "        /// The fungible asset the owner chose for the currency of the statute\n        \
                     payment_token: Option<Object<Metadata>>,\n",
            initial: "            payment_token: option::none(),\n",
            statements: r#"        assert!(option::is_some(&contract.payment_token), 4);
        let token = *option::borrow(&contract.payment_token);
        let amount = payment_amount(token);
        let balance = primary_fungible_store::balance(beneficiary, token);
        let total = table::borrow_mut_with_default(&mut contract.record, beneficiary, 0);
        *total = *total + amount;
        primary_fungible_store::transfer(account, token, beneficiary, amount);
        assert!(primary_fungible_store::balance(beneficiary, token) == balance + amount, 7);
"#,
            functions: format!(
                r#"
    /// Set the token of the payments, once. The owner answers for the token
    /// being worth the currency of the statute.
    public entry fun set_payment_token(account: &signer, token: Object<Metadata>) acquires StatuteContract {{
        let contract = borrow_global_mut<StatuteContract>(@legalis);
        assert!(signer::address_of(account) == contract.owner, 0);
        assert!(option::is_none(&contract.payment_token), 5);
        contract.payment_token = option::some(token);
    }}

    /// What one application of the effect pays, in base units of the token
    fun payment_amount(token: Object<Metadata>): u64 {{
        let units: u256 = {units};
        let places = fungible_asset::decimals(token);
        while (places > 0) {{
            units = units * 10;
            places = places - 1;
        }};
        assert!(units % {divisor} == 0, 6);
        ((units / {divisor}) as u64)
    }}
{paid}"#
            ),
            ..recorded
        },
    }
}

/// What the effect adds to a Cairo contract. Starknet has no transfer of a
/// coin; STRK is an ERC-20 token like every other.
struct CairoEffect {
    interface: &'static str,
    value: &'static str,
    storage: &'static str,
    parameter: &'static str,
    initial: &'static str,
    statements: &'static str,
    functions: String,
}

fn cairo_effect(outcome: &Outcome) -> CairoEffect {
    let record = outcome.record();
    let recorded = CairoEffect {
        interface: "",
        value: "bool",
        storage: "",
        parameter: "",
        initial: "",
        statements: "        self.record.write(beneficiary, true);\n",
        functions: format!(
            r#"
    #[external(v0)]
    fn is_{record}(self: @ContractState, beneficiary: ContractAddress) -> bool {{
        self.record.read(beneficiary)
    }}
"#
        ),
    };
    match outcome {
        Outcome::Granted | Outcome::Applied { .. } => recorded,
        // Amounts in the coin of the chain are not used here.
        Outcome::Paid(Payment::Coin { amount }) => cairo_payment(*amount, 1),
        Outcome::Paid(Payment::Token { units, divisor }) => cairo_payment(*units, *divisor),
    }
}

fn cairo_payment(units: u128, divisor: u128) -> CairoEffect {
    CairoEffect {
        interface: r#"#[starknet::interface]
trait IPaymentToken<TContractState> {
    fn decimals(self: @TContractState) -> u8;
    fn balance_of(self: @TContractState, account: starknet::ContractAddress) -> u256;
    fn transfer_from(
        ref self: TContractState,
        sender: starknet::ContractAddress,
        recipient: starknet::ContractAddress,
        amount: u256,
    ) -> bool;
}

"#,
        value: "u256",
        storage: "        payment_token: ContractAddress,\n",
        parameter: ", payment_token: ContractAddress",
        initial: "        assert(payment_token.is_non_zero(), 'No payment token');\n        \
                  self.payment_token.write(payment_token);\n",
        statements: r#"        let token = IPaymentTokenDispatcher { contract_address: self.payment_token.read() };
        let amount = payment_amount(@self);
        let balance = token.balance_of(beneficiary);
        self.record.write(beneficiary, self.record.read(beneficiary) + amount);
        assert(token.transfer_from(self.owner.read(), beneficiary, amount), 'Payment failed');
        assert(token.balance_of(beneficiary) == balance + amount, 'Payment not received in full');
"#,
        functions: format!(
            r#"
    /// What one application of the effect pays, in base units of the token.
    /// The owner has to approve this contract for it.
    #[external(v0)]
    fn payment_amount(self: @ContractState) -> u256 {{
        let token = IPaymentTokenDispatcher {{ contract_address: self.payment_token.read() }};
        let mut units: u256 = {units};
        let mut places = token.decimals();
        while places != 0 {{
            units *= 10;
            places -= 1;
        }}
        assert(units % {divisor} == 0, 'Token has too few decimals');
        units / {divisor}
    }}

    /// Total paid to a beneficiary, in base units of the token
    #[external(v0)]
    fn paid(self: @ContractState, beneficiary: ContractAddress) -> u256 {{
        self.record.read(beneficiary)
    }}
"#
        ),
    }
}

impl ContractGenerator {
    /// Generates a Move module whose `check_eligibility` aborts unless the
    /// statute applies to the stated facts (abort code 1 for the age, 2 for
    /// the income, 3 for anything else), and whose `apply_effect` lets the
    /// owner record the effect or make the payment.
    ///
    /// The owner is the account that publishes the module. A payment in
    /// `APT` is in the coin, one in any other currency in the fungible asset
    /// the owner names.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_move(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        let checks = Checks::new(Language::Move, lower(statute, "Move")?.sorted());
        let name = contract_identifier(TargetPlatform::Move, &statute.id);
        let MoveEffect {
            imports,
            constants,
            value,
            fields,
            initial,
            statements,
            functions,
        } = move_effect(&outcome(statute, Some(APTOS))?);
        let clock = if checks.rule.uses_time() {
            "        let current_time: u64 = aptos_framework::timestamp::now_seconds();\n"
        } else {
            ""
        };
        let source = format!(
            r#"module legalis::{name} {{
    use std::signer;
    use aptos_std::table::{{Self, Table}};
    use aptos_framework::event;
{imports}
{constants}    /// {title}
    struct StatuteContract has key {{
        owner: address,
{fields}        record: Table<address, {value}>,
    }}

    #[event]
    struct EffectApplied has drop, store {{
        beneficiary: address,
    }}

    // Runs once, when the module is published
    fun init_module(publisher: &signer) {{
        move_to(publisher, StatuteContract {{
            owner: signer::address_of(publisher),
{initial}            record: table::new(),
        }});
    }}

    // Inputs:
{notes}    public fun check_eligibility({parameters}): bool {{
{clock}{checks}        true
    }}

    /// Only the owner. {effect}
    public entry fun apply_effect(account: &signer, beneficiary: address) acquires StatuteContract {{
        let contract = borrow_global_mut<StatuteContract>(@legalis);
        assert!(signer::address_of(account) == contract.owner, 0);
{statements}        event::emit(EffectApplied {{ beneficiary }});
    }}
{functions}}}
"#,
            title = title(statute),
            notes = checks.input_notes("    //   "),
            parameters = typed(&checks.parameters(), ", "),
            checks = move_asserts(&checks)?,
            effect = description(statute),
        );
        Ok(contract(name, source, TargetPlatform::Move, None))
    }

    /// Generates a Cairo contract whose `check_eligibility` panics unless
    /// the statute applies to the stated facts, and whose `apply_effect` lets
    /// the owner record the effect or make the payment.
    ///
    /// The constructor takes the owner, and for a payment the ERC-20 token
    /// (also for STRK); the owner pays from its own balance.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`]; also for a text that is not
    /// ASCII.
    pub fn generate_cairo(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        let checks = Checks::new(Language::Cairo, lower(statute, "Cairo")?.sorted());
        let name = contract_identifier(TargetPlatform::Cairo, &statute.id);
        let CairoEffect {
            interface,
            value,
            storage,
            parameter,
            initial,
            statements,
            functions,
        } = cairo_effect(&outcome(statute, None)?);
        let clock = if checks.rule.uses_time() {
            "        let current_time: u64 = starknet::get_block_timestamp();\n"
        } else {
            ""
        };
        let parameters: String = checks
            .parameters()
            .iter()
            .map(|(name, kind)| format!(", {name}: {kind}"))
            .collect();
        let source = format!(
            r#"{interface}#[starknet::contract]
mod {name} {{
    use starknet::ContractAddress;
    use starknet::get_caller_address;
    use starknet::storage::{{
        Map, StorageMapReadAccess, StorageMapWriteAccess, StoragePointerReadAccess,
        StoragePointerWriteAccess,
    }};
    use core::num::traits::Zero;
{dispatcher}
    #[storage]
    struct Storage {{
        owner: ContractAddress,
{storage}        record: Map<ContractAddress, {value}>,
    }}

    #[event]
    #[derive(Drop, starknet::Event)]
    enum Event {{
        EffectApplied: EffectApplied,
    }}

    #[derive(Drop, starknet::Event)]
    struct EffectApplied {{
        beneficiary: ContractAddress,
    }}

    #[constructor]
    fn constructor(ref self: ContractState, owner: ContractAddress{parameter}) {{
        assert(owner.is_non_zero(), 'No owner');
        self.owner.write(owner);
{initial}    }}

    /// {title}
    ///
    /// Inputs:
{notes}    #[external(v0)]
    fn check_eligibility(self: @ContractState{parameters}) -> bool {{
{clock}{checks}        true
    }}

    /// Only the owner. {effect}
    #[external(v0)]
    fn apply_effect(ref self: ContractState, beneficiary: ContractAddress) {{
        assert(get_caller_address() == self.owner.read(), 'Only owner');
        assert(beneficiary.is_non_zero(), 'No beneficiary');
{statements}        self.emit(EffectApplied {{ beneficiary }});
    }}
{functions}}}
"#,
            title = title(statute),
            notes = checks.input_notes("    ///   "),
            checks = cairo_asserts(&checks)?,
            effect = description(statute),
            dispatcher = if interface.is_empty() {
                ""
            } else {
                "    use super::{IPaymentTokenDispatcher, IPaymentTokenDispatcherTrait};\n"
            },
        );
        Ok(contract(name, source, TargetPlatform::Cairo, None))
    }
}
