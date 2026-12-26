#![allow(clippy::unwrap_in_result)]

//! Legalis-Chain: Smart contract export for Legalis-RS.
//!
//! [`ContractGenerator`] writes the source of a contract, module or circuit
//! that checks the conditions of a deterministic statute, for the targets of
//! [`TargetPlatform`]. What a target cannot express is an error, never a
//! check that is left out. [`verifiers`] writes contracts that verify proofs,
//! [`evm`] has the hashes that EVM contracts use, [`natural_language`] is the
//! interface of a model that reads a rule in words, [`vulnerability_model`]
//! that of one that reviews contracts, and [`compiler`] that of a Solidity
//! compiler. [`contract_graph`] shows what the functions of a contract call,
//! read and write, [`storage_layout`] compares the storage of two versions of
//! a contract, and [`publication`] identifies, publishes and anchors what was
//! generated.
//!
//! The output is source code. Compile, test and review it before deployment.

mod autonomous;
pub mod compiler;
mod composition;
pub mod contract_graph;
mod contractgenerator_impl;
mod contractgenerator_impl_1;
mod contractgenerator_impl_2;
mod contractgenerator_impl_3;
mod contractgenerator_impl_4;
mod contractgenerator_impl_6;
mod contractgenerator_impl_7;
mod contractgenerator_type;
mod error_ext;
pub mod evm;
mod evolution;
mod exceptions;
mod functions;
mod generate;
mod ident;
mod lowering;
pub mod natural_language;
mod process;
pub mod publication;
mod security_analysis;
mod solidity;
pub mod storage_layout;
mod tokenization;
mod trait_impls;
mod types;
mod types_19;
pub mod verifiers;
pub mod vulnerability_model;

// Re-export public API
pub use autonomous::*;
pub use composition::*;
pub use contractgenerator_type::*;
pub use evolution::*;
pub use functions::*;
pub use generate::layer2::compress_calldata;
pub use generate::property_tests::{PropertyTestKind, PropertyTestOptions};
pub use generate::source_reports::outline::SourceOutline;
pub use ident::{check_distinct_identifiers, contract_identifier};
pub use security_analysis::*;
pub use tokenization::*;
pub use types::*;
pub use types_19::*;
