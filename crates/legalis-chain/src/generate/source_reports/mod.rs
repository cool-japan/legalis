//! Reports on Solidity sources: what the syntax tree shows, line by line.
//!
//! A report states only what was found in the sources it was given. What
//! depends on a source that is missing is called unknown, and no saving in
//! gas is claimed: that depends on compiler, settings and use, and is
//! measured, not estimated.

mod advice;
mod calldata;
mod constants;
mod cross_contract;
mod dead_code;
mod dependencies;
mod graph;
mod loops;
pub(crate) mod outline;
mod storage;
#[cfg(test)]
pub(crate) mod tests;

use crate::functions::ChainResult;
use crate::ident::comment;
use crate::solidity::ast::Span;
use crate::solidity::scope::Sources;
use crate::types_19::GeneratedContract;

/// A replacement of a part of a source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Edit {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) text: String,
}

/// Something that can be changed, or a reason why it cannot.
#[derive(Debug, Clone)]
pub(super) struct Suggestion {
    pub(super) line: usize,
    pub(super) what: String,
    /// The change, `None` when there is none to propose.
    pub(super) edit: Option<Edit>,
    /// The change moves the variables behind it in the storage.
    pub(super) moves_storage: bool,
}

impl Suggestion {
    pub(super) fn note(span: Span, what: String) -> Self {
        Self {
            line: span.line,
            what,
            edit: None,
            moves_storage: false,
        }
    }

    pub(super) fn change(span: Span, what: String, edit: Edit) -> Self {
        Self {
            line: span.line,
            what,
            edit: Some(edit),
            moves_storage: false,
        }
    }
}

/// The title of a report and the contract it is about.
pub(crate) fn heading(title: &str, contract: &GeneratedContract) -> String {
    format!("# {title}\n\nContract: {}\n\n", comment(&contract.name))
}

/// The suggestions as a list, or `nothing` when there are none.
pub(super) fn listed<'a>(all: impl Iterator<Item = &'a Suggestion>, nothing: &str) -> String {
    let lines: String = all
        .map(|s| format!("- line {}: {}\n", s.line, s.what))
        .collect();
    if lines.is_empty() {
        format!("{nothing}\n")
    } else {
        lines
    }
}

/// The source with all changes made that do not lie within another, and what
/// was changed.
pub(super) fn apply<'a>(
    source: &str,
    all: impl IntoIterator<Item = &'a Suggestion>,
) -> (String, Vec<&'a str>) {
    let mut edits: Vec<(&Edit, &str)> = all
        .into_iter()
        .filter_map(|s| Some((s.edit.as_ref()?, s.what.as_str())))
        .collect();
    edits.sort_by_key(|(e, _)| (e.start, std::cmp::Reverse(e.end)));
    let mut out = String::new();
    let mut made = Vec::new();
    let mut at = 0;
    for (edit, what) in edits {
        if edit.start < at {
            continue;
        }
        made.push(what);
        out.push_str(&source[at..edit.start]);
        out.push_str(&edit.text);
        at = edit.end;
    }
    out.push_str(&source[at..]);
    (out, made)
}

/// Most rounds in which unused functions are removed: each can leave others
/// without a use.
const MAX_ROUNDS: usize = 16;

/// Makes the changes that leave the interface, the storage and the results
/// of a contract as they are: parameters that are read from the call data in
/// place, and imports, functions and modifiers that nothing uses.
///
/// # Errors
///
/// An error for a source that is not Solidity or cannot be read, before or
/// after a change.
pub(crate) fn tidy(contract: &GeneratedContract) -> ChainResult<(String, Vec<String>)> {
    let mut changed = contract.clone();
    let mut log = Vec::new();
    let sources = Sources::read([contract], "changes to a source")?;
    let mut all = Vec::new();
    for id in sources.ids() {
        all.extend(calldata::suggestions(&sources, id)?);
    }
    let (source, made) = apply(&contract.source, &all);
    log.extend(made.into_iter().map(ToString::to_string));
    changed.source = source;
    for _ in 0..MAX_ROUNDS {
        let (source, made) = {
            let sources = Sources::read([&changed], "changes to a source")?;
            let all = dead_code::suggestions(&sources)?;
            let (source, made) = apply(&changed.source, all.iter().filter(|s| !s.moves_storage));
            let made: Vec<String> = made.into_iter().map(ToString::to_string).collect();
            (source, made)
        };
        changed.source = source;
        if made.is_empty() {
            break;
        }
        log.extend(made);
    }
    Ok((changed.source, log))
}
