//! A drawing of a set of contracts.

use super::dependencies::{check_names, dependencies, how, label, quoted_path};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::solidity::ast::ContractKind;
use crate::solidity::scope::Sources;
use crate::types_19::GeneratedContract;

/// What a source is about: its main contract, or, when it declares several
/// and none has its name, the first one.
fn kind_of(sources: &Sources<'_>, unit: usize) -> Option<ContractKind> {
    let id = sources
        .main(unit)
        .ok()
        .or_else(|| sources.ids().find(|id| id.unit == unit))?;
    Some(sources.contract(id).kind)
}

impl ContractGenerator {
    /// A diagram in the language of mermaid of the contracts and of how each
    /// needs the others, and how many there are of each kind.
    ///
    /// # Errors
    ///
    /// An error when two contracts have the same name, and for sources that
    /// are not Solidity or cannot be read.
    pub fn generate_contract_graph_visualization(
        &self,
        contracts: &[GeneratedContract],
    ) -> ChainResult<String> {
        check_names(contracts)?;
        let sources = Sources::read(contracts, "a contract graph")?;
        let found = dependencies(&sources);
        let mut out = String::from(
            "# Contract Architecture Visualization\n\n## System Overview\n\n```mermaid\ngraph TB;\n\
             \x20   classDef contract fill:#e1f5ff,stroke:#01579b,stroke-width:2px;\n\
             \x20   classDef library fill:#fff3e0,stroke:#e65100,stroke-width:2px;\n\
             \x20   classDef interface fill:#f3e5f5,stroke:#4a148c,stroke-width:2px;\n\n",
        );
        let (mut concrete, mut abstracts, mut libraries, mut interfaces, mut others) =
            (0, 0, 0, 0, 0);
        for (index, contract) in contracts.iter().enumerate() {
            let (class, count) = match kind_of(&sources, index) {
                Some(ContractKind::Contract) => (":::contract", &mut concrete),
                Some(ContractKind::Abstract) => (":::contract", &mut abstracts),
                Some(ContractKind::Library) => (":::library", &mut libraries),
                Some(ContractKind::Interface) => (":::interface", &mut interfaces),
                None => ("", &mut others),
            };
            *count += 1;
            out.push_str(&format!("    c{index}[\"{}\"]{class}\n", label(contract)));
        }
        out.push('\n');
        for ((user, used), ways) in &found.edges {
            let how = how(ways);
            let arrow = if how == "inherits from" {
                "-.->"
            } else {
                "-->"
            };
            out.push_str(&format!("    c{user} {arrow}|{how}| c{used}\n"));
        }
        out.push_str("```\n\n## Component Breakdown\n\n");
        for (what, count) in [
            ("Contracts", concrete),
            ("Abstract contracts", abstracts),
            ("Libraries", libraries),
            ("Interfaces", interfaces),
            ("Sources without a contract", others),
            ("Total", contracts.len()),
        ] {
            out.push_str(&format!("- **{what}**: {count}\n"));
        }
        let outside: Vec<String> = found
            .external
            .iter()
            .map(|path| format!("from a package: {}", quoted_path(path)))
            .chain(found.missing.iter().cloned())
            .collect();
        if !outside.is_empty() {
            out.push_str("\nNot in the diagram:\n\n");
            for line in outside {
                out.push_str(&format!("- {line}\n"));
            }
        }
        Ok(out)
    }
}
