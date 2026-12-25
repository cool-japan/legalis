//! AI-assisted features of the statute registry.
//!
//! What each engine does, and with what:
//!
//! | Engine | Without a language model ([`AiProvider::Mock`], the default) | With a language model |
//! |---|---|---|
//! | [`SummarizationEngine`] | extractive TextRank summary of the statute's own text ([`textrank`], [`summarize`]) | the model's summary of the statute's text |
//! | [`TagClassifier`] | naive Bayes trained on the registry's tagged statutes ([`tagging`]) | zero-shot choice among the known tags |
//! | [`QueryExpander`] | synonyms from a SKOS thesaurus, associations from the registry's text ([`thesaurus`]) | additionally, synonyms proposed by the model |
//! | [`DuplicateDetector`] | shingle resemblance, MinHash and LSH over the full statute text ([`dedup`]) | semantic matches only with an embedding model ([`DuplicateDetector::with_embedding_model`]) |
//! | [`RecommendationEngine`] | jurisdiction, tag overlap and title word overlap | (not used) |
//!
//! Which model a provider names, and the errors for a missing key or model
//! file, are described in [`models`]. Nothing here returns placeholder
//! text: an engine that lacks what it needs returns an error
//! ([`AiError::is_not_configured`], [`AiError::InsufficientData`]).

use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use thiserror::Error;

use crate::StatuteEntry;
use crate::model_provider::{CompletionModel, CompletionRequest, EmbeddingModel};
use crate::sync_util::lock;

pub mod dedup;
pub mod models;
#[cfg(feature = "skos")]
pub mod skos;
pub mod statute_text;
pub mod summarize;
pub mod tagging;
pub mod textrank;
pub mod thesaurus;

use statute_text::{full_text, words};
use tagging::NaiveBayesTagModel;
use thesaurus::{CooccurrenceModel, Thesaurus};

// ============================================================================
// Error Types
// ============================================================================

/// An error of the AI features.
///
/// A missing configuration (API key, model, endpoint) is
/// [`AiError::ServiceUnavailable`] (or [`AiError::ModelNotFound`]) with a
/// message starting `not configured: `; a capability this build cannot
/// provide starts `unsupported: `. [`AiError::is_not_configured`] and
/// [`AiError::is_unsupported`] tell them apart.
#[derive(Debug, Error, Clone, PartialEq)]
pub enum AiError {
    #[error("AI service unavailable: {0}")]
    ServiceUnavailable(String),

    #[error("Invalid input: {0}")]
    InvalidInput(String),

    #[error("Processing failed: {0}")]
    ProcessingFailed(String),

    #[error("Model not found: {0}")]
    ModelNotFound(String),

    #[error("Insufficient data: {0}")]
    InsufficientData(String),
}

pub type AiResult<T> = Result<T, AiError>;

// ============================================================================
// AI Service Configuration
// ============================================================================

/// The language model behind the AI features (see [`models`]).
///
/// `Mock` means "no language model": every engine then runs its offline
/// algorithm on the registry's own data. The name is kept from 0.1.6.
#[derive(Clone, Serialize, Deserialize)]
pub enum AiProvider {
    OpenAI { api_key: String, model: String },
    Anthropic { api_key: String, model: String },
    Cohere { api_key: String, model: String },
    Local { model_path: String },
    Mock,
}

impl std::fmt::Debug for AiProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let key = |key: &String| if key.is_empty() { "" } else { "<redacted>" };
        match self {
            AiProvider::OpenAI { api_key, model } => f
                .debug_struct("OpenAI")
                .field("api_key", &key(api_key))
                .field("model", model)
                .finish(),
            AiProvider::Anthropic { api_key, model } => f
                .debug_struct("Anthropic")
                .field("api_key", &key(api_key))
                .field("model", model)
                .finish(),
            AiProvider::Cohere { api_key, model } => f
                .debug_struct("Cohere")
                .field("api_key", &key(api_key))
                .field("model", model)
                .finish(),
            AiProvider::Local { model_path } => f
                .debug_struct("Local")
                .field("model_path", &legalis_net::redact::redact_url(model_path))
                .finish(),
            AiProvider::Mock => f.write_str("Mock"),
        }
    }
}

/// AI service configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiConfig {
    pub provider: AiProvider,
    pub temperature: f32,
    pub max_tokens: usize,
    pub cache_enabled: bool,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            provider: AiProvider::Mock,
            temperature: 0.7,
            max_tokens: 500,
            cache_enabled: true,
        }
    }
}

/// A slot for a model behind a trait object. The mutex keeps the engines
/// `UnwindSafe` / `RefUnwindSafe` as in 0.1.6 (a bare `Arc<dyn Trait>` is
/// neither).
type ModelSlot<T> = Mutex<Option<Arc<T>>>;

fn slot_get<T: ?Sized>(slot: &Mutex<Option<Arc<T>>>) -> Option<Arc<T>> {
    lock(slot).clone()
}

/// The completion model of an engine: the injected one, else the one the
/// provider names (built once and kept), else `None` for `Mock`.
fn resolve_completion_model(
    slot: &ModelSlot<dyn CompletionModel>,
    provider: &AiProvider,
) -> AiResult<Option<Arc<dyn CompletionModel>>> {
    if let Some(model) = slot_get(slot) {
        return Ok(Some(model));
    }
    let model = models::completion_model_for(provider)?;
    if let Some(model) = &model {
        *lock(slot) = Some(Arc::clone(model));
    }
    Ok(model)
}

// ============================================================================
// Statute Summarization
// ============================================================================

/// Summary quality level
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum SummaryLength {
    Brief,         // 1-2 sentences
    Standard,      // 3-5 sentences
    Detailed,      // 1-2 paragraphs
    Comprehensive, // Full analysis
}

/// Generated statute summary.
///
/// `confidence` is the lexical coverage of the summary (see [`summarize`]),
/// not a probability of correctness.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatuteSummary {
    pub statute_id: String,
    pub summary: String,
    pub length: SummaryLength,
    pub key_points: Vec<String>,
    pub confidence: f32,
    pub model_used: String,
}

