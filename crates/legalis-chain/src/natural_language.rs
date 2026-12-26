//! Models that turn a rule in words into a statute.
//!
//! This crate ships no model. [`LanguageModel`] is the interface of one, and
//! [`CommandLanguageModel`] asks a program of the user's: a script around a
//! language model or a parser for a controlled language. The program is
//! started once per text, without a shell, reads one JSON object and writes
//! one:
//!
//! ```text
//! request   {"op":"interpret","text":"...","language":"en",
//!            "model":"LegalBERT","contextAware":true}
//! response  {"statute":{...},"unexpressed":[]}
//! ```
//!
//! `statute` is a statute in the JSON-LD form of
//! [`JsonLdConverter`].
//! `unexpressed` lists the parts of the text that the statute does not
//! contain; it cannot be left out, so that a model says so when it covers the
//! whole text. `model` is the family that the configuration names, `language`
//! that of the text. With `contextAware` the model may use what it knows of
//! the law around the text, otherwise the text alone. `{"error":"..."}`
//! reports a failure. An answer of any other form is an error.
//!
//! What a model reads into a text is its opinion. This crate checks the form
//! of the statute, not that it means the same.
//!
//! ```no_run
//! use legalis_chain::natural_language::CommandLanguageModel;
//! use legalis_chain::{ContractGenerator, NaturalLanguageContractConfig, TargetPlatform};
//!
//! let model = CommandLanguageModel::new("read-rule");
//! let contract = ContractGenerator::new(TargetPlatform::Solidity)
//!     .generate_natural_language_contract_with(
//!         "Card",
//!         "Adults get a library card.",
//!         &NaturalLanguageContractConfig::default(),
//!         Some(&model),
//!     )?;
//! # Ok::<(), legalis_chain::ChainError>(())
//! ```

use std::path::{Path, PathBuf};
use std::time::Duration;

use legalis_core::Statute;
use legalis_core::formats::JsonLdConverter;
use serde_json::{Value, json};

use super::functions::ChainResult;
use super::process::{self, Program};
use super::types::NLPModel;
use super::types_19::ChainError;

/// Longest answer that is read.
pub const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;
/// Default time for one text.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

/// A text and how to read it.
#[derive(Debug, Clone, Copy)]
pub struct Request<'r> {
    /// The rule in words.
    pub description: &'r str,
    /// The language of the text, such as `en`.
    pub language: &'r str,
    /// The family of models that the configuration asks for.
    pub model: &'r NLPModel,
    /// Whether the model may use more than the text.
    pub context_aware: bool,
}

/// How a model reads a text.
#[derive(Debug, Clone)]
pub struct Interpretation {
    /// The rule.
    pub statute: Statute,
    /// The parts of the text that are not in the statute.
    pub unexpressed: Vec<String>,
}

/// A model that reads rules in words.
pub trait LanguageModel {
    /// The name that the contract gives the model.
    fn name(&self) -> &str;

    /// The statute that a text describes.
    ///
    /// # Errors
    ///
    /// An error when the model gave no usable answer.
    fn interpret(&self, request: &Request<'_>) -> ChainResult<Interpretation>;
}

/// A [`LanguageModel`] that runs a program (see the [module](self)).
#[derive(Debug, Clone)]
pub struct CommandLanguageModel {
    program: PathBuf,
    arguments: Vec<String>,
    timeout: Duration,
    name: String,
}

impl CommandLanguageModel {
    /// A model behind `program`.
    #[must_use]
    pub fn new(program: impl Into<PathBuf>) -> Self {
        let program = program.into();
        let name = program.file_name().map_or_else(
            || "external program".to_string(),
            |file| file.to_string_lossy().into_owned(),
        );
        Self {
            program,
            arguments: Vec::new(),
            timeout: DEFAULT_TIMEOUT,
            name,
        }
    }

    /// Arguments of the program.
    #[must_use]
    pub fn with_arguments(mut self, arguments: Vec<String>) -> Self {
        self.arguments = arguments;
        self
    }

    /// Time from the start of the program to the end of its answer. A program
    /// that takes longer is stopped, on Unix with the processes it started.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The name that the contract gives the model.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The program.
    #[must_use]
    pub fn program(&self) -> &Path {
        &self.program
    }
}

impl LanguageModel for CommandLanguageModel {
    fn name(&self) -> &str {
        &self.name
    }

    fn interpret(&self, request: &Request<'_>) -> ChainResult<Interpretation> {
        let mut line = json!({
            "op": "interpret",
            "text": request.description,
            "language": request.language,
            "model": format!("{:?}", request.model),
            "contextAware": request.context_aware,
        })
        .to_string()
        .into_bytes();
        line.push(b'\n');
        let answer = Program {
            role: ROLE,
            path: &self.program,
            arguments: &self.arguments,
            timeout: self.timeout,
            limit: MAX_RESPONSE_BYTES,
        }
        .run(line)?;
        parse_interpretation(&answer)
    }
}

const ROLE: &str = "language model";

fn failed(what: &str) -> ChainError {
    process::failed(ROLE, what)
}

fn parse_interpretation(answer: &[u8]) -> ChainResult<Interpretation> {
    let answer: Value =
        serde_json::from_slice(answer).map_err(|e| failed(&format!("no JSON answer: {e}")))?;
    let answer = answer
        .as_object()
        .ok_or_else(|| failed("an answer that is no JSON object"))?;
    if let Some(error) = answer.get("error") {
        let text = error.as_str().unwrap_or("an error without a message");
        let text: String = text.chars().take(200).collect();
        return Err(failed(&format!("it reported: {text}")));
    }
    if let Some(other) = answer
        .keys()
        .find(|key| !["statute", "unexpressed"].contains(&key.as_str()))
    {
        let other: String = other.chars().take(50).collect();
        return Err(failed(&format!(
            "an answer with an unknown member: {other}"
        )));
    }
    let statute = answer
        .get("statute")
        .filter(|statute| statute.is_object())
        .ok_or_else(|| failed("an answer without the object \"statute\""))?;
    let statute = JsonLdConverter::from_json_ld(&statute.to_string())
        .map_err(|e| failed(&format!("its statute cannot be read: {e}")))?;
    let unexpressed = answer
        .get("unexpressed")
        .and_then(Value::as_array)
        .ok_or_else(|| failed("an answer without the list \"unexpressed\""))?
        .iter()
        .map(|part| {
            part.as_str()
                .map(ToString::to_string)
                .ok_or_else(|| failed("a part in \"unexpressed\" that is no text"))
        })
        .collect::<ChainResult<_>>()?;
    Ok(Interpretation {
        statute,
        unexpressed,
    })
}

#[cfg(test)]
mod tests;
