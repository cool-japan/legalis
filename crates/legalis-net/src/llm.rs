//! Chat requests to language models, and their answers (feature `llm`).
//!
//! | [`Family`] | request |
//! |---|---|
//! | [`Family::OpenAi`] | `POST /v1/chat/completions`, limit `max_completion_tokens` |
//! | [`Family::OpenAiCompatible`] | the same with `max_tokens` (vLLM, llama.cpp, Ollama, hosted services) |
//! | [`Family::Anthropic`] | `POST /v1/messages` |
//! | [`Family::Cohere`] | `POST /v2/chat` |
//!
//! This is the protocol only. [`ChatRequest::to_request`] makes a request
//! that the caller sends through an [`HttpClient`](crate::http::HttpClient), and
//! [`ChatAnswer::read`] reads the JSON of the response. A request is not
//! idempotent, since every answer costs, so the client does not repeat it
//! once it may have been carried out.
//!
//! An answer is reported as it is. Whether one that was cut off
//! ([`Finish::Length`]) or declined ([`Finish::Refused`]) is of use is for
//! the caller to decide.
//!
//! ```
//! use legalis_net::llm::{ChatAnswer, ChatRequest, Family, Finish};
//!
//! let family = Family::OpenAiCompatible;
//! let url = format!("http://127.0.0.1:8000{}", family.chat_path());
//! let request = ChatRequest::new("model", "Hello", 100).to_request(family, &url, None)?;
//! assert_eq!(request.url(), "http://127.0.0.1:8000/v1/chat/completions");
//!
//! let response = serde_json::json!({
//!     "choices": [{"message": {"content": "Hi"}, "finish_reason": "stop"}],
//! });
//! let answer = ChatAnswer::read(family, &response)?;
//! assert_eq!(answer.text.as_deref(), Some("Hi"));
//! assert_eq!(answer.finish, Finish::Complete);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use serde_json::{Value, json};

use crate::error::NetError;
use crate::http::Request;

/// The version of its API that is named to Anthropic.
pub const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Providers with the same requests and answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Family {
    /// OpenAI itself.
    OpenAi,
    /// Services and local servers with the interface of OpenAI.
    OpenAiCompatible,
    /// The Messages API of Anthropic.
    Anthropic,
    /// The v2 API of Cohere.
    Cohere,
}

impl Family {
    /// The path of chat requests below the address of the service.
    #[must_use]
    pub fn chat_path(self) -> &'static str {
        match self {
            Self::OpenAi | Self::OpenAiCompatible => "/v1/chat/completions",
            Self::Anthropic => "/v1/messages",
            Self::Cohere => "/v2/chat",
        }
    }

    /// Adds the API key to a request in the way of the family: `x-api-key`
    /// for Anthropic, a bearer token for the others.
    ///
    /// # Errors
    ///
    /// A key that cannot be the value of a header.
    pub fn authorize(self, request: Request, api_key: &str) -> Result<Request, NetError> {
        match self {
            Self::Anthropic => request.header("x-api-key", api_key),
            _ => request.bearer_auth(api_key),
        }
    }
}

/// What a model is asked.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatRequest {
    /// Name of the model.
    pub model: String,
    /// Instructions that are kept apart from the prompt.
    pub system: Option<String>,
    /// The prompt.
    pub prompt: String,
    /// The most tokens of the answer.
    pub max_tokens: usize,
    /// Sampling temperature; `None` leaves it to the provider.
    pub temperature: Option<f32>,
    /// Nucleus sampling; `None` leaves it to the provider.
    pub top_p: Option<f32>,
    /// Ask for the probabilities of the tokens. Only the OpenAI families are
    /// asked: the others do not report them in this form.
    pub token_probabilities: bool,
}

/// Through the text, so that 0.7 stays 0.7.
fn decimal(number: f32) -> Value {
    number
        .to_string()
        .parse::<f64>()
        .map_or(Value::Null, Value::from)
}

impl ChatRequest {
    /// A request without instructions and sampling settings.
    pub fn new(model: impl Into<String>, prompt: impl Into<String>, max_tokens: usize) -> Self {
        Self {
            model: model.into(),
            system: None,
            prompt: prompt.into(),
            max_tokens,
            temperature: None,
            top_p: None,
            token_probabilities: false,
        }
    }

    /// The request to `url`, which is the address of the service with
    /// [`Family::chat_path`].
    ///
    /// # Errors
    ///
    /// An address that is no URL; a key that cannot be the value of a header.
    pub fn to_request(
        &self,
        family: Family,
        url: &str,
        api_key: Option<&str>,
    ) -> Result<Request, NetError> {
        let mut request = Request::post(url)?
            .header("accept", "application/json")?
            .json(&self.body(family))?;
        if family == Family::Anthropic {
            request = request.header("anthropic-version", ANTHROPIC_VERSION)?;
        }
        match api_key {
            Some(key) => family.authorize(request, key),
            None => Ok(request),
        }
    }

    fn body(&self, family: Family) -> Value {
        let mut messages = Vec::new();
        let mut body = json!({ "model": self.model });
        if let Some(system) = &self.system {
            if family == Family::Anthropic {
                body["system"] = system.as_str().into();
            } else {
                messages.push(json!({ "role": "system", "content": system }));
            }
        }
        messages.push(json!({ "role": "user", "content": self.prompt }));
        body["messages"] = messages.into();
        let limit = match family {
            Family::OpenAi => "max_completion_tokens",
            _ => "max_tokens",
        };
        body[limit] = self.max_tokens.into();
        if let Some(temperature) = self.temperature {
            body["temperature"] = decimal(temperature);
        }
        if let Some(top_p) = self.top_p {
            body[if family == Family::Cohere {
                "p"
            } else {
                "top_p"
            }] = decimal(top_p);
        }
        if self.token_probabilities && matches!(family, Family::OpenAi | Family::OpenAiCompatible) {
            body["logprobs"] = true.into();
        }
        body
    }
}