impl StatuteSummary {
    pub fn new(
        statute_id: impl Into<String>,
        summary: impl Into<String>,
        length: SummaryLength,
    ) -> Self {
        Self {
            statute_id: statute_id.into(),
            summary: summary.into(),
            length,
            key_points: Vec::new(),
            confidence: 0.0,
            model_used: "unknown".to_string(),
        }
    }

    pub fn with_key_points(mut self, points: Vec<String>) -> Self {
        self.key_points = points;
        self
    }

    pub fn with_confidence(mut self, confidence: f32) -> Self {
        self.confidence = confidence;
        self
    }

    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model_used = model.into();
        self
    }
}

/// Statute summarisation engine (see [`summarize`] for how it summarises).
pub struct SummarizationEngine {
    config: AiConfig,
    cache: HashMap<String, StatuteSummary>,
    model: ModelSlot<dyn CompletionModel>,
}

impl SummarizationEngine {
    pub fn new(config: AiConfig) -> Self {
        Self {
            config,
            cache: HashMap::new(),
            model: Mutex::new(None),
        }
    }

    /// Uses `model` for every summary, whatever the configured provider
    /// (for an endpoint other than the provider's public API, a local
    /// runtime, or a test server).
    #[must_use]
    pub fn with_completion_model(self, model: Arc<dyn CompletionModel>) -> Self {
        *lock(&self.model) = Some(model);
        self
    }

    /// Generate summary for a statute.
    ///
    /// # Errors
    ///
    /// [`AiError::InsufficientData`] for a statute without text; for a
    /// language-model provider without key, model name or model file an
    /// error for which [`AiError::is_not_configured`] holds (or
    /// [`AiError::is_unsupported`] for model weights without a runtime);
    /// the model's own failures as [`AiError::ProcessingFailed`].
    pub fn summarize(
        &mut self,
        statute: &StatuteEntry,
        length: SummaryLength,
    ) -> AiResult<StatuteSummary> {
        // The summary depends on all of the entry's text, not only its id.
        let content = format!("{}\n{}", full_text(statute), statute.jurisdiction);
        let cache_key = format!(
            "{}:{:?}:{}",
            statute.statute.id,
            length,
            legalis_crypto::hash::sha256(content.as_bytes()).to_hex()
        );

        if self.config.cache_enabled
            && let Some(cached) = self.cache.get(&cache_key)
        {
            return Ok(cached.clone());
        }

        let summary = match resolve_completion_model(&self.model, &self.config.provider)? {
            None => summarize::extractive_summary(statute, length)?,
            Some(model) => summarize::model_summary(statute, length, &self.config, model.as_ref())?,
        };

        if self.config.cache_enabled {
            self.cache.insert(cache_key, summary.clone());
        }

        Ok(summary)
    }

    /// Clear summary cache
    pub fn clear_cache(&mut self) {
        self.cache.clear();
    }
}

// ============================================================================
// Automated Tagging & Classification
// ============================================================================

/// Tag confidence level
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, PartialOrd)]
pub struct TagConfidence(pub f32);

impl TagConfidence {
    pub fn new(value: f32) -> Self {
        Self(value.clamp(0.0, 1.0))
    }

    pub fn is_high(&self) -> bool {
        self.0 >= 0.8
    }

    pub fn is_medium(&self) -> bool {
        self.0 >= 0.5 && self.0 < 0.8
    }

    pub fn is_low(&self) -> bool {
        self.0 < 0.5
    }
}

/// Suggested tag with confidence
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SuggestedTag {
    pub tag: String,
    pub confidence: TagConfidence,
    pub reasoning: String,
}

impl SuggestedTag {
    pub fn new(tag: impl Into<String>, confidence: f32) -> Self {
        Self {
            tag: tag.into(),
            confidence: TagConfidence::new(confidence),
            reasoning: String::new(),
        }
    }

    pub fn with_reasoning(mut self, reasoning: impl Into<String>) -> Self {
        self.reasoning = reasoning.into();
        self
    }
}

/// Posterior from which a learned tag is suggested.
pub const TAG_DECISION_THRESHOLD: f64 = 0.5;

/// Tag classification engine.
///
/// Without a language model it suggests tags learned from tagged statutes
/// ([`TagClassifier::train`], [`tagging`]); with one it asks the model to
/// choose among the known tags. In both cases the entry's jurisdiction and
/// effect type are reported as metadata tags with confidence 1 (they are
/// facts of the entry, not predictions).
pub struct TagClassifier {
    config: AiConfig,
    known_tags: Vec<String>,
    learned: Option<NaiveBayesTagModel>,
    model: ModelSlot<dyn CompletionModel>,
}

impl TagClassifier {
    pub fn new(config: AiConfig) -> Self {
        Self {
            config,
            known_tags: Vec::new(),
            learned: None,
            model: Mutex::new(None),
        }
    }

    /// Restricts suggestions to these tags (and gives a language model the
    /// list to choose from).
    pub fn with_known_tags(mut self, tags: Vec<String>) -> Self {
        self.known_tags = tags;
        self
    }

    /// Uses `model` for zero-shot tagging, whatever the configured provider.
    #[must_use]
    pub fn with_completion_model(self, model: Arc<dyn CompletionModel>) -> Self {
        *lock(&self.model) = Some(model);
        self
    }

    /// Learns tags from `statutes` (their text, labelled with their tags);
    /// returns the number of tags learned.
    ///
    /// # Errors
    ///
    /// [`AiError::InsufficientData`] when no statute carries a (known) tag.
    pub fn train(&mut self, statutes: &[StatuteEntry]) -> AiResult<usize> {
        let restrict: Option<BTreeSet<String>> = if self.known_tags.is_empty() {
            None
        } else {
            Some(self.known_tags.iter().cloned().collect())
        };
        let model = NaiveBayesTagModel::train(statutes, restrict.as_ref());
        if model.is_empty() {
            return Err(AiError::InsufficientData(
                "no training statute carries a tag".to_string(),
            ));
        }
        let count = model.tags().count();
        self.learned = Some(model);
        Ok(count)
    }

