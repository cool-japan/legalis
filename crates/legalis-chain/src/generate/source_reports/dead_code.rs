//! Declarations that nothing uses.

use std::collections::{BTreeMap, BTreeSet};

use super::{Edit, Suggestion, heading, listed};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::solidity::ast::*;
use crate::solidity::lexer::{self, Kind};
use crate::solidity::scope::{Id, Sources};
use crate::solidity::usage::{expression_names, function_names, head_names, targets, type_names};
use crate::types_19::GeneratedContract;

/// Where a function is declared: in a contract, or in a file.
type Node = (usize, Option<usize>, usize);

fn members<'a>(sources: &'a Sources<'_>) -> Vec<(usize, Option<usize>, &'a Members)> {
    let mut out = Vec::new();
    for (unit, of) in sources.units.iter().enumerate() {
        out.push((unit, None, &of.tree.free));
        for (index, contract) in of.tree.contracts.iter().enumerate() {
            out.push((unit, Some(index), &contract.members));
        }
    }
    out
}

/// The names in everything of a contract that is not in a function.
fn declaration_names(members: &Members, bases: &[Invocation], out: &mut BTreeSet<String>) {
    for base in bases {
        out.extend(base.name.split('.').map(ToString::to_string));
        for argument in &base.arguments {
            expression_names(argument, out);
        }
    }
    for variable in &members.variables {
        type_names(&variable.kind, out);
        if let Some(value) = &variable.value {
            expression_names(value, out);
        }
    }
    for (_, kind) in members.structs.iter().flat_map(|s| &s.members) {
        type_names(kind, out);
    }
    for (_, parameters, _) in members.events.iter().chain(&members.errors) {
        for parameter in parameters {
            type_names(&parameter.kind, out);
        }
    }
    for using in &members.usings {
        for name in &using.names {
            out.extend(name.split('.').map(ToString::to_string));
        }
    }
}

/// The functions that can run, found by name from those that can be called
/// from outside, and from `more`. Overloads and overrides are not told apart.
fn reachable(sources: &Sources<'_>, more: &BTreeSet<Node>) -> BTreeSet<Node> {
    let mut by_name: BTreeMap<&str, Vec<Node>> = BTreeMap::new();
    let mut work: Vec<Node> = Vec::new();
    let mut names = BTreeSet::new();
    let all = members(sources);
    let function = |(unit, owner, index): Node| {
        all.iter()
            .find(|(u, o, _)| (*u, *o) == (unit, owner))
            .map(|(_, _, m)| &m.functions[index])
    };
    for (unit, owner, of) in &all {
        let contract = owner.map(|index| &sources.units[*unit].tree.contracts[index]);
        declaration_names(of, contract.map_or(&[], |c| &c.bases), &mut names);
        if let Some(at) = contract.and_then(|c| c.layout_at.as_ref()) {
            expression_names(at, &mut names);
        }
        for (index, f) in of.functions.iter().enumerate() {
            let node = (*unit, *owner, index);
            by_name.entry(&f.name).or_default().push(node);
            let outside = matches!(f.visibility, Visibility::External | Visibility::Public);
            if outside
                || !matches!(f.kind, FunctionKind::Function | FunctionKind::Modifier)
                || more.contains(&node)
            {
                work.push(node);
            }
        }
    }
    let mut seen: BTreeSet<Node> = work.iter().copied().collect();
    let mut visit = |names: BTreeSet<String>, work: &mut Vec<Node>| {
        for name in names {
            for node in by_name.get(name.as_str()).into_iter().flatten() {
                if seen.insert(*node) {
                    work.push(*node);
                }
            }
        }
    };
    visit(names, &mut work);
    while let Some(node) = work.pop() {
        if let Some(f) = function(node) {
            visit(function_names(f), &mut work);
        }
    }
    seen
}

