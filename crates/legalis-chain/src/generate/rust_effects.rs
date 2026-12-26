//! What applying an effect adds to the contracts of [`super::rust_family`].

use legalis_core::Statute;

use super::effects::{Coin, ETHER, Outcome, Payment, coin_only, outcome};
use crate::functions::ChainResult;

pub(super) struct CosmWasmEffect {
    pub(super) imports: &'static str,
    pub(super) fields: &'static str,
    pub(super) initial: &'static str,
    pub(super) messages: &'static str,
    pub(super) query: &'static str,
    pub(super) query_note: &'static str,
    pub(super) functions: String,
    pub(super) mutable: &'static str,
    /// Up to the start of the response, to which attributes are added.
    pub(super) statements: &'static str,
    pub(super) arms: &'static str,
    pub(super) answer: &'static str,
}

/// The coin of a Cosmos chain differs from chain to chain, so the owner
/// names the denomination.
pub(super) fn cosmwasm_effect(statute: &Statute) -> ChainResult<CosmWasmEffect> {
    let outcome = outcome(statute, None)?;
    let (units, divisor) = match &outcome {
        Outcome::Granted | Outcome::Applied { .. } => {
            return Ok(CosmWasmEffect {
                imports: "",
                fields: "",
                initial: "",
                messages: "",
                query: if outcome == Outcome::Granted {
                    "Eligible"
                } else {
                    "EffectApplied"
                },
                query_note: "Whether the owner has applied the effect",
                functions: String::new(),
                mutable: "",
                statements: r#"            if !info.funds.is_empty() {
                return Err(StdError::msg("No payment expected"));
            }
            deps.storage.set(&key, &to_json_binary(&true)?);
            Ok(Response::new()
"#,
                arms: "",
                answer: "to_json_binary(&deps.storage.get(&record_key(&beneficiary)).is_some())",
            });
        }
        Outcome::Paid(Payment::Token { units, divisor }) => (*units, *divisor),
        Outcome::Paid(Payment::Coin { amount }) => (*amount, 1),
    };
    Ok(CosmWasmEffect {
        imports: "BankMsg, Coin, Uint256, ",
        fields: "    /// Base denomination of the payments and the decimal places of its display unit\n    \
                 pub payment: Option<(String, u32)>,\n",
        initial: "        payment: None,\n",
        messages: "    /// Set the denomination of the payments, once; the owner answers for its value\n    \
                   SetPayment { denom: String, decimals: u32 },\n",
        query: "Paid",
        query_note: "Total paid, in base units",
        functions: format!(
            r#"/// What one application of the effect pays. The owner attaches it.
fn payment(state: &State) -> StdResult<Coin> {{
    let (denom, decimals) = state
        .payment
        .clone()
        .ok_or_else(|| StdError::msg("Payment denomination not set"))?;
    let units = 10_u128
        .checked_pow(decimals)
        .and_then(|scale| scale.checked_mul({units}))
        .ok_or_else(|| StdError::msg("Payment too large"))?;
    if units % {divisor} != 0 {{
        return Err(StdError::msg("Denomination has too few decimals"));
    }}
    Ok(Coin {{
        denom,
        amount: Uint256::from(units / {divisor}),
    }})
}}

fn paid(storage: &dyn Storage, beneficiary: &Addr) -> StdResult<Uint256> {{
    storage
        .get(&record_key(beneficiary))
        .map_or(Ok(Uint256::zero()), from_json)
}}

"#
        ),
        mutable: "mut ",
        statements: r#"            let payment = payment(&state)?;
            if info.funds != [payment.clone()] {
                return Err(StdError::msg(format!("Send exactly {payment}")));
            }
            let total = paid(deps.storage, &beneficiary)?.checked_add(payment.amount)?;
            deps.storage.set(&key, &to_json_binary(&total)?);
            Ok(Response::new()
                .add_message(BankMsg::Send {
                    to_address: beneficiary.to_string(),
                    amount: vec![payment],
                })
"#,
        arms: r#"        ExecuteMsg::SetPayment { denom, decimals } => {
            if state.payment.is_some() {
                return Err(StdError::msg("Payment already set"));
            }
            state.payment = Some((denom, decimals));
            payment(&state)?;
            deps.storage.set(b"state", &to_json_binary(&state)?);
            Ok(Response::new().add_attribute("method", "set_payment"))
        }
"#,
        answer: "to_json_binary(&paid(deps.storage, &beneficiary)?)",
    })
}

pub(super) struct StylusEffect {
    pub(super) call: &'static str,
    pub(super) interface: &'static str,
    pub(super) value: &'static str,
    pub(super) storage: &'static str,
    pub(super) payable: &'static str,
    pub(super) statements: String,
    pub(super) functions: String,
}

