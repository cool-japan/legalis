//! Compiling statutes into smart contracts.
//!
//! [`SmartContractCompiler::compile`] turns the decision "does this statute
//! apply?" into contract code. The decision is the one of
//! [`crate::applicability::assess`]: the current day lies in the period of
//! validity (when there is one), every precondition holds and no exception
//! holds. It is lowered once into a Boolean expression over the contract
//! inputs ([`ContractInputs`]: age, income, the current day as days since
//! 1970-01-01, and one yes/no flag per distinct `HasAttribute` /
//! `AttributeEquals` condition) and printed for each target:
//!
//! | platform | output | inputs |
//! |---|---|---|
//! | Ethereum | Solidity 0.8 source (`applies` pure function, `evaluate` emitting an event) and its JSON ABI | `uint256 age, income, currentDay`, `bool[] flags` |
//! | Algorand | TEAL v8 approval program: approves a NoOp application call exactly when the statute applies, rejects update / delete / opt-in calls | 4 application arguments: 8-byte big-endian age, income, day; one byte per flag |
//! | Wasm | a WebAssembly module (binary in `bytecode`, text format in `source_code`) exporting `evaluate(i32, i64, i32, i64) -> i32` | unsigned age, income, day; flag bit mask |
//! | Polkadot | ink! contract source with an `evaluate` message | `u32, u64, u32, u64` (flag bit mask) |
//! | Solana | Solana program source; the instruction fails with `Custom(1)` when the statute does not apply | 24 bytes of instruction data, little-endian |
//! | Cardano | Untyped Plutus Core spending validator: text syntax in `source_code`, `flat` encoding in `bytecode` (language 1.0.0), interface JSON in `abi`; succeeds exactly when the statute applies | redeemer `Data` list `[I age, I income, I day, I flags]` (flag bit mask); datum and context ignored |
//!
//! Supported conditions: `Age`, `Income`, `HasAttribute`, `AttributeEquals`,
//! `DateRange` and `And` / `Or` / `Not` over them; any other condition is
//! [`CompilationError::UnsupportedCondition`] (never compiled to a constant).
//! At most [`MAX_CONTRACT_FLAGS`] flags. Discretionary logic is not encoded
//! and is reported as a warning. No gas estimate is made
//! (`estimated_gas` stays `None`). The source targets are not compiled here
//! (no `solc`, `cargo-contract` or Solana toolchain is run); the WebAssembly
//! module and the Plutus `flat` program are complete (the Plutus bytes
//! still have to be wrapped in a CBOR byte string for a transaction). The flag values are the caller's to supply
//! consistently (a `HasAttribute("k")` flag false with an
//! `AttributeEquals("k", ..)` flag true is not checked).

use crate::{Condition, Statute};
use std::fmt;

mod ir;
mod plutus;
mod targets;
#[cfg(test)]
mod tests;

pub use ir::{ContractFlag, ContractInputs, MAX_CONTRACT_FLAGS};

/// The variant name of a condition, for messages.
pub(crate) fn condition_kind(c: &Condition) -> String {
    let debug = format!("{c:?}");
    debug
        .split(|ch: char| !ch.is_alphanumeric())
        .next()
        .unwrap_or("Condition")
        .to_string()
}

/// Smart contract platform target for compilation
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum ContractPlatform {
    /// Ethereum with Solidity
    Ethereum,
    /// Solana with Rust
    Solana,
    /// Cardano with Plutus
    Cardano,
    /// Polkadot with ink!
    Polkadot,
    /// Algorand with TEAL
    Algorand,
    /// Generic WebAssembly
    Wasm,
}

impl fmt::Display for ContractPlatform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ContractPlatform::Ethereum => write!(f, "Ethereum (Solidity)"),
            ContractPlatform::Solana => write!(f, "Solana (Rust)"),
            ContractPlatform::Cardano => write!(f, "Cardano (Plutus)"),
            ContractPlatform::Polkadot => write!(f, "Polkadot (ink!)"),
            ContractPlatform::Algorand => write!(f, "Algorand (TEAL)"),
            ContractPlatform::Wasm => write!(f, "WebAssembly"),
        }
    }
}

/// Compiled smart contract code with metadata
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CompiledContract {
    /// The platform this contract targets
    pub platform: ContractPlatform,
    /// The contract source code
    pub source_code: String,
    /// The contract bytecode (if applicable)
    pub bytecode: Option<Vec<u8>>,
    /// ABI (Application Binary Interface) for the contract
    pub abi: Option<String>,
    /// Gas estimate for deployment
    pub estimated_gas: Option<u64>,
    /// Warnings from compilation
    pub warnings: Vec<String>,
}

impl CompiledContract {
    /// Create a new compiled contract
    pub fn new(platform: ContractPlatform, source_code: String) -> Self {
        Self {
            platform,
            source_code,
            bytecode: None,
            abi: None,
            estimated_gas: None,
            warnings: Vec::new(),
        }
    }

    /// Add bytecode to the contract
    pub fn with_bytecode(mut self, bytecode: Vec<u8>) -> Self {
        self.bytecode = Some(bytecode);
        self
    }

