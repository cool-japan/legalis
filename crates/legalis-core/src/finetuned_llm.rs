//! Fine-tuned legal language model integration.
//!
//! * [`LegalFineTuningDataset`] holds input/output examples and writes them
//!   as chat-format JSONL ([`LegalFineTuningDataset::to_jsonl`]), the
//!   training-file format of OpenAI-compatible fine-tuning services (one
//!   `{"messages":[system, user, assistant]}` object per line), and reads
//!   that format back.
//! * [`FineTunedLlmManager::generate`] runs the fine-tuned model through an
//!   attached [`LlmBackend`]; with the `llm-http` feature,
//!   [`FineTunedLlmManager::with_openai_compatible`] attaches a server that
//!   serves the model under the name in [`LegalLlmConfig::model_path`].
//!   This crate contains no local model runtime: without a model name or a
//!   back end, `generate` returns [`FineTuneError::NotConfigured`] naming
//!   what is missing.

use crate::backend::BackendError;
use crate::llm_interpretation::{LlmBackend, LlmError, LlmResponse};
use std::sync::{Arc, Mutex};

/// Configuration for fine-tuned legal LLM.
#[derive(Debug, Clone)]
pub struct LegalLlmConfig {
    /// The fine-tuned model: the model name a serving back end knows (for
    /// a local file served by an OpenAI-compatible server, the name that
    /// server gives it). Empty means not configured.
    pub model_path: String,
    /// Context window in tokens; `max_tokens` of a request must be smaller.
    pub max_context_length: usize,
    /// Sampling temperature passed to the back end.
    pub temperature: f32,
    /// Nucleus sampling passed to the back end.
    pub top_p: f32,
}

impl Default for LegalLlmConfig {
    fn default() -> Self {
        Self {
            model_path: String::new(),
            max_context_length: 4096,
            temperature: 0.7,
            top_p: 0.9,
        }
    }
}

/// Fine-tuning dataset for legal domain.
#[derive(Debug, Clone)]
pub struct LegalFineTuningDataset {
    pub examples: Vec<(String, String)>,
    pub domain: LegalDomain,
}

/// Area of law of a dataset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegalDomain {
    ContractLaw,
    CriminalLaw,
    TortLaw,
    PropertyLaw,
    Constitutional,
    Administrative,
}

impl LegalDomain {
    /// The area of law in words.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::ContractLaw => "contract law",
            Self::CriminalLaw => "criminal law",
            Self::TortLaw => "tort law",
            Self::PropertyLaw => "property law",
            Self::Constitutional => "constitutional law",
            Self::Administrative => "administrative law",
        }
    }

    /// The system message of training examples of this domain.
    #[must_use]
    pub fn system_prompt(self) -> String {
        format!("You are a legal assistant specialised in {}.", self.name())
    }
}

impl LegalFineTuningDataset {
    pub fn new(domain: LegalDomain) -> Self {
        Self {
            examples: Vec::new(),
            domain,
        }
    }

    pub fn add_example(&mut self, input: String, output: String) {
        self.examples.push((input, output));
    }

    pub fn len(&self) -> usize {
        self.examples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.examples.is_empty()
    }

    /// The examples as chat-format JSONL: per example one line
    /// `{"messages":[{"content":<system>,"role":"system"},{"content":<input>,"role":"user"},{"content":<output>,"role":"assistant"}]}`
    /// (keys in sorted order, no spaces), each line ending in `\n`.
    #[must_use]
    pub fn to_jsonl(&self) -> String {
        let system = self.domain.system_prompt();
        let mut out = String::new();
        // Written field by field so that the key order does not depend on
        // serde_json's map features.
        let quote = |text: &str| serde_json::Value::String(text.to_string()).to_string();
        for (input, output) in &self.examples {
            out.push_str(&format!(
                r#"{{"messages":[{{"content":{},"role":"system"}},{{"content":{},"role":"user"}},{{"content":{},"role":"assistant"}}]}}"#,
                quote(&system),
                quote(input),
                quote(output)
            ));
            out.push('\n');
        }
        out
    }

    /// Reads chat-format JSONL (as written by [`Self::to_jsonl`]; blank
    /// lines are skipped). Each line needs exactly one `user` and one
    /// `assistant` message with string content and may have `system`
    /// messages, which are not kept.
    ///
    /// # Errors
    ///
    /// [`FineTuneError::InvalidDataset`] naming the first bad line.
    pub fn from_jsonl(domain: LegalDomain, text: &str) -> Result<Self, FineTuneError> {
        let mut dataset = Self::new(domain);
        for (index, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let bad = |reason: &str| FineTuneError::InvalidDataset {
                line: index + 1,
                reason: reason.to_string(),
            };
            let value: serde_json::Value =
                serde_json::from_str(line).map_err(|e| bad(&e.to_string()))?;
            let messages = value
                .get("messages")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| bad("no \"messages\" array"))?;
            let mut user = None;
            let mut assistant = None;
            for m in messages {
                let role = m.get("role").and_then(serde_json::Value::as_str);
                let content = m
                    .get("content")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| bad("message without string content"))?;
                let slot = match role {
                    Some("user") => &mut user,
                    Some("assistant") => &mut assistant,
                    Some("system") => continue,
                    _ => return Err(bad("unknown role")),
                };
                if slot.replace(content.to_string()).is_some() {
                    return Err(bad("more than one user or assistant message"));
                }
            }
            match (user, assistant) {
                (Some(u), Some(a)) => dataset.add_example(u, a),
                _ => return Err(bad("needs one user and one assistant message")),
            }
        }
        Ok(dataset)
    }
}