    /// [`TagClassifier::train`] in builder form.
    ///
    /// # Errors
    ///
    /// As for [`TagClassifier::train`].
    pub fn with_training_set(mut self, statutes: &[StatuteEntry]) -> AiResult<Self> {
        self.train(statutes)?;
        Ok(self)
    }

    /// The learned model, if trained.
    #[must_use]
    pub fn learned_model(&self) -> Option<&NaiveBayesTagModel> {
        self.learned.as_ref()
    }

    fn metadata_tags(statute: &StatuteEntry) -> Vec<SuggestedTag> {
        let mut tags = Vec::new();
        if !statute.jurisdiction.trim().is_empty() {
            tags.push(
                SuggestedTag::new(&statute.jurisdiction, 1.0)
                    .with_reasoning("metadata: jurisdiction of the entry"),
            );
        }
        let effect_tag = format!("{:?}", statute.statute.effect.effect_type).to_lowercase();
        tags.push(SuggestedTag::new(effect_tag, 1.0).with_reasoning("metadata: effect type"));
        tags
    }

    /// Suggest tags for a statute.
    ///
    /// # Errors
    ///
    /// Without a language model: [`AiError::InsufficientData`] until the
    /// classifier was trained. With one: [`AiError::InvalidInput`] when no
    /// tags are known to choose from, the provider's configuration errors
    /// ([`AiError::is_not_configured`]) and the model's failures.
    pub fn suggest_tags(&self, statute: &StatuteEntry) -> AiResult<Vec<SuggestedTag>> {
        if let Some(model) = resolve_completion_model(&self.model, &self.config.provider)? {
            let mut tags = Self::metadata_tags(statute);
            tags.extend(self.suggest_with_model(statute, model.as_ref())?);
            return Ok(tags);
        }
        let learned = self.learned.as_ref().ok_or_else(|| {
            AiError::InsufficientData(
                "the tag classifier is not trained: call train with tagged statutes".to_string(),
            )
        })?;
        let mut tags = Self::metadata_tags(statute);
        for posterior in learned.posteriors_for(statute) {
            if posterior.probability < TAG_DECISION_THRESHOLD {
                continue;
            }
            tags.push(
                SuggestedTag::new(&posterior.tag, posterior.probability as f32).with_reasoning(
                    format!(
                        "naive Bayes posterior {:.3}, learned from {} of {} tagged statutes",
                        posterior.probability,
                        posterior.support,
                        learned.document_count()
                    ),
                ),
            );
        }
        Ok(tags)
    }

    fn candidate_tags(&self) -> Vec<String> {
        if !self.known_tags.is_empty() {
            return self.known_tags.clone();
        }
        self.learned
            .as_ref()
            .map(|m| m.tags().map(str::to_string).collect())
            .unwrap_or_default()
    }

    fn suggest_with_model(
        &self,
        statute: &StatuteEntry,
        model: &dyn CompletionModel,
    ) -> AiResult<Vec<SuggestedTag>> {
        let candidates = self.candidate_tags();
        if candidates.is_empty() {
            return Err(AiError::InvalidInput(
                "zero-shot tagging needs known tags to choose from (with_known_tags)".to_string(),
            ));
        }
        let prompt = format!(
            "Choose the tags that apply to the statute below from this list: {}.\n\
             Answer with a JSON object that maps each applicable tag to your probability \
             (0 to 1) that it applies, and nothing else.\n\nStatute:\n{}",
            serde_json::to_string(&candidates)
                .map_err(|e| AiError::ProcessingFailed(e.to_string()))?,
            full_text(statute)
        );
        let completion = model.complete(
            &CompletionRequest::new(prompt)
                .with_system("You classify statutes. Answer only with JSON.")
                .with_max_tokens(
                    u32::try_from(self.config.max_tokens)
                        .unwrap_or(u32::MAX)
                        .max(1),
                )
                .with_temperature(0.0),
        )?;
        let object = extract_json(&completion.text, '{', '}')
            .and_then(|v| v.as_object().cloned())
            .ok_or_else(|| {
                AiError::ProcessingFailed(format!(
                    "model {} did not answer with a JSON object",
                    completion.model
                ))
            })?;
        let allowed: HashSet<&String> = candidates.iter().collect();
        let mut tags = Vec::new();
        for (tag, value) in object {
            let Some(p) = value
                .as_f64()
                .filter(|p| p.is_finite() && (0.0..=1.0).contains(p))
            else {
                continue;
            };
            if !allowed.contains(&tag) {
                // A tag outside the list is the model's invention: dropped.
                continue;
            }
            tags.push(SuggestedTag::new(&tag, p as f32).with_reasoning(format!(
                "probability stated by model {} (zero-shot, not calibrated)",
                completion.model
            )));
        }
        tags.sort_by(|a, b| b.confidence.0.total_cmp(&a.confidence.0));
        Ok(tags)
    }

    /// Classify statute into categories
    pub fn classify(&self, statute: &StatuteEntry) -> AiResult<Vec<String>> {
        let tags = self.suggest_tags(statute)?;
        Ok(tags
            .into_iter()
            .filter(|t| t.confidence.is_high())
            .map(|t| t.tag)
            .collect())
    }
}

/// The first JSON value between `open` and the last `close` in `text`.
fn extract_json(text: &str, open: char, close: char) -> Option<serde_json::Value> {
    let start = text.find(open)?;
    let end = text.rfind(close)?;
    if end < start {
        return None;
    }
    serde_json::from_str(&text[start..=end]).ok()
}

// ============================================================================
// Search Query Expansion
// ============================================================================

/// Expanded search query
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpandedQuery {
    pub original_query: String,
    pub expanded_terms: Vec<String>,
    pub synonyms: HashMap<String, Vec<String>>,
    pub related_concepts: Vec<String>,
}

impl ExpandedQuery {
    pub fn new(original_query: impl Into<String>) -> Self {
        Self {
            original_query: original_query.into(),
            expanded_terms: Vec::new(),
            synonyms: HashMap::new(),
            related_concepts: Vec::new(),
        }
    }

    pub fn all_terms(&self) -> Vec<String> {
        let mut terms = vec![self.original_query.clone()];
        terms.extend(self.expanded_terms.clone());
        terms.extend(self.related_concepts.clone());
        for syn_list in self.synonyms.values() {
            terms.extend(syn_list.clone());
        }
        terms
    }
}

