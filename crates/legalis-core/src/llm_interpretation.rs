//! LLM-assisted condition interpretation for complex legal reasoning.
//!
//! This module provides a framework for integrating Large Language Models (LLMs)
//! to assist with interpreting and evaluating complex legal conditions that require
//! natural language understanding and legal domain knowledge.
//!
//! ## Features
//!
//! - **LLM Backend Abstraction**: Trait-based design for any LLM provider
//! - **Prompt Templates**: Pre-built templates for legal reasoning tasks
//! - **Response Parsing**: Structured parsing of LLM outputs
//! - **Confidence Scoring**: Uncertainty quantification for LLM decisions
//! - **Caching**: Response caching to reduce API costs
//!
//! [`LlmInterpreter::query`] sends a prompt to the attached [`LlmBackend`]
//! and caches each successful response under the SHA-256 of the backend
//! name, the token limit and the prompt (length-framed, domain
//! `legalis/core/llm-cache/v1`); errors are never cached. Without a
//! backend it returns [`LlmError::BackendNotAvailable`]. With the cargo
//! feature `llm-http`, [`crate::llm_backends::OpenAiCompatibleBackend`] is
//! a backend for any server that speaks the OpenAI chat-completions
//! protocol (hosted APIs, vLLM, llama.cpp's server and the like).
//!
//! ## Example
//!
//! ```
//! use legalis_core::llm_interpretation::{LlmInterpreter, PromptTemplate};
//!
//! let interpreter = LlmInterpreter::new();
//!
//! // Create a prompt for interpreting a legal condition
//! let prompt = PromptTemplate::condition_interpretation(
//!     "reasonable person standard",
//!     "Would a reasonable person have foreseen the risk?"
//! );
//!
//! assert!(prompt.contains("reasonable person"));
//! ```

use crate::Condition;
use std::collections::HashMap;

/// LLM backend trait for pluggable LLM providers.
///
/// Implementors can integrate with OpenAI, Anthropic Claude, or other LLM APIs.
pub trait LlmBackend: Send + Sync {
    /// Generates a response from the LLM given a prompt.
    fn generate(&mut self, prompt: &str, max_tokens: usize) -> Result<LlmResponse, LlmError>;

    /// Returns the name of the LLM backend.
    fn backend_name(&self) -> &str;

    /// Returns whether the backend is available and initialized.
    fn is_available(&self) -> bool;

    /// Returns cost information for a request.
    fn estimate_cost(&self, prompt_tokens: usize, completion_tokens: usize) -> f64;
}

/// Response from an LLM.
#[derive(Debug, Clone)]
pub struct LlmResponse {
    /// The generated text response
    pub text: String,
    /// Confidence score (0.0 to 1.0)
    pub confidence: f64,
    /// Number of tokens in the prompt
    pub prompt_tokens: usize,
    /// Number of tokens in the completion
    pub completion_tokens: usize,
    /// Backend-specific metadata
    pub metadata: HashMap<String, String>,
}

impl LlmResponse {
    /// Creates a new LLM response.
    pub fn new(text: String, confidence: f64) -> Self {
        Self {
            text,
            confidence,
            prompt_tokens: 0,
            completion_tokens: 0,
            metadata: HashMap::new(),
        }
    }

    /// Returns whether the response has high confidence (>= 0.8).
    pub fn is_high_confidence(&self) -> bool {
        self.confidence >= 0.8
    }

    /// Returns the total number of tokens used.
    pub fn total_tokens(&self) -> usize {
        self.prompt_tokens + self.completion_tokens
    }
}

/// Errors that can occur when using LLMs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LlmError {
    /// LLM backend is not available
    BackendNotAvailable,
    /// API rate limit exceeded
    RateLimitExceeded,
    /// API authentication failed
    AuthenticationFailed,
    /// Invalid prompt or parameters
    InvalidRequest(String),
    /// Response parsing failed
    ParsingError(String),
    /// Network error
    NetworkError(String),
    /// Backend-specific error
    BackendError(String),
}

