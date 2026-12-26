//! Whether contracts call each other with the functions that they have.

use std::collections::BTreeMap;

use crate::contractgenerator_type::ContractGenerator;
use crate::evm::{hex_literal, selector};
use crate::functions::ChainResult;
use crate::ident::comment;
use crate::solidity::ast::*;
use crate::solidity::interface::{Entry, Interface, interface};
use crate::solidity::scope::{Id, Sources, Type, Types};
use crate::types_19::GeneratedContract;

/// The outcome of the comparison of a set of contracts.
#[derive(Debug, Default)]
pub(super) struct Findings {
    pub(super) mismatches: Vec<String>,
    pub(super) unknown: Vec<String>,
    pub(super) checked: Vec<String>,
}

fn abi_list(types: &[Type]) -> Vec<String> {
    types
        .iter()
        .map(|t| t.abi().unwrap_or_else(|| t.name()))
        .collect()
}

/// Compares what an interface promises with what a contract has.
fn compare(promise: &Entry, has: &Interface, contract: &str, by: &str) -> Result<(), String> {
    let Some(found) = has.by_selector(promise.selector) else {
        let similar: Vec<&str> = has
            .named(&promise.name)
            .map(|e| e.signature.as_str())
            .collect();
        return Err(if similar.is_empty() {
            format!(
                "{by} has {}, {contract} has no such function",
                promise.signature
            )
        } else {
            format!(
                "{by} has {} (selector {}), {contract} has {}",
                promise.signature,
                hex_literal(&promise.selector),
                similar.join(" and ")
            )
        });
    };
    let (expects, gives) = (abi_list(&promise.returns), abi_list(&found.returns));
    if expects != gives {
        return Err(format!(
            "{} returns ({}) in {by} and ({}) in {contract}",
            promise.signature,
            expects.join(","),
            gives.join(",")
        ));
    }
    let reads = |m| matches!(m, Mutability::View | Mutability::Pure);
    if reads(promise.mutability) && !reads(found.mutability) {
        return Err(format!(
            "{} is read-only in {by} and changes state in {contract}: the call would fail",
            promise.signature
        ));
    }
    if promise.mutability == Mutability::Payable && found.mutability != Mutability::Payable {
        return Err(format!(
            "{} takes ether in {by} and refuses it in {contract}",
            promise.signature
        ));
    }
    Ok(())
}

/// `IToken` stands for `Token`.
fn stands_for(interface: &str, contract: &str) -> bool {
    interface
        .strip_prefix('I')
        .is_some_and(|rest| rest == contract && rest.starts_with(|c: char| c.is_ascii_uppercase()))
}

/// The types of what an expression can name.
struct Scope<'t, 'a, 's> {
    types: &'t mut Types<'a, 's>,
    names: BTreeMap<String, TypeName>,
}

impl Scope<'_, '_, '_> {
    /// The type of an expression where it is certain.
    fn infer(&mut self, e: &Expr) -> Option<Type> {
        let word = |name: &str, bytes| Type::Value {
            name: name.to_string(),
            bytes,
            abi: Some(name.to_string()),
        };
        match &e.bare().kind {
            ExprKind::Name(name) => match name.as_str() {
                "true" | "false" => Some(word("bool", 1)),
                "this" => Some(word("address", 20)),
                name => {
                    let kind = self.names.get(name)?.clone();
                    self.types.resolve(&kind).ok()
                }
            },
            ExprKind::Text(_) => Some(Type::Text("string")),
            ExprKind::Member(of, member) => match (of.name(), member.as_str()) {
                (Some("msg"), "sender") | (Some("tx"), "origin") => Some(word("address", 20)),
                (Some("msg"), "value") | (Some("block"), "timestamp" | "number") => {
                    Some(word("uint256", 32))
                }
                _ => match self.infer(of)? {
                    Type::Struct { members, .. } => members
                        .into_iter()
                        .find(|(name, _)| name == member)
                        .map(|(_, kind)| kind),
                    _ => None,
                },
            },
            ExprKind::Index(of, at) if at.len() == 1 => match self.infer(of)? {
                Type::Mapping(_, value) => Some(*value),
                Type::List(item) | Type::Array(item, _) => Some(*item),
                _ => None,
            },
            ExprKind::Call(to, arguments, _) if arguments.len() == 1 => {
                let name = to.name()?;
                let written = if name == "payable" {
                    TypeName::Elementary("address".to_string())
                } else if crate::solidity::parser::is_elementary(name) {
                    TypeName::Elementary(match name {
                        "uint" => "uint256".to_string(),
                        "int" => "int256".to_string(),
                        name => name.to_string(),
                    })
                } else {
                    // `IToken(address)`, but not a function of that name.
                    TypeName::User(name.to_string())
                };
                self.types.resolve(&written).ok()
            }
            _ => None,
        }
    }
}