/// Associated words reported per query term.
pub const MAX_ASSOCIATIONS_PER_TERM: usize = 5;
/// Largest number of terms taken from a language model's answer.
pub const MAX_MODEL_TERMS: usize = 20;
/// Longest term taken from a language model's answer, in characters.
pub const MAX_MODEL_TERM_CHARS: usize = 64;

/// Query expansion engine.
///
/// It knows only what it is given: a thesaurus ([`QueryExpander::with_thesaurus`])
/// for synonyms (`synonyms`, `expanded_terms`) and broader, narrower and
/// related concepts (`related_concepts`); the registry's text
/// ([`QueryExpander::learn_from_corpus`]) for associated words
/// (`related_concepts`); and, with a language model, the model's synonyms
/// (`expanded_terms`). A new expander has none of these and expands
/// nothing.
pub struct QueryExpander {
    config: AiConfig,
    thesaurus: Thesaurus,
    cooccurrence: Option<CooccurrenceModel>,
    model: ModelSlot<dyn CompletionModel>,
}

impl QueryExpander {
    pub fn new(config: AiConfig) -> Self {
        Self {
            config,
            thesaurus: Thesaurus::new(),
            cooccurrence: None,
            model: Mutex::new(None),
        }
    }

    /// Uses `thesaurus` for synonyms and related concepts.
    #[must_use]
    pub fn with_thesaurus(mut self, thesaurus: Thesaurus) -> Self {
        self.thesaurus = thesaurus;
        self
    }

    /// The thesaurus.
    #[must_use]
    pub fn thesaurus(&self) -> &Thesaurus {
        &self.thesaurus
    }

    /// Learns word associations from the text of `statutes`.
    pub fn learn_from_corpus(&mut self, statutes: &[StatuteEntry]) {
        self.cooccurrence = Some(CooccurrenceModel::from_entries(statutes));
    }

    /// Uses these word associations.
    #[must_use]
    pub fn with_cooccurrence(mut self, model: CooccurrenceModel) -> Self {
        self.cooccurrence = Some(model);
        self
    }

    /// Uses `model` for model-proposed synonyms, whatever the provider.
    #[must_use]
    pub fn with_completion_model(self, model: Arc<dyn CompletionModel>) -> Self {
        *lock(&self.model) = Some(model);
        self
    }

    /// Expand search query with synonyms and related terms.
    ///
    /// # Errors
    ///
    /// For a language-model provider: its configuration errors
    /// ([`AiError::is_not_configured`]) and the model's failures. Without
    /// one, never.
    pub fn expand(&self, query: &str) -> AiResult<ExpandedQuery> {
        let mut expanded = ExpandedQuery::new(query);
        let mut seen: HashSet<String> = words(query).into_iter().collect();
        let add_expanded = |expanded: &mut ExpandedQuery, seen: &mut HashSet<String>, t: &str| {
            if seen.insert(legalis_core::text::normalize::matching_key(t)) {
                expanded.expanded_terms.push(t.to_string());
            }
        };

        // The whole query may be a (multi-word) label; then its words.
        let mut keys: Vec<String> = vec![query.trim().to_string()];
        for term in words(query) {
            if !keys.contains(&term) {
                keys.push(term);
            }
        }
        let mut related_seen = HashSet::new();
        for key in &keys {
            if key.is_empty() {
                continue;
            }
            let synonyms = self.thesaurus.synonyms(key);
            if !synonyms.is_empty() {
                for synonym in &synonyms {
                    add_expanded(&mut expanded, &mut seen, synonym);
                }
                expanded
                    .synonyms
                    .insert(key.to_lowercase(), synonyms.clone());
            }
            let mut related = self.thesaurus.related(key);
            if let Some(cooccurrence) = &self.cooccurrence {
                related.extend(
                    cooccurrence
                        .associations(&key.to_lowercase(), MAX_ASSOCIATIONS_PER_TERM)
                        .into_iter()
                        .map(|a| a.word),
                );
            }
            for concept in related {
                let concept_key = legalis_core::text::normalize::matching_key(&concept);
                if !seen.contains(&concept_key) && related_seen.insert(concept_key) {
                    expanded.related_concepts.push(concept);
                }
            }
        }

        if let Some(model) = resolve_completion_model(&self.model, &self.config.provider)? {
            for term in self.model_terms(query, model.as_ref())? {
                add_expanded(&mut expanded, &mut seen, &term);
            }
        }
        Ok(expanded)
    }

    fn model_terms(&self, query: &str, model: &dyn CompletionModel) -> AiResult<Vec<String>> {
        let completion = model.complete(
            &CompletionRequest::new(format!(
                "List search terms with the same meaning as this legal search query, as a JSON \
                 array of strings and nothing else (at most {MAX_MODEL_TERMS}): {query}"
            ))
            .with_system("You expand legal search queries. Answer only with JSON.")
            .with_max_tokens(
                u32::try_from(self.config.max_tokens)
                    .unwrap_or(u32::MAX)
                    .max(1),
            )
            .with_temperature(0.0),
        )?;
        let array = extract_json(&completion.text, '[', ']')
            .and_then(|v| v.as_array().cloned())
            .ok_or_else(|| {
                AiError::ProcessingFailed(format!(
                    "model {} did not answer with a JSON array",
                    completion.model
                ))
            })?;
        Ok(array
            .iter()
            .filter_map(|v| v.as_str())
            .map(str::trim)
            .filter(|t| !t.is_empty() && t.chars().count() <= MAX_MODEL_TERM_CHARS)
            .take(MAX_MODEL_TERMS)
            .map(str::to_string)
            .collect())
    }
}

// ============================================================================
// Duplicate Detection
// ============================================================================

/// Duplicate match result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuplicateMatch {
    pub statute_id_1: String,
    pub statute_id_2: String,
    pub similarity_score: f32,
    pub duplicate_type: DuplicateType,
    pub reasoning: String,
}

