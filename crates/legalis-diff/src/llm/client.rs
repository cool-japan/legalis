//! Requests to the APIs of language models.
//!
//! OpenAI: <https://platform.openai.com/docs/api-reference/chat>. Anthropic:
//! <https://platform.claude.com/docs/en/api/messages>. Local servers (vLLM,
//! llama.cpp, Ollama) offer the first one.

use super::LlmProvider;
use crate::endpoint::{HttpSetup, checked_base, excerpt};
use crate::service_error::{ServiceError, ServiceResult};
use legalis_net::http::Request;
use legalis_net::llm::{ChatAnswer, ChatRequest, Family, Finish};
use serde_json::Value;

const OPENAI: &str = "https://api.openai.com";
const ANTHROPIC: &str = "https://api.anthropic.com";

/// An answer of a model.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Answer {
    pub(super) text: String,
    /// 0.0 when the model did not report the probabilities of its tokens.
    pub(super) confidence: f64,
}

/// What is asked.
pub(super) struct Question<'a> {
    pub(super) instructions: &'a str,
    pub(super) data: &'a str,
    pub(super) max_tokens: usize,
    pub(super) probabilities: bool,
}

fn required<'a>(what: &str, value: &'a str) -> ServiceResult<&'a str> {
    if value.trim().is_empty() {
        return Err(ServiceError::not_configured(what));
    }
    Ok(value)
}

/// The API of a provider, checked, without `/v1`.
pub(super) fn base_url(provider: &LlmProvider, endpoint: Option<&str>) -> ServiceResult<String> {
    let url = match (endpoint, provider) {
        (Some(url), _) => url,
        (None, LlmProvider::OpenAI { .. }) => OPENAI,
        (None, LlmProvider::Anthropic { .. }) => ANTHROPIC,
        (None, LlmProvider::Local { .. }) => {
            return Err(ServiceError::not_configured(
                "address of the local model server (`LlmAnalyzer::with_endpoint`)",
            ));
        }
    };
    checked_base("the language model", url)
}

/// The request for a question.
pub(super) fn request(
    provider: &LlmProvider,
    base: &str,
    question: &Question<'_>,
) -> ServiceResult<Request> {
    let chat = |family: Family, key: Option<&str>, model: &str, temperature: Option<f32>| {
        let request = ChatRequest {
            system: Some(question.instructions.to_string()),
            temperature,
            token_probabilities: question.probabilities,
            ..ChatRequest::new(model, question.data, question.max_tokens)
        };
        let url = format!("{base}{}", family.chat_path());
        request.to_request(family, &url, key)
    };
    Ok(match provider {
        LlmProvider::OpenAI {
            api_key,
            model,
            temperature,
        } => {
            let key = required("API key of OpenAI", api_key)?;
            let model = required("name of the OpenAI model", model)?;
            if !(0.0..=2.0).contains(temperature) {
                return Err(ServiceError::invalid("the temperature is not in 0.0..=2.0"));
            }
            chat(Family::OpenAi, Some(key), model, Some(*temperature))?
        }
        LlmProvider::Local { model_path } => {
            let model = required("name of the local model", model_path)?;
            chat(Family::OpenAiCompatible, None, model, None)?
        }
        LlmProvider::Anthropic { api_key, model } => {
            let key = required("API key of Anthropic", api_key)?;
            let model = required("name of the Anthropic model", model)?;
            if question.probabilities {
                return Err(ServiceError::unsupported(
                    "token probabilities: the Anthropic API does not report them",
                ));
            }
            chat(Family::Anthropic, Some(key), model, None)?
        }
    })
}

/// Sends a request. It is not idempotent (every answer costs), so it is never
/// repeated when it may have been carried out.
pub(super) async fn send(http: &HttpSetup, request: Request) -> ServiceResult<Value> {
    let answer = http.client()?.send_any_status(request).await?;
    let status = answer.status();
    if matches!(status, 400..=404 | 413 | 422 | 429) {
        let reason = excerpt(&String::from_utf8_lossy(answer.body()));
        let text = format!("the language model answered {status}: {reason}");
        return Err(if status == 429 {
            ServiceError::Unavailable(text)
        } else {
            ServiceError::Refused(text)
        });
    }
    Ok(answer.error_for_status()?.json()?)
}

fn malformed(what: &str) -> ServiceError {
    ServiceError::Integrity(format!("answer of the language model: {what}"))
}

/// Reads the response of a provider. Accepts only an answer that the model
/// finished.
pub(super) fn answer(provider: &LlmProvider, response: &Value) -> ServiceResult<Answer> {
    let family = match provider {
        LlmProvider::OpenAI { .. } => Family::OpenAi,
        LlmProvider::Local { .. } => Family::OpenAiCompatible,
        LlmProvider::Anthropic { .. } => Family::Anthropic,
    };
    let answer = ChatAnswer::read(family, response).map_err(|e| malformed(&e.to_string()))?;
    match (answer.finish, answer.finish_reason) {
        (Finish::Complete, _) => {}
        (Finish::Refused, _) => {
            return Err(ServiceError::Refused(
                "the language model declined to answer".to_string(),
            ));
        }
        (Finish::Length, _) => return Err(malformed("it was cut off at the token limit")),
        (_, Some(reason)) => {
            let reason = excerpt(&reason);
            return Err(malformed(&format!("it is not complete ({reason})")));
        }
        (_, None) => return Err(malformed("it does not say whether it is complete")),
    }
    match answer.text {
        Some(text) if !text.trim().is_empty() => Ok(Answer {
            text,
            confidence: answer.token_probability.unwrap_or(0.0),
        }),
        _ => Err(malformed("no text")),
    }
}