impl std::fmt::Display for LlmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LlmError::BackendNotAvailable => write!(f, "LLM backend not available"),
            LlmError::RateLimitExceeded => write!(f, "API rate limit exceeded"),
            LlmError::AuthenticationFailed => write!(f, "API authentication failed"),
            LlmError::InvalidRequest(msg) => write!(f, "Invalid request: {}", msg),
            LlmError::ParsingError(msg) => write!(f, "Response parsing error: {}", msg),
            LlmError::NetworkError(msg) => write!(f, "Network error: {}", msg),
            LlmError::BackendError(msg) => write!(f, "Backend error: {}", msg),
        }
    }
}

impl std::error::Error for LlmError {}

/// Pre-built prompt templates for legal reasoning tasks.
pub struct PromptTemplate;

impl PromptTemplate {
    /// Creates a prompt for interpreting a legal condition.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::llm_interpretation::PromptTemplate;
    ///
    /// let prompt = PromptTemplate::condition_interpretation(
    ///     "good faith",
    ///     "Did the party act in good faith?"
    /// );
    ///
    /// assert!(prompt.contains("good faith"));
    /// assert!(prompt.contains("legal"));
    /// ```
    pub fn condition_interpretation(condition_name: &str, question: &str) -> String {
        format!(
            "You are a legal reasoning assistant. Please interpret the following legal condition:\n\n\
            Condition: {}\n\
            Question: {}\n\n\
            Provide your interpretation in the following format:\n\
            1. Definition: [Brief definition of the legal term]\n\
            2. Applicable Standard: [The legal standard that applies]\n\
            3. Factors to Consider: [Key factors in this determination]\n\
            4. Confidence: [Your confidence level: high/medium/low]\n\n\
            Focus on providing clear, legally sound reasoning based on established legal principles.",
            condition_name, question
        )
    }

    /// Creates a prompt for evaluating statutory interpretation.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::llm_interpretation::PromptTemplate;
    ///
    /// let prompt = PromptTemplate::statute_interpretation(
    ///     "Section 1 of the Fair Housing Act",
    ///     "Does this statute apply to student housing?"
    /// );
    ///
    /// assert!(prompt.contains("Fair Housing Act"));
    /// ```
    pub fn statute_interpretation(statute_text: &str, question: &str) -> String {
        format!(
            "You are a legal interpretation assistant. Analyze the following statute:\n\n\
            Statute: {}\n\
            Question: {}\n\n\
            Provide your analysis:\n\
            1. Plain Meaning: [What the statute says on its face]\n\
            2. Legislative Intent: [Likely purpose of the statute]\n\
            3. Precedent: [How courts typically interpret similar statutes]\n\
            4. Application: [How it applies to the question]\n\
            5. Confidence: [high/medium/low]\n\n\
            Use established canons of statutory construction in your analysis.",
            statute_text, question
        )
    }

    /// Creates a prompt for analogical reasoning with case law.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::llm_interpretation::PromptTemplate;
    ///
    /// let prompt = PromptTemplate::case_analogy(
    ///     "Plaintiff slipped on ice in parking lot",
    ///     "Defendant was aware ice had formed but did not salt"
    /// );
    ///
    /// assert!(prompt.contains("analogical reasoning"));
    /// ```
    pub fn case_analogy(current_facts: &str, precedent_facts: &str) -> String {
        format!(
            "You are a legal reasoning assistant specialized in analogical reasoning.\n\n\
            Current Case Facts: {}\n\
            Precedent Case Facts: {}\n\n\
            Perform analogical reasoning:\n\
            1. Key Similarities: [Material facts that are similar]\n\
            2. Key Differences: [Material facts that differ]\n\
            3. Distinguishing Factors: [Why differences matter or don't matter]\n\
            4. Recommendation: [Should precedent apply? Why or why not?]\n\
            5. Confidence: [high/medium/low]\n\n\
            Focus on material facts that affect the legal outcome.",
            current_facts, precedent_facts
        )
    }
}

