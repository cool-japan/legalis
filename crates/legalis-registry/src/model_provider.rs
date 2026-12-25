//! Language-model access for the AI features of this crate: a small
//! completion / embedding interface and its HTTP implementations through
//! legalis-net.
//!
//! This crate does not depend on legalis-llm (same layer). The interface is
//! deliberately small: [`CompletionModel`] turns a prompt into text,
//! [`EmbeddingModel`] turns texts into vectors. [`HttpModelClient`]
//! implements both for the provider families the AI features name
//! ([`ProviderFamily`]):
//!
//! | Family | Completion | Embeddings |
//! |---|---|---|
//! | OpenAI-compatible | `POST {base}/v1/chat/completions` | `POST {base}/v1/embeddings` |
//! | Local (OpenAI-compatible server, no key) | same paths | same paths |
//! | Anthropic | `POST {base}/v1/messages` | not offered by the API: [`ServiceError::Unsupported`] |
//! | Cohere | `POST {base}/v2/chat` | `POST {base}/v2/embed` |
//!
//! Without the credentials or the model name a family needs, construction
//! fails with [`ServiceError::NotConfigured`]; nothing returns a canned
//! answer. Responses are bounded by legalis-net's response-size limit and
//! checked: an answer without text, an embedding count that differs from
//! the input count, vectors of different lengths and non-finite numbers are
//! errors.
//!
//! The base URL is operator configuration; request paths are the fixed paths
//! above and never come from data.
//!
//! The synchronous trait methods run the request through
//! [`crate::runtime::block_on_dedicated`]; async callers use
//! [`HttpModelClient::complete_async`] / [`HttpModelClient::embed_async`].

use std::sync::Arc;
use std::time::Duration;

use legalis_net::http::{HttpClient, HttpClientOptions, Request};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{ServiceError, ServiceResult};

/// Version of the `anthropic-version` header sent to the Messages API.
pub const ANTHROPIC_API_VERSION: &str = "2023-06-01";

/// Default limit of one model call (connect, send, read).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

/// Largest number of texts embedded in one request.
pub const MAX_EMBEDDING_BATCH: usize = 512;

/// A provider family with its own request and response format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ProviderFamily {
    /// The OpenAI chat-completions and embeddings API (also offered by many
    /// hosted services). Needs an API key.
    OpenAiCompatible,
    /// A local server speaking the OpenAI-compatible API (llama.cpp,
    /// vLLM, Ollama's `/v1`, ...). No API key.
    LocalOpenAiCompatible,
    /// The Anthropic Messages API. Needs an API key.
    Anthropic,
    /// The Cohere v2 chat and embed API. Needs an API key.
    Cohere,
}

impl ProviderFamily {
    /// Whether the family needs an API key.
    #[must_use]
    pub fn needs_api_key(self) -> bool {
        !matches!(self, ProviderFamily::LocalOpenAiCompatible)
    }
}

/// A completion request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompletionRequest {
    /// Instructions for the model (sent as the system prompt).
    pub system: Option<String>,
    /// The user prompt.
    pub prompt: String,
    /// Upper bound of generated tokens.
    pub max_tokens: u32,
    /// Sampling temperature; `None` leaves the provider default.
    pub temperature: Option<f32>,
}

impl CompletionRequest {
    /// A request for `prompt` with at most 512 generated tokens.
    pub fn new(prompt: impl Into<String>) -> Self {
        Self {
            system: None,
            prompt: prompt.into(),
            max_tokens: 512,
            temperature: None,
        }
    }

    /// Sets the system prompt.
    pub fn with_system(mut self, system: impl Into<String>) -> Self {
        self.system = Some(system.into());
        self
    }

    /// Sets the token limit.
    pub fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = max_tokens;
        self
    }

    /// Sets the temperature.
    pub fn with_temperature(mut self, temperature: f32) -> Self {
        self.temperature = Some(temperature);
        self
    }
}

/// The text a model produced, as reported by the provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Completion {
    /// The generated text.
    pub text: String,
    /// The model that answered, as reported by the provider (the configured
    /// name when the response does not say).
    pub model: String,
    /// Why generation stopped, as reported by the provider.
    pub finish_reason: Option<String>,
    /// Prompt tokens, when reported.
    pub input_tokens: Option<u64>,
    /// Generated tokens, when reported.
    pub output_tokens: Option<u64>,
}

/// Something that completes prompts.
pub trait CompletionModel: Send + Sync {
    /// Completes `request`.
    ///
    /// # Errors
    ///
    /// [`ServiceError`] for transport, provider and format errors.
    fn complete(&self, request: &CompletionRequest) -> ServiceResult<Completion>;
}