/// Adds the names that a statement reads. A plain assignment, `+=` and `++`
/// whose result is not used do not read their variable.
fn reads(statement: &Statement, out: &mut BTreeSet<String>) {
    let StatementKind::Expression(e) = &statement.kind else {
        for e in statement.expressions() {
            expression_names(e, out);
        }
        for local in statement.declared() {
            type_names(&local.kind, out);
        }
        if let StatementKind::Assembly(words) = &statement.kind {
            out.extend(words.iter().cloned());
        }
        return;
    };
    let target = match &e.kind {
        ExprKind::Assign(_, left, right) => {
            expression_names(right, out);
            left
        }
        ExprKind::Prefix(op, of) if matches!(op.as_str(), "++" | "--" | "delete") => of,
        ExprKind::Postfix(_, of) => of,
        _ => {
            expression_names(e, out);
            return;
        }
    };
    let mut left = &**target;
    loop {
        match &left.kind {
            // The keys are read, the variable is not.
            ExprKind::Index(of, keys) => {
                keys.iter().for_each(|k| expression_names(k, out));
                left = of;
            }
            ExprKind::Member(of, _) => left = of,
            ExprKind::Name(_) => return,
            _ => {
                expression_names(left, out);
                return;
            }
        }
    }
}

/// Every name that is read, and every name that is mentioned at all, outside
/// of `skipped`.
fn mentions(sources: &Sources<'_>, skipped: Option<Id>) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut read = BTreeSet::new();
    let mut written = BTreeSet::new();
    for (unit, owner, of) in members(sources) {
        if skipped.is_some_and(|id| owner == Some(id.index) && unit == id.unit) {
            continue;
        }
        let bases = owner.map_or(&[][..], |i| &sources.units[unit].tree.contracts[i].bases);
        declaration_names(of, bases, &mut read);
        for function in &of.functions {
            head_names(function, &mut read);
            for statement in function.body.iter().flatten() {
                statement.walk(&mut |s| {
                    reads(s, &mut read);
                    for e in s.expressions() {
                        if let ExprKind::Assign(_, left, _) = &e.kind {
                            targets(left, &mut written);
                        } else {
                            expression_names(e, &mut written);
                        }
                    }
                });
            }
        }
    }
    written.extend(read.iter().cloned());
    (read, written)
}

/// The change that removes a declaration with its documentation.
fn removal(source: &str, span: Span) -> Edit {
    let mut start = span.start;
    // Documentation of what is gone would be read as that of the next member.
    loop {
        let before = source[..start].trim_end();
        let line = before.rfind('\n').map_or(0, |at| at + 1);
        let last = before[line..].trim_start();
        if last.starts_with("///") {
            start = line + (before[line..].len() - last.len());
        } else if before.ends_with("*/")
            && let Some(open) = before.rfind("/**")
        {
            start = open;
        } else {
            break;
        }
    }
    Edit {
        start,
        end: span.end,
        text: String::new(),
    }
}

/// Whether the internal parts of a contract are there for others, because
/// nothing here uses it.
fn is_open(sources: &Sources<'_>, id: Id) -> bool {
    let contract = sources.contract(id);
    match contract.kind {
        ContractKind::Abstract => !sources.ids().any(|other| sources.inherits(other, id)),
        ContractKind::Library => !mentions(sources, Some(id)).1.contains(&contract.name),
        ContractKind::Interface | ContractKind::Contract => false,
    }
}

