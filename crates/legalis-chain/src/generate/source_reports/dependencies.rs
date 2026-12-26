//! Which contract of a set needs which other.

use std::collections::{BTreeMap, BTreeSet};

use crate::composition::DependencyGraph;
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::comment;
use crate::solidity::ast::*;
use crate::solidity::scope::Sources;
use crate::solidity::usage::{expression_names, function_names, type_names};
use crate::types_19::{ChainError, GeneratedContract};

/// How one source needs another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Need {
    /// Its code is compiled into the contract.
    Inherits,
    /// The contract creates it, and so carries its code.
    Creates,
    /// A library with functions that can be called from outside: it is
    /// deployed first, and its address is linked in.
    Links,
    /// It only names it.
    Mentions,
}

/// What the sources need.
#[derive(Debug, Default)]
pub(super) struct Dependencies {
    /// `(user, used)`, by position, with every way.
    pub(super) edges: BTreeMap<(usize, usize), BTreeSet<Need>>,
    /// Imports of files that were not supplied, and names that no file has.
    pub(super) missing: Vec<String>,
    /// Imports of packages.
    pub(super) external: BTreeSet<String>,
}

/// The file name of an import without its extension.
fn stem(path: &str) -> &str {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.strip_suffix(".sol").unwrap_or(file)
}

/// What a file of the project declares, by name.
fn declares(unit: &SourceUnit, name: &str) -> bool {
    let free = &unit.free;
    unit.contracts.iter().any(|c| c.name == name)
        || free.structs.iter().any(|s| s.name == name)
        || free.enums.iter().any(|e| e.name == name)
        || free.value_types.iter().any(|(n, _)| n == name)
        || free.functions.iter().any(|f| f.name == name)
        || free.variables.iter().any(|v| v.name == name)
        || free.errors.iter().any(|(n, ..)| n == name)
        || free.events.iter().any(|(n, ..)| n == name)
}

/// The names that a contract inherits from, creates, and mentions.
fn needs(contract: &Contract) -> [BTreeSet<String>; 3] {
    let last = |path: &str| path.rsplit('.').next().unwrap_or(path).to_string();
    let bases = contract.bases.iter().map(|b| last(&b.name)).collect();
    let mut created = BTreeSet::new();
    let mut mentioned = BTreeSet::new();
    let mut look = |e: &Expr| {
        e.walk(&mut |e| {
            if let ExprKind::New(TypeName::User(path)) = &e.kind {
                created.insert(last(path));
            }
        });
    };
    for f in &contract.members.functions {
        mentioned.extend(function_names(f));
        walk_expressions(f.body.as_deref().unwrap_or_default(), &mut |e| look(e));
    }
    for v in &contract.members.variables {
        type_names(&v.kind, &mut mentioned);
        if let Some(value) = &v.value {
            look(value);
            expression_names(value, &mut mentioned);
        }
    }
    for (_, kind) in contract.members.structs.iter().flat_map(|s| &s.members) {
        type_names(kind, &mut mentioned);
    }
    for using in &contract.members.usings {
        mentioned.extend(
            using
                .names
                .iter()
                .flat_map(|n| n.split('.'))
                .map(Into::into),
        );
    }
    [bases, created, mentioned]
}