/// Something that embeds texts as vectors.
pub trait EmbeddingModel: Send + Sync {
    /// One vector per text, in input order, all of the same length.
    ///
    /// # Errors
    ///
    /// [`ServiceError`] for transport, provider and format errors.
    fn embed(&self, texts: &[String]) -> ServiceResult<Vec<Vec<f32>>>;
}

/// Configuration of an [`HttpModelClient`].
#[derive(Clone)]
pub struct HttpModelConfig {
    family: ProviderFamily,
    base_url: String,
    api_key: Option<String>,
    model: String,
    embedding_model: Option<String>,
    timeout: Duration,
    http: HttpClientOptions,
}

impl std::fmt::Debug for HttpModelConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpModelConfig")
            .field("family", &self.family)
            .field("base_url", &legalis_net::redact::redact_url(&self.base_url))
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("model", &self.model)
            .field("embedding_model", &self.embedding_model)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl HttpModelConfig {
    /// A configuration for `family` at `base_url` (e.g.
    /// `https://api.openai.com`, without the `/v1` path) using `model`.
    pub fn new(
        family: ProviderFamily,
        base_url: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            family,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: None,
            model: model.into(),
            embedding_model: None,
            timeout: DEFAULT_TIMEOUT,
            http: HttpClientOptions::new(),
        }
    }

    /// Sets the API key.
    pub fn with_api_key(mut self, key: impl Into<String>) -> Self {
        let key = key.into();
        self.api_key = if key.is_empty() { None } else { Some(key) };
        self
    }

    /// Sets the model used for embeddings (the completion model otherwise).
    pub fn with_embedding_model(mut self, model: impl Into<String>) -> Self {
        self.embedding_model = Some(model.into());
        self
    }

    /// Sets the limit of one call.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Uses these HTTP client options (trust roots, proxy, ...).
    pub fn with_http_options(mut self, options: HttpClientOptions) -> Self {
        self.http = options;
        self
    }

    /// The provider family.
    #[must_use]
    pub fn family(&self) -> ProviderFamily {
        self.family
    }
}

/// A completion and embedding client for one provider over HTTP.
#[derive(Debug, Clone)]
pub struct HttpModelClient {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    config: HttpModelConfig,
    http: HttpClient,
}

impl HttpModelClient {
    /// A client for `config`.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] when the base URL or the model name is
    /// empty, or the family needs an API key and none is set;
    /// [`ServiceError::Network`] when the HTTP client cannot be built.
    pub fn new(config: HttpModelConfig) -> ServiceResult<Self> {
        if config.base_url.is_empty() {
            return Err(ServiceError::not_configured(format!(
                "{:?} model endpoint (base URL)",
                config.family
            )));
        }
        if config.model.trim().is_empty() {
            return Err(ServiceError::not_configured(format!(
                "{:?} model name",
                config.family
            )));
        }
        if config.family.needs_api_key() && config.api_key.is_none() {
            return Err(ServiceError::not_configured(format!(
                "{:?} API key",
                config.family
            )));
        }
        let http = HttpClient::new(&config.http.clone().timeout(config.timeout))?;
        Ok(Self {
            inner: Arc::new(Inner { config, http }),
        })
    }

    /// The configuration.
    #[must_use]
    pub fn config(&self) -> &HttpModelConfig {
        &self.inner.config
    }

    /// Completes `request`.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an empty prompt or a zero token
    /// limit; [`ServiceError::Network`] for transport and HTTP status errors;
    /// [`ServiceError::Integrity`] when the response has no text or is not
    /// in the provider's format.
    pub async fn complete_async(&self, request: &CompletionRequest) -> ServiceResult<Completion> {
        if request.prompt.trim().is_empty() {
            return Err(ServiceError::invalid("empty prompt"));
        }
        if request.max_tokens == 0 {
            return Err(ServiceError::invalid("max_tokens must be at least 1"));
        }
        let config = &self.inner.config;
        let (path, body) = match config.family {
            ProviderFamily::OpenAiCompatible | ProviderFamily::LocalOpenAiCompatible => (
                "/v1/chat/completions",
                openai_chat_body(&config.model, request),
            ),
            ProviderFamily::Anthropic => ("/v1/messages", anthropic_body(&config.model, request)),
            ProviderFamily::Cohere => ("/v2/chat", cohere_chat_body(&config.model, request)),
        };
        let response = self.post(path, &body, false).await?;
        match config.family {
            ProviderFamily::OpenAiCompatible | ProviderFamily::LocalOpenAiCompatible => {
                parse_openai_chat(&response, &config.model)
            }
            ProviderFamily::Anthropic => parse_anthropic(&response, &config.model),
            ProviderFamily::Cohere => parse_cohere_chat(&response, &config.model),
        }
    }

