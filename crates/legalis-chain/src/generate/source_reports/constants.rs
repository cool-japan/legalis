//! State variables that never change after construction.

use std::collections::BTreeSet;

use super::{Edit, Suggestion, heading, listed};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::solidity::ast::*;
use crate::solidity::parser::is_elementary;
use crate::solidity::scope::{Id, Sources, Type, Types};
use crate::solidity::usage::{expression_names, function_writes, writes_any_slot};
use crate::types_19::GeneratedContract;

/// Whether solc accepts an expression as the value of a `constant`, for the
/// forms that are certain.
fn is_fixed(e: &Expr, constants: &BTreeSet<&str>) -> bool {
    match &e.kind {
        ExprKind::Number(..) | ExprKind::Text(_) => true,
        ExprKind::Name(name) => {
            matches!(name.as_str(), "true" | "false") || constants.contains(name.as_str())
        }
        ExprKind::Prefix(op, of) => {
            matches!(op.as_str(), "-" | "~" | "!") && is_fixed(of, constants)
        }
        ExprKind::Binary(first, rest) => {
            is_fixed(first, constants) && rest.iter().all(|(_, e)| is_fixed(e, constants))
        }
        ExprKind::Tuple(items) => {
            matches!(items.as_slice(), [Some(only)] if is_fixed(only, constants))
        }
        ExprKind::Member(of, member) => {
            matches!(member.as_str(), "max" | "min")
                && matches!(&of.kind, ExprKind::Call(f, ..) if f.name() == Some("type"))
        }
        ExprKind::Call(of, arguments, None) => {
            let known = match &of.kind {
                ExprKind::Name(name) => {
                    is_elementary(name) || matches!(name.as_str(), "keccak256" | "payable")
                }
                ExprKind::Member(on, f) => {
                    on.name() == Some("abi") && matches!(f.as_str(), "encode" | "encodePacked")
                }
                _ => false,
            };
            known && arguments.iter().all(|a| is_fixed(a, constants))
        }
        _ => false,
    }
}

/// The values that the constructor of a contract gives its variables, each in
/// one plain assignment outside of branches and loops.
fn assigned_once<'c>(contract: &'c Contract, name: &str) -> Option<&'c Expr> {
    let constructor = contract
        .members
        .functions
        .iter()
        .find(|f| f.kind == FunctionKind::Constructor)?;
    let mut found = None;
    for statement in constructor.body.iter().flatten() {
        if let StatementKind::Expression(e) = &statement.kind
            && let ExprKind::Assign(op, left, right) = &e.kind
            && op == "="
            && left.name() == Some(name)
        {
            if found.is_some() {
                return None;
            }
            found = Some(&**right);
        }
    }
    // Any other write in the constructor.
    let mut count = 0;
    walk_expressions(constructor.body.as_deref().unwrap_or_default(), &mut |e| {
        let mut writes = BTreeSet::new();
        match &e.kind {
            ExprKind::Assign(_, left, _) => crate::solidity::usage::targets(left, &mut writes),
            ExprKind::Prefix(op, of) if matches!(op.as_str(), "++" | "--" | "delete") => {
                crate::solidity::usage::targets(of, &mut writes);
            }
            ExprKind::Postfix(_, of) => crate::solidity::usage::targets(of, &mut writes),
            _ => {}
        }
        count += usize::from(writes.contains(name));
    });
    found.filter(|_| count == 1)
}

/// Names that are handed to a function other than one of the language, which
/// could take a storage pointer to them.
fn handed_on(function: &Function, out: &mut BTreeSet<String>) {
    let mut look = |e: &Expr| {
        e.walk(&mut |e| {
            if let ExprKind::Call(of, arguments, _) = &e.kind {
                let harmless = match &of.kind {
                    ExprKind::Name(f) => is_elementary(f) || matches!(f.as_str(), "keccak256"),
                    ExprKind::Member(on, _) => {
                        matches!(on.name(), Some("abi" | "bytes" | "string"))
                    }
                    _ => false,
                };
                if !harmless {
                    expression_names(of, out);
                    for argument in arguments {
                        expression_names(argument, out);
                    }
                }
            }
        });
    };
    for modifier in &function.modifiers {
        modifier.arguments.iter().for_each(&mut look);
    }
    for statement in function.body.iter().flatten() {
        statement.walk(&mut |s| s.expressions().into_iter().for_each(&mut look));
    }
}