pub(super) fn dependencies(sources: &Sources<'_>) -> Dependencies {
    let mut out = Dependencies::default();
    for (user, unit) in sources.units.iter().enumerate() {
        let mut visible: Vec<usize> = Vec::new();
        for import in &unit.tree.imports {
            let file = stem(&import.path);
            let found = (0..sources.units.len())
                .filter(|other| *other != user)
                .find(|other| {
                    let other = &sources.units[*other];
                    other.name == file || other.tree.contracts.iter().any(|c| c.name == file)
                });
            match found {
                Some(used) => {
                    visible.push(used);
                    out.edges
                        .entry((user, used))
                        .or_default()
                        .insert(Need::Mentions);
                    for (name, _) in &import.symbols {
                        // A file passes on what it imports itself.
                        let other = &sources.units[used].tree;
                        if !declares(other, name) && other.imports.is_empty() {
                            out.missing.push(format!(
                                "{} imports {name} from {}, which does not declare it",
                                comment(unit.name),
                                comment(&import.path)
                            ));
                        }
                    }
                }
                None if import.path.starts_with('.') => out.missing.push(format!(
                    "{} imports {}, which was not supplied",
                    comment(unit.name),
                    comment(&import.path)
                )),
                None => {
                    out.external.insert(import.path.clone());
                }
            }
        }
        for contract in &unit.tree.contracts {
            for (names, need) in
                needs(contract)
                    .into_iter()
                    .zip([Need::Inherits, Need::Creates, Need::Mentions])
            {
                for name in names {
                    if declares(&unit.tree, &name) {
                        continue;
                    }
                    let owners: Vec<usize> = (0..sources.units.len())
                        .filter(|other| {
                            let all = &sources.units[*other].tree.contracts;
                            all.iter().any(|c| c.name == name)
                        })
                        .collect();
                    // Not one of these sources, or a word of another meaning.
                    let [used] = owners[..] else { continue };
                    if visible.is_empty() && unit.tree.imports.is_empty() {
                        if need != Need::Mentions {
                            out.missing.push(format!(
                                "{} uses {name} of {} without an import",
                                comment(unit.name),
                                comment(sources.units[used].name)
                            ));
                        } else {
                            continue;
                        }
                    }
                    let ways = out.edges.entry((user, used)).or_default();
                    ways.insert(need);
                    let linked = sources.units[used].tree.contracts.iter().any(|c| {
                        c.name == name
                            && c.kind == ContractKind::Library
                            && c.members.functions.iter().any(|f| {
                                matches!(f.visibility, Visibility::External | Visibility::Public)
                            })
                    });
                    if linked {
                        ways.insert(Need::Links);
                    }
                }
            }
        }
    }
    out.missing.sort();
    out.missing.dedup();
    out
}

/// The groups that need each other, each in the order given.
pub(super) fn cycles(count: usize, found: &Dependencies) -> Vec<Vec<usize>> {
    let mut next: Vec<Vec<usize>> = vec![Vec::new(); count];
    for (user, used) in found.edges.keys() {
        next[*user].push(*used);
    }
    let reach: Vec<BTreeSet<usize>> = (0..count)
        .map(|start| {
            let mut seen = BTreeSet::new();
            let mut work = next[start].clone();
            while let Some(node) = work.pop() {
                if seen.insert(node) {
                    work.extend(&next[node]);
                }
            }
            seen
        })
        .collect();
    let mut out: Vec<Vec<usize>> = Vec::new();
    for node in 0..count {
        if reach[node].contains(&node) && !out.iter().any(|group| group.contains(&node)) {
            out.push(
                (0..count)
                    .filter(|other| reach[node].contains(other) && reach[*other].contains(&node))
                    .collect(),
            );
        }
    }
    out
}

/// The positions in an order in which everything comes after what it needs.
/// Members of a cycle stay together in the order given.
pub(super) fn order(sources: &Sources<'_>, found: &Dependencies) -> ChainResult<Vec<usize>> {
    let count = sources.units.len();
    let groups = cycles(count, found);
    // One node per group.
    let node = |unit: usize| {
        groups
            .iter()
            .find(|group| group.contains(&unit))
            .map_or(unit, |group| group[0])
    };
    let mut graph = DependencyGraph::new();
    for unit in 0..count {
        graph.add_node(&node(unit).to_string())?;
    }
    for (user, used) in found.edges.keys() {
        let (user, used) = (node(*user), node(*used));
        if user != used {
            graph.add_dependency(&user.to_string(), &used.to_string())?;
        }
    }
    Ok(graph
        .topological_order()?
        .iter()
        .filter_map(|name| name.parse::<usize>().ok())
        .flat_map(|first| (0..count).filter(move |unit| node(*unit) == first))
        .collect())
}

/// The name of a contract as a label of mermaid, without the characters that
/// would end it.
pub(super) fn label(contract: &GeneratedContract) -> String {
    comment(&contract.name)
        .chars()
        .map(|c| if matches!(c, '"' | '#') { ' ' } else { c })
        .collect()
}

/// The path of an import as code in Markdown, on one line.
pub(super) fn quoted_path(path: &str) -> String {
    format!("`{}`", path.escape_debug().to_string().replace('`', "'"))
}

/// An error when two of the contracts have the same name.
pub(super) fn check_names(contracts: &[GeneratedContract]) -> ChainResult<()> {
    let mut names = BTreeSet::new();
    for contract in contracts {
        if !names.insert(&contract.name) {
            return Err(ChainError::GenerationError(format!(
                "two contracts are named {}",
                comment(&contract.name)
            )));
        }
    }
    Ok(())
}