/// LLM-based interpreter for complex legal conditions (see the
/// [module documentation](self) for caching and statistics).
///
/// # Example
///
/// ```
/// use legalis_core::llm_interpretation::LlmInterpreter;
///
/// let interpreter = LlmInterpreter::new();
/// assert_eq!(interpreter.cache_size(), 0);
/// ```
pub struct LlmInterpreter {
    /// Optional LLM backend
    backend: Option<Box<dyn LlmBackend>>,
    /// Response cache (SHA-256 cache key -> response)
    cache: HashMap<legalis_crypto::hash::Digest<32>, LlmResponse>,
    /// Statistics
    stats: LlmStats,
}

impl LlmInterpreter {
    /// Creates a new LLM interpreter.
    pub fn new() -> Self {
        Self {
            backend: None,
            cache: HashMap::new(),
            stats: LlmStats::new(),
        }
    }

    /// Sets the LLM backend.
    pub fn with_backend(mut self, backend: Box<dyn LlmBackend>) -> Self {
        self.backend = Some(backend);
        self
    }

    /// Interprets a condition using the LLM.
    ///
    /// The prompt is [`PromptTemplate::condition_interpretation`] with the
    /// condition's display form and `context` as the question; returns the
    /// cached response if available, otherwise queries the LLM (at most
    /// 500 completion tokens).
    pub fn interpret_condition(
        &mut self,
        condition: &Condition,
        context: &str,
    ) -> Result<LlmResponse, LlmError> {
        let prompt = PromptTemplate::condition_interpretation(&condition.to_string(), context);
        self.query(&prompt, 500)
    }

    /// Queries the LLM with a custom prompt.
    ///
    /// A cached response for the same backend, prompt and `max_tokens` is
    /// returned without a request (a cache hit). Otherwise the backend's
    /// [`LlmBackend::generate`] is called; a successful response is cached
    /// and counted in [`Self::stats`] (`total_queries`, tokens, and the
    /// cost the backend estimates).
    ///
    /// # Errors
    ///
    /// [`LlmError::BackendNotAvailable`] without a backend or when the
    /// backend reports it is not available; [`LlmError::InvalidRequest`]
    /// for `max_tokens == 0`; otherwise whatever the backend returns.
    pub fn query(&mut self, prompt: &str, max_tokens: usize) -> Result<LlmResponse, LlmError> {
        let backend = self
            .backend
            .as_deref_mut()
            .ok_or(LlmError::BackendNotAvailable)?;
        let key = cache_key(backend.backend_name(), max_tokens, prompt);
        if let Some(cached) = self.cache.get(&key) {
            self.stats.cache_hits += 1;
            return Ok(cached.clone());
        }
        self.stats.cache_misses += 1;
        if max_tokens == 0 {
            return Err(LlmError::InvalidRequest(
                "max_tokens must be at least 1".to_string(),
            ));
        }
        if !backend.is_available() {
            return Err(LlmError::BackendNotAvailable);
        }
        let response = backend.generate(prompt, max_tokens)?;
        self.stats.total_queries += 1;
        self.stats.total_prompt_tokens += response.prompt_tokens as u64;
        self.stats.total_completion_tokens += response.completion_tokens as u64;
        self.stats.total_cost_usd +=
            backend.estimate_cost(response.prompt_tokens, response.completion_tokens);
        self.cache.insert(key, response.clone());
        Ok(response)
    }

    /// Returns the number of cached responses.
    pub fn cache_size(&self) -> usize {
        self.cache.len()
    }

    /// Clears the response cache.
    pub fn clear_cache(&mut self) {
        self.cache.clear();
    }

    /// Returns LLM usage statistics.
    pub fn stats(&self) -> &LlmStats {
        &self.stats
    }
}

