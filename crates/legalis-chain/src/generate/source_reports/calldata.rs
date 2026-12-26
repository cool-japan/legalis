//! `memory` parameters of external functions that can be `calldata`.

use std::collections::BTreeSet;

use super::{Edit, Suggestion, heading, listed};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::solidity::ast::*;
use crate::solidity::scope::{Id, Sources, Type, Types};
use crate::solidity::usage::{body_names, function_writes};
use crate::types_19::GeneratedContract;

/// Functions of the language that only read their arguments.
const READERS: [&str; 9] = [
    "keccak256",
    "sha256",
    "ripemd160",
    "encode",
    "encodePacked",
    "encodeWithSelector",
    "encodeWithSignature",
    "encodeCall",
    "concat",
];

/// The part of a parameter that an expression names, `None` when it is
/// something else: `a[i].b` of a parameter `a`.
fn part(e: &Expr, name: &str, kind: &Type) -> Option<Type> {
    match &e.bare().kind {
        ExprKind::Name(found) => (found == name).then(|| kind.clone()),
        ExprKind::Index(of, at) if at.len() == 1 => match part(of, name, kind)? {
            Type::List(item) | Type::Array(item, _) => Some(*item),
            Type::Text(_) => Some(single_byte()),
            _ => None,
        },
        ExprKind::Member(of, member) => match part(of, name, kind)? {
            Type::Struct { members, .. } => members
                .into_iter()
                .find(|(n, _)| n == member)
                .map(|(_, kind)| kind),
            _ if member == "length" => Some(single_byte()),
            _ => None,
        },
        // `bytes(text)` is the same data.
        ExprKind::Call(to, arguments, None)
            if arguments.len() == 1 && matches!(to.name(), Some("bytes" | "string")) =>
        {
            part(&arguments[0], name, kind).filter(|k| matches!(k, Type::Text(_)))
        }
        _ => None,
    }
}

/// Stands for any type that is copied when it is read.
fn single_byte() -> Type {
    Type::Value {
        name: "bytes1".to_string(),
        bytes: 1,
        abi: None,
    }
}

/// The first use of a parameter that hands it on as a reference: something
/// could be written through it, or needs it in memory.
fn handed_on<'e>(e: &'e Expr, name: &str, kind: &Type, copied: bool) -> Option<&'e Expr> {
    if let Some(found) = part(e, name, kind) {
        if !copied && !found.is_value() {
            return Some(e);
        }
        // What is left are the keys.
        let mut inner = e.bare();
        loop {
            match &inner.kind {
                ExprKind::Index(of, at) => {
                    if let Some(found) = at.iter().find_map(|k| handed_on(k, name, kind, false)) {
                        return Some(found);
                    }
                    inner = of.bare();
                }
                ExprKind::Member(of, _) => inner = of.bare(),
                ExprKind::Call(_, arguments, _) => inner = arguments[0].bare(),
                _ => return None,
            }
        }
    }
    match &e.kind {
        ExprKind::Call(of, arguments, _) => {
            let reads = match &of.bare().kind {
                ExprKind::Name(f) => READERS.contains(&f.as_str()),
                ExprKind::Member(on, f) => {
                    READERS.contains(&f.as_str())
                        && matches!(on.name(), Some("abi" | "bytes" | "string"))
                }
                ExprKind::New(_) => true,
                _ => false,
            };
            handed_on(of, name, kind, false).or_else(|| {
                arguments
                    .iter()
                    .find_map(|a| handed_on(a, name, kind, reads))
            })
        }
        _ => e
            .children()
            .into_iter()
            .find_map(|child| handed_on(child, name, kind, false)),
    }
}