impl DuplicateMatch {
    pub fn new(
        id1: impl Into<String>,
        id2: impl Into<String>,
        score: f32,
        duplicate_type: DuplicateType,
    ) -> Self {
        Self {
            statute_id_1: id1.into(),
            statute_id_2: id2.into(),
            similarity_score: score,
            duplicate_type,
            reasoning: String::new(),
        }
    }

    pub fn with_reasoning(mut self, reasoning: impl Into<String>) -> Self {
        self.reasoning = reasoning.into();
        self
    }
}

/// Type of duplication detected (see [`DuplicateDetector::compare_statutes`]).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum DuplicateType {
    Exact,     // Identical content
    NearExact, // Very similar with minor differences
    Semantic,  // Same meaning, different wording
    Partial,   // Significant overlap
}

/// Resemblance from which a match is near-exact.
pub const NEAR_EXACT_RESEMBLANCE: f64 = 0.9;

/// Collections from this size on are searched with MinHash / LSH instead of
/// comparing every pair.
pub const LSH_MIN_COLLECTION: usize = 256;

/// Duplicate detection engine.
pub struct DuplicateDetector {
    #[allow(dead_code)]
    config: AiConfig,
    threshold: f32,
    embedding: ModelSlot<dyn EmbeddingModel>,
}

impl DuplicateDetector {
    pub fn new(config: AiConfig) -> Self {
        Self {
            config,
            threshold: 0.85,
            embedding: Mutex::new(None),
        }
    }

    pub fn with_threshold(mut self, threshold: f32) -> Self {
        self.threshold = threshold;
        self
    }

    /// Reports pairs whose text embeddings have a cosine similarity of at
    /// least the threshold as [`DuplicateType::Semantic`] (when their
    /// wording is not similar enough for another type).
    #[must_use]
    pub fn with_embedding_model(self, model: Arc<dyn EmbeddingModel>) -> Self {
        *lock(&self.embedding) = Some(model);
        self
    }

    fn threshold(&self) -> f64 {
        f64::from(self.threshold)
    }

    /// Detect duplicates in a collection of statutes.
    ///
    /// Below [`LSH_MIN_COLLECTION`] statutes every pair is compared; from
    /// there on candidate pairs come from an LSH index over MinHash
    /// signatures ([`dedup`]) and are confirmed with the exact resemblance:
    /// every reported pair is real, and a pair at the threshold `s` is
    /// missed with probability `(1 - s^4)^32` (e.g. 6e-11 at 0.85, 0.008 at
    /// 0.5). Semantic matches compare every pair's embeddings.
    ///
    /// # Errors
    ///
    /// The embedding model's failures.
    pub fn detect_duplicates(&self, statutes: &[StatuteEntry]) -> AiResult<Vec<DuplicateMatch>> {
        let shingles: Vec<BTreeSet<u64>> = statutes.iter().map(dedup::body_shingles).collect();
        let digests: Vec<_> = statutes.iter().map(content_digest).collect();
        let pairs: Vec<(usize, usize)> = if statutes.len() < LSH_MIN_COLLECTION {
            (0..statutes.len())
                .flat_map(|i| ((i + 1)..statutes.len()).map(move |j| (i, j)))
                .collect()
        } else {
            let mut index = dedup::LshIndex::new(dedup::DEFAULT_BANDS)
                .ok_or_else(|| AiError::ProcessingFailed("invalid LSH band count".to_string()))?;
            for set in &shingles {
                index.insert(&dedup::MinHashSignature::of(set));
            }
            index.candidate_pairs()
        };
        let mut duplicates = Vec::new();
        let mut matched = HashSet::new();
        for (i, j) in pairs {
            if let Some(found) = self.lexical_match(
                (&statutes[i], &shingles[i], &digests[i]),
                (&statutes[j], &shingles[j], &digests[j]),
            ) {
                matched.insert((i, j));
                duplicates.push(found);
            }
        }
        if let Some(model) = slot_get(&self.embedding) {
            let vectors = self.embeddings(model.as_ref(), statutes)?;
            for i in 0..statutes.len() {
                for j in (i + 1)..statutes.len() {
                    if matched.contains(&(i, j)) {
                        continue;
                    }
                    if let Some(found) =
                        self.semantic_match(&statutes[i], &statutes[j], &vectors[i], &vectors[j])
                    {
                        duplicates.push(found);
                    }
                }
            }
        }
        Ok(duplicates)
    }

    /// Compare two statutes for similarity.
    ///
    /// * [`DuplicateType::Exact`]: the statutes are identical apart from
    ///   their ids and version numbers (equal canonical digests).
    /// * [`DuplicateType::NearExact`]: the resemblance of their bodies
    ///   (shingle Jaccard coefficient, [`dedup`]; titles are not part of the
    ///   body) is at least [`NEAR_EXACT_RESEMBLANCE`] and the threshold.
    /// * [`DuplicateType::Partial`]: the resemblance is at least the
    ///   threshold.
    /// * [`DuplicateType::Semantic`]: only with an embedding model, when the
    ///   cosine similarity of the texts' embeddings is at least the
    ///   threshold.
    ///
    /// # Errors
    ///
    /// The embedding model's failures.
    pub fn compare_statutes(
        &self,
        statute1: &StatuteEntry,
        statute2: &StatuteEntry,
    ) -> AiResult<Option<DuplicateMatch>> {
        let a = dedup::body_shingles(statute1);
        let b = dedup::body_shingles(statute2);
        let (da, db) = (content_digest(statute1), content_digest(statute2));
        if let Some(found) = self.lexical_match((statute1, &a, &da), (statute2, &b, &db)) {
            return Ok(Some(found));
        }
        let Some(model) = slot_get(&self.embedding) else {
            return Ok(None);
        };
        let pair = [statute1.clone(), statute2.clone()];
        let vectors = self.embeddings(model.as_ref(), &pair)?;
        Ok(self.semantic_match(statute1, statute2, &vectors[0], &vectors[1]))
    }