    /// Embeds `texts` (at most [`MAX_EMBEDDING_BATCH`]).
    ///
    /// # Errors
    ///
    /// [`ServiceError::Unsupported`] for Anthropic, which offers no
    /// embeddings API; [`ServiceError::InvalidInput`] for an empty or too
    /// large batch; [`ServiceError::Network`] for transport errors;
    /// [`ServiceError::Integrity`] when the response does not hold one
    /// finite vector of a common length per text.
    pub async fn embed_async(&self, texts: &[String]) -> ServiceResult<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        if texts.len() > MAX_EMBEDDING_BATCH {
            return Err(ServiceError::invalid(format!(
                "{} texts in one embedding batch (limit {MAX_EMBEDDING_BATCH})",
                texts.len()
            )));
        }
        let config = &self.inner.config;
        let model = config.embedding_model.as_deref().unwrap_or(&config.model);
        let vectors = match config.family {
            ProviderFamily::OpenAiCompatible | ProviderFamily::LocalOpenAiCompatible => {
                let body = json!({ "model": model, "input": texts });
                let response = self.post("/v1/embeddings", &body, true).await?;
                parse_openai_embeddings(&response)?
            }
            ProviderFamily::Cohere => {
                let body = json!({
                    "model": model,
                    "texts": texts,
                    "input_type": "search_document",
                    "embedding_types": ["float"],
                });
                let response = self.post("/v2/embed", &body, true).await?;
                parse_cohere_embeddings(&response)?
            }
            ProviderFamily::Anthropic => {
                return Err(ServiceError::unsupported(
                    "embeddings from the Anthropic API (it offers none; configure an \
                     OpenAI-compatible or Cohere embedding model)",
                ));
            }
        };
        check_vectors(&vectors, texts.len())?;
        Ok(vectors)
    }

    async fn post(&self, path: &str, body: &Value, idempotent: bool) -> ServiceResult<Value> {
        let config = &self.inner.config;
        let url = format!("{}{path}", config.base_url);
        let mut request = Request::post(&url)?.json(body)?.idempotent(idempotent);
        match (config.family, config.api_key.as_deref()) {
            (ProviderFamily::Anthropic, Some(key)) => {
                request = request
                    .header("x-api-key", key)?
                    .header("anthropic-version", ANTHROPIC_API_VERSION)?;
            }
            (_, Some(key)) => request = request.bearer_auth(key)?,
            (_, None) => {}
        }
        let response = self.inner.http.send(request).await?;
        response.json::<Value>().map_err(ServiceError::from)
    }
}

impl CompletionModel for HttpModelClient {
    fn complete(&self, request: &CompletionRequest) -> ServiceResult<Completion> {
        let client = self.clone();
        let request = request.clone();
        crate::runtime::block_on_dedicated(async move { client.complete_async(&request).await })?
    }
}

impl EmbeddingModel for HttpModelClient {
    fn embed(&self, texts: &[String]) -> ServiceResult<Vec<Vec<f32>>> {
        let client = self.clone();
        let texts = texts.to_vec();
        crate::runtime::block_on_dedicated(async move { client.embed_async(&texts).await })?
    }
}

fn messages(request: &CompletionRequest, with_system: bool) -> Vec<Value> {
    let mut messages = Vec::new();
    if with_system && let Some(system) = &request.system {
        messages.push(json!({ "role": "system", "content": system }));
    }
    messages.push(json!({ "role": "user", "content": request.prompt }));
    messages
}

fn with_temperature(mut body: Value, request: &CompletionRequest) -> Value {
    if let (Some(t), Some(map)) = (request.temperature, body.as_object_mut()) {
        map.insert("temperature".into(), json!(t));
    }
    body
}

fn openai_chat_body(model: &str, request: &CompletionRequest) -> Value {
    with_temperature(
        json!({
            "model": model,
            "messages": messages(request, true),
            "max_tokens": request.max_tokens,
        }),
        request,
    )
}

fn anthropic_body(model: &str, request: &CompletionRequest) -> Value {
    let mut body = json!({
        "model": model,
        "messages": messages(request, false),
        "max_tokens": request.max_tokens,
    });
    if let (Some(system), Some(map)) = (&request.system, body.as_object_mut()) {
        map.insert("system".into(), json!(system));
    }
    with_temperature(body, request)
}

fn cohere_chat_body(model: &str, request: &CompletionRequest) -> Value {
    with_temperature(
        json!({
            "model": model,
            "messages": messages(request, true),
            "max_tokens": request.max_tokens,
        }),
        request,
    )
}

