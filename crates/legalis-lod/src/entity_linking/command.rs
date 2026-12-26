//! A language model reached by running a program.

use super::{DisambiguationRequest, EntityChoice, EntityDisambiguator};
use crate::{LodError, LodResult};
use std::path::PathBuf;
use std::time::Duration;

/// Asks a program that wraps a language model which candidate a mention
/// means.
///
/// The program is started once per mention. It reads one JSON object from its
/// standard input,
///
/// ```json
/// {"mention": "Civil Code", "start": 15, "end": 25, "entity_type": null,
///  "context": "In Germany the Civil Code applies.",
///  "candidates": [{"uri": "ex:de", "label": "Civil Code (Germany)",
///                  "entity_type": null, "similarity": 0.5}]}
/// ```
///
/// writes one JSON object, `{"uri": "ex:de", "confidence": 0.9}`, or
/// `{"uri": null}` when no candidate is meant, to its standard output, and
/// exits with status 0. The answer is checked by
/// [`super::LLMEntityLinker::try_link_with_llm`].
#[derive(Debug, Clone)]
pub struct CommandDisambiguator {
    program: PathBuf,
    args: Vec<String>,
    timeout: Duration,
}

impl CommandDisambiguator {
    /// A model behind `program`, which gets two minutes for an answer.
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            timeout: Duration::from_secs(120),
        }
    }

    /// A model from an optional configuration value.
    ///
    /// # Errors
    ///
    /// An error of [`LodError::is_not_configured`] when there is none.
    pub fn from_config(program: Option<PathBuf>) -> LodResult<Self> {
        program
            .map(Self::new)
            .ok_or_else(|| LodError::not_configured("the path of a language model program"))
    }

    /// Sets the arguments of the program.
    #[must_use]
    pub fn with_args(mut self, args: impl IntoIterator<Item = String>) -> Self {
        self.args = args.into_iter().collect();
        self
    }

    /// Sets how long the program may take.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

#[derive(serde::Deserialize)]
struct Answer {
    uri: Option<String>,
    confidence: Option<f64>,
}

impl EntityDisambiguator for CommandDisambiguator {
    fn choose(&self, request: &DisambiguationRequest) -> LodResult<Option<EntityChoice>> {
        let candidates: Vec<_> = request
            .candidates
            .iter()
            .map(|c| {
                serde_json::json!({"uri": c.uri, "label": c.label,
                    "entity_type": c.entity_type, "similarity": c.similarity})
            })
            .collect();
        let question = serde_json::json!({
            "mention": request.mention.text,
            "start": request.mention.start,
            "end": request.mention.end,
            "entity_type": request.mention.entity_type,
            "context": request.context,
            "candidates": candidates,
        });
        let args: Vec<&str> = self.args.iter().map(String::as_str).collect();
        let output = crate::program::run(
            "language model",
            &self.program,
            &args,
            question.to_string().into_bytes(),
            self.timeout,
        )?;
        let wrong = |what: &dyn std::fmt::Display| {
            LodError::SerializationError(format!("language model: {what}"))
        };
        // `uri` has to be there: an empty object is no refusal.
        let value: serde_json::Value = serde_json::from_slice(&output).map_err(|e| wrong(&e))?;
        if value.get("uri").is_none() {
            return Err(wrong(&"the answer has no \"uri\""));
        }
        let answer: Answer = serde_json::from_value(value).map_err(|e| wrong(&e))?;
        match (answer.uri, answer.confidence) {
            (None, _) => Ok(None),
            (Some(uri), Some(confidence)) => Ok(Some(EntityChoice { uri, confidence })),
            (Some(_), None) => Err(wrong(&"the answer has no \"confidence\"")),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::entity_linking::{EntityCandidate, EntityLinker, EntityMention, LLMEntityLinker};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    fn link(script: &str) -> LodResult<Vec<String>> {
        let directory = tempfile::tempdir().expect("a directory");
        let program = directory.path().join("model");
        std::fs::write(&program, format!("#!/bin/sh\n{script}\n")).expect("written");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700))
            .expect("executable");
        let mut linker = EntityLinker::new();
        linker.add_entity(EntityCandidate {
            uri: "ex:de".to_string(),
            label: "Civil Code (Germany)".to_string(),
            entity_type: None,
            similarity: 1.0,
            context: None,
        });
        let mention = EntityMention {
            text: "Civil Code".to_string(),
            start: 0,
            end: 10,
            entity_type: None,
        };
        let model = CommandDisambiguator::new(&program).with_timeout(Duration::from_secs(20));
        LLMEntityLinker::new(linker)
            .with_model(Arc::new(model))
            .try_link_with_llm("Civil Code applies.", &[mention])
            .map(|linked| linked.into_iter().map(|l| l.entity.uri).collect())
    }

    #[test]
    fn the_program_is_asked_and_its_answer_checked() {
        let answer = |json: &str| {
            link(&format!(
                "grep -q '\"mention\":\"Civil Code\"' || exit 3\necho '{json}'"
            ))
        };
        assert_eq!(
            answer(r#"{"uri": "ex:de", "confidence": 0.9}"#).expect("linked"),
            ["ex:de"]
        );
        assert!(answer(r#"{"uri": null}"#).expect("none").is_empty());
        for wrong in [
            r#"{}"#,
            r#"{"uri": "ex:de"}"#,
            r#"{"uri": "ex:other", "confidence": 0.9}"#,
            "no JSON",
        ] {
            assert!(answer(wrong).is_err(), "{wrong}");
        }
        assert!(link("exit 1").is_err());
    }

    #[test]
    fn a_program_that_is_not_there_is_not_configured() {
        let model = CommandDisambiguator::new("/nonexistent/legalis-model");
        let request = DisambiguationRequest {
            mention: EntityMention {
                text: "x".to_string(),
                start: 0,
                end: 1,
                entity_type: None,
            },
            context: "x".to_string(),
            candidates: Vec::new(),
        };
        assert!(model.choose(&request).is_err_and(|e| e.is_not_configured()));
        assert!(CommandDisambiguator::from_config(None).is_err_and(|e| e.is_not_configured()));
    }
}