pub(super) fn stylus_effect(statute: &Statute) -> ChainResult<StylusEffect> {
    let outcome = outcome(statute, Some(ETHER))?;
    let record = outcome.record();
    let paid = r#"
    /// Total paid to a beneficiary, in the smallest units
    pub fn paid(&self, beneficiary: Address) -> U256 {
        self.record.get(beneficiary)
    }
"#;
    Ok(match &outcome {
        Outcome::Granted | Outcome::Applied { .. } => StylusEffect {
            call: "",
            interface: "",
            value: "bool",
            storage: "",
            payable: "",
            statements: "        self.record.setter(beneficiary).set(true);\n".to_string(),
            functions: format!(
                r#"
    /// Whether the owner has applied the effect to a beneficiary
    pub fn is_{record}(&self, beneficiary: Address) -> bool {{
        self.record.get(beneficiary)
    }}
"#
            ),
        },
        Outcome::Paid(Payment::Coin { amount }) => StylusEffect {
            call: "call::transfer::transfer_eth, ",
            interface: "",
            value: "uint256",
            storage: "",
            payable: "    #[payable]\n",
            statements: format!(
                r#"        let payment = U256::from({amount}_u128); // in wei
        if self.vm().msg_value() != payment {{
            return Err(b"Wrong payment".to_vec());
        }}
        let total = self
            .record
            .get(beneficiary)
            .checked_add(payment)
            .ok_or_else(|| b"Overflow".to_vec())?;
        self.record.setter(beneficiary).set(total);
        transfer_eth(self.vm(), beneficiary, payment)?;
"#
            ),
            functions: paid.to_string(),
        },
        Outcome::Paid(Payment::Token { units, divisor }) => StylusEffect {
            call: "",
            interface: r#"
sol_interface! {
    interface IPaymentToken {
        function decimals() external view returns (uint8);
        function balanceOf(address account) external view returns (uint256);
        function transferFrom(address from, address to, uint256 amount) external returns (bool);
    }
}
"#,
            value: "uint256",
            storage: "        address payment_token;\n",
            payable: "",
            statements: r#"        let amount = self.payment_amount()?;
        let token = IPaymentToken::new(self.payment_token.get());
        let balance = token.balance_of(self.vm(), Call::new(), beneficiary)?;
        let total = self
            .record
            .get(beneficiary)
            .checked_add(amount)
            .ok_or_else(|| b"Overflow".to_vec())?;
        self.record.setter(beneficiary).set(total);
        let owner = self.owner.get();
        let context = Call::new_mutating(self);
        if !token.transfer_from(self.vm(), context, owner, beneficiary, amount)? {
            return Err(b"Payment failed".to_vec());
        }
        let received = token.balance_of(self.vm(), Call::new(), beneficiary)?;
        if received.checked_sub(balance) != Some(amount) {
            return Err(b"Payment not received in full".to_vec());
        }
"#
            .to_string(),
            functions: format!(
                r#"
    /// Set the ERC-20 token of the payments, once. The owner answers for the
    /// token being worth the currency of the statute.
    pub fn set_payment_token(&mut self, token: Address) -> Result<(), Vec<u8>> {{
        if self.vm().msg_sender() != self.owner.get() {{
            return Err(b"Only owner".to_vec());
        }}
        if self.payment_token.get() != Address::ZERO {{
            return Err(b"Token already set".to_vec());
        }}
        self.payment_token.set(token);
        Ok(())
    }}

    /// What one application of the effect pays, in base units of the token.
    /// The owner has to approve this contract for it.
    pub fn payment_amount(&self) -> Result<U256, Vec<u8>> {{
        if self.payment_token.get() == Address::ZERO {{
            return Err(b"Payment token not set".to_vec());
        }}
        let token = IPaymentToken::new(self.payment_token.get());
        let decimals = token.decimals(self.vm(), Call::new())?;
        let units = U256::from(10)
            .checked_pow(U256::from(decimals))
            .and_then(|scale| scale.checked_mul(U256::from({units}_u128)))
            .ok_or_else(|| b"Overflow".to_vec())?;
        let divisor = U256::from({divisor}_u128);
        if units % divisor != U256::ZERO {{
            return Err(b"Token has too few decimals".to_vec());
        }}
        Ok(units / divisor)
    }}
{paid}"#
            ),
        },
    })
}

const NEAR: Coin = Coin {
    symbol: "NEAR",
    decimals: 24,
    limit: u128::MAX,
};

pub(super) struct NearEffect {
    pub(super) imports: &'static str,
    pub(super) value: &'static str,
    /// The method `apply` and what belongs to it.
    pub(super) apply: String,
}

