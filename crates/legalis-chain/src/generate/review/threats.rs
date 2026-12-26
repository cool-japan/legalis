//! The threat model of a contract, from its functions and variables.

use legalis_core::clock::{Clock, SystemClock};

use super::facts::{Access, Entry, Facts, list, names};
use crate::contract_graph::{ContractGraph, NodeKind};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::generate::vulnerability_report::plain;
use crate::security_analysis::structure::analyze_structure;
use crate::security_analysis::{SecurityFinding, analyze_security, severity_rank};
use crate::types::{ThreatModelingConfig, ThreatModelingType};
use crate::types_19::GeneratedContract;

/// A way to harm the contract, and where the source is open to it.
struct Threat {
    name: &'static str,
    meaning: &'static str,
    /// What the source shows; empty when it shows nothing.
    seen: Vec<String>,
    question: &'static str,
}

/// Whether a call moves ether or tokens.
fn moves_value(call: &str) -> bool {
    let member = call.rsplit('.').next().unwrap_or(call).to_ascii_lowercase();
    call == "address.call"
        || ["transfer", "send", "mint"]
            .iter()
            .any(|w| member.contains(w))
}

fn on(what: &str, functions: &[&Entry]) -> Option<String> {
    (!functions.is_empty()).then(|| format!("{what}: {}", names(functions)))
}

fn threats(facts: &Facts) -> Vec<Threat> {
    let graph = &facts.graph;
    let open = |e: &Entry| e.access == Access::Anyone;
    let writes_role = |e: &Entry| facts.writes_role(e);
    let origin = (0..graph.nodes.len())
        .filter(|at| {
            graph.nodes[*at]
                .function
                .as_ref()
                .is_some_and(|f| f.uses_origin)
        })
        .collect::<Vec<_>>();
    let hidden: Vec<usize> = graph
        .of_kind(NodeKind::Variable)
        .filter(|at| {
            let words = format!(" {} ", graph.nodes[*at].declaration);
            !words.contains(" public ") && !words.contains(" constant ")
        })
        .collect();
    let mut spoofing: Vec<String> = Vec::new();
    if !origin.is_empty() {
        spoofing.push(format!(
            "`tx.origin` is the user at the start of the transaction, not the caller: {}",
            facts.titles(&origin)
        ));
    }
    if !facts.roles.is_empty() {
        spoofing.push(format!(
            "whoever holds the key of a role can use it: {}",
            facts.titles(&facts.roles)
        ));
    }
    vec![
        Threat {
            name: "Spoofing",
            meaning: "Somebody acts as another",
            seen: spoofing,
            question: "Who holds the keys of the roles, and what happens when one is lost?",
        },
        Threat {
            name: "Tampering",
            meaning: "Somebody changes what is not theirs to change",
            seen: on(
                "anyone can call these, and they change the state",
                &facts.functions(|e| open(e) && !e.writes.is_empty()),
            )
            .into_iter()
            .collect(),
            question: "May everybody change these variables for every key, or only for themselves?",
        },
        Threat {
            name: "Repudiation",
            meaning: "Nobody can show afterwards what happened",
            seen: on(
                "these change the state without an event",
                &facts.functions(|e| !e.writes.is_empty() && !e.emits),
            )
            .into_iter()
            .collect(),
            question: "Which steps have to be shown later, and does an event name who took them?",
        },
        Threat {
            name: "Information Disclosure",
            meaning: "Somebody reads what should stay secret",
            seen: (!hidden.is_empty())
                .then(|| {
                    format!(
                        "these have no getter, but everybody can read them in the storage: {}",
                        facts.titles(&hidden)
                    )
                })
                .into_iter()
                .collect(),
            question: "Is any argument or variable personal or secret? It is public for ever.",
        },
        Threat {
            name: "Denial of Service",
            meaning: "Somebody makes the contract useless",
            seen: [
                on(
                    "these have a loop, which fails when it needs too much gas",
                    &facts.functions(|e| e.loops),
                ),
                on(
                    "these fail when the contract they call fails, unless the result is handled",
                    &facts.functions(|e| !e.calls_out.is_empty()),
                ),
            ]
            .into_iter()
            .flatten()
            .collect(),
            question: "Can a caller make a list so long, or a receiver so hostile, that others are stuck?",
        },
        Threat {
            name: "Elevation of Privilege",
            meaning: "Somebody gains a power that was not given",
            seen: [
                on(
                    "anyone can call these, and they change who has a role",
                    &facts.functions(|e| open(e) && writes_role(e)),
                ),
                on(
                    "these run foreign code on the storage of the contract",
                    &facts.functions(|e| e.calls_out.iter().any(|c| c.ends_with(".delegatecall"))),
                ),
                on(
                    "these depend on modifiers or functions whose source was not supplied",
                    &facts.functions(|e| matches!(e.access, Access::Unknown(_))),
                ),
            ]
            .into_iter()
            .flatten()
            .collect(),
            question: "How is a role handed on, and can that be undone?",
        },
    ]
}

