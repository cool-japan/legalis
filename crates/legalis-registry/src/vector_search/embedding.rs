//! Embedding generation for [`super::EmbeddingConfig`].
//!
//! [`EmbeddingGenerator`] sends texts to an
//! [`crate::model_provider::EmbeddingModel`] in batches of
//! [`super::EmbeddingConfig::batch_size`] and checks what comes back: one
//! finite vector per text, all of one dimension (and of the expected
//! dimension when [`EmbeddingGenerator::with_expected_dimensions`] names
//! one). The HTTP clients are [`crate::model_provider::HttpModelClient`]:
//!
//! | Provider | Endpoint | Needs |
//! |---|---|---|
//! | `OpenAI` | `POST {base}/v1/embeddings` (base `https://api.openai.com` by default) | API key |
//! | `Cohere` | `POST {base}/v2/embed` (base `https://api.cohere.com` by default) | API key |
//! | `Local` | an OpenAI-compatible server at a base URL the operator gives | the base URL |
//! | `Custom` | a model the caller supplies ([`EmbeddingGenerator::with_model`]) | the model |
//!
//! A missing key, base URL or model is [`ServiceError::NotConfigured`].
//!
//! `max_tokens` cannot be checked exactly here: tokenisers are the
//! provider's. A text with more words than `max_tokens` certainly has more
//! tokens (every word is at least one token), so it is refused before
//! anything is sent; a shorter text can still exceed the provider's limit,
//! which the provider then reports.

use std::fmt;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use legalis_core::clock::{Clock, SystemClock};
use legalis_net::http::HttpClientOptions;

use super::{Embedding, EmbeddingConfig, EmbeddingProvider, StatuteEmbedding};
use crate::StatuteEntry;
use crate::error::{ServiceError, ServiceResult};
use crate::model_provider::{
    EmbeddingModel, HttpModelClient, HttpModelConfig, MAX_EMBEDDING_BATCH, ProviderFamily,
};

/// The base URL used for `provider` when none is given: the public API of
/// OpenAI and Cohere; `None` for `Local` and `Custom`, which have no public
/// endpoint.
pub fn default_base_url(provider: EmbeddingProvider) -> Option<&'static str> {
    match provider {
        EmbeddingProvider::OpenAI => Some("https://api.openai.com"),
        EmbeddingProvider::Cohere => Some("https://api.cohere.com"),
        EmbeddingProvider::Local | EmbeddingProvider::Custom => None,
    }
}

/// Embeds texts and statutes for an [`EmbeddingConfig`] (see the
/// [module documentation](self)).
#[derive(Clone)]
pub struct EmbeddingGenerator {
    config: EmbeddingConfig,
    model: Arc<dyn EmbeddingModel>,
    clock: Arc<dyn Clock>,
    expected_dimensions: Option<usize>,
}

impl fmt::Debug for EmbeddingGenerator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EmbeddingGenerator")
            .field("provider", &self.config.provider)
            .field("model", &self.config.model)
            .field(
                "api_key",
                &self.config.api_key.as_ref().map(|_| "<redacted>"),
            )
            .field("batch_size", &self.config.batch_size)
            .field("expected_dimensions", &self.expected_dimensions)
            .finish_non_exhaustive()
    }
}

