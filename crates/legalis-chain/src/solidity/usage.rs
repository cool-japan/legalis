//! What the code of a function mentions and what it writes to.
//!
//! Names are compared as text: a local variable with the name of a state
//! variable counts as the state variable. Every report built on this uses it
//! in the direction in which such a mix-up withholds a suggestion.

use std::collections::BTreeSet;

use super::ast::*;

/// Adds the names in a type.
pub(crate) fn type_names(of: &TypeName, out: &mut BTreeSet<String>) {
    match of {
        TypeName::User(path) => out.extend(path.split('.').map(ToString::to_string)),
        TypeName::Mapping(key, value, _) => {
            type_names(key, out);
            type_names(value, out);
        }
        TypeName::Array(item, length) => {
            type_names(item, out);
            if let Some(length) = length {
                expression_names(length, out);
            }
        }
        TypeName::Elementary(_) | TypeName::Function { .. } => {}
    }
}

/// Adds every name, member and type in an expression.
pub(crate) fn expression_names(e: &Expr, out: &mut BTreeSet<String>) {
    e.walk(&mut |e| match &e.kind {
        ExprKind::Name(name) | ExprKind::Member(_, name) => {
            out.insert(name.clone());
        }
        ExprKind::New(of) => type_names(of, out),
        _ => {}
    });
}

/// Every name that a body mentions.
pub(crate) fn body_names(body: &[Statement], out: &mut BTreeSet<String>) {
    for statement in body {
        statement.walk(&mut |statement| {
            for e in statement.expressions() {
                expression_names(e, out);
            }
            for local in statement.declared() {
                type_names(&local.kind, out);
            }
            if let StatementKind::Assembly(words) = &statement.kind {
                out.extend(words.iter().cloned());
            }
        });
    }
}

/// Adds the names in the parameters, results and modifiers of a function.
pub(crate) fn head_names(function: &Function, out: &mut BTreeSet<String>) {
    for parameter in function.parameters.iter().chain(&function.returns) {
        type_names(&parameter.kind, out);
    }
    for modifier in &function.modifiers {
        out.extend(modifier.name.split('.').map(ToString::to_string));
        for argument in &modifier.arguments {
            expression_names(argument, out);
        }
    }
}

/// Every name that a function mentions, its types and modifiers included.
pub(crate) fn function_names(function: &Function) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    head_names(function, &mut out);
    body_names(function.body.as_deref().unwrap_or_default(), &mut out);
    out
}

/// The variables that an assignment to `e` may change: `x`, `x.y` and `x[y]`
/// change `x`, and `Base.y` changes `y`.
pub(crate) fn targets(e: &Expr, out: &mut BTreeSet<String>) {
    match &e.kind {
        ExprKind::Name(name) => {
            out.insert(name.clone());
        }
        ExprKind::Member(of, name) => {
            out.insert(name.clone());
            targets(of, out);
        }
        ExprKind::Index(of, _) => targets(of, out),
        ExprKind::Tuple(items) => {
            for item in items.iter().flatten() {
                targets(item, out);
            }
        }
        // `bytes(text)[0] = "x"`, and `list.push() = x`.
        ExprKind::Call(of, arguments, _) => {
            targets(of, out);
            for argument in arguments {
                targets(argument, out);
            }
        }
        ExprKind::Conditional(_, yes, no) => {
            targets(yes, out);
            targets(no, out);
        }
        _ => {}
    }
}

/// Adds what an expression writes to, itself and below.
pub(crate) fn expression_writes(e: &Expr, out: &mut BTreeSet<String>) {
    e.walk(&mut |e| match &e.kind {
        ExprKind::Assign(_, left, _) => targets(left, out),
        ExprKind::Prefix(op, of) if matches!(op.as_str(), "++" | "--" | "delete") => {
            targets(of, out);
        }
        ExprKind::Postfix(_, of) => targets(of, out),
        ExprKind::Call(of, ..) => {
            if let ExprKind::Member(list, method) = &of.kind
                && matches!(method.as_str(), "push" | "pop")
            {
                targets(list, out);
            }
        }
        _ => {}
    });
}

/// Whether an assembly block writes to a slot that it computes itself, or
/// runs foreign code on the storage of the contract.
pub(crate) fn writes_any_slot(function: &Function) -> bool {
    let mut found = false;
    for statement in function.body.iter().flatten() {
        statement.walk(&mut |statement| {
            if let StatementKind::Assembly(words) = &statement.kind {
                found |= words
                    .iter()
                    .any(|w| matches!(w.as_str(), "sstore" | "delegatecall" | "callcode"));
            }
            for e in statement.expressions() {
                e.walk(&mut |e| {
                    found |= matches!(&e.kind, ExprKind::Member(_, m) if m == "delegatecall");
                });
            }
        });
    }
    found
}

/// The variables that a function may write to. A storage pointer to a
/// variable, and a mention in assembly, count as writes.
pub(crate) fn function_writes(function: &Function) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for modifier in &function.modifiers {
        for argument in &modifier.arguments {
            expression_writes(argument, &mut out);
        }
    }
    for statement in function.body.iter().flatten() {
        statement.walk(&mut |statement| {
            for e in statement.expressions() {
                expression_writes(e, &mut out);
            }
            match &statement.kind {
                StatementKind::Assembly(words) => out.extend(words.iter().cloned()),
                StatementKind::Declare(names, Some(value))
                    if names
                        .iter()
                        .flatten()
                        .any(|p| p.location == Some(Location::Storage)) =>
                {
                    expression_names(value, &mut out);
                }
                _ => {}
            }
        });
    }
    out
}