fn assets(facts: &Facts) -> String {
    let graph = &facts.graph;
    let written = facts.written();
    let outside = graph
        .of_kind(NodeKind::External)
        .map(|at| graph.nodes[at].name.clone());
    format!(
        "## Assets\n\n\
         - Ether comes in through: {}\n\
         - Ether or tokens move in: {}\n\
         - Roles, the variables that decide who may call: {}\n\
         - Other state that calls can change: {}\n\
         - Code of others that the contract relies on: {}\n\n\
         What they are worth, and to whom, is not in the source.\n\n",
        names(&facts.functions(|e| e.payable)),
        names(&facts.functions(|e| e.calls_out.iter().any(|c| moves_value(c)))),
        facts.titles(&facts.roles),
        facts.titles(&written),
        list(outside)
    )
}

fn findings(contract: &GeneratedContract) -> Vec<SecurityFinding> {
    let mut all = analyze_security(contract).findings;
    all.extend(analyze_structure(contract).unwrap_or_default());
    all.sort_by_key(|f| (std::cmp::Reverse(severity_rank(&f.severity)), f.line));
    all
}

fn place(finding: &SecurityFinding) -> String {
    finding
        .line
        .map_or_else(String::new, |line| format!(" (line {line})"))
}

fn stride(all: &[Threat], level: &str) -> String {
    let mut out = String::new();
    for threat in all {
        out.push_str(&format!(
            "{level} {}\n\n{}.\n\n",
            threat.name, threat.meaning
        ));
        if threat.seen.is_empty() {
            out.push_str("- The source shows no place for it that the rules know.\n");
        }
        for seen in &threat.seen {
            out.push_str(&format!("- {seen}\n"));
        }
        out.push_str(&format!("- [ ] {}\n\n", threat.question));
    }
    out
}

fn tree(facts: &Facts) -> String {
    let goals: [(&str, Vec<&Entry>); 3] = [
        ("Take a role", facts.functions(|e| facts.writes_role(e))),
        (
            "Take ether or tokens",
            facts.functions(|e| e.calls_out.iter().any(|c| moves_value(c))),
        ),
        (
            "Stop others from using the contract",
            facts.functions(|e| e.loops || !e.calls_out.is_empty()),
        ),
    ];
    let mut out = String::from(
        "## Attack Trees\n\nEach branch under a goal is one way to it (OR); the steps on a branch \
         are all needed (AND).\n\n```\n",
    );
    for (goal, ways) in goals {
        out.push_str(&format!("Goal: {goal}\n"));
        if ways.is_empty() {
            out.push_str("`- no function of the source leads there\n");
        }
        for (index, way) in ways.iter().enumerate() {
            let branch = if index + 1 == ways.len() { "`-" } else { "|-" };
            let first = match &way.access {
                Access::Anyone => "call it from any account".to_string(),
                Access::Checked => "pass the check of the caller, or steal its key".to_string(),
                Access::Unknown(names) => {
                    format!("pass {}, whose source is missing", names.join(", "))
                }
            };
            out.push_str(&format!(
                "{branch} {} (line {}): {first}{}\n",
                crate::ident::comment(&way.name).replace('`', "'"),
                way.line,
                if way.locked || way.calls_out.is_empty() {
                    ""
                } else {
                    "; it can be entered again during its calls"
                }
            ));
        }
    }
    out.push_str("```\n\n");
    out
}

fn flow(facts: &Facts) -> String {
    let graph = &facts.graph;
    let shown = |at: usize| {
        !matches!(
            graph.nodes[at].kind,
            NodeKind::View | NodeKind::Modifier | NodeKind::Constructor
        )
    };
    let open = facts.functions(|e| e.access == Access::Anyone);
    format!(
        "## Data Flow\n\nThin arrows are calls, dashed ones reads and thick ones writes.\n\n\
         ```mermaid\n{}```\n\n## Trust Boundaries\n\n\
         - From callers into the contract; anyone can cross it at: {}\n\
         - From the contract to the code of others: {}\n\
         - From the results of these calls back into the contract\n\n",
        graph.mermaid_of(shown),
        names(&open),
        list(
            graph
                .of_kind(NodeKind::External)
                .map(|at| graph.nodes[at].name.clone())
        )
    )
}

