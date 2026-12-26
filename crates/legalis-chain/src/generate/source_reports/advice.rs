//! What the other reports of this module found, in one.

use super::storage::{contract_packing, struct_packing};
use super::{Suggestion, calldata, constants, dead_code, heading, listed, loops};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::solidity::scope::Sources;
use crate::types_19::GeneratedContract;

fn section<'a>(title: &str, about: &str, all: impl Iterator<Item = &'a Suggestion>) -> String {
    let lines = listed(all, "Nothing found.");
    format!("## {title}\n\n{about}\n\n{lines}\n")
}

impl ContractGenerator {
    /// What in a source makes the compiled contract larger or its calls more
    /// expensive than they have to be: variables that can be `constant` or
    /// `immutable`, orders of variables that take fewer slots, parameters
    /// that need no copy, loops that can be written out, and code that
    /// nothing uses.
    ///
    /// Each point names a line of the source. How much it is worth depends on
    /// the compiler and its settings, and is not estimated:
    /// [`Self::generate_contract_size_report`] and
    /// [`Self::generate_gas_report`] measure it.
    ///
    /// # Errors
    ///
    /// An error for a source that is not Solidity or cannot be read.
    pub fn generate_bytecode_optimization(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        let sources = Sources::read([contract], "bytecode optimization")?;
        let (mut fixed, mut copied, mut rounds) = (Vec::new(), Vec::new(), Vec::new());
        let mut packing = String::new();
        for id in sources.ids() {
            fixed.extend(constants::suggestions(&sources, id)?);
            copied.extend(calldata::suggestions(&sources, id)?);
            rounds.extend(loops::suggestions(&sources, id)?);
            let of = sources.contract(id);
            let found = contract_packing(&sources, id)?;
            if found.order.is_some() {
                packing.push_str(&format!("### {}\n\n{}", of.name, found.text));
            }
            for declared in &of.members.structs {
                if let Some(text) = struct_packing(&sources, id, declared)? {
                    packing.push_str(&format!("### {}.{}\n\n{text}", of.name, declared.name));
                }
            }
        }
        if packing.is_empty() {
            packing.push_str("Nothing found.\n\n");
        }
        let unused = dead_code::suggestions(&sources)?;
        let mut report = heading("Bytecode Optimization", contract);
        report.push_str(&section(
            "Constant and Immutable Variables",
            "Their values are part of the code, and are read without the storage.",
            fixed.iter(),
        ));
        report.push_str(&format!(
            "## Order in the Storage\n\nVariables that share a slot are read and written together. \
             A new order moves them,\nwhich a new version of a contract behind a proxy must not \
             do.\n\n{packing}"
        ));
        report.push_str(&section(
            "Parameters without a Copy",
            "`calldata` is read in place, `memory` is copied first.",
            copied.iter().filter(|s| s.edit.is_some()),
        ));
        report.push_str(&section(
            "Loops",
            "Written out, a loop needs no counter, and makes the code larger.",
            rounds.iter().filter(|s| s.edit.is_some()),
        ));
        report.push_str(&section(
            "Unused Code",
            "What nothing uses can go.",
            unused.iter(),
        ));
        report.push_str(
            "None of this was measured. The size of the code under several settings of the\n\
             compiler is in the result of `generate_contract_size_report`, and the gas of the\n\
             functions in that of `generate_gas_report`; both take a compiler.\n",
        );
        Ok(report)
    }
}