pub(super) fn near_effect(statute: &Statute) -> ChainResult<NearEffect> {
    let outcome = outcome(statute, Some(NEAR))?;
    let record = outcome.record();
    Ok(match &outcome {
        Outcome::Granted | Outcome::Applied { .. } => NearEffect {
            imports: "",
            value: "bool",
            apply: format!(
                r#"    pub fn apply(&mut self, beneficiary: AccountId) -> bool {{
        require!(env::predecessor_account_id() == self.owner, "Only owner");
        self.record.insert(beneficiary, true);
        true
    }}

    /// Whether the owner has applied the effect to a beneficiary
    pub fn is_{record}(&self, beneficiary: AccountId) -> bool {{
        self.record.get(&beneficiary).copied().unwrap_or(false)
    }}
"#
            ),
        },
        Outcome::Paid(payment) => NearEffect {
            imports: "Gas, NearToken, Promise, ",
            value: "u128",
            apply: format!(
                r#"    /// The owner attaches the payment. The result is whether it was made.
    #[payable]
    pub fn apply(&mut self, beneficiary: AccountId) -> Promise {{
        require!(env::predecessor_account_id() == self.owner, "Only owner");
        let payment = NearToken::from_yoctonear({amount});
        require!(env::attached_deposit() == payment, "Wrong payment");
        Promise::new(beneficiary.clone()).transfer(payment).then(
            Self::ext(env::current_account_id())
                .with_static_gas(Gas::from_tgas(10))
                .on_paid(beneficiary),
        )
    }}

    /// Records a payment that was made; returns one that failed to the owner.
    #[private]
    pub fn on_paid(&mut self, beneficiary: AccountId) -> bool {{
        let payment = NearToken::from_yoctonear({amount});
        if !near_sdk::is_promise_success() {{
            Promise::new(self.owner.clone()).transfer(payment).detach();
            return false;
        }}
        let total = self
            .paid(beneficiary.clone())
            .checked_add(payment)
            .unwrap_or_else(|| env::panic_str("Overflow"));
        self.record.insert(beneficiary, total.as_yoctonear());
        true
    }}

    /// Total paid to a beneficiary
    pub fn paid(&self, beneficiary: AccountId) -> NearToken {{
        NearToken::from_yoctonear(self.record.get(&beneficiary).copied().unwrap_or(0))
    }}
"#,
                amount = coin_only(payment, NEAR, "NEAR")?
            ),
        },
    })
}

/// The base asset of Fuel, ether with nine decimals.
const FUEL_ETHER: Coin = Coin {
    symbol: "ETH",
    decimals: 9,
    limit: u64::MAX as u128,
};

pub(super) struct SwayEffect {
    pays: bool,
    pub(super) configurable: &'static str,
    pub(super) value: &'static str,
    pub(super) nothing: &'static str,
    pub(super) access: &'static str,
    pub(super) payable: &'static str,
    pub(super) getter: String,
    pub(super) statements: String,
}

impl SwayEffect {
    /// The items of `std` in use, each with a comma.
    pub(super) fn imports(&self, uses_time: bool) -> String {
        let mut items = Vec::new();
        if self.pays {
            items.push("asset::transfer");
        }
        items.push("auth::msg_sender");
        if uses_time {
            items.push("block::timestamp");
        }
        if self.pays {
            items.extend(["call_frames::msg_asset_id", "context::msg_amount"]);
        }
        items.iter().map(|item| format!("{item}, ")).collect()
    }
}

pub(super) fn sway_effect(statute: &Statute) -> ChainResult<SwayEffect> {
    let outcome = outcome(statute, Some(FUEL_ETHER))?;
    let pay = |asset: &str, amount: String| SwayEffect {
        pays: true,
        configurable: "",
        value: "u64",
        nothing: "0",
        access: "read, write",
        payable: "\n    #[payable]",
        getter: "paid".to_string(),
        statements: format!(
            r#"{amount}        require(msg_asset_id() == {asset}, "Wrong asset");
        require(msg_amount() == amount, "Wrong payment");
        let total = storage.record.get(applicant).try_read().unwrap_or(0);
        storage.record.insert(applicant, total + amount);
        transfer(applicant, {asset}, amount);
"#
        ),
    };
    Ok(match &outcome {
        Outcome::Granted | Outcome::Applied { .. } => SwayEffect {
            pays: false,
            configurable: "",
            value: "bool",
            nothing: "false",
            access: "write",
            payable: "",
            getter: format!("is_{}", outcome.record()),
            statements: "        storage.record.insert(applicant, true);\n".to_string(),
        },
        Outcome::Paid(Payment::Coin { amount }) => pay(
            "AssetId::base()",
            format!("        let amount: u64 = {amount}; // in units of 10^-9 ETH\n"),
        ),
        Outcome::Paid(Payment::Token { units, divisor }) => SwayEffect {
            configurable: "    /// The asset that the owner pays in, and its decimal places. The\n    \
                 /// deployer answers for it being worth the currency of the statute.\n    \
                 PAYMENT_ASSET: AssetId = AssetId::zero(),\n    \
                 PAYMENT_DECIMALS: u32 = 0,\n",
            ..pay(
                "PAYMENT_ASSET",
                format!(
                    r#"        require(PAYMENT_ASSET != AssetId::zero(), "Payment asset not set");
        let units: u256 = {units:#066x}u256 * 0x0au256.pow(PAYMENT_DECIMALS);
        let divisor: u256 = {divisor:#066x}u256;
        require(units % divisor == 0x00u256, "Asset has too few decimals");
        let amount: u64 = u64::try_from(units / divisor).unwrap();
"#
                ),
            )
        },
    })
}