    /// Add ABI to the contract
    pub fn with_abi(mut self, abi: String) -> Self {
        self.abi = Some(abi);
        self
    }

    /// Add gas estimate
    pub fn with_gas_estimate(mut self, gas: u64) -> Self {
        self.estimated_gas = Some(gas);
        self
    }

    /// Add a warning
    pub fn add_warning(&mut self, warning: String) {
        self.warnings.push(warning);
    }

    /// Check if contract has warnings
    pub fn has_warnings(&self) -> bool {
        !self.warnings.is_empty()
    }
}

/// Smart contract compiler for legal statutes
///
/// # Example
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
/// use legalis_core::smart_contract::{SmartContractCompiler, ContractPlatform};
///
/// let statute = Statute::new("tax-credit-001", "Age-Based Tax Credit", Effect::new(EffectType::Grant, "Tax credit of $1000"))
///     .with_precondition(Condition::Age { operator: ComparisonOp::GreaterOrEqual, value: 65 });
///
/// let compiler = SmartContractCompiler::new(ContractPlatform::Ethereum);
/// let contract = compiler.compile(&statute).expect("Compilation should succeed");
///
/// assert!(contract.source_code.contains("pragma solidity"));
/// assert!(contract.source_code.contains("age >= 65"));
///
/// // A Pattern condition has no contract encoding: an error, not a stub.
/// let pattern = Statute::new("p", "P", Effect::new(EffectType::Grant, "G"))
///     .with_precondition(Condition::Pattern {
///         attribute: "name".into(),
///         pattern: "x".into(),
///         negated: false,
///     });
/// assert!(compiler.compile(&pattern).is_err());
/// ```
pub struct SmartContractCompiler {
    platform: ContractPlatform,
    optimization_level: u8,
    include_comments: bool,
}

impl SmartContractCompiler {
    /// Create a new compiler for the specified platform
    pub fn new(platform: ContractPlatform) -> Self {
        Self {
            platform,
            optimization_level: 2,
            include_comments: true,
        }
    }

    /// Records an optimization level (0-3, clamped).
    ///
    /// The level is kept for callers that pass it on to a platform
    /// toolchain; it does not change the emitted code, which is the same
    /// at every level.
    pub fn with_optimization_level(mut self, level: u8) -> Self {
        self.optimization_level = level.min(3);
        self
    }

    /// The recorded optimization level.
    #[must_use]
    pub fn optimization_level(&self) -> u8 {
        self.optimization_level
    }

    /// Enable or disable code comments
    pub fn with_comments(mut self, include: bool) -> Self {
        self.include_comments = include;
        self
    }

    /// The inputs a compiled contract of `statute` takes (the same for every
    /// platform).
    ///
    /// # Errors
    ///
    /// As [`SmartContractCompiler::compile`].
    pub fn input_layout(&self, statute: &Statute) -> Result<ContractInputs, CompilationError> {
        ir::lower(statute).map(|l| l.inputs)
    }

    /// Compile a statute into a smart contract (see the
    /// [module documentation](self)).
    ///
    /// # Errors
    ///
    /// [`CompilationError::UnsupportedCondition`] for a condition without a
    /// contract encoding or a date before 1970;
    /// [`CompilationError::PlatformLimitation`] for more than
    /// [`MAX_CONTRACT_FLAGS`] flags;
    /// [`CompilationError::InvalidStructure`] for nesting deeper than 100.
    pub fn compile(&self, statute: &Statute) -> Result<CompiledContract, CompilationError> {
        let lowered = ir::lower(statute)?;
        let comments = self.include_comments;
        let mut contract = match self.platform {
            ContractPlatform::Ethereum => targets::solidity(statute, &lowered, comments)?,
            ContractPlatform::Solana => targets::solana(statute, &lowered, comments)?,
            ContractPlatform::Polkadot => targets::ink(statute, &lowered, comments)?,
            ContractPlatform::Algorand => targets::teal(statute, &lowered, comments)?,
            ContractPlatform::Wasm => targets::wasm(statute, &lowered, comments)?,
            ContractPlatform::Cardano => plutus::cardano(statute, &lowered, comments)?,
        };
        if statute.discretion_logic.is_some() {
            contract.add_warning(
                "discretionary logic is not encoded: the contract decides the period of \
                 validity, the preconditions and the exceptions only"
                    .to_string(),
            );
        }
        Ok(contract)
    }

    /// Sanitize identifier for smart contract name
    #[cfg(test)]
    fn sanitize_identifier(&self, id: &str) -> String {
        targets::identifier(id, "Statute")
    }
}

/// Compilation errors
#[derive(Debug, Clone, thiserror::Error)]
pub enum CompilationError {
    #[error("Unsupported condition: {0}")]
    UnsupportedCondition(String),

    #[error("Unsupported effect: {0}")]
    UnsupportedEffect(String),

    #[error("Invalid statute structure: {0}")]
    InvalidStructure(String),

    #[error("Platform limitation: {0}")]
    PlatformLimitation(String),
}
