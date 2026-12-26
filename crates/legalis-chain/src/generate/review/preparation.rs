//! What to have ready before auditors look at a contract.

use legalis_core::clock::{Clock, SystemClock};

use super::audit::practices;
use super::facts::{Access, Facts, list, names};
use crate::contract_graph::{ContractGraph, NodeKind};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::generate::vulnerability_report::plain;
use crate::types_19::{AuditPreparationConfig, GeneratedContract};

fn scope(contract: &GeneratedContract, facts: &Facts) -> String {
    let graph = &facts.graph;
    let count = |kind| graph.of_kind(kind).count();
    format!(
        "## Scope\n\n\
         - Lines of the source: {}\n\
         - Functions that change something: {}\n\
         - Functions that only read: {}\n\
         - Internal functions and modifiers: {}\n\
         - State variables: {}\n\
         - Calls of other contracts: {}\n\n{}{}\n",
        contract.source.lines().count(),
        count(NodeKind::Entry),
        count(NodeKind::View),
        count(NodeKind::Internal) + count(NodeKind::Modifier),
        count(NodeKind::Variable),
        list(
            graph
                .of_kind(NodeKind::External)
                .map(|at| graph.nodes[at].name.clone())
        ),
        facts.missing(),
        facts.table()
    )
}

fn documentation(contract: &GeneratedContract) -> ChainResult<String> {
    let practices = practices(contract)?;
    let mut out = format!(
        "## Documentation\n\nDocumented functions that can be called from outside: {} of {}.\n\n",
        practices.documented, practices.outside
    );
    for line in &practices.lines {
        out.push_str(&format!("- [ ] {line}\n"));
    }
    // A marker counts as a word of its own.
    for (number, line) in contract.source.lines().enumerate() {
        let open = line
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| ["TODO", "FIXME", "XXX", "HACK"].contains(&word));
        if open {
            out.push_str(&format!(
                "- [ ] line {}: unfinished work is noted here\n",
                number + 1
            ));
        }
    }
    out.push_str(
        "- [ ] Write down what the contract is for, what must always hold, and what is known not \
         to work\n- [ ] Write down who deploys it, with which arguments and which keys\n\n",
    );
    Ok(out)
}

fn coverage(facts: &Facts) -> String {
    let mut out = String::from(
        "## Tests\n\nThis crate runs no tests and measures no coverage; `forge coverage` does. \
         What the source asks\ntests for:\n\n",
    );
    for e in &facts.entries {
        let mut cases = vec!["succeeds".to_string()];
        if e.access != Access::Anyone {
            cases.push("refuses a caller without the right".to_string());
        }
        if !e.writes.is_empty() {
            cases.push(format!("changes {}", facts.titles(&e.writes)));
        }
        if !e.calls_out.is_empty() {
            cases.push(format!(
                "{} fails, or enters again",
                list(e.calls_out.iter().cloned())
            ));
        }
        if e.loops {
            cases.push("the longest list that is possible".to_string());
        }
        out.push_str(&format!("- [ ] {}: {}\n", plain(&e.name), cases.join("; ")));
    }
    out.push('\n');
    out
}

fn checklist(contract: &GeneratedContract, facts: &Facts) -> String {
    let ask = |what: &str, functions: String| {
        if functions == "none" {
            String::new()
        } else {
            format!("- [ ] {what}: {functions}\n")
        }
    };
    let mut out = String::from("## Security\n\nTo answer before the audit:\n\n");
    out.push_str(&ask(
        "Anyone can call these and change the state; is that intended",
        names(&facts.functions(|e| e.access == Access::Anyone && !e.writes.is_empty())),
    ));
    out.push_str(&ask(
        "Modifiers or functions without a source may guard these; supply it",
        names(&facts.functions(|e| matches!(e.access, Access::Unknown(_)))),
    ));
    out.push_str(&ask(
        "These call others without a guard against re-entry by name; is the state written first",
        names(&facts.functions(|e| !e.calls_out.is_empty() && !e.locked)),
    ));
    out.push_str(&ask(
        "These have a loop; what is its greatest length",
        names(&facts.functions(|e| e.loops)),
    ));
    out.push_str(&ask(
        "Who holds these roles, and how are they handed on",
        facts.titles(&facts.roles),
    ));
    let graph = &facts.graph;
    let assembly: Vec<usize> = (0..graph.nodes.len())
        .filter(|at| {
            graph.nodes[*at]
                .function
                .as_ref()
                .is_some_and(|f| f.assembly)
        })
        .collect();
    out.push_str(&ask(
        "These use assembly; explain it",
        facts.titles(&assembly),
    ));
    out.push_str(&format!(
        "- [ ] Repair or explain what `generate_intelligent_audit` lists for {}\n\n",
        plain(&contract.name)
    ));
    out
}

impl ContractGenerator {
    /// The guide of [`Self::generate_audit_preparation_guide_at`], with the
    /// date of the system.
    ///
    /// # Errors
    ///
    /// As that method.
    pub fn generate_audit_preparation_guide(
        &self,
        contract: &GeneratedContract,
        config: &AuditPreparationConfig,
    ) -> ChainResult<String> {
        self.generate_audit_preparation_guide_at(contract, config, &SystemClock)
    }

    /// Lists what to have ready before a Solidity contract goes to auditors:
    /// its scope in numbers, what its documentation lacks, the cases that
    /// tests should have for each function, the questions its functions
    /// raise, and a diagram of them.
    ///
    /// No test is run and no coverage measured. A point is left open until a
    /// person ticks it.
    ///
    /// # Errors
    ///
    /// As [`ContractGraph::of`].
    pub fn generate_audit_preparation_guide_at(
        &self,
        contract: &GeneratedContract,
        config: &AuditPreparationConfig,
        clock: &dyn Clock,
    ) -> ChainResult<String> {
        let facts = Facts::of(ContractGraph::of(contract, &[])?);
        let mut out = format!(
            "# Security Audit Preparation Guide\n\n**Contract:** {}\n**Platform:** {:?}\n",
            plain(&contract.name),
            contract.platform
        );
        if let Some(firm) = &config.audit_firm {
            out.push_str(&format!("**Audit Firm:** {}\n", plain(firm)));
        }
        out.push_str(&format!(
            "**Date:** {}\n\n{}",
            clock.today().format("%Y-%m-%d"),
            scope(contract, &facts)
        ));
        out.push('\n');
        if config.include_docs_review {
            out.push_str(&documentation(contract)?);
        }
        if config.include_coverage {
            out.push_str(&coverage(&facts));
        }
        if config.include_checklist {
            out.push_str(&checklist(contract, &facts));
        }
        if config.include_diagrams {
            out.push_str(&format!(
                "## Diagram\n\nThin arrows are calls, dashed ones reads and thick ones writes.\n\n\
                 ```mermaid\n{}```\n\n",
                facts.graph.mermaid()
            ));
        }
        out.push_str(
            "## To Hand Over\n\n\
             - [ ] The source at a fixed revision, with its dependencies and compiler settings\n\
             - [ ] The tests, and how to run them\n\
             - [ ] Reports of earlier audits, and what became of their findings\n\
             - [ ] Somebody who answers the questions of the auditors\n",
        );
        Ok(out)
    }
}
