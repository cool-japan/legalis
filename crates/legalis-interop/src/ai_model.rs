//! The language model behind the `*_with_model` methods of
//! [`crate::ai_converter`].
//!
//! What a model says is checked: a format has to be accepted by its
//! importer, and provisions and conditions have to be quotations of the
//! source.

use crate::ai_converter::{
    AIFormatDetection, AIFormatDetector, LossyConversionRecovery, SemanticStructureInference,
    marker_confidence,
};
use crate::{ConversionReport, InteropError, InteropResult, LegalConverter, prose};
use legalis_core::backend::BackendError;
use legalis_core::{Effect, Statute};
use serde::Deserialize;
use std::future::Future;
use std::pin::Pin;

/// The answer of a model, to be awaited.
pub type ModelFuture<'a> = Pin<Box<dyn Future<Output = InteropResult<String>> + Send + 'a>>;

/// A language model that answers a prompt with text.
///
/// With the cargo feature `llm`, `ProviderModel` makes one of any provider
/// of `legalis-llm`.
pub trait LegalTextModel: Send + Sync {
    /// The completion of `prompt`.
    fn complete<'a>(&'a self, prompt: &'a str) -> ModelFuture<'a>;
}

/// A provider of `legalis-llm` as a [`LegalTextModel`].
#[cfg(feature = "llm")]
pub struct ProviderModel<P>(pub P);

#[cfg(feature = "llm")]
impl<P: legalis_llm::LLMProvider> LegalTextModel for ProviderModel<P> {
    fn complete<'a>(&'a self, prompt: &'a str) -> ModelFuture<'a> {
        Box::pin(async move {
            self.0.generate_text(prompt).await.map_err(|e| {
                InteropError::ConversionError(format!(
                    "the model of {} failed: {e}",
                    self.0.provider_name()
                ))
            })
        })
    }
}

fn required(model: Option<&dyn LegalTextModel>) -> InteropResult<&dyn LegalTextModel> {
    model.ok_or_else(|| BackendError::not_configured("language model").into())
}

/// The JSON in an answer, with or without a code fence around it.
fn json<T: serde::de::DeserializeOwned>(answer: &str) -> InteropResult<T> {
    let answer = answer.trim();
    let answer = answer
        .strip_prefix("```json")
        .or_else(|| answer.strip_prefix("```"))
        .and_then(|a| a.strip_suffix("```"))
        .unwrap_or(answer);
    serde_json::from_str(answer.trim()).map_err(|e| {
        InteropError::ParseError(format!(
            "the answer of the model is not the JSON asked for: {e}"
        ))
    })
}

/// Fails unless `quote` stands in `source`.
fn quoted(source: &str, quote: &str) -> InteropResult<()> {
    let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    if !quote.trim().is_empty() && flat(source).contains(&flat(quote)) {
        Ok(())
    } else {
        Err(InteropError::ValidationError(format!(
            "the model quoted what is not in the source: {}",
            crate::condition_expr::excerpt(quote)
        )))
    }
}

impl AIFormatDetector {
    /// Asks `model` for the format of `content`. The format it names is
    /// accepted only when the importer of that format reads the content; the
    /// confidence is that of [`Self::detect`] for it, not one of the model.
    ///
    /// # Errors
    ///
    /// "Not configured" without a model, the error of the model, and
    /// [`InteropError::ValidationError`] for an answer that is not a format
    /// this content can be read as.
    pub async fn detect_with_model(
        &self,
        content: &str,
        model: Option<&dyn LegalTextModel>,
    ) -> InteropResult<AIFormatDetection> {
        let model = required(model)?;
        let mut converter = LegalConverter::new();
        let formats = converter.supported_imports();
        let names: Vec<String> = formats.iter().map(|f| format!("{f:?}")).collect();
        let prompt = format!(
            "Which of these formats is the document? Answer with the name only: {}\n\n{content}",
            names.join(", ")
        );
        let answer = model.complete(&prompt).await?;
        let format = formats
            .into_iter()
            .find(|f| format!("{f:?}").eq_ignore_ascii_case(answer.trim()))
            .ok_or_else(|| {
                InteropError::ValidationError("the model named no known format".to_string())
            })?;
        converter.import(content, format).map_err(|e| {
            InteropError::ValidationError(format!(
                "the content is not the {format:?} that the model named: {e}"
            ))
        })?;
        Ok(AIFormatDetection {
            format,
            confidence: marker_confidence(content, format),
            reasoning: "named by the model and read by the importer".to_string(),
            alternatives: Vec::new(),
        })
    }
}