/// Errors of [`FineTunedLlmManager`] and [`LegalFineTuningDataset`].
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum FineTuneError {
    /// The model or the inference back end is not configured.
    #[error(transparent)]
    NotConfigured(BackendError),
    /// The request does not fit the configuration.
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    /// The back end failed.
    #[error(transparent)]
    Llm(#[from] LlmError),
    /// A dataset line that cannot be read.
    #[error("dataset line {line}: {reason}")]
    InvalidDataset {
        /// 1-based line number.
        line: usize,
        /// What is wrong.
        reason: String,
    },
}

/// Manager for fine-tuned legal LLMs (see the [module documentation](self)).
#[derive(Clone)]
pub struct FineTunedLlmManager {
    config: LegalLlmConfig,
    inference_count: u64,
    backend: Option<Arc<Mutex<Box<dyn LlmBackend>>>>,
}

impl std::fmt::Debug for FineTunedLlmManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let backend = self.backend.as_ref().map(|b| {
            b.lock()
                .map(|g| g.backend_name().to_string())
                .unwrap_or_else(|e| e.into_inner().backend_name().to_string())
        });
        f.debug_struct("FineTunedLlmManager")
            .field("config", &self.config)
            .field("inference_count", &self.inference_count)
            .field("backend", &backend)
            .finish()
    }
}

impl FineTunedLlmManager {
    pub fn new(config: LegalLlmConfig) -> Self {
        Self {
            config,
            inference_count: 0,
            backend: None,
        }
    }

    /// Attaches the back end that serves the model (clones of the manager
    /// share it).
    #[must_use]
    pub fn with_backend(mut self, backend: Box<dyn LlmBackend>) -> Self {
        self.backend = Some(Arc::new(Mutex::new(backend)));
        self
    }

    /// Attaches an OpenAI-compatible server at `base_url` serving the model
    /// named [`LegalLlmConfig::model_path`], with the configured
    /// temperature and top-p.
    ///
    /// # Errors
    ///
    /// [`crate::llm_backends::LlmSetupError`] when the base URL or model
    /// name is empty.
    #[cfg(feature = "llm-http")]
    pub fn with_openai_compatible(
        self,
        http: legalis_net::http::HttpClient,
        base_url: &str,
        api_key: Option<&str>,
    ) -> Result<Self, crate::llm_backends::LlmSetupError> {
        let mut config = crate::llm_backends::OpenAiCompatibleConfig::new(
            base_url,
            self.config.model_path.clone(),
        );
        config.api_key = api_key.map(str::to_string);
        config.temperature = Some(self.config.temperature);
        config.top_p = Some(self.config.top_p);
        let backend = crate::llm_backends::OpenAiCompatibleBackend::new(http, config)?;
        Ok(self.with_backend(Box::new(backend)))
    }

    /// The configuration.
    #[must_use]
    pub fn config(&self) -> &LegalLlmConfig {
        &self.config
    }

    /// Runs the fine-tuned model on `prompt` (at most `max_tokens`
    /// completion tokens). Counts one inference when the back end answers.
    ///
    /// # Errors
    ///
    /// [`FineTuneError::NotConfigured`] without a model name or a back end;
    /// [`FineTuneError::InvalidRequest`] when `max_tokens` is 0 or not
    /// below the context length; [`FineTuneError::Llm`] when the back end
    /// fails.
    pub fn generate(
        &mut self,
        prompt: &str,
        max_tokens: usize,
    ) -> Result<LlmResponse, FineTuneError> {
        if self.config.model_path.trim().is_empty() {
            return Err(FineTuneError::NotConfigured(BackendError::not_configured(
                "fine-tuned model (LegalLlmConfig::model_path)",
            )));
        }
        let backend = self.backend.as_ref().ok_or_else(|| {
            FineTuneError::NotConfigured(BackendError::not_configured(format!(
                "inference back end for model {} (attach one with with_backend; no local model runtime is built in)",
                self.config.model_path
            )))
        })?;
        if max_tokens == 0 || max_tokens >= self.config.max_context_length {
            return Err(FineTuneError::InvalidRequest(format!(
                "max_tokens must be between 1 and {} (context length {})",
                self.config.max_context_length.saturating_sub(1),
                self.config.max_context_length
            )));
        }
        let mut guard = backend.lock().unwrap_or_else(|e| e.into_inner());
        let response = guard.generate(prompt, max_tokens)?;
        drop(guard);
        self.inference_count += 1;
        Ok(response)
    }