/// How the first contract of an edge needs the second, in words.
pub(super) fn how(ways: &BTreeSet<Need>) -> &'static str {
    if ways.contains(&Need::Inherits) {
        "inherits from"
    } else if ways.contains(&Need::Creates) {
        "creates"
    } else if ways.contains(&Need::Links) {
        "is linked to"
    } else {
        "refers to"
    }
}

impl ContractGenerator {
    /// The names of the contracts in an order in which each comes after all
    /// that it needs: what it inherits from, creates, is linked to or refers
    /// to in its source. Contracts that do not depend on each other keep the
    /// order of the input where possible. Imports of packages are ignored.
    ///
    /// # Errors
    ///
    /// An error that names the members of a cycle, also of one that consists
    /// of imports only; and an error when two contracts have the same name,
    /// when a source is missing, is not Solidity or cannot be read.
    pub fn deployment_order(&self, contracts: &[GeneratedContract]) -> ChainResult<Vec<String>> {
        check_names(contracts)?;
        let sources = Sources::read(contracts, "a deployment order")?;
        let found = dependencies(&sources);
        if !found.missing.is_empty() {
            return Err(ChainError::GenerationError(format!(
                "no deployment order: {}",
                found.missing.join("; ")
            )));
        }
        if let Some(cycle) = cycles(contracts.len(), &found).first() {
            let names: Vec<String> = cycle.iter().map(|i| comment(&contracts[*i].name)).collect();
            return Err(ChainError::GenerationError(format!(
                "no deployment order: circular dependency among {}",
                names.join(", ")
            )));
        }
        Ok(order(&sources, &found)?
            .into_iter()
            .map(|index| contracts[index].name.clone())
            .collect())
    }

    /// Which of the contracts needs which other, an order in which everything
    /// comes after what it needs, cycles, and what is missing.
    ///
    /// # Errors
    ///
    /// An error when two contracts have the same name, and for sources that
    /// are not Solidity or cannot be read.
    pub fn generate_dependency_resolution(
        &self,
        contracts: &[GeneratedContract],
    ) -> ChainResult<String> {
        check_names(contracts)?;
        let sources = Sources::read(contracts, "dependency resolution")?;
        let found = dependencies(&sources);
        let cycles = cycles(contracts.len(), &found);
        let name = |index: usize| comment(&contracts[index].name);
        let mut out = String::from("# Contract Dependency Resolution\n\n");
        out.push_str("## Dependency Graph\n\n```mermaid\ngraph TD;\n");
        for (index, contract) in contracts.iter().enumerate() {
            out.push_str(&format!("    c{index}[\"{}\"];\n", label(contract)));
        }
        for ((user, used), ways) in &found.edges {
            out.push_str(&format!("    c{user} -->|{}| c{used};\n", how(ways)));
        }
        out.push_str("```\n\n## Deployment Order\n\nEverything comes after what it needs:\n\n");
        for (position, index) in order(&sources, &found)?.into_iter().enumerate() {
            let first: Vec<String> = found
                .edges
                .iter()
                .filter(|((user, _), ways)| *user == index && ways.contains(&Need::Links))
                .map(|((_, used), _)| name(*used))
                .collect();
            let note = if first.is_empty() {
                String::new()
            } else {
                format!(" (link {}, which must be deployed first)", first.join(", "))
            };
            out.push_str(&format!("{}. {}{note}\n", position + 1, name(index)));
        }
        out.push_str("\n## Findings\n\n");
        let mut findings: Vec<String> = cycles
            .iter()
            .map(|group| {
                let names: Vec<String> = group.iter().map(|i| name(*i)).collect();
                format!("circular dependency among {}", names.join(", "))
            })
            .collect();
        findings.extend(found.missing.iter().cloned());
        if findings.is_empty() {
            out.push_str("No circular dependency, and no missing source.\n");
        }
        for finding in findings {
            out.push_str(&format!("- {finding}\n"));
        }
        if !found.external.is_empty() {
            out.push_str("\nNot checked, because they belong to packages:\n\n");
            for path in &found.external {
                out.push_str(&format!("- {}\n", quoted_path(path)));
            }
        }
        out.push_str(
            "\nThe order follows the sources. An address that a constructor or an owner has to\n\
             be given is not in them.\n",
        );
        Ok(out)
    }
}