pub(super) fn suggestions(sources: &Sources<'_>) -> ChainResult<Vec<Suggestion>> {
    let called = reachable(sources, &BTreeSet::new());
    let (mut read, mentioned) = mentions(sources, None);
    let mut out = Vec::new();
    let unit = 0;
    let of = &sources.units[unit];
    // The compiler looks these names up.
    for rest in of.source.split("@inheritdoc").skip(1) {
        let name = rest.split_whitespace().next().unwrap_or_default();
        read.extend(name.split('.').map(ToString::to_string));
    }
    let mut overridden = false;
    for token in lexer::tokens(of.source)? {
        overridden = match token.text {
            "override" => true,
            "(" | "," | "." => overridden,
            text if overridden && token.kind == Kind::Word => {
                read.insert(text.to_string());
                true
            }
            _ => false,
        };
    }
    // What a base that is not here, or a contract that is not here, may call.
    let mut entries = BTreeSet::new();
    let mut open_ones = BTreeSet::new();
    for (index, contract) in of.tree.contracts.iter().enumerate() {
        let id = Id { unit, index };
        let without_base = !sources.lineage(id)?.missing.is_empty();
        let open = is_open(sources, id);
        if open {
            open_ones.insert(index);
        }
        for (number, function) in contract.members.functions.iter().enumerate() {
            let hook = function.is_override && without_base;
            if hook || (open && function.visibility != Visibility::Private) {
                entries.insert((unit, Some(index), number));
            }
        }
    }
    let alive = reachable(sources, &entries);
    for import in &of.tree.imports {
        let unused: Vec<&str> = import
            .symbols
            .iter()
            .map(|(_, local)| local.as_str())
            .filter(|local| !read.contains(*local))
            .collect();
        if unused.is_empty() {
            continue;
        }
        let what = format!("the import of {} is not used", unused.join(", "));
        out.push(if unused.len() == import.symbols.len() {
            Suggestion::change(
                import.span,
                what,
                Edit {
                    start: import.span.start,
                    end: import.span.end,
                    text: String::new(),
                },
            )
        } else {
            Suggestion::note(import.span, what)
        });
    }
    for (index, contract) in of.tree.contracts.iter().enumerate() {
        let id = Id { unit, index };
        let lineage = sources.lineage(id)?;
        if contract.kind == ContractKind::Interface {
            continue;
        }
        let open = open_ones.contains(&index);
        for (number, function) in contract.members.functions.iter().enumerate() {
            let node = (unit, Some(index), number);
            let hook = function.is_override && !lineage.missing.is_empty();
            if called.contains(&node) || (alive.contains(&node) && (open || !hook)) {
                continue;
            }
            let kind = if function.kind == FunctionKind::Modifier {
                "modifier"
            } else {
                "function"
            };
            let what = format!(
                "the {kind} {} of {} is never used",
                function.name, contract.name
            );
            out.push(if hook {
                Suggestion::note(
                    function.span,
                    format!(
                        "the function {} of {} is used nowhere here, but overrides one of {}, \
                         which may use it",
                        function.name,
                        contract.name,
                        lineage.missing.join(" or ")
                    ),
                )
            } else {
                Suggestion::change(function.span, what, removal(of.source, function.span))
            });
        }
        for variable in &contract.members.variables {
            let name = &variable.name;
            if variable.visibility == Visibility::Public
                || name.starts_with("__gap")
                || read.contains(name)
                || (open && variable.visibility != Visibility::Private)
            {
                continue;
            }
            out.push(if mentioned.contains(name) {
                Suggestion::note(
                    variable.span,
                    format!("{name} of {} is written, but never read", contract.name),
                )
            } else {
                let mut removed = Suggestion::change(
                    variable.span,
                    format!("{name} of {} is never used", contract.name),
                    removal(of.source, variable.span),
                );
                removed.moves_storage =
                    !matches!(variable.storage, Storage::Constant | Storage::Immutable);
                removed
            });
        }
        let events = contract.members.events.iter().map(|e| ("event", e));
        let errors = contract.members.errors.iter().map(|e| ("error", e));
        for (kind, (name, _, span)) in events.chain(errors) {
            if !open && !mentioned.contains(name) {
                out.push(Suggestion::note(
                    *span,
                    format!("the {kind} {name} of {} is never used", contract.name),
                ));
            }
        }
    }
    out.sort_by_key(|s| s.line);
    Ok(out)
}

impl ContractGenerator {
    /// The functions, modifiers, variables, events, errors and imports of a
    /// source that nothing in it uses.
    ///
    /// What can be called from outside counts as used, and names are compared
    /// as text, so a declaration that shares its name with something in use is
    /// not reported.
    ///
    /// # Errors
    ///
    /// An error for sources that are not Solidity or cannot be read.
    pub fn generate_dead_code_elimination(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        let sources = Sources::read([contract], "dead code analysis")?;
        let all = suggestions(&sources)?;
        let mut report = heading("Dead Code", contract);
        report.push_str(&format!(
            "## Can Be Removed\n\n{}\n## To Look At\n\n{}\n",
            listed(all.iter().filter(|s| s.edit.is_some()), "nothing"),
            listed(all.iter().filter(|s| s.edit.is_none()), "nothing")
        ));
        let whole: Vec<String> = sources.units[0]
            .tree
            .imports
            .iter()
            .filter(|i| i.symbols.is_empty() && i.alias.is_none())
            .map(|i| crate::ident::comment(&i.path))
            .collect();
        if !whole.is_empty() {
            report.push_str(&format!(
                "Not judged, because they name no symbols: the imports of {}.\n\n",
                whole.join(", ")
            ));
        }
        report.push_str(
            "Internal functions that are never used are not part of the compiled contract; to\n\
             remove them helps the reader. A variable takes a slot whether it is used or not,\n\
             and to remove one moves those after it, which a new version of a contract behind\n\
             a proxy must not do.\n",
        );
        Ok(report)
    }
}