/// Why a parameter has to stay in memory, `None` when it does not.
fn keeps(function: &Function, name: &str, kind: &Type) -> Option<String> {
    let mut why = None;
    let mut refuse = |line: usize, reason: &str| {
        why.get_or_insert_with(|| format!("{reason} in line {line}"));
    };
    for modifier in &function.modifiers {
        if modifier
            .arguments
            .iter()
            .any(|a| handed_on(a, name, kind, false).is_some())
        {
            refuse(function.span.line, "a modifier takes it");
        }
    }
    for statement in function.body.iter().flatten() {
        statement.walk(&mut |statement| {
            // Events, errors and results are encoded, and so copied.
            let copied = match &statement.kind {
                StatementKind::Emit(e) | StatementKind::Revert(e) => match &e.kind {
                    ExprKind::Call(_, arguments, _) => arguments.iter().collect(),
                    _ => Vec::new(),
                },
                StatementKind::Return(Some(e)) => match &e.kind {
                    ExprKind::Tuple(items) => items.iter().flatten().collect(),
                    _ => vec![e],
                },
                _ => Vec::new(),
            };
            let (all, copied) = if copied.is_empty() {
                (statement.expressions(), false)
            } else {
                (copied, true)
            };
            for e in all {
                if let Some(found) = handed_on(e, name, kind, copied) {
                    refuse(found.span.line, "it is handed on as a reference");
                }
            }
            if let StatementKind::Assembly(words) = &statement.kind
                && words.iter().any(|w| w == name)
            {
                refuse(statement.span.line, "assembly uses it");
            }
            if statement
                .declared()
                .iter()
                .any(|p| p.name.as_deref() == Some(name))
            {
                refuse(statement.span.line, "another variable has its name");
            }
        });
    }
    why
}

/// The names that are called or mentioned without `this.` in front.
fn mentioned_inside(sources: &Sources<'_>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for unit in &sources.units {
        let contracts = unit.tree.contracts.iter().map(|c| &c.members);
        for members in contracts.chain([&unit.tree.free]) {
            for function in &members.functions {
                for statement in function.body.iter().flatten() {
                    body_names(std::slice::from_ref(statement), &mut out);
                }
            }
        }
    }
    out
}

pub(super) fn suggestions(sources: &Sources<'_>, id: Id) -> ChainResult<Vec<Suggestion>> {
    let contract = sources.contract(id);
    let source = sources.source(id);
    let mentioned = mentioned_inside(sources);
    let mut types = Types::of(sources, id)?;
    let mut out = Vec::new();
    for function in &contract.members.functions {
        let outside = matches!(
            function.visibility,
            Visibility::External | Visibility::Public
        );
        if function.kind != FunctionKind::Function || !outside || function.body.is_none() {
            continue;
        }
        let writes = function_writes(function);
        for parameter in &function.parameters {
            let (Some(Location::Memory), Some(name)) = (parameter.location, &parameter.name) else {
                continue;
            };
            let what = format!("{name} of {}", function.name);
            let reason = if function.is_override || function.is_virtual {
                Some("the function overrides another or can be overridden".to_string())
            } else if function.visibility == Visibility::Public
                && mentioned.contains(&function.name)
            {
                Some("the function is also used from inside".to_string())
            } else if writes.contains(name) {
                Some("the function changes it, or assembly uses it".to_string())
            } else {
                match types.resolve(&parameter.kind) {
                    Ok(kind) => keeps(function, name, &kind),
                    Err(reason) => Some(reason),
                }
            };
            out.push(match reason {
                Some(reason) => {
                    Suggestion::note(parameter.span, format!("{what} stays in memory: {reason}"))
                }
                None => {
                    let text = parameter.span.text(source);
                    let changed = text.replacen(" memory", " calldata", 1);
                    Suggestion::change(
                        parameter.span,
                        format!("{what} can be `{changed}`"),
                        Edit {
                            start: parameter.span.start,
                            end: parameter.span.end,
                            text: changed,
                        },
                    )
                }
            });
        }
    }
    Ok(out)
}

impl ContractGenerator {
    /// The `memory` parameters of external and public functions that can be
    /// read from the call data instead, with the changed declaration, and why
    /// the others stay.
    ///
    /// A parameter is proposed only when the function neither changes it nor
    /// hands it on as a reference, and nothing inside the source calls the
    /// function.
    ///
    /// # Errors
    ///
    /// An error for sources that are not Solidity or cannot be read.
    pub fn generate_calldata_memory_optimization(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        let sources = Sources::read([contract], "calldata analysis")?;
        let mut all = Vec::new();
        for id in sources.ids() {
            all.extend(suggestions(&sources, id)?);
        }
        let mut report = heading("Calldata and Memory", contract);
        report.push_str(&format!(
            "## Can Be Calldata\n\n{}\n## Stays in Memory\n\n{}\n",
            listed(all.iter().filter(|s| s.edit.is_some()), "none"),
            listed(all.iter().filter(|s| s.edit.is_none()), "none")
        ));
        report.push_str(
            "Reading call data in place avoids a copy to memory. An array of it that is read\n\
             many times can still be cheaper in memory: measure with the calls you expect. A\n\
             call data array takes two places on the stack, which can be one too many for a\n\
             function with many variables.\n",
        );
        Ok(report)
    }
}
