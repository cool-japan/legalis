//! A reader of Solidity sources: tokens, syntax tree, names and types, the
//! interface of a contract and the layout of its storage.
//!
//! It reads the language of solc 0.8 and refuses what it cannot read; it is
//! not a compiler and accepts sources that solc rejects. What depends on a
//! source that was not supplied is reported as unknown.

pub(crate) mod ast;
pub(crate) mod interface;
pub(crate) mod layout;
pub(crate) mod lexer;
pub(crate) mod parser;
pub(crate) mod scope;
#[cfg(test)]
mod tests;
pub(crate) mod usage;

use super::functions::ChainResult;
use super::tokenization::is_evm_target;
use super::types_19::{ChainError, GeneratedContract};

/// Longest source that is read, in bytes.
pub(crate) const MAX_SOURCE_BYTES: usize = 2 * 1024 * 1024;

/// An error at a line of a source.
pub(crate) fn error(line: usize, what: impl std::fmt::Display) -> ChainError {
    ChainError::GenerationError(format!(
        "Solidity source, line {line}: {}",
        legalis_core::text::comment_text(&what.to_string())
    ))
}

/// Refuses a contract whose source is not Solidity.
pub(crate) fn check_language(contract: &GeneratedContract, what: &str) -> ChainResult<()> {
    if is_evm_target(contract.platform) {
        Ok(())
    } else {
        Err(ChainError::no_template(what, contract.platform))
    }
}
