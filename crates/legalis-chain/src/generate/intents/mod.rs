//! Intents: outcomes that a solver brings about and is paid for when they are
//! there. One intent, with or without protection against reordering; several
//! that belong together; and a register of solvers.
//!
//! Every contract calls its solver through the interface `IIntentSolver`
//! (`solver.sol`, `solver.vy`), checks the pre- and postconditions around the
//! call, and pays afterwards.

mod composition;
mod conditions;
mod spec;
#[cfg(test)]
pub(crate) mod tests;

pub(crate) use conditions::word;

use super::control::keep;
use super::{SOLIDITY_HEAD, abi, insert, refuse};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::{ChainResult, to_pascal_case};
use crate::ident::{checked_address, checked_name, quoted};
use crate::types::SolverNetworkConfig;
use crate::types_19::{ChainError, GeneratedContract, TargetPlatform};

/// A template of this folder in one of the two languages.
struct Template {
    solidity: &'static str,
    vyper: &'static str,
}

/// The file with the parts that were asked for. The Solidity one starts with
/// its license and compiler version, and with `head`.
fn text(vyper: bool, template: &Template, head: &str, parts: &[(&str, bool)]) -> String {
    if vyper {
        keep(template.vyper, parts)
    } else {
        format!("{SOLIDITY_HEAD}{head}{}", keep(template.solidity, parts))
    }
}

impl ContractGenerator {
    /// The language of the contracts of this module.
    fn intent_language(&self, what: &str) -> ChainResult<bool> {
        match self.platform {
            TargetPlatform::Solidity => Ok(false),
            TargetPlatform::Vyper => Ok(true),
            other => Err(ChainError::no_template(what, other)),
        }
    }

    /// Generates the register of a solver network, in Solidity or Vyper.
    ///
    /// The account at `registry_address` admits solvers. The one at
    /// `settlement_address` opens intents for one of the `supported_chains`
    /// (for any chain when there are none), chooses among the offers of the
    /// solvers, deposits the fee, and says once per intent whether the
    /// outcome was there. The fee and the reputation follow that. An address
    /// that is empty in the configuration is an argument of the constructor.
    ///
    /// With `mev_protection` the offers are sealed: a solver submits the hash
    /// of its offer first and reveals it when no offer is taken any more, so
    /// that nobody undercuts what is waiting to be included in a block.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for an address that is none and for a
    /// chain that is named twice or, in Vyper, by more than 64 bytes; an error
    /// that [`ChainError::is_unsupported`] recognises for other platforms.
    pub fn generate_solver_network_contract(
        &self,
        config: &SolverNetworkConfig,
    ) -> ChainResult<GeneratedContract> {
        let name = format!("SolverNetwork{}", to_pascal_case(&config.name));
        let source = if self.intent_language("Solver networks")? {
            self.generate_vyper_solver_network(config, &name)?
        } else {
            self.generate_solidity_solver_network(config, &name)?
        };
        abi::described(name, source, self.platform)
    }

    /// The Solidity source of [`Self::generate_solver_network_contract`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_solidity_solver_network(
        &self,
        config: &SolverNetworkConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        network(config, contract_name, false)
    }

    /// The Vyper source of [`Self::generate_solver_network_contract`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_vyper_solver_network(
        &self,
        config: &SolverNetworkConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        network(config, contract_name, true)
    }
}

fn network(config: &SolverNetworkConfig, name: &str, vyper: bool) -> ChainResult<String> {
    checked_name("contract name", name)?;
    let mut parameters = Vec::new();
    let mut address = |what: &str, given: &str, argument: &'static str| {
        if given.trim().is_empty() {
            parameters.push(if vyper {
                format!("{argument}: address")
            } else {
                format!("address {argument}")
            });
            Ok(argument.to_string())
        } else {
            checked_address(what, given)
        }
    };
    let names = if vyper {
        ["first_registry", "first_settlement"]
    } else {
        ["firstRegistry", "firstSettlement"]
    };
    let registry = address("registry address", &config.registry_address, names[0])?;
    let settlement = address("settlement address", &config.settlement_address, names[1])?;
    let mut chains = String::new();
    for (at, chain) in config.supported_chains.iter().enumerate() {
        if config.supported_chains[..at].contains(chain) {
            return refuse(format!("the chain {} is there twice", quoted(chain)));
        }
        if vyper && chain.len() > 64 {
            return refuse("the name of a chain is longer than 64 bytes");
        }
        let chain = quoted(chain);
        chains.push_str(&if vyper {
            format!("    self.supported_chain[keccak256(\"{chain}\")] = True\n")
        } else {
            format!("        supportedChain[keccak256(bytes(\"{chain}\"))] = true;\n")
        });
    }
    let template = Template {
        solidity: include_str!("network.sol"),
        vyper: include_str!("network.vy"),
    };
    let parts = [
        ("sealed", config.mev_protection),
        ("chains", !config.supported_chains.is_empty()),
    ];
    Ok(insert(
        &text(vyper, &template, "", &parts),
        &[
            ("__PARAMETERS__", &parameters.join(", ")),
            ("__REGISTRY__", &registry),
            ("__SETTLEMENT__", &settlement),
            ("__CHAINS__", &chains),
            ("__NAME__", name),
        ],
    ))
}
