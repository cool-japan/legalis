//! What can be called from outside a contract, with canonical signatures.

use super::ast::*;
use super::scope::{Id, Lineage, Sources, Type, Types, Unknown};
use crate::evm::selector;
use crate::functions::ChainResult;

/// A function that can be called from outside, or the getter of a variable.
#[derive(Debug, Clone)]
pub(crate) struct Entry {
    pub(crate) name: String,
    /// The contract that declares it.
    pub(crate) owner: Id,
    /// Its index among the functions of `owner`, `None` for a getter.
    pub(crate) function: Option<usize>,
    pub(crate) parameters: Vec<Type>,
    pub(crate) returns: Vec<Type>,
    pub(crate) mutability: Mutability,
    pub(crate) signature: String,
    pub(crate) selector: [u8; 4],
}

/// The interface of a contract as far as it is known.
#[derive(Debug, Clone)]
pub(crate) struct Interface {
    pub(crate) entries: Vec<Entry>,
    /// Why there may be more: bases and types that were not supplied.
    pub(crate) unknown: Vec<Unknown>,
}

impl Interface {
    pub(crate) fn by_selector(&self, selector: [u8; 4]) -> Option<&Entry> {
        self.entries.iter().find(|e| e.selector == selector)
    }

    pub(crate) fn named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Entry> {
        self.entries.iter().filter(move |e| e.name == name)
    }
}

/// `name(type,type)`, `None` when a type has no external form.
pub(crate) fn signature(name: &str, parameters: &[Type]) -> Option<String> {
    let parameters: Option<Vec<String>> = parameters.iter().map(Type::abi).collect();
    Some(format!("{name}({})", parameters?.join(",")))
}

fn resolve_all(types: &mut Types<'_, '_>, all: &[Parameter]) -> Result<Vec<Type>, Unknown> {
    all.iter().map(|p| types.resolve(&p.kind)).collect()
}

/// The functions and getters of a contract and its bases.
///
/// # Errors
///
/// An error for sources that contradict themselves.
pub(crate) fn interface(sources: &Sources<'_>, id: Id) -> ChainResult<Interface> {
    let Lineage { order, missing } = sources.lineage(id)?;
    let mut out = Interface {
        entries: Vec::new(),
        unknown: missing
            .iter()
            .map(|base| format!("the source of {base} was not supplied"))
            .collect(),
    };
    let mut selectors = std::collections::HashSet::new();
    for owner in order {
        let contract = sources.contract(owner);
        let mut types = Types::of(sources, owner)?;
        let mut found: Vec<Result<Entry, Unknown>> = Vec::new();
        for (index, function) in contract.members.functions.iter().enumerate() {
            let outside = matches!(
                function.visibility,
                Visibility::External | Visibility::Public
            );
            if function.kind != FunctionKind::Function || !outside {
                continue;
            }
            found.push(
                resolve_all(&mut types, &function.parameters)
                    .and_then(|p| Ok((p, resolve_all(&mut types, &function.returns)?)))
                    .and_then(|(parameters, returns)| {
                        entry(
                            &function.name,
                            owner,
                            Some(index),
                            parameters,
                            returns,
                            function.mutability,
                        )
                    }),
            );
        }
        for variable in &contract.members.variables {
            if variable.visibility != Visibility::Public {
                continue;
            }
            found.push(types.resolve(&variable.kind).and_then(|kind| {
                let (parameters, returns) = getter(kind);
                entry(
                    &variable.name,
                    owner,
                    None,
                    parameters,
                    returns,
                    Mutability::View,
                )
            }));
        }
        for entry in found {
            match entry {
                // What is overridden comes later in the order.
                Ok(entry) if selectors.insert(entry.selector) => out.entries.push(entry),
                Ok(_) => {}
                Err(reason) => out.unknown.push(reason),
            }
        }
    }
    out.unknown.sort();
    out.unknown.dedup();
    Ok(out)
}

fn entry(
    name: &str,
    owner: Id,
    function: Option<usize>,
    parameters: Vec<Type>,
    returns: Vec<Type>,
    mutability: Mutability,
) -> Result<Entry, Unknown> {
    let signature = signature(name, &parameters)
        .ok_or_else(|| format!("{name} has a parameter without an external form"))?;
    Ok(Entry {
        name: name.to_string(),
        owner,
        function,
        selector: selector(&signature).map_err(|e| e.to_string())?,
        parameters,
        returns,
        mutability,
        signature,
    })
}

/// Parameters and results of the getter of a public variable: one key per
/// mapping and array, and the members of a struct but for mappings and arrays.
fn getter(mut kind: Type) -> (Vec<Type>, Vec<Type>) {
    let mut keys = Vec::new();
    loop {
        match kind {
            Type::Mapping(key, value) => {
                keys.push(*key);
                kind = *value;
            }
            Type::List(of) | Type::Array(of, _) => {
                keys.push(Type::Value {
                    name: "uint256".to_string(),
                    bytes: 32,
                    abi: Some("uint256".to_string()),
                });
                kind = *of;
            }
            Type::Struct { members, .. } => {
                let returned = members
                    .into_iter()
                    .map(|(_, member)| member)
                    .filter(|m| !matches!(m, Type::Mapping(..) | Type::List(_) | Type::Array(..)))
                    .collect();
                return (keys, returned);
            }
            other => return (keys, vec![other]),
        }
    }
}