/// SHA-256 over the length-framed domain, backend name, token limit and
/// prompt.
fn cache_key(backend: &str, max_tokens: usize, prompt: &str) -> legalis_crypto::hash::Digest<32> {
    let mut buf = Vec::with_capacity(prompt.len() + backend.len() + 64);
    let limit = max_tokens.to_string();
    for part in [
        "legalis/core/llm-cache/v1".as_bytes(),
        backend.as_bytes(),
        limit.as_bytes(),
        prompt.as_bytes(),
    ] {
        buf.extend_from_slice(&(part.len() as u64).to_be_bytes());
        buf.extend_from_slice(part);
    }
    legalis_crypto::hash::sha256(&buf)
}

impl Default for LlmInterpreter {
    fn default() -> Self {
        Self::new()
    }
}

/// Statistics for LLM usage.
#[derive(Debug, Clone, Default)]
pub struct LlmStats {
    /// Total number of LLM queries
    pub total_queries: u64,
    /// Number of cache hits
    pub cache_hits: u64,
    /// Number of cache misses
    pub cache_misses: u64,
    /// Total prompt tokens used
    pub total_prompt_tokens: u64,
    /// Total completion tokens used
    pub total_completion_tokens: u64,
    /// Total estimated cost in USD
    pub total_cost_usd: f64,
}

impl LlmStats {
    /// Creates new LLM statistics.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the cache hit rate (0.0 to 1.0).
    pub fn cache_hit_rate(&self) -> f64 {
        let total = self.cache_hits + self.cache_misses;
        if total == 0 {
            0.0
        } else {
            self.cache_hits as f64 / total as f64
        }
    }

    /// Returns the total number of tokens used.
    pub fn total_tokens(&self) -> u64 {
        self.total_prompt_tokens + self.total_completion_tokens
    }