/// Whether a value of ABI type `given` has the encoding of `wanted`: the same
/// type, or an integer of the same sign that is not wider.
fn encodes_as(given: &str, wanted: &str) -> bool {
    let integer = |text: &str| -> Option<(bool, u32)> {
        if let Some(bits) = text.strip_prefix("uint") {
            bits.parse().ok().map(|bits| (false, bits))
        } else {
            text.strip_prefix("int")?
                .parse()
                .ok()
                .map(|bits| (true, bits))
        }
    };
    given == wanted
        || matches!((integer(given), integer(wanted)), (Some(a), Some(b)) if a.0 == b.0 && a.1 <= b.1)
}

/// Checks the arguments of an encoded call against a parameter list.
fn arguments_fit(
    scope: &mut Scope<'_, '_, '_>,
    signature: &str,
    wanted: &[String],
    given: &[Expr],
) -> Result<(), String> {
    if wanted.len() != given.len() {
        return Err(format!(
            "{signature} takes {} arguments, {} are encoded",
            wanted.len(),
            given.len()
        ));
    }
    for (position, (wanted, given)) in wanted.iter().zip(given).enumerate() {
        if let Some(found) = scope.infer(given).and_then(|kind| kind.abi())
            && !encodes_as(&found, wanted)
        {
            return Err(format!(
                "argument {} of {signature} is encoded as {found}",
                position + 1
            ));
        }
    }
    Ok(())
}