#[derive(Deserialize)]
struct Provision {
    /// The provision, quoted.
    text: String,
    /// Its conditions, each quoted.
    #[serde(default)]
    conditions: Vec<String>,
}

impl SemanticStructureInference {
    /// [`Self::infer_structure`] with the provisions and conditions that
    /// `model` finds. Every one has to be a quotation of `text`; the effect
    /// and the conditions are read from the quotations by the rules of this
    /// crate.
    ///
    /// # Errors
    ///
    /// "Not configured" without a model, the error of the model,
    /// [`InteropError::ParseError`] for an answer of another form and
    /// [`InteropError::ValidationError`] for text that is not in the source.
    pub async fn infer_with_model(
        &self,
        text: &str,
        model: Option<&dyn LegalTextModel>,
    ) -> InteropResult<Vec<Statute>> {
        let model = required(model)?;
        let prompt = format!(
            "List the legal provisions of the text as a JSON array of objects \
             {{\"text\": quotation, \"conditions\": [quotations]}}. Quote exactly.\n\n{text}"
        );
        let found: Vec<Provision> = json(&model.complete(&prompt).await?)?;
        let mut statutes = Vec::new();
        for (n, provision) in found.iter().enumerate() {
            quoted(text, &provision.text)?;
            let mut report = ConversionReport::default();
            let effect = prose::modality(&provision.text, "provision", &mut report);
            let id = format!("inferred_{}", n + 1);
            let mut statute =
                Statute::new(id.clone(), id, Effect::new(effect, provision.text.trim()));
            for condition in &provision.conditions {
                quoted(text, condition)?;
                statute
                    .preconditions
                    .extend(conditions_of(condition, &mut report));
            }
            statutes.push(statute);
        }
        Ok(statutes)
    }
}

/// The conditions of a quoted clause; kept as text when no rule reads it.
fn conditions_of(clause: &str, report: &mut ConversionReport) -> Vec<legalis_core::Condition> {
    let found = prose::conditions(clause, report);
    if found.is_empty() {
        vec![legalis_core::Condition::custom(clause.trim())]
    } else {
        found
    }
}

impl LossyConversionRecovery {
    /// [`Self::recover`], then asks `model` for the conditions of statutes
    /// that still have none. Each has to be a quotation of the source and is
    /// marked as recovered in the parameters of the effect.
    ///
    /// # Errors
    ///
    /// As [`SemanticStructureInference::infer_with_model`].
    pub async fn recover_with_model(
        &self,
        statutes: &[Statute],
        report: &ConversionReport,
        original_source: &str,
        model: Option<&dyn LegalTextModel>,
    ) -> InteropResult<Vec<Statute>> {
        let model = required(model)?;
        let mut recovered = self.recover(statutes, report, original_source)?;
        for statute in recovered.iter_mut().filter(|s| s.preconditions.is_empty()) {
            let prompt = format!(
                "Quote exactly the conditions of the provision '{}' as a JSON array of strings; \
                 an empty array if it has none.\n\n{original_source}",
                statute.title
            );
            let found: Vec<String> = json(&model.complete(&prompt).await?)?;
            let mut notes = ConversionReport::default();
            for condition in &found {
                quoted(original_source, condition)?;
                statute
                    .preconditions
                    .extend(conditions_of(condition, &mut notes));
            }
            if !found.is_empty() {
                statute.effect.parameters.insert(
                    "recovered".to_string(),
                    "preconditions by model".to_string(),
                );
            }
        }
        Ok(recovered)
    }
}
