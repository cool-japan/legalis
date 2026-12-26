//! The contracts generated from a statute, one family of targets per file.
//!
//! Every generator takes its checks from [`crate::lowering`] and its
//! identifiers and comments from [`crate::ident`]; none looks at a
//! [`legalis_core::Condition`] or writes text of a statute itself.

pub(crate) mod abi;
mod accounts;
mod agents;
mod assets;
mod attested;
mod circuits;
mod compliance;
mod conditions;
pub(crate) mod control;
mod courts;
mod cross_chain;
mod defi;
mod documents;
mod effects;
mod governed;
mod guarded;
mod intents;
pub(crate) mod layer2;
mod library;
pub(crate) mod monitors;
mod move_family;
mod post_quantum;
pub(crate) mod property_tests;
mod proven;
mod proxies;
mod registers;
mod review;
pub(crate) mod runbooks;
mod rust_effects;
mod rust_family;
pub(crate) mod scripts;
mod solidity;
mod solidity_effect;
mod solidity_variants;
pub(crate) mod source_reports;
mod space;
mod stack_family;
#[cfg(test)]
pub(crate) mod tests;
pub(crate) mod tooling;
mod tutorial;
mod vulnerability_report;
mod vyper;

use legalis_core::Statute;

use super::functions::ChainResult;
use super::ident::{comment, quoted};
use super::lowering::dialect::{Language, Writer};
use super::lowering::{Expr, Input, InputKind, Rule};
use super::types_19::{ChainError, GeneratedContract, TargetPlatform};

/// A rule together with the language it is written in.
pub(crate) struct Checks {
    pub(crate) language: Language,
    pub(crate) rule: Rule,
}

impl Checks {
    pub(crate) fn new(language: Language, rule: Rule) -> Self {
        Self { language, rule }
    }

    /// The inputs a caller passes: all but the time.
    pub(crate) fn facts(&self) -> impl Iterator<Item = &Input> {
        self.rule
            .inputs
            .iter()
            .filter(|input| input.kind != InputKind::Time)
    }

    /// `(name, type)` of every fact.
    pub(crate) fn parameters(&self) -> Vec<(&str, &'static str)> {
        self.facts()
            .map(|input| (input.name.as_str(), self.language.type_of(input.kind)))
            .collect()
    }

    /// `(name, type)` of every input, for targets without a clock.
    pub(crate) fn parameters_and_time(&self) -> Vec<(&str, &'static str)> {
        self.rule
            .inputs
            .iter()
            .map(|input| (input.name.as_str(), self.language.type_of(input.kind)))
            .collect()
    }

    /// One line per check: `statement(test, check)`.
    pub(crate) fn statements(
        &self,
        statement: impl Fn(&str, &Expr) -> String,
    ) -> ChainResult<String> {
        let writer = Writer::new(self.language, &self.rule.inputs);
        self.rule
            .checks
            .iter()
            .map(|check| Ok(statement(&writer.test(check)?, check)))
            .collect()
    }

    /// The message a contract gives when `check` fails.
    pub(crate) fn refusal(&self, check: &Expr) -> &'static str {
        check.refusal(&self.rule.inputs)
    }

    /// A number that tells which kind of check failed.
    pub(crate) fn code(&self, check: &Expr) -> u32 {
        match self.refusal(check) {
            "Age requirement not met" => 1,
            "Income requirement not met" => 2,
            _ => 3,
        }
    }

    /// All checks as one expression.
    pub(crate) fn expression(&self) -> ChainResult<String> {
        Writer::new(self.language, &self.rule.inputs).test(&self.rule.expr())
    }

    /// One comment line per input: what the caller has to supply.
    pub(crate) fn input_notes(&self, line_start: &str) -> String {
        self.facts()
            .map(|input| format!("{line_start}{}: {}\n", input.name, input.meaning))
            .collect()
    }
}

/// `text` appended line by line, so that the templates read like the files
/// they produce.
pub(crate) fn contract(
    name: String,
    source: String,
    platform: TargetPlatform,
    abi: Option<String>,
) -> GeneratedContract {
    GeneratedContract {
        name,
        source,
        platform,
        abi,
        deployment_script: None,
    }
}

/// How a Solidity file starts.
pub(crate) const SOLIDITY_HEAD: &str =
    "// SPDX-License-Identifier: MIT\npragma solidity ^0.8.20;\n\n";

/// A template with parts of this crate in place of its marks, one after the
/// other: a part can hold marks of the later ones. Texts of a caller are put
/// in with [`insert`].
pub(crate) fn compose(template: &str, parts: &[(&str, &str)]) -> String {
    parts
        .iter()
        .fold(template.to_string(), |text, (mark, part)| {
            text.replace(mark, part)
        })
}

/// A template with texts in place of its marks, in one pass: what looks like
/// a mark in a text stays as it is.
pub(crate) fn insert(template: &str, texts: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(at) = rest.find("__") {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        match texts.iter().find(|(mark, _)| rest.starts_with(mark)) {
            Some((mark, text)) => {
                out.push_str(text);
                rest = &rest[mark.len()..];
            }
            None => {
                out.push('_');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The title of a statute as comment text.
pub(crate) fn title(statute: &Statute) -> String {
    comment(&statute.title)
}

/// `name: type` pairs joined for a parameter list.
pub(crate) fn typed(parameters: &[(&str, &str)], separator: &str) -> String {
    parameters
        .iter()
        .map(|(name, kind)| format!("{name}: {kind}"))
        .collect::<Vec<_>>()
        .join(separator)
}

/// Refuses every platform but Solidity.
pub(crate) fn only_solidity(platform: TargetPlatform, what: &str) -> ChainResult<()> {
    if platform == TargetPlatform::Solidity {
        Ok(())
    } else {
        Err(ChainError::no_template(what, platform))
    }
}

/// `text` as the content of a string literal in Vyper or Solidity whose
/// type holds at most `limit` bytes.
pub(crate) fn bounded_text(what: &str, text: &str, limit: usize) -> ChainResult<String> {
    if text.len() > limit {
        return Err(ChainError::GenerationError(format!(
            "{what} is longer than {limit} bytes"
        )));
    }
    Ok(quoted(text))
}

/// An error about a configuration that has no meaning.
pub(crate) fn refuse<T>(why: impl Into<String>) -> ChainResult<T> {
    Err(ChainError::GenerationError(why.into()))
}

/// Solidity lines that run a statement for each value of `index`.
pub(crate) fn branches(index: &str, statements: impl Iterator<Item = String>) -> String {
    statements
        .enumerate()
        .map(|(at, statement)| format!("        if ({index} == {at}) {statement}\n"))
        .collect()
}