fn pasta(facts: &Facts, all: &[Threat], found: &[SecurityFinding]) -> String {
    let vulnerabilities: String = found
        .iter()
        .map(|f| format!("- **{:?}** {}{}\n", f.severity, plain(&f.title), place(f)))
        .collect();
    format!(
        "## PASTA\n\n\
         ### Stage 1: Objectives\n\n- [ ] State what the contract is for and what a failure costs; \
         the source does not say.\n\n\
         ### Stage 2: Technical Scope\n\n- Functions that change something: {}\n\
         - State variables: {}\n- Calls of other contracts: {}\n- Bases without a source: {}\n\n\
         ### Stage 3: Decomposition\n\nSee the entry points above. Roles: {}\n\n\
         ### Stage 4: Threats\n\n{}\
         ### Stage 5: Weaknesses\n\n{}\n\
         ### Stage 6: Attacks\n\n{}\n\
         ### Stage 7: Risk\n\n- [ ] Rate the likelihood and the damage of each point of stages 4 \
         to 6; the severities above\n  are those of the rules, not of this contract's use.\n\n",
        facts.entries.len(),
        facts.graph.of_kind(NodeKind::Variable).count(),
        facts.graph.of_kind(NodeKind::External).count(),
        list(facts.graph.missing.iter().cloned()),
        facts.titles(&facts.roles),
        stride(all, "####"),
        if vulnerabilities.is_empty() {
            "The rules found nothing.\n"
        } else {
            &vulnerabilities
        },
        tree(facts).replacen("## Attack Trees\n\n", "", 1),
    )
}

fn mitigations(facts: &Facts) -> String {
    let changes = |e: &Entry| !e.writes.is_empty() || !e.calls_out.is_empty();
    let has = |such: &dyn Fn(&Entry) -> bool| {
        let with = names(&facts.functions(|e| changes(e) && such(e)));
        let without = names(&facts.functions(|e| changes(e) && !such(e)));
        format!("with: {with}; without: {without}")
    };
    format!(
        "## Mitigations\n\nIn the source, for the functions that change something:\n\n\
         - Check of the caller, {}\n\
         - Guard against re-entry by its name, {}\n\
         - Event, {}\n\n\
         To decide:\n\n\
         - [ ] More than one key for each role\n\
         - [ ] A delay before a change by a role takes effect\n\
         - [ ] A way to stop the contract, and who may use it\n\
         - [ ] Watching the events, and somebody who acts on them\n\n",
        has(&|e| e.access == Access::Checked),
        has(&|e| e.locked),
        has(&|e| e.emits)
    )
}

impl ContractGenerator {
    /// The threat model of [`Self::generate_threat_model_at`], with the date
    /// of the system.
    ///
    /// # Errors
    ///
    /// As that method.
    pub fn generate_threat_model(
        &self,
        contract: &GeneratedContract,
        config: &ThreatModelingConfig,
    ) -> ChainResult<String> {
        self.generate_threat_model_at(contract, config, &SystemClock)
    }

    /// Writes a threat model of a Solidity contract from its functions and
    /// variables: who can call what, what that changes, and which questions
    /// the source leaves open. It names functions, not general advice.
    ///
    /// The four kinds of model order the same facts: STRIDE by kind of
    /// threat, PASTA by its seven stages, attack trees by goal, and data flow
    /// as a diagram with the boundaries of trust. The scenarios are the
    /// findings of the rules. What the rules do not know is not in it.
    ///
    /// # Errors
    ///
    /// As [`ContractGraph::of`].
    pub fn generate_threat_model_at(
        &self,
        contract: &GeneratedContract,
        config: &ThreatModelingConfig,
        clock: &dyn Clock,
    ) -> ChainResult<String> {
        let facts = Facts::of(ContractGraph::of(contract, &[])?);
        let all = threats(&facts);
        let found = findings(contract);
        let mut out = format!(
            "# Threat Model\n\n**Contract:** {}\n**Platform:** {:?}\n**Kind of model:** {:?}\n\
             **Date:** {}\n\n{}## Entry Points\n\n{}\n",
            plain(&contract.name),
            contract.platform,
            config.model_type,
            clock.today().format("%Y-%m-%d"),
            facts.missing(),
            facts.table()
        );
        if config.include_assets {
            out.push_str(&assets(&facts));
        }
        match config.model_type {
            ThreatModelingType::Stride => {
                out.push_str(&format!("## STRIDE\n\n{}", stride(&all, "###")));
            }
            ThreatModelingType::Pasta => out.push_str(&pasta(&facts, &all, &found)),
            ThreatModelingType::AttackTrees => out.push_str(&tree(&facts)),
            ThreatModelingType::DataFlow => out.push_str(&flow(&facts)),
        }
        if config.include_scenarios {
            out.push_str("## Scenarios\n\n");
            if found.is_empty() {
                out.push_str("The rules found no pattern of a known attack.\n\n");
            }
            for f in &found {
                out.push_str(&format!(
                    "### {}{}\n\n- Kind: {} ({:?})\n- Why: {}\n- Remedy: {}\n\n",
                    plain(&f.title),
                    place(f),
                    f.category.label(),
                    f.severity,
                    plain(&f.explanation),
                    plain(&f.remediation)
                ));
            }
        }
        if config.include_mitigations {
            out.push_str(&mitigations(&facts));
        }
        out.push_str(
            "## Limits\n\nWritten from the source alone, by rules. Go through it with the people \
             who know what the\ncontract is for, and write it anew when the source changes.\n",
        );
        Ok(out)
    }
}