    /// Number of successful [`Self::generate`] calls.
    pub fn inference_count(&self) -> u64 {
        self.inference_count
    }
}

impl Default for FineTunedLlmManager {
    fn default() -> Self {
        Self::new(LegalLlmConfig::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_legal_llm_config() {
        let config = LegalLlmConfig::default();
        assert_eq!(config.max_context_length, 4096);
        assert!((config.temperature - 0.7).abs() < 0.01);
    }

    #[test]
    fn test_finetuning_dataset() {
        let mut dataset = LegalFineTuningDataset::new(LegalDomain::ContractLaw);
        dataset.add_example("Q: ...".to_string(), "A: ...".to_string());
        assert_eq!(dataset.len(), 1);
        assert!(!dataset.is_empty());
    }

    #[test]
    fn test_llm_manager() {
        let manager = FineTunedLlmManager::default();
        assert_eq!(manager.inference_count(), 0);
    }

    struct Echo;

    impl LlmBackend for Echo {
        fn generate(&mut self, prompt: &str, _max: usize) -> Result<LlmResponse, LlmError> {
            if prompt.is_empty() {
                return Err(LlmError::InvalidRequest("empty".into()));
            }
            Ok(LlmResponse::new(prompt.to_uppercase(), 0.0))
        }
        fn backend_name(&self) -> &str {
            "echo"
        }
        fn is_available(&self) -> bool {
            true
        }
        fn estimate_cost(&self, _p: usize, _c: usize) -> f64 {
            0.0
        }
    }

    fn configured() -> LegalLlmConfig {
        LegalLlmConfig {
            model_path: "ft:legal".into(),
            ..LegalLlmConfig::default()
        }
    }

    #[test]
    fn generate_needs_a_model_and_a_backend() {
        let mut empty = FineTunedLlmManager::default().with_backend(Box::new(Echo));
        assert!(matches!(
            empty.generate("q", 10),
            Err(FineTuneError::NotConfigured(e)) if e.is_not_configured()
        ));
        let mut no_backend = FineTunedLlmManager::new(configured());
        assert!(matches!(
            no_backend.generate("q", 10),
            Err(FineTuneError::NotConfigured(_))
        ));
        assert_eq!(no_backend.inference_count(), 0);
    }

    #[test]
    fn generate_runs_the_backend_and_counts_successes() {
        // 0.1.6 had no inference method and the count stayed 0.
        let mut m = FineTunedLlmManager::new(configured()).with_backend(Box::new(Echo));
        assert_eq!(m.generate("abc", 10).map(|r| r.text), Ok("ABC".to_string()));
        assert!(matches!(m.generate("", 10), Err(FineTuneError::Llm(_))));
        assert!(matches!(
            m.generate("x", 4096),
            Err(FineTuneError::InvalidRequest(_))
        ));
        assert_eq!(m.inference_count(), 1);
        assert!(format!("{m:?}").contains("echo"));
    }

    #[test]
    fn dataset_jsonl_round_trip() {
        let mut d = LegalFineTuningDataset::new(LegalDomain::ContractLaw);
        d.add_example(
            "Is an offer revocable?".into(),
            "Yes, until accepted \"in time\".".into(),
        );
        // Expected line from python3:
        // json.dumps({"messages":[{"role":"system","content":"You are a legal assistant specialised in contract law."},
        //   {"role":"user","content":"Is an offer revocable?"},
        //   {"role":"assistant","content":"Yes, until accepted \"in time\"."}]},
        //   sort_keys=True, separators=(",", ":"))
        let expected = concat!(
            r#"{"messages":[{"content":"You are a legal assistant specialised in contract law.","role":"system"},"#,
            r#"{"content":"Is an offer revocable?","role":"user"},"#,
            r#"{"content":"Yes, until accepted \"in time\".","role":"assistant"}]}"#,
            "\n"
        );
        assert_eq!(d.to_jsonl(), expected);
        let back = LegalFineTuningDataset::from_jsonl(LegalDomain::ContractLaw, &d.to_jsonl());
        assert_eq!(back.map(|b| b.examples), Ok(d.examples.clone()));
        for bad in [
            "not json",
            r#"{"messages":[{"role":"user","content":"q"}]}"#,
            r#"{"messages":[{"role":"user","content":"q"},{"role":"user","content":"r"},{"role":"assistant","content":"a"}]}"#,
            r#"{"messages":[{"role":"judge","content":"q"}]}"#,
        ] {
            assert!(matches!(
                LegalFineTuningDataset::from_jsonl(LegalDomain::TortLaw, bad),
                Err(FineTuneError::InvalidDataset { line: 1, .. })
            ));
        }
    }
}
