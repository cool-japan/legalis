//! HTTP back ends for [`crate::llm_interpretation::LlmBackend`] (cargo
//! feature `llm-http`).
//!
//! [`OpenAiCompatibleBackend`] speaks the OpenAI chat-completions protocol
//! (`POST {base_url}/chat/completions`), which hosted APIs and self-hosted
//! servers (vLLM, llama.cpp's server, and others serving a fine-tuned
//! model) implement. Requests go through legalis-net's [`HttpClient`] (TLS
//! with the Pure Rust provider, size limits, redacted errors); a `POST` is
//! never retried, so a request is not sent twice.
//!
//! Configuration is explicit: nothing is read from the environment. An
//! empty base URL or model name is [`BackendError::NotConfigured`].
//!
//! **Confidence.** The protocol has no confidence score. When the server
//! returns token log-probabilities (requested with `logprobs: true`), the
//! response's confidence is the geometric mean of the token probabilities,
//! `exp(mean(logprob))`, and the metadata entry `confidence_source` is
//! `token_logprobs`. Otherwise the confidence is `0.0` and
//! `confidence_source` is `unavailable`; no constant stands in for a
//! measured value.
//!
//! **Cost.** [`LlmBackend::estimate_cost`] uses the prices configured with
//! [`OpenAiCompatibleConfig::pricing`]; without prices it returns `0.0`
//! (prices are the provider's and change; this crate does not ship any).
//!
//! **Blocking.** [`LlmBackend::generate`] is synchronous and runs the
//! request on the back end's own single-threaded Tokio runtime. Called
//! from inside a Tokio runtime it refuses with
//! [`LlmError::InvalidRequest`] (blocking there would stall or panic); use
//! [`OpenAiCompatibleBackend::generate_async`] in async code. Use one of the
//! two on a given back end, not both: pooled connections belong to the
//! runtime that opened them. The runtime is created on the first blocking
//! call and shut down without blocking when the back end is dropped, so a
//! back end may be dropped inside async code.

use crate::backend::BackendError;
use crate::llm_interpretation::{LlmBackend, LlmError, LlmResponse};
use legalis_net::NetError;
use legalis_net::http::{HttpClient, Request};
use std::collections::HashMap;

/// Prices per million tokens, in US dollars.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pricing {
    /// Price of a million prompt tokens.
    pub usd_per_million_prompt_tokens: f64,
    /// Price of a million completion tokens.
    pub usd_per_million_completion_tokens: f64,
}

/// Settings of an [`OpenAiCompatibleBackend`].
#[derive(Clone, PartialEq)]
pub struct OpenAiCompatibleConfig {
    /// Base URL up to and including the API version, e.g.
    /// `https://api.example/v1` (`/chat/completions` is appended).
    pub base_url: String,
    /// Bearer token, if the server needs one.
    pub api_key: Option<String>,
    /// The model name the server knows (for a fine-tuned model, its id).
    pub model: String,
    /// Sampling temperature, if set.
    pub temperature: Option<f32>,
    /// Nucleus sampling, if set.
    pub top_p: Option<f32>,
    /// Ask for token log-probabilities (for the confidence).
    pub request_logprobs: bool,
    /// Prices for [`LlmBackend::estimate_cost`].
    pub pricing: Option<Pricing>,
}

impl std::fmt::Debug for OpenAiCompatibleConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiCompatibleConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("model", &self.model)
            .field("temperature", &self.temperature)
            .field("top_p", &self.top_p)
            .field("request_logprobs", &self.request_logprobs)
            .field("pricing", &self.pricing)
            .finish()
    }
}

impl OpenAiCompatibleConfig {
    /// Settings for `model` at `base_url`, without key, sampling settings
    /// or prices, asking for log-probabilities.
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            api_key: None,
            model: model.into(),
            temperature: None,
            top_p: None,
            request_logprobs: true,
            pricing: None,
        }
    }

    /// Sets the bearer token.
    #[must_use]
    pub fn api_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = Some(key.into());
        self
    }

    /// Sets the prices.
    #[must_use]
    pub fn pricing(mut self, pricing: Pricing) -> Self {
        self.pricing = Some(pricing);
        self
    }
}

