//! What a Solidity source declares, as text.

use crate::functions::ChainResult;
use crate::solidity::ast::{Expr, ExprKind, Storage, walk_expressions};
use crate::solidity::parser::parse;

/// What a Solidity source declares and calls, in the order of the source.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SourceOutline {
    /// The declarations of the variables that are kept in the storage.
    pub storage_variables: Vec<String>,
    /// The file names of the imports, without `.sol`.
    pub imports: Vec<String>,
    /// The contracts and interfaces that the contracts name after `is`.
    pub bases: Vec<String>,
    /// The expressions that call another address without its interface:
    /// `call`, `delegatecall` and `staticcall`.
    pub low_level_calls: Vec<String>,
}

impl SourceOutline {
    /// Reads a source.
    ///
    /// # Errors
    ///
    /// An error for a source that is not Solidity.
    pub fn of(source: &str) -> ChainResult<Self> {
        let tree = parse(source)?;
        let mut out = Self::default();
        for import in &tree.imports {
            let file = import.path.rsplit('/').next().unwrap_or(&import.path);
            out.imports
                .push(file.strip_suffix(".sol").unwrap_or(file).to_string());
        }
        let mut calls = Vec::new();
        for contract in &tree.contracts {
            out.bases
                .extend(contract.bases.iter().map(|base| base.name.clone()));
            for variable in &contract.members.variables {
                if variable.storage == Storage::Regular {
                    out.storage_variables
                        .push(variable.span.text(source).trim().to_string());
                }
            }
            for function in &contract.members.functions {
                calls.push(function);
            }
        }
        for function in calls.into_iter().chain(&tree.free.functions) {
            walk_expressions(
                function.body.as_deref().unwrap_or_default(),
                &mut |e: &Expr| {
                    let ExprKind::Call(of, ..) = &e.kind else {
                        return;
                    };
                    let of = match &of.kind {
                        ExprKind::Options(of, _) => of,
                        _ => of,
                    };
                    if let ExprKind::Member(_, name) = &of.kind
                        && matches!(name.as_str(), "call" | "delegatecall" | "staticcall")
                    {
                        out.low_level_calls
                            .push(e.span.text(source).trim().to_string());
                    }
                },
            );
        }
        Ok(out)
    }
}