fn format_error(what: &str) -> ServiceError {
    ServiceError::Integrity(format!("model response: {what}"))
}

fn reported_model(response: &Value, configured: &str) -> String {
    response
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or(configured)
        .to_string()
}

fn text_or_error(text: String) -> ServiceResult<String> {
    if text.trim().is_empty() {
        Err(format_error("no text in the answer"))
    } else {
        Ok(text)
    }
}

fn parse_openai_chat(response: &Value, configured: &str) -> ServiceResult<Completion> {
    let choice = response
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .ok_or_else(|| format_error("no choices"))?;
    let text = choice
        .pointer("/message/content")
        .and_then(Value::as_str)
        .ok_or_else(|| format_error("choice without message content"))?;
    Ok(Completion {
        text: text_or_error(text.to_string())?,
        model: reported_model(response, configured),
        finish_reason: choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .map(str::to_string),
        input_tokens: response
            .pointer("/usage/prompt_tokens")
            .and_then(Value::as_u64),
        output_tokens: response
            .pointer("/usage/completion_tokens")
            .and_then(Value::as_u64),
    })
}

fn text_blocks(blocks: Option<&Value>) -> ServiceResult<String> {
    let blocks = blocks
        .and_then(Value::as_array)
        .ok_or_else(|| format_error("no content blocks"))?;
    let text: String = blocks
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect();
    text_or_error(text)
}

fn parse_anthropic(response: &Value, configured: &str) -> ServiceResult<Completion> {
    Ok(Completion {
        text: text_blocks(response.get("content"))?,
        model: reported_model(response, configured),
        finish_reason: response
            .get("stop_reason")
            .and_then(Value::as_str)
            .map(str::to_string),
        input_tokens: response
            .pointer("/usage/input_tokens")
            .and_then(Value::as_u64),
        output_tokens: response
            .pointer("/usage/output_tokens")
            .and_then(Value::as_u64),
    })
}

fn parse_cohere_chat(response: &Value, configured: &str) -> ServiceResult<Completion> {
    Ok(Completion {
        text: text_blocks(response.pointer("/message/content"))?,
        model: reported_model(response, configured),
        finish_reason: response
            .get("finish_reason")
            .and_then(Value::as_str)
            .map(str::to_string),
        input_tokens: response
            .pointer("/usage/tokens/input_tokens")
            .and_then(Value::as_u64),
        output_tokens: response
            .pointer("/usage/tokens/output_tokens")
            .and_then(Value::as_u64),
    })
}

fn vector(value: &Value) -> ServiceResult<Vec<f32>> {
    let numbers = value
        .as_array()
        .ok_or_else(|| format_error("embedding is not an array"))?;
    numbers
        .iter()
        .map(|n| {
            n.as_f64()
                .map(|f| f as f32)
                .filter(|f| f.is_finite())
                .ok_or_else(|| format_error("embedding component is not a finite number"))
        })
        .collect()
}

fn parse_openai_embeddings(response: &Value) -> ServiceResult<Vec<Vec<f32>>> {
    let data = response
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| format_error("no embedding data"))?;
    let mut indexed = Vec::with_capacity(data.len());
    for (position, item) in data.iter().enumerate() {
        let index = item
            .get("index")
            .and_then(Value::as_u64)
            .and_then(|i| usize::try_from(i).ok())
            .unwrap_or(position);
        let embedding = item
            .get("embedding")
            .ok_or_else(|| format_error("data item without embedding"))?;
        indexed.push((index, vector(embedding)?));
    }
    indexed.sort_by_key(|(index, _)| *index);
    if indexed
        .iter()
        .enumerate()
        .any(|(expected, (index, _))| expected != *index)
    {
        return Err(format_error("embedding indexes are not 0..n"));
    }
    Ok(indexed.into_iter().map(|(_, v)| v).collect())
}

fn parse_cohere_embeddings(response: &Value) -> ServiceResult<Vec<Vec<f32>>> {
    response
        .pointer("/embeddings/float")
        .and_then(Value::as_array)
        .ok_or_else(|| format_error("no float embeddings"))?
        .iter()
        .map(vector)
        .collect()
}

fn check_vectors(vectors: &[Vec<f32>], expected: usize) -> ServiceResult<()> {
    if vectors.len() != expected {
        return Err(format_error(&format!(
            "{} embeddings for {expected} texts",
            vectors.len()
        )));
    }
    let dimension = vectors.first().map_or(0, Vec::len);
    if dimension == 0 || vectors.iter().any(|v| v.len() != dimension) {
        return Err(format_error("embeddings are empty or of different lengths"));
    }
    Ok(())
}

#[cfg(test)]
#[path = "model_provider_tests.rs"]
mod tests;