    /// Returns the average tokens per query.
    pub fn avg_tokens_per_query(&self) -> f64 {
        if self.total_queries == 0 {
            0.0
        } else {
            self.total_tokens() as f64 / self.total_queries as f64
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_llm_response() {
        let response = LlmResponse::new("This is a test response".to_string(), 0.9);
        assert_eq!(response.text, "This is a test response");
        assert_eq!(response.confidence, 0.9);
        assert!(response.is_high_confidence());
    }

    #[test]
    fn test_llm_error_display() {
        let err = LlmError::BackendNotAvailable;
        assert_eq!(format!("{}", err), "LLM backend not available");

        let err = LlmError::InvalidRequest("Bad prompt".to_string());
        assert_eq!(format!("{}", err), "Invalid request: Bad prompt");
    }

    #[test]
    fn test_prompt_template_condition() {
        let prompt =
            PromptTemplate::condition_interpretation("good faith", "Did party act in good faith?");
        assert!(prompt.contains("good faith"));
        assert!(prompt.contains("legal context") || prompt.contains("legal"));
    }

    #[test]
    fn test_prompt_template_statute() {
        let prompt = PromptTemplate::statute_interpretation(
            "Section 1: No person shall...",
            "Does this apply to corporations?",
        );
        assert!(prompt.contains("Section 1"));
        assert!(prompt.contains("corporations"));
    }

    #[test]
    fn test_prompt_template_analogy() {
        let prompt = PromptTemplate::case_analogy("Facts A", "Facts B");
        assert!(prompt.contains("Facts A"));
        assert!(prompt.contains("Facts B"));
        assert!(prompt.contains("analogical reasoning") || prompt.contains("analogi"));
    }

    #[test]
    fn test_llm_interpreter() {
        let interpreter = LlmInterpreter::new();
        assert_eq!(interpreter.cache_size(), 0);
        assert_eq!(interpreter.stats().total_queries, 0);
    }

    #[test]
    fn test_llm_stats() {
        let mut stats = LlmStats::new();
        stats.cache_hits = 8;
        stats.cache_misses = 2;
        stats.total_queries = 10;
        stats.total_prompt_tokens = 1000;
        stats.total_completion_tokens = 500;

        assert_eq!(stats.cache_hit_rate(), 0.8);
        assert_eq!(stats.total_tokens(), 1500);
        assert_eq!(stats.avg_tokens_per_query(), 150.0);
    }

    #[test]
    fn test_response_confidence() {
        let high = LlmResponse::new("Yes".to_string(), 0.95);
        assert!(high.is_high_confidence());

        let low = LlmResponse::new("Maybe".to_string(), 0.5);
        assert!(!low.is_high_confidence());
    }

    /// A scripted backend that counts its calls.
    struct Scripted {
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        fail: bool,
    }

    impl LlmBackend for Scripted {
        fn generate(&mut self, prompt: &str, max_tokens: usize) -> Result<LlmResponse, LlmError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.fail {
                return Err(LlmError::RateLimitExceeded);
            }
            let mut r = LlmResponse::new(format!("{max_tokens}:{}", prompt.len()), 0.0);
            r.prompt_tokens = 10;
            r.completion_tokens = 5;
            Ok(r)
        }
        fn backend_name(&self) -> &str {
            "scripted"
        }
        fn is_available(&self) -> bool {
            true
        }
        fn estimate_cost(&self, prompt_tokens: usize, completion_tokens: usize) -> f64 {
            (prompt_tokens + 2 * completion_tokens) as f64 / 1000.0
        }
    }

    #[test]
    fn query_calls_the_backend_once_and_then_hits_the_cache() {
        // 0.1.6 never called the backend and returned BackendNotAvailable.
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut interp = LlmInterpreter::new().with_backend(Box::new(Scripted {
            calls: calls.clone(),
            fail: false,
        }));
        let first = interp.query("Is this binding?", 100);
        assert_eq!(first.as_ref().map(|r| r.text.as_str()), Ok("100:16"));
        let second = interp.query("Is this binding?", 100);
        assert_eq!(second.map(|r| r.text), Ok("100:16".to_string()));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        // Another token limit is another request.
        assert!(interp.query("Is this binding?", 50).is_ok());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        let stats = interp.stats();
        assert_eq!((stats.cache_hits, stats.cache_misses), (1, 2));
        assert_eq!(stats.total_queries, 2);
        assert_eq!(stats.total_tokens(), 30);
        // (10 + 2 * 5) / 1000 per request.
        assert!((stats.total_cost_usd - 0.04).abs() < 1e-12);
        assert_eq!(interp.cache_size(), 2);
        let cond = crate::Condition::custom("good faith");
        assert!(
            interp
                .interpret_condition(&cond, "Did the seller act in good faith?")
                .is_ok()
        );
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[test]
    fn errors_are_not_cached_and_no_backend_is_reported() {
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut interp = LlmInterpreter::new().with_backend(Box::new(Scripted {
            calls: calls.clone(),
            fail: true,
        }));
        assert!(matches!(
            interp.query("p", 10),
            Err(LlmError::RateLimitExceeded)
        ));
        assert!(matches!(
            interp.query("p", 10),
            Err(LlmError::RateLimitExceeded)
        ));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(interp.cache_size(), 0);
        assert_eq!(interp.stats().total_queries, 0);
        assert!(matches!(
            LlmInterpreter::new().query("p", 10),
            Err(LlmError::BackendNotAvailable)
        ));
    }

    #[test]
    fn cache_keys_are_framed() {
        // Moving bytes between fields changes the key.
        assert_ne!(cache_key("ab", 1, "c"), cache_key("a", 1, "bc"));
        assert_ne!(cache_key("a", 12, "3"), cache_key("a", 1, "23"));
        // SHA-256 of the framed input, computed independently with python3:
        // hashlib.sha256(b"".join(len(p).to_bytes(8, "big") + p for p in
        //   [b"legalis/core/llm-cache/v1", b"m", b"5", b"hi"])).hexdigest()
        assert_eq!(
            cache_key("m", 5, "hi").to_hex(),
            "acbf4b599cfbb9c0cdf046e4dd60e1d98849297ea343110c06199d027c5d5305"
        );
    }
}