    fn lexical_match(
        &self,
        (statute1, a, digest1): (&StatuteEntry, &BTreeSet<u64>, &Option<ContentDigest>),
        (statute2, b, digest2): (&StatuteEntry, &BTreeSet<u64>, &Option<ContentDigest>),
    ) -> Option<DuplicateMatch> {
        let id1 = &statute1.statute.id;
        let id2 = &statute2.statute.id;
        if digest1.is_some() && digest1 == digest2 {
            return Some(
                DuplicateMatch::new(id1, id2, 1.0, DuplicateType::Exact).with_reasoning(
                    "identical statutes apart from id and version (equal canonical digests)",
                ),
            );
        }
        let resemblance = dedup::resemblance(a, b);
        if resemblance < self.threshold() {
            return None;
        }
        let duplicate_type = if resemblance >= NEAR_EXACT_RESEMBLANCE {
            DuplicateType::NearExact
        } else {
            DuplicateType::Partial
        };
        Some(
            DuplicateMatch::new(id1, id2, resemblance as f32, duplicate_type).with_reasoning(
                format!(
                    "resemblance of the statute bodies (Jaccard coefficient of {}-word shingles): {resemblance:.3}",
                    dedup::SHINGLE_WORDS
                ),
            ),
        )
    }

    fn embeddings(
        &self,
        model: &dyn EmbeddingModel,
        statutes: &[StatuteEntry],
    ) -> AiResult<Vec<Vec<f32>>> {
        let texts: Vec<String> = statutes.iter().map(full_text).collect();
        let mut vectors = Vec::with_capacity(texts.len());
        for chunk in texts.chunks(crate::model_provider::MAX_EMBEDDING_BATCH) {
            vectors.extend(model.embed(chunk)?);
        }
        if vectors.len() != texts.len() {
            return Err(AiError::ProcessingFailed(format!(
                "{} embeddings for {} statutes",
                vectors.len(),
                texts.len()
            )));
        }
        Ok(vectors)
    }

    fn semantic_match(
        &self,
        statute1: &StatuteEntry,
        statute2: &StatuteEntry,
        a: &[f32],
        b: &[f32],
    ) -> Option<DuplicateMatch> {
        let cosine = cosine(a, b)?;
        (cosine >= self.threshold()).then(|| {
            DuplicateMatch::new(
                &statute1.statute.id,
                &statute2.statute.id,
                cosine as f32,
                DuplicateType::Semantic,
            )
            .with_reasoning(format!(
                "cosine similarity of the text embeddings: {cosine:.3}"
            ))
        })
    }
}

type ContentDigest = legalis_crypto::hash::Digest<32>;

/// The canonical digest of the entry's statute with id and version blanked
/// (`None` for a statute without a canonical form, which then never counts
/// as an exact duplicate).
fn content_digest(entry: &StatuteEntry) -> Option<ContentDigest> {
    let mut statute = entry.statute.clone();
    statute.id.clear();
    statute.version = 0;
    legalis_core::digest::statute_digest(&statute).ok()
}

/// The cosine of two vectors; `None` for different lengths or a zero vector.
fn cosine(a: &[f32], b: &[f32]) -> Option<f64> {
    if a.len() != b.len() || a.is_empty() {
        return None;
    }
    let dot: f64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| f64::from(*x) * f64::from(*y))
        .sum();
    let norm_a: f64 = a.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
    let norm_b: f64 = b.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
    if norm_a == 0.0 || norm_b == 0.0 {
        return None;
    }
    Some(dot / (norm_a * norm_b))
}

// ============================================================================
// Statute Recommendations
// ============================================================================

/// Recommendation reason
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum RecommendationReason {
    SimilarContent,
    RelatedJurisdiction,
    CommonTags,
    CitationNetwork,
    UserHistory,
}

/// Statute recommendation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatuteRecommendation {
    pub statute_id: String,
    pub score: f32,
    pub reasons: Vec<RecommendationReason>,
    pub explanation: String,
}

impl StatuteRecommendation {
    pub fn new(statute_id: impl Into<String>, score: f32) -> Self {
        Self {
            statute_id: statute_id.into(),
            score,
            reasons: Vec::new(),
            explanation: String::new(),
        }
    }

    pub fn add_reason(mut self, reason: RecommendationReason) -> Self {
        self.reasons.push(reason);
        self
    }

    pub fn with_explanation(mut self, explanation: impl Into<String>) -> Self {
        self.explanation = explanation.into();
        self
    }
}

/// Recommendation engine
pub struct RecommendationEngine {
    #[allow(dead_code)]
    config: AiConfig,
}

impl RecommendationEngine {
    pub fn new(config: AiConfig) -> Self {
        Self { config }
    }

    /// Get recommendations based on a statute
    pub fn recommend_similar(
        &self,
        target: &StatuteEntry,
        candidates: &[StatuteEntry],
        max_results: usize,
    ) -> AiResult<Vec<StatuteRecommendation>> {
        let mut recommendations = Vec::new();

        for candidate in candidates {
            if candidate.statute.id == target.statute.id {
                continue;
            }

            let mut score = 0.0;
            let mut reasons = Vec::new();

            // Check jurisdiction similarity
            if candidate.jurisdiction == target.jurisdiction {
                score += 0.3;
                reasons.push(RecommendationReason::RelatedJurisdiction);
            }

            // Check tag overlap
            let common_tags: Vec<_> = candidate
                .tags
                .iter()
                .filter(|t| target.tags.contains(t))
                .collect();

            if !common_tags.is_empty() {
                score += 0.4 * (common_tags.len() as f32 / target.tags.len().max(1) as f32);
                reasons.push(RecommendationReason::CommonTags);
            }

            // Check title similarity
            let title_sim =
                self.calculate_similarity(&target.statute.title, &candidate.statute.title);
            score += 0.3 * title_sim;
            if title_sim > 0.3 {
                reasons.push(RecommendationReason::SimilarContent);
            }

            if score > 0.1 {
                recommendations.push(
                    StatuteRecommendation::new(&candidate.statute.id, score).with_explanation(
                        format!("Recommended based on {} factors", reasons.len()),
                    ),
                );
                for reason in reasons {
                    let last_idx = recommendations.len() - 1;
                    recommendations[last_idx] =
                        recommendations[last_idx].clone().add_reason(reason);
                }
            }
        }

        // Sort by score descending
        recommendations.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        recommendations.truncate(max_results);

        Ok(recommendations)
    }