/// Why a model stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Finish {
    /// The answer is complete.
    Complete,
    /// A limit of tokens was reached.
    Length,
    /// The model or a filter of the provider declined.
    Refused,
    /// Another reason, in [`ChatAnswer::finish_reason`].
    Other,
    /// The answer does not say.
    Unknown,
}

/// A response that is not one of the family.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct MalformedAnswer(String);

/// The answer of a model.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ChatAnswer {
    /// The text, `None` when the answer has none.
    pub text: Option<String>,
    /// Why the model stopped.
    pub finish: Finish,
    /// The same in the words of the provider.
    pub finish_reason: Option<String>,
    /// The model that answered, if reported.
    pub model: Option<String>,
    /// Tokens of the request, if reported.
    pub input_tokens: Option<u64>,
    /// Tokens of the answer, if reported.
    pub output_tokens: Option<u64>,
    /// The geometric mean of the probabilities of the tokens; `None` unless
    /// that of every token was reported.
    pub token_probability: Option<f64>,
}

impl ChatAnswer {
    /// Reads the response of a provider.
    ///
    /// # Errors
    ///
    /// [`MalformedAnswer`] for JSON that is no answer of the family.
    pub fn read(family: Family, response: &Value) -> Result<Self, MalformedAnswer> {
        let string = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_string);
        let count = |path: &str| response.pointer(path).and_then(Value::as_u64);
        let model = string(response.get("model"));
        Ok(match family {
            Family::OpenAi | Family::OpenAiCompatible => {
                let choice = response
                    .pointer("/choices/0")
                    .ok_or_else(|| MalformedAnswer("no choices".into()))?;
                let message = choice
                    .get("message")
                    .ok_or_else(|| MalformedAnswer("a choice without message".into()))?;
                let finish_reason = string(choice.get("finish_reason"));
                let refusal = message.get("refusal").and_then(Value::as_str);
                let refused = refusal.is_some_and(|text| !text.is_empty());
                Self {
                    text: string(message.get("content")),
                    finish: if refused {
                        Finish::Refused
                    } else {
                        finish(family, finish_reason.as_deref())
                    },
                    finish_reason,
                    model,
                    input_tokens: count("/usage/prompt_tokens"),
                    output_tokens: count("/usage/completion_tokens"),
                    token_probability: mean_probability(choice),
                }
            }
            Family::Anthropic => {
                let finish_reason = string(response.get("stop_reason"));
                Self {
                    text: text_blocks(response.get("content"))?,
                    finish: finish(family, finish_reason.as_deref()),
                    finish_reason,
                    model,
                    input_tokens: count("/usage/input_tokens"),
                    output_tokens: count("/usage/output_tokens"),
                    token_probability: None,
                }
            }
            Family::Cohere => {
                let finish_reason = string(response.get("finish_reason"));
                Self {
                    text: text_blocks(response.pointer("/message/content"))?,
                    finish: finish(family, finish_reason.as_deref()),
                    finish_reason,
                    model,
                    input_tokens: count("/usage/tokens/input_tokens"),
                    output_tokens: count("/usage/tokens/output_tokens"),
                    token_probability: None,
                }
            }
        })
    }
}

fn finish(family: Family, reason: Option<&str>) -> Finish {
    let Some(reason) = reason else {
        return Finish::Unknown;
    };
    match (family, reason) {
        (Family::OpenAi | Family::OpenAiCompatible, "stop")
        | (Family::Anthropic, "end_turn" | "stop_sequence")
        | (Family::Cohere, "COMPLETE" | "STOP_SEQUENCE") => Finish::Complete,
        (Family::OpenAi | Family::OpenAiCompatible, "length")
        | (Family::Anthropic, "max_tokens" | "model_context_window_exceeded")
        | (Family::Cohere, "MAX_TOKENS") => Finish::Length,
        (Family::OpenAi | Family::OpenAiCompatible, "content_filter")
        | (Family::Anthropic, "refusal")
        | (Family::Cohere, "ERROR_TOXIC") => Finish::Refused,
        _ => Finish::Other,
    }
}

/// The text of all blocks of text together.
fn text_blocks(blocks: Option<&Value>) -> Result<Option<String>, MalformedAnswer> {
    let blocks = blocks
        .and_then(Value::as_array)
        .ok_or_else(|| MalformedAnswer("no content".into()))?;
    let mut texts = blocks
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text")?.as_str())
        .peekable();
    Ok(texts.peek().is_some().then(|| texts.collect()))
}

fn mean_probability(choice: &Value) -> Option<f64> {
    let tokens = choice.pointer("/logprobs/content")?.as_array()?;
    let mut sum = 0.0;
    for token in tokens {
        let logarithm = token.get("logprob")?.as_f64()?;
        if logarithm > 0.0 {
            return None;
        }
        sum += logarithm;
    }
    (!tokens.is_empty()).then(|| (sum / tokens.len() as f64).exp())
}

#[cfg(test)]
mod tests;