/// The parameters of a canonical signature, split at the outer commas.
fn split_parameters(signature: &str) -> Vec<String> {
    let inner = signature
        .split_once('(')
        .and_then(|(_, rest)| rest.strip_suffix(')'))
        .unwrap_or_default();
    let mut out = Vec::new();
    let mut depth = 0_usize;
    let mut current = String::new();
    for c in inner.chars() {
        match c {
            ',' if depth == 0 => out.push(std::mem::take(&mut current)),
            c => {
                match c {
                    '(' => depth += 1,
                    ')' => depth = depth.saturating_sub(1),
                    _ => {}
                }
                current.push(c);
            }
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

struct Checker<'a, 's> {
    sources: &'a Sources<'s>,
    interfaces: BTreeMap<Id, Interface>,
    out: Findings,
}

impl Checker<'_, '_> {
    fn name(&self, id: Id) -> &str {
        &self.sources.contract(id).name
    }

    /// The contracts that an interface can stand for.
    fn implementers(&self, of: Id) -> Vec<Id> {
        let name = self.name(of);
        self.sources
            .ids()
            .filter(|id| {
                let contract = self.sources.contract(*id);
                if !matches!(
                    contract.kind,
                    ContractKind::Contract | ContractKind::Abstract
                ) {
                    return false;
                }
                // By name, or because it names the interface as a base.
                stands_for(name, &contract.name)
                    || self.sources.lineage(*id).is_ok_and(|lineage| {
                        lineage
                            .order
                            .iter()
                            .any(|base| base != id && self.name(*base) == name)
                    })
            })
            .collect()
    }

    fn interfaces(&mut self) {
        for id in self.sources.ids().collect::<Vec<_>>() {
            if self.sources.contract(id).kind != ContractKind::Interface {
                continue;
            }
            let by = format!(
                "{} of {}",
                self.name(id),
                comment(self.sources.units[id.unit].name)
            );
            let promised = self.interfaces[&id].entries.clone();
            let others = self.implementers(id);
            if others.is_empty() {
                self.out.unknown.push(format!(
                    "{by}: none of the supplied contracts implements it"
                ));
            }
            for reason in self.interfaces[&id].unknown.clone() {
                self.out.unknown.push(format!("{by}: {reason}"));
            }
            for other in others {
                let contract = self.name(other).to_string();
                let has = &self.interfaces[&other];
                let mut good = 0;
                for promise in &promised {
                    match compare(promise, has, &contract, &by) {
                        Ok(()) => good += 1,
                        // It may come from a base that is not here.
                        Err(_)
                            if has.by_selector(promise.selector).is_none()
                                && !has.unknown.is_empty() =>
                        {
                            self.out.unknown.push(format!(
                                "{by}: {} in {contract}: {}",
                                promise.signature,
                                has.unknown.join("; ")
                            ));
                        }
                        Err(what) => self.out.mismatches.push(what),
                    }
                }
                self.out.checked.push(format!(
                    "{by}: {good} of {} functions agree with {contract}",
                    promised.len()
                ));
            }
        }
    }

    fn calls(&mut self) -> ChainResult<()> {
        for id in self.sources.ids().collect::<Vec<_>>() {
            let contract = self.sources.contract(id);
            let mut names = BTreeMap::new();
            for owner in self.sources.lineage(id)?.order.iter().rev() {
                for v in &self.sources.contract(*owner).members.variables {
                    names.insert(v.name.clone(), v.kind.clone());
                }
            }
            for function in &contract.members.functions {
                let mut types = Types::of(self.sources, id)?;
                let mut names = names.clone();
                let mut add = |p: &Parameter| {
                    if let Some(name) = &p.name {
                        names.insert(name.clone(), p.kind.clone());
                    }
                };
                function
                    .parameters
                    .iter()
                    .chain(&function.returns)
                    .for_each(&mut add);
                for statement in function.body.iter().flatten() {
                    statement.walk(&mut |s| s.declared().into_iter().for_each(&mut add));
                }
                let mut scope = Scope {
                    types: &mut types,
                    names,
                };
                let mut calls = Vec::new();
                walk_expressions(function.body.as_deref().unwrap_or_default(), &mut |e| {
                    if let ExprKind::Call(of, arguments, _) = &e.kind {
                        calls.push((e, &**of, arguments));
                    }
                });
                let place = format!(
                    "{}.{}",
                    comment(self.sources.units[id.unit].name),
                    function.name
                );
                for (call, of, arguments) in calls {
                    self.call(id, &place, &mut scope, call, of, arguments);
                }
            }
        }
        Ok(())
    }

    fn call(
        &mut self,
        id: Id,
        place: &str,
        scope: &mut Scope<'_, '_, '_>,
        call: &Expr,
        of: &Expr,
        arguments: &[Expr],
    ) {
        // `target.f{value: x}(..)`
        let of = match &of.kind {
            ExprKind::Options(inner, _) => inner,
            _ => of,
        };
        let ExprKind::Member(on, method) = &of.kind else {
            return;
        };
        let place = format!("{place}, line {}", call.span.line);
        if on.name() == Some("abi") {
            match method.as_str() {
                "encodeWithSignature" => self.by_signature(&place, scope, arguments),
                "encodeWithSelector" => self.by_selector(id, &place, scope, arguments),
                _ => {}
            }
            return;
        }
        let Some(Type::Value { name, .. }) = scope.infer(on) else {
            return;
        };
        let Some(name) = name.strip_prefix("contract ") else {
            return;
        };
        let Some(target) = self.sources.find(id.unit, name) else {
            return;
        };
        let known = &self.interfaces[&target];
        let counts: Vec<usize> = known.named(method).map(|e| e.parameters.len()).collect();
        if counts.is_empty() {
            // A function of a library, or of a base that is not here.
            let attached = self.sources.units.iter().any(|unit| {
                let all = unit.tree.contracts.iter();
                all.flat_map(|c| &c.members.usings)
                    .chain(&unit.tree.free.usings)
                    .next()
                    .is_some()
            });
            if known.unknown.is_empty() && !attached {
                self.out
                    .mismatches
                    .push(format!("{place}: {name} has no function {method}"));
            } else {
                self.out.unknown.push(format!(
                    "{place}: {method} is not a known function of {name}"
                ));
            }
        } else if !counts.contains(&arguments.len()) {
            self.out.mismatches.push(format!(
                "{place}: {method} of {name} does not take {} arguments",
                arguments.len()
            ));
        }
    }

    fn by_signature(&mut self, place: &str, scope: &mut Scope<'_, '_, '_>, arguments: &[Expr]) {
        let Some((first, given)) = arguments.split_first() else {
            return;
        };
        let signature = match &first.bare().kind {
            ExprKind::Text(parts) if !parts.iter().any(|p| p.contains('\\')) => parts
                .iter()
                .map(|p| p.trim_matches(['"', '\'']))
                .collect::<String>(),
            _ => {
                self.out
                    .unknown
                    .push(format!("{place}: the signature is not a literal"));
                return;
            }
        };
        let selector = match selector(&signature) {
            Ok(selector) => selector,
            Err(e) => {
                self.out.mismatches.push(format!(
                    "{place}: {e}; no contract has a function with this selector"
                ));
                return;
            }
        };
        if let Err(what) = arguments_fit(scope, &signature, &split_parameters(&signature), given) {
            self.out.mismatches.push(format!("{place}: {what}"));
        }
        let owners: Vec<&str> = self
            .interfaces
            .iter()
            .filter(|(_, i)| i.by_selector(selector).is_some())
            .map(|(id, _)| self.name(*id))
            .collect();
        if owners.is_empty() {
            self.out.unknown.push(format!(
                "{place}: no supplied contract has {signature} ({})",
                hex_literal(&selector)
            ));
        } else {
            self.out.checked.push(format!(
                "{place}: {signature} is a function of {}",
                owners.join(", ")
            ));
        }
    }

    fn by_selector(
        &mut self,
        id: Id,
        place: &str,
        scope: &mut Scope<'_, '_, '_>,
        arguments: &[Expr],
    ) {
        let Some((first, given)) = arguments.split_first() else {
            return;
        };
        // `Contract.function.selector`
        let named = match &first.bare().kind {
            ExprKind::Member(of, last) if last == "selector" => match &of.kind {
                ExprKind::Member(on, method) => on
                    .name()
                    .and_then(|name| self.sources.find(id.unit, name))
                    .map(|target| (target, method)),
                _ => None,
            },
            _ => None,
        };
        let entries: Vec<Entry> = named
            .and_then(|(target, method)| {
                let found = self.interfaces.get(&target)?;
                Some(found.named(method).cloned().collect())
            })
            .unwrap_or_default();
        let [entry] = &entries[..] else {
            self.out.unknown.push(format!(
                "{place}: the function of the selector is not known"
            ));
            return;
        };
        match arguments_fit(scope, &entry.signature, &abi_list(&entry.parameters), given) {
            Ok(()) => self
                .out
                .checked
                .push(format!("{place}: the arguments fit {}", entry.signature)),
            Err(what) => self.out.mismatches.push(format!("{place}: {what}")),
        }
    }
}

pub(super) fn check(sources: &Sources<'_>) -> ChainResult<Findings> {
    let interfaces = sources
        .ids()
        .map(|id| Ok((id, interface(sources, id)?)))
        .collect::<ChainResult<_>>()?;
    let mut checker = Checker {
        sources,
        interfaces,
        out: Findings::default(),
    };
    checker.interfaces();
    checker.calls()?;
    let mut out = checker.out;
    for list in [&mut out.mismatches, &mut out.unknown, &mut out.checked] {
        list.sort();
        list.dedup();
    }
    Ok(out)
}

impl ContractGenerator {
    /// Whether the contracts call each other with functions that exist: the
    /// interfaces that the sources declare are compared with the contracts
    /// they stand for (selector, results, read-only and payable), and encoded
    /// calls with the signatures they name.
    ///
    /// An interface stands for a contract that inherits from one of its name,
    /// or that has its name without the leading `I`. Which contract is behind
    /// an address at run time is not in the sources.
    ///
    /// # Errors
    ///
    /// An error for sources that are not Solidity or cannot be read.
    pub fn generate_cross_contract_verification(
        &self,
        contracts: &[GeneratedContract],
    ) -> ChainResult<String> {
        let sources = Sources::read(contracts, "cross-contract check")?;
        let found = check(&sources)?;
        let list = |all: &[String]| -> String {
            if all.is_empty() {
                "none\n".to_string()
            } else {
                all.iter()
                    .map(|line| format!("- {}\n", comment(line)))
                    .collect()
            }
        };
        let mut out = String::from("# Cross-Contract Verification\n\n");
        out.push_str(&format!(
            "Result: {} mismatches, {} questions left open\n\n",
            found.mismatches.len(),
            found.unknown.len()
        ));
        out.push_str(&format!("## Mismatches\n\n{}\n", list(&found.mismatches)));
        out.push_str(&format!("## Not Decided\n\n{}\n", list(&found.unknown)));
        out.push_str(&format!("## Checked\n\n{}\n", list(&found.checked)));
        out.push_str(
            "Only signatures were compared. Who may call a function, what it does, and which\n\
             contract is behind an address were not checked.\n",
        );
        Ok(out)
    }
}