    fn calculate_similarity(&self, text1: &str, text2: &str) -> f32 {
        let text1_lower = text1.to_lowercase();
        let text2_lower = text2.to_lowercase();

        let words1: std::collections::HashSet<_> = text1_lower.split_whitespace().collect();
        let words2: std::collections::HashSet<_> = text2_lower.split_whitespace().collect();

        let intersection = words1.intersection(&words2).count();
        let union = words1.union(&words2).count();

        if union == 0 {
            0.0
        } else {
            intersection as f32 / union as f32
        }
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{Effect, EffectType, Statute};

    fn create_test_statute(id: &str, title: &str) -> StatuteEntry {
        let effect = Effect::new(EffectType::Grant, "Test effect");
        let statute = Statute::new(id, title, effect);
        StatuteEntry::new(statute, "US")
    }

    #[test]
    fn test_ai_config_default() {
        let config = AiConfig::default();
        assert_eq!(config.temperature, 0.7);
        assert_eq!(config.max_tokens, 500);
        assert!(config.cache_enabled);
    }

    #[test]
    fn test_summary_length_variants() {
        assert!(matches!(SummaryLength::Brief, SummaryLength::Brief));
        assert!(matches!(SummaryLength::Standard, SummaryLength::Standard));
        assert!(matches!(SummaryLength::Detailed, SummaryLength::Detailed));
        assert!(matches!(
            SummaryLength::Comprehensive,
            SummaryLength::Comprehensive
        ));
    }

    #[test]
    fn test_statute_summary_builder() {
        let summary = StatuteSummary::new("STAT1", "Test summary", SummaryLength::Brief)
            .with_key_points(vec!["Point 1".to_string(), "Point 2".to_string()])
            .with_confidence(0.95)
            .with_model("gpt-4");

        assert_eq!(summary.statute_id, "STAT1");
        assert_eq!(summary.summary, "Test summary");
        assert_eq!(summary.key_points.len(), 2);
        assert_eq!(summary.confidence, 0.95);
        assert_eq!(summary.model_used, "gpt-4");
    }

    #[test]
    fn test_summarization_brief() {
        let statute = create_test_statute("TAX001", "Income Tax Act");
        let mut engine = SummarizationEngine::new(AiConfig::default());

        let summary = engine.summarize(&statute, SummaryLength::Brief).unwrap();
        assert_eq!(summary.statute_id, "TAX001");
        assert!(!summary.summary.is_empty());
        assert_eq!(summary.length, SummaryLength::Brief);
    }

    #[test]
    fn test_summarization_cache() {
        let statute = create_test_statute("TAX001", "Income Tax Act");
        let mut engine = SummarizationEngine::new(AiConfig::default());

        // First call
        let summary1 = engine.summarize(&statute, SummaryLength::Standard).unwrap();

        // Second call should use cache
        let summary2 = engine.summarize(&statute, SummaryLength::Standard).unwrap();

        assert_eq!(summary1.summary, summary2.summary);

        // Clear cache
        engine.clear_cache();
    }

    #[test]
    fn test_tag_confidence() {
        let conf_high = TagConfidence::new(0.9);
        assert!(conf_high.is_high());
        assert!(!conf_high.is_medium());
        assert!(!conf_high.is_low());

        let conf_medium = TagConfidence::new(0.6);
        assert!(!conf_medium.is_high());
        assert!(conf_medium.is_medium());
        assert!(!conf_medium.is_low());

        let conf_low = TagConfidence::new(0.3);
        assert!(!conf_low.is_high());
        assert!(!conf_low.is_medium());
        assert!(conf_low.is_low());
    }

    #[test]
    fn test_suggested_tag() {
        let tag = SuggestedTag::new("taxation", 0.9).with_reasoning("Contains tax-related content");

        assert_eq!(tag.tag, "taxation");
        assert_eq!(tag.confidence.0, 0.9);
        assert_eq!(tag.reasoning, "Contains tax-related content");
    }

    fn tagged(id: &str, title: &str, tags: &[&str]) -> StatuteEntry {
        let mut entry = create_test_statute(id, title);
        entry.tags = tags.iter().map(|t| t.to_string()).collect();
        entry
    }

    #[test]
    fn test_tag_classifier() {
        let training = vec![
            tagged("T1", "Income Tax Act", &["taxation"]),
            tagged("T2", "Corporate Tax Reform", &["taxation"]),
            tagged("E1", "Education Standards Act", &["education"]),
            tagged("E2", "School Education Funding", &["education"]),
        ];
        let statute = create_test_statute("TAX001", "Income Tax Reform Act");
        let untrained = TagClassifier::new(AiConfig::default());
        assert!(matches!(
            untrained.suggest_tags(&statute),
            Err(AiError::InsufficientData(_))
        ));
        let classifier = TagClassifier::new(AiConfig::default())
            .with_training_set(&training)
            .unwrap();
        let tags = classifier.suggest_tags(&statute).unwrap();
        assert!(tags.iter().any(|t| t.tag == "taxation"));
        assert!(!tags.iter().any(|t| t.tag == "education"));
        // Metadata tags are facts with confidence 1.
        assert!(tags.iter().any(|t| t.tag == "US" && t.confidence.0 == 1.0));
    }

    #[test]
    fn test_tag_classification() {
        let training = vec![
            tagged("T1", "Income Tax Act", &["taxation"]),
            tagged("E1", "Education Standards Act", &["education"]),
            tagged("E2", "Higher Education Act", &["education"]),
        ];
        let statute = create_test_statute("EDU001", "Education Standards Act");
        let classifier = TagClassifier::new(AiConfig::default())
            .with_training_set(&training)
            .unwrap();
        let categories = classifier.classify(&statute).unwrap();
        assert!(categories.contains(&"education".to_string()));
        assert!(!categories.contains(&"taxation".to_string()));
    }

    #[test]
    fn test_query_expansion() {
        let mut thesaurus = thesaurus::Thesaurus::new();
        thesaurus.add_concept(
            thesaurus::SkosConcept::new("ex:statute", "statute").with_alt_labels(["law", "act"]),
        );
        let expander = QueryExpander::new(AiConfig::default()).with_thesaurus(thesaurus);
        let expanded = expander.expand("tax statute").unwrap();

        assert_eq!(expanded.original_query, "tax statute");
        assert_eq!(expanded.expanded_terms, vec!["law", "act"]);
        assert!(
            QueryExpander::new(AiConfig::default())
                .expand("tax statute")
                .unwrap()
                .expanded_terms
                .is_empty()
        );
    }

    #[test]
    fn test_query_expansion_synonyms() {
        let mut thesaurus = thesaurus::Thesaurus::new();
        thesaurus.add_concept(
            thesaurus::SkosConcept::new("ex:regulation", "regulation")
                .with_alt_labels(["rule", "ordinance"]),
        );
        let expander = QueryExpander::new(AiConfig::default()).with_thesaurus(thesaurus);
        let expanded = expander.expand("regulation").unwrap();

        // Should include synonyms for "regulation"
        let all_terms = expanded.all_terms();
        assert!(all_terms.len() > 1);
        assert_eq!(
            expanded.synonyms.get("regulation"),
            Some(&vec!["rule".to_string(), "ordinance".to_string()])
        );
    }

    #[test]
    fn test_expanded_query_all_terms() {
        let mut query = ExpandedQuery::new("test");
        query.expanded_terms.push("expanded1".to_string());
        query.related_concepts.push("concept1".to_string());
        query
            .synonyms
            .insert("test".to_string(), vec!["synonym1".to_string()]);

        let all_terms = query.all_terms();
        assert!(all_terms.len() >= 4);
    }

    #[test]
    fn test_duplicate_match_builder() {
        let dup = DuplicateMatch::new("STAT1", "STAT2", 0.95, DuplicateType::NearExact)
            .with_reasoning("Very similar titles");

        assert_eq!(dup.statute_id_1, "STAT1");
        assert_eq!(dup.statute_id_2, "STAT2");
        assert_eq!(dup.similarity_score, 0.95);
        assert_eq!(dup.duplicate_type, DuplicateType::NearExact);
    }

    #[test]
    fn test_duplicate_detector_exact() {
        let statute1 = create_test_statute("TAX001", "Income Tax Act");
        let statute2 = create_test_statute("TAX001", "Income Tax Act");

        let detector = DuplicateDetector::new(AiConfig::default());
        let result = detector.compare_statutes(&statute1, &statute2).unwrap();

        assert!(result.is_some());
        let dup = result.unwrap();
        assert_eq!(dup.duplicate_type, DuplicateType::Exact);
    }

    #[test]
    fn test_duplicate_detector_similar() {
        let statute1 = create_test_statute("TAX001", "Income Tax Reform Act");
        let statute2 = create_test_statute("TAX002", "Income Tax Reform Act");

        let detector = DuplicateDetector::new(AiConfig::default());
        let result = detector.compare_statutes(&statute1, &statute2).unwrap();

        assert!(result.is_some());
    }

    #[test]
    fn test_duplicate_detector_batch() {
        let statutes = vec![
            create_test_statute("S1", "Test Statute One"),
            create_test_statute("S2", "Test Statute One"),
            create_test_statute("S3", "Different Statute"),
        ];

        let detector = DuplicateDetector::new(AiConfig::default()).with_threshold(0.7);
        let duplicates = detector.detect_duplicates(&statutes).unwrap();

        assert!(!duplicates.is_empty());
    }

    #[test]
    fn test_duplicate_type_variants() {
        assert!(matches!(DuplicateType::Exact, DuplicateType::Exact));
        assert!(matches!(DuplicateType::NearExact, DuplicateType::NearExact));
        assert!(matches!(DuplicateType::Semantic, DuplicateType::Semantic));
        assert!(matches!(DuplicateType::Partial, DuplicateType::Partial));
    }

    #[test]
    fn test_recommendation_builder() {
        let rec = StatuteRecommendation::new("STAT1", 0.85)
            .add_reason(RecommendationReason::SimilarContent)
            .add_reason(RecommendationReason::CommonTags)
            .with_explanation("Highly relevant");

        assert_eq!(rec.statute_id, "STAT1");
        assert_eq!(rec.score, 0.85);
        assert_eq!(rec.reasons.len(), 2);
        assert_eq!(rec.explanation, "Highly relevant");
    }

    #[test]
    fn test_recommendation_engine() {
        let target = create_test_statute("TAX001", "Income Tax Act");
        let mut target_with_tags = target.clone();
        target_with_tags.tags.push("taxation".to_string());

        let candidates = vec![
            {
                let mut s = create_test_statute("TAX002", "Corporate Tax Act");
                s.tags.push("taxation".to_string());
                s
            },
            create_test_statute("EDU001", "Education Standards Act"),
        ];

        let engine = RecommendationEngine::new(AiConfig::default());
        let recommendations = engine
            .recommend_similar(&target_with_tags, &candidates, 5)
            .unwrap();

        assert!(!recommendations.is_empty());
        // TAX002 should rank higher than EDU001
        if recommendations.len() >= 2 {
            assert!(recommendations[0].score >= recommendations[1].score);
        }
    }

    #[test]
    fn test_recommendation_reason_variants() {
        assert!(matches!(
            RecommendationReason::SimilarContent,
            RecommendationReason::SimilarContent
        ));
        assert!(matches!(
            RecommendationReason::CommonTags,
            RecommendationReason::CommonTags
        ));
        assert!(matches!(
            RecommendationReason::RelatedJurisdiction,
            RecommendationReason::RelatedJurisdiction
        ));
    }

    #[test]
    fn test_ai_provider_variants() {
        let openai = AiProvider::OpenAI {
            api_key: "test".to_string(),
            model: "gpt-4".to_string(),
        };
        assert!(matches!(openai, AiProvider::OpenAI { .. }));

        let mock = AiProvider::Mock;
        assert!(matches!(mock, AiProvider::Mock));
        assert!(
            !format!("{openai:?}").contains("test"),
            "key in Debug output"
        );
    }
}

#[cfg(test)]
mod tests_engines;