impl EmbeddingGenerator {
    /// A generator for `config` at the provider's public endpoint
    /// ([`default_base_url`]).
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] for `Local` (no public endpoint: use
    /// [`EmbeddingGenerator::connect_at`]), for `Custom` (use
    /// [`EmbeddingGenerator::with_model`]), for a missing API key or an
    /// empty model name.
    pub fn connect(config: EmbeddingConfig) -> ServiceResult<Self> {
        let base = default_base_url(config.provider).ok_or_else(|| {
            ServiceError::not_configured(format!(
                "endpoint of the {:?} embedding provider (it has no public API; \
                 give one with EmbeddingGenerator::connect_at or a model with with_model)",
                config.provider
            ))
        })?;
        Self::connect_at(config, base, HttpClientOptions::new())
    }

    /// A generator for `config` at `base_url` (scheme, host and port, no
    /// `/v1` path), with HTTP client `options` (trust roots, proxy, ...).
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] for `Custom`, a missing API key
    /// (OpenAI, Cohere), an empty base URL or model name;
    /// [`ServiceError::Network`] when the HTTP client cannot be built.
    pub fn connect_at(
        config: EmbeddingConfig,
        base_url: &str,
        options: HttpClientOptions,
    ) -> ServiceResult<Self> {
        let family = match config.provider {
            EmbeddingProvider::OpenAI => ProviderFamily::OpenAiCompatible,
            EmbeddingProvider::Cohere => ProviderFamily::Cohere,
            EmbeddingProvider::Local => ProviderFamily::LocalOpenAiCompatible,
            EmbeddingProvider::Custom => {
                return Err(ServiceError::not_configured(
                    "model of the Custom embedding provider (use EmbeddingGenerator::with_model)",
                ));
            }
        };
        let mut http =
            HttpModelConfig::new(family, base_url, config.model.clone()).with_http_options(options);
        if let Some(key) = &config.api_key {
            http = http.with_api_key(key.clone());
        }
        let client = HttpModelClient::new(http)?;
        Self::with_model(config, Arc::new(client))
    }

    /// A generator for `config` that embeds through `model` (any provider,
    /// including `Custom`).
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] for an empty model name.
    pub fn with_model(
        config: EmbeddingConfig,
        model: Arc<dyn EmbeddingModel>,
    ) -> ServiceResult<Self> {
        if config.model.trim().is_empty() {
            return Err(ServiceError::not_configured("embedding model name"));
        }
        Ok(Self {
            config,
            model,
            clock: Arc::new(SystemClock),
            expected_dimensions: None,
        })
    }

    /// Takes the `generated_at` time of statute embeddings from `clock`.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Refuses vectors of any other dimension than `dimensions` (for
    /// example 1536 for `text-embedding-3-small`).
    pub fn with_expected_dimensions(mut self, dimensions: usize) -> Self {
        self.expected_dimensions = Some(dimensions);
        self
    }

    /// The configuration.
    pub fn config(&self) -> &EmbeddingConfig {
        &self.config
    }

    /// The batch size actually used: `batch_size` raised to 1 and capped at
    /// [`MAX_EMBEDDING_BATCH`].
    pub fn effective_batch_size(&self) -> usize {
        self.config.batch_size.clamp(1, MAX_EMBEDDING_BATCH)
    }

    /// One embedding per text, in input order.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an empty text or one with more
    /// words than `max_tokens` (nothing is sent then);
    /// [`ServiceError::Integrity`] when the model answers with a wrong
    /// number of vectors, non-finite values, mixed dimensions or another
    /// dimension than expected; the model's own errors otherwise.
    pub fn embed_texts(&self, texts: &[String]) -> ServiceResult<Vec<Embedding>> {
        for (position, text) in texts.iter().enumerate() {
            if text.trim().is_empty() {
                return Err(ServiceError::invalid(format!("text {position} is empty")));
            }
            let words = text.split_whitespace().count();
            if words > self.config.max_tokens {
                return Err(ServiceError::invalid(format!(
                    "text {position} has {words} words, more than max_tokens = {}",
                    self.config.max_tokens
                )));
            }
        }
        let mut out: Vec<Embedding> = Vec::with_capacity(texts.len());
        let mut dimension = self.expected_dimensions;
        for batch in texts.chunks(self.effective_batch_size()) {
            let vectors = self.model.embed(batch)?;
            if vectors.len() != batch.len() {
                return Err(ServiceError::Integrity(format!(
                    "{} vectors for {} texts",
                    vectors.len(),
                    batch.len()
                )));
            }
            for vector in vectors {
                if vector.is_empty() || vector.iter().any(|v| !v.is_finite()) {
                    return Err(ServiceError::Integrity(
                        "empty or non-finite embedding vector".into(),
                    ));
                }
                match dimension {
                    Some(expected) if expected != vector.len() => {
                        return Err(ServiceError::Integrity(format!(
                            "embedding of {} dimensions, expected {expected}",
                            vector.len()
                        )));
                    }
                    Some(_) => {}
                    None => dimension = Some(vector.len()),
                }
                out.push(Embedding::new(vector));
            }
        }
        Ok(out)
    }

    /// The embedding of one statute (its title, effect, parameters,
    /// conditions, exceptions and metadata source text).
    ///
    /// # Errors
    ///
    /// As [`EmbeddingGenerator::embed_texts`].
    pub fn embed_entry(&self, entry: &StatuteEntry) -> ServiceResult<StatuteEmbedding> {
        let mut all = self.embed_entries(std::slice::from_ref(entry))?;
        all.pop()
            .ok_or_else(|| ServiceError::Internal("no embedding for one statute".into()))
    }

    /// The embeddings of `entries`, in order, sent in batches.
    ///
    /// # Errors
    ///
    /// As [`EmbeddingGenerator::embed_texts`].
    pub fn embed_entries(&self, entries: &[StatuteEntry]) -> ServiceResult<Vec<StatuteEmbedding>> {
        let texts: Vec<String> = entries
            .iter()
            .map(crate::ai_features::statute_text::full_text)
            .collect();
        let vectors = self.embed_texts(&texts)?;
        let generated_at: DateTime<Utc> = self.clock.now();
        Ok(entries
            .iter()
            .zip(texts)
            .zip(vectors)
            .map(|((entry, text), embedding)| StatuteEmbedding {
                statute_id: entry.statute.id.clone(),
                embedding,
                embedded_text: text,
                generated_at,
                model: self.config.model.clone(),
            })
            .collect())
    }
}