pub(super) fn suggestions(sources: &Sources<'_>, id: Id) -> ChainResult<Vec<Suggestion>> {
    let contract = sources.contract(id);
    let family: Vec<Id> = sources.ids().filter(|b| sources.related(id, *b)).collect();
    let mut written = BTreeSet::new();
    let mut in_constructor = BTreeSet::new();
    let mut passed = BTreeSet::new();
    let mut constants: BTreeSet<&str> = BTreeSet::new();
    let mut raw = None;
    for member in &family {
        let of = sources.contract(*member);
        constants.extend(
            of.members
                .variables
                .iter()
                .filter(|v| v.storage == Storage::Constant)
                .map(|v| v.name.as_str()),
        );
        for function in &of.members.functions {
            handed_on(function, &mut passed);
            let writes = function_writes(function);
            if *member == id && function.kind == FunctionKind::Constructor {
                in_constructor.extend(writes);
            } else {
                written.extend(writes);
            }
            if writes_any_slot(function) {
                raw.get_or_insert(function.span);
            }
        }
    }
    if let Some(span) = raw {
        return Ok(vec![Suggestion::note(
            span,
            format!(
                "nothing is proposed for {}: this function writes to slots that cannot be told \
                 from the source, or runs foreign code on the storage",
                contract.name
            ),
        )]);
    }
    let mut types = Types::of(sources, id)?;
    let mut out = Vec::new();
    for variable in &contract.members.variables {
        let name = &variable.name;
        if variable.storage != Storage::Regular || written.contains(name) {
            continue;
        }
        let Ok(kind) = types.resolve(&variable.kind) else {
            continue;
        };
        let is_function = matches!(variable.kind, TypeName::Function { .. });
        let insert = |word: &str, why: String| {
            Suggestion::change(
                variable.span,
                format!("{name} can be `{word}`: {why}"),
                Edit {
                    start: variable.name_at,
                    end: variable.name_at,
                    text: format!("{word} "),
                },
            )
        };
        let in_constructor = in_constructor.contains(name);
        match (&variable.value, in_constructor) {
            _ if is_function || matches!(kind, Type::Recursive(_)) => {}
            (Some(value), false)
                if is_fixed(value, &constants)
                    && (kind.is_value()
                        || (matches!(kind, Type::Text(_)) && !passed.contains(name))) =>
            {
                out.push(insert(
                    "constant",
                    "its value is known to the compiler and nothing writes to it".to_string(),
                ));
            }
            (Some(_), false) if kind.is_value() => out.push(insert(
                "immutable",
                "it gets its value when the contract is created and nothing writes to it later"
                    .to_string(),
            )),
            (None, true) if kind.is_value() => {
                if let Some(value) = assigned_once(contract, name) {
                    out.push(insert(
                        "immutable",
                        format!(
                            "only the constructor writes to it, in line {}",
                            value.span.line
                        ),
                    ));
                }
            }
            (None, false) if kind.is_value() => out.push(Suggestion::note(
                variable.span,
                format!("{name} is always zero: nothing writes to it"),
            )),
            _ => {}
        }
    }
    Ok(out)
}

impl ContractGenerator {
    /// The state variables that can be `constant` or `immutable`, because
    /// nothing in the source writes to them after construction.
    ///
    /// Assignments, `delete`, `++`, storage pointers and mentions in assembly
    /// count as writes. A contract that writes to slots it computes itself
    /// gets no proposal.
    ///
    /// # Errors
    ///
    /// An error for sources that are not Solidity or cannot be read.
    pub fn generate_constant_propagation(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        let sources = Sources::read([contract], "constant analysis")?;
        let mut report = heading("Constant and Immutable Variables", contract);
        let mut empty = true;
        for id in sources.ids() {
            let found = suggestions(&sources, id)?;
            if !found.is_empty() {
                empty = false;
                let name = &sources.contract(id).name;
                report.push_str(&format!("## {name}\n\n{}\n", listed(found.iter(), "none")));
            }
        }
        if empty {
            report.push_str("No variable of the source can become `constant` or `immutable`.\n\n");
        }
        report.push_str(
            "Only this source was read: a contract elsewhere that inherits from it can write to\n\
             its variables, unless they are private. A constant or immutable variable takes no\n\
             slot, so the variables after it move: do not change this in a new version of a\n\
             contract behind a proxy, whose constructor values are not in the proxy either.\n",
        );
        Ok(report)
    }
}
