//! An implementation for a UUPS proxy, and a beacon with its proxies.

use super::{SOLIDITY_HEAD, contract, insert};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::{ChainResult, to_pascal_case};
use crate::ident::checked_name;
use crate::types_19::{GeneratedContract, TargetPlatform};

fn proxy(template: &str, contract_name: &str, suffix: &str) -> ChainResult<GeneratedContract> {
    let name = to_pascal_case(contract_name);
    checked_name("contract", &name)?;
    let body = insert(template, &[("__NAME__", &name)]);
    Ok(contract(
        format!("{name}{suffix}"),
        format!("{SOLIDITY_HEAD}{body}"),
        TargetPlatform::Solidity,
        None,
    ))
}

impl ContractGenerator {
    /// An implementation for a UUPS proxy (ERC-1822), whose owner upgrades it.
    /// It imports version 5 of the OpenZeppelin contracts, plain and
    /// upgradeable.
    ///
    /// # Errors
    ///
    /// An error for a name that is no identifier.
    pub fn generate_uups_proxy(&self, contract_name: &str) -> ChainResult<GeneratedContract> {
        proxy(include_str!("uups.sol"), contract_name, "UUPS")
    }

    /// A beacon, and a factory for proxies that take their implementation from
    /// it. It imports version 5 of the OpenZeppelin contracts.
    ///
    /// # Errors
    ///
    /// An error for a name that is no identifier.
    pub fn generate_beacon_proxy(&self, contract_name: &str) -> ChainResult<GeneratedContract> {
        proxy(include_str!("beacon.sol"), contract_name, "Beacon")
    }
}