/// Why a back end could not be set up.
#[derive(Debug, thiserror::Error)]
pub enum LlmSetupError {
    /// A required setting is missing.
    #[error(transparent)]
    Backend(#[from] BackendError),
}

/// An OpenAI-compatible chat-completions back end (see the
/// [module documentation](self)).
pub struct OpenAiCompatibleBackend {
    http: HttpClient,
    config: OpenAiCompatibleConfig,
    runtime: Option<tokio::runtime::Runtime>,
    name: String,
}

impl Drop for OpenAiCompatibleBackend {
    fn drop(&mut self) {
        // Dropping a runtime inside async code panics; this does not.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

impl std::fmt::Debug for OpenAiCompatibleBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiCompatibleBackend")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl OpenAiCompatibleBackend {
    /// A back end sending requests through `http`.
    ///
    /// # Errors
    ///
    /// [`LlmSetupError::Backend`] with [`BackendError::NotConfigured`] for
    /// an empty base URL or model name.
    pub fn new(http: HttpClient, config: OpenAiCompatibleConfig) -> Result<Self, LlmSetupError> {
        if config.base_url.trim().is_empty() {
            return Err(BackendError::not_configured("LLM endpoint base URL").into());
        }
        if config.model.trim().is_empty() {
            return Err(BackendError::not_configured("LLM model name").into());
        }
        let name = format!("openai-compatible:{}", config.model);
        Ok(Self {
            http,
            config,
            runtime: None,
            name,
        })
    }

    /// The settings.
    #[must_use]
    pub fn config(&self) -> &OpenAiCompatibleConfig {
        &self.config
    }

    /// The request body for `prompt`.
    fn body(&self, prompt: &str, max_tokens: usize) -> serde_json::Value {
        let mut body = serde_json::json!({
            "model": self.config.model,
            "messages": [{ "role": "user", "content": prompt }],
            "max_tokens": max_tokens,
        });
        if let Some(map) = body.as_object_mut() {
            if let Some(t) = self.config.temperature {
                map.insert("temperature".into(), serde_json::json!(t));
            }
            if let Some(p) = self.config.top_p {
                map.insert("top_p".into(), serde_json::json!(p));
            }
            if self.config.request_logprobs {
                map.insert("logprobs".into(), serde_json::Value::Bool(true));
            }
        }
        body
    }

    /// Sends `prompt` and parses the answer.
    ///
    /// # Errors
    ///
    /// [`LlmError::AuthenticationFailed`] for HTTP 401 / 403,
    /// [`LlmError::RateLimitExceeded`] for 429, [`LlmError::BackendError`]
    /// for other statuses, [`LlmError::NetworkError`] for transport
    /// failures and timeouts, [`LlmError::ParsingError`] for an answer
    /// without a message.
    pub async fn generate_async(
        &self,
        prompt: &str,
        max_tokens: usize,
    ) -> Result<LlmResponse, LlmError> {
        if max_tokens == 0 {
            return Err(LlmError::InvalidRequest(
                "max_tokens must be at least 1".into(),
            ));
        }
        let url = format!(
            "{}/chat/completions",
            self.config.base_url.trim_end_matches('/')
        );
        let mut request = Request::post(&url)
            .and_then(|r| r.header("accept", "application/json"))
            .and_then(|r| r.json(&self.body(prompt, max_tokens)))
            .map_err(|e| LlmError::InvalidRequest(e.to_string()))?;
        if let Some(key) = &self.config.api_key {
            request = request
                .bearer_auth(key)
                .map_err(|e| LlmError::InvalidRequest(e.to_string()))?;
        }
        let response = self.http.send(request).await.map_err(map_net_error)?;
        let doc: serde_json::Value = response
            .json()
            .map_err(|e| LlmError::ParsingError(e.to_string()))?;
        parse_completion(&doc)
    }
}

fn map_net_error(err: NetError) -> LlmError {
    let inner = match &err {
        NetError::RetryExhausted { last, .. } => last.as_ref(),
        other => other,
    };
    match inner {
        NetError::Status { status, .. } => match status {
            401 | 403 => LlmError::AuthenticationFailed,
            429 => LlmError::RateLimitExceeded,
            _ => LlmError::BackendError(err.to_string()),
        },
        NetError::Decode { .. } => LlmError::ParsingError(err.to_string()),
        _ => LlmError::NetworkError(err.to_string()),
    }
}

/// Reads a chat-completions answer.
pub(crate) fn parse_completion(doc: &serde_json::Value) -> Result<LlmResponse, LlmError> {
    let choice = doc
        .get("choices")
        .and_then(|c| c.get(0))
        .ok_or_else(|| LlmError::ParsingError("answer has no choices".into()))?;
    let text = choice
        .pointer("/message/content")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| LlmError::ParsingError("first choice has no message content".into()))?;
    let usage = |name: &str| {
        doc.pointer(&format!("/usage/{name}"))
            .and_then(serde_json::Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0)
    };
    let mut metadata = HashMap::new();
    let logprobs: Vec<f64> = choice
        .pointer("/logprobs/content")
        .and_then(serde_json::Value::as_array)
        .map(|tokens| {
            tokens
                .iter()
                .filter_map(|t| t.get("logprob").and_then(serde_json::Value::as_f64))
                .collect()
        })
        .unwrap_or_default();
    let confidence = if logprobs.is_empty() || logprobs.iter().any(|l| !l.is_finite() || *l > 0.0) {
        metadata.insert("confidence_source".to_string(), "unavailable".to_string());
        0.0
    } else {
        metadata.insert(
            "confidence_source".to_string(),
            "token_logprobs".to_string(),
        );
        (logprobs.iter().sum::<f64>() / logprobs.len() as f64).exp()
    };
    if let Some(reason) = choice
        .get("finish_reason")
        .and_then(serde_json::Value::as_str)
    {
        metadata.insert("finish_reason".to_string(), reason.to_string());
    }
    if let Some(model) = doc.get("model").and_then(serde_json::Value::as_str) {
        metadata.insert("model".to_string(), model.to_string());
    }
    Ok(LlmResponse {
        text: text.to_string(),
        confidence,
        prompt_tokens: usage("prompt_tokens"),
        completion_tokens: usage("completion_tokens"),
        metadata,
    })
}

impl LlmBackend for OpenAiCompatibleBackend {
    fn generate(&mut self, prompt: &str, max_tokens: usize) -> Result<LlmResponse, LlmError> {
        if tokio::runtime::Handle::try_current().is_ok() {
            return Err(LlmError::InvalidRequest(
                "generate blocks and was called inside a Tokio runtime; use generate_async".into(),
            ));
        }
        if self.runtime.is_none() {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| {
                    LlmError::BackendError(format!("cannot create the back end's runtime: {e}"))
                })?;
            self.runtime = Some(runtime);
        }
        let this = &*self;
        match &this.runtime {
            Some(runtime) => runtime.block_on(this.generate_async(prompt, max_tokens)),
            None => Err(LlmError::BackendError("no runtime".into())),
        }
    }

    fn backend_name(&self) -> &str {
        &self.name
    }

    fn is_available(&self) -> bool {
        true
    }

    fn estimate_cost(&self, prompt_tokens: usize, completion_tokens: usize) -> f64 {
        self.config.pricing.map_or(0.0, |p| {
            (prompt_tokens as f64 * p.usd_per_million_prompt_tokens
                + completion_tokens as f64 * p.usd_per_million_completion_tokens)
                / 1_000_000.0
        })
    }
}

#[cfg(all(test, feature = "llm-http-tests"))]
mod tests;
