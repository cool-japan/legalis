use super::*;
use crate::error::{ServiceError, ServiceResult};
use crate::sync_util::lock;
use crate::vector_search::{Embedding, EmbeddingGenerator, HnswIndex, StatuteEmbedding};
use std::collections::{BTreeMap, VecDeque};

/// Facet type for search aggregations.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FacetType {
    /// Status facet
    Status,
    /// Jurisdiction facet
    Jurisdiction,
    /// Tags facet
    Tags,
    /// Year (from effective date)
    Year,
    /// Month (from effective date)
    Month,
    /// Custom facet
    Custom(String),
}

/// Facet value with count.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FacetValue {
    /// Value of the facet
    pub value: String,
    /// Count of items with this value
    pub count: usize,
}

/// Facet result for a specific facet type.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FacetResult {
    /// Facet type
    pub facet_type: FacetType,
    /// Values with their counts
    pub values: Vec<FacetValue>,
    /// Total number of unique values
    pub total_values: usize,
}

impl FacetResult {
    /// Gets top N values by count.
    pub fn top_values(&self, n: usize) -> Vec<&FacetValue> {
        let mut sorted: Vec<_> = self.values.iter().collect();
        sorted.sort_by_key(|b| std::cmp::Reverse(b.count));
        sorted.into_iter().take(n).collect()
    }

    /// Finds a specific value.
    pub fn find_value(&self, value: &str) -> Option<&FacetValue> {
        self.values.iter().find(|v| v.value == value)
    }
}

/// Faceted search results.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FacetedSearchResult {
    /// Matching statute IDs
    pub statute_ids: Vec<String>,
    /// Facet results
    pub facets: Vec<FacetResult>,
    /// Total matches
    pub total_matches: usize,
}

/// Search suggestion.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchSuggestion {
    /// Suggested text
    pub text: String,
    /// Suggestion type
    pub suggestion_type: SuggestionType,
    /// Relevance score
    pub score: f64,
}

/// Type of search suggestion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SuggestionType {
    /// Statute ID
    StatuteId,
    /// Statute title
    Title,
    /// Tag
    Tag,
    /// Jurisdiction
    Jurisdiction,
    /// General term
    Term,
}

/// Autocomplete provider.
#[derive(Debug)]
pub struct AutocompleteProvider {
    /// Index of statute IDs
    statute_ids: Vec<String>,
    /// Index of titles
    titles: Vec<String>,
    /// Index of tags
    tags: Vec<String>,
    /// Index of jurisdictions
    jurisdictions: Vec<String>,
}

impl AutocompleteProvider {
    /// Creates a new autocomplete provider.
    pub fn new() -> Self {
        Self {
            statute_ids: Vec::new(),
            titles: Vec::new(),
            tags: Vec::new(),
            jurisdictions: Vec::new(),
        }
    }

    /// Indexes a statute for autocomplete.
    pub fn index_statute(&mut self, entry: &StatuteEntry) {
        // Index statute ID
        if !self.statute_ids.contains(&entry.statute.id) {
            self.statute_ids.push(entry.statute.id.clone());
        }

        // Index title
        let title = entry.statute.title.clone();
        if !self.titles.contains(&title) {
            self.titles.push(title);
        }

        // Index tags
        for tag in &entry.tags {
            if !self.tags.contains(tag) {
                self.tags.push(tag.clone());
            }
        }

        // Index jurisdiction
        if !self.jurisdictions.contains(&entry.jurisdiction) {
            self.jurisdictions.push(entry.jurisdiction.clone());
        }
    }

    /// Gets suggestions for a query.
    pub fn suggest(&self, query: &str, max_results: usize) -> Vec<SearchSuggestion> {
        let query_lower = query.to_lowercase();
        let mut suggestions = Vec::new();

        // Search statute IDs
        for id in &self.statute_ids {
            if id.to_lowercase().contains(&query_lower) {
                suggestions.push(SearchSuggestion {
                    text: id.clone(),
                    suggestion_type: SuggestionType::StatuteId,
                    score: Self::calculate_score(&query_lower, &id.to_lowercase()),
                });
            }
        }

        // Search titles
        for title in &self.titles {
            if title.to_lowercase().contains(&query_lower) {
                suggestions.push(SearchSuggestion {
                    text: title.clone(),
                    suggestion_type: SuggestionType::Title,
                    score: Self::calculate_score(&query_lower, &title.to_lowercase()),
                });
            }
        }

        // Search tags
        for tag in &self.tags {
            if tag.to_lowercase().contains(&query_lower) {
                suggestions.push(SearchSuggestion {
                    text: tag.clone(),
                    suggestion_type: SuggestionType::Tag,
                    score: Self::calculate_score(&query_lower, &tag.to_lowercase()),
                });
            }
        }

        // Search jurisdictions
        for jurisdiction in &self.jurisdictions {
            if jurisdiction.to_lowercase().contains(&query_lower) {
                suggestions.push(SearchSuggestion {
                    text: jurisdiction.clone(),
                    suggestion_type: SuggestionType::Jurisdiction,
                    score: Self::calculate_score(&query_lower, &jurisdiction.to_lowercase()),
                });
            }
        }

        // Sort by score (descending)
        suggestions.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        suggestions.truncate(max_results);
        suggestions
    }

    /// Calculates relevance score.
    fn calculate_score(query: &str, text: &str) -> f64 {
        // Exact match gets highest score
        if query == text {
            return 1.0;
        }

        // Prefix match gets high score
        if text.starts_with(query) {
            return 0.9;
        }

        // Contains match gets medium score
        if text.contains(query) {
            return 0.7;
        }

        // Fuzzy match gets lower score
        0.5
    }
}

impl Default for AutocompleteProvider {
    fn default() -> Self {
        Self::new()
    }
}

/// Saved search.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedSearch {
    /// Search ID
    pub search_id: Uuid,
    /// Search name
    pub name: String,
    /// Search query
    pub query: SearchQuery,
    /// Owner user ID
    pub owner: String,
    /// Alert enabled
    pub alert_enabled: bool,
    /// Alert frequency in seconds
    pub alert_frequency_seconds: Option<i64>,
    /// Last executed
    pub last_executed: Option<DateTime<Utc>>,
    /// Last result count
    pub last_result_count: Option<usize>,
    /// Created timestamp
    pub created_at: DateTime<Utc>,
}

impl SavedSearch {
    /// Creates a new saved search.
    pub fn new(name: impl Into<String>, query: SearchQuery, owner: impl Into<String>) -> Self {
        Self {
            search_id: Uuid::new_v4(),
            name: name.into(),
            query,
            owner: owner.into(),
            alert_enabled: false,
            alert_frequency_seconds: None,
            last_executed: None,
            last_result_count: None,
            created_at: Utc::now(),
        }
    }

    /// Enables alerts with frequency.
    pub fn with_alert(mut self, frequency_seconds: i64) -> Self {
        self.alert_enabled = true;
        self.alert_frequency_seconds = Some(frequency_seconds);
        self
    }

    /// Checks if alert should be triggered.
    pub fn should_trigger_alert(&self) -> bool {
        if !self.alert_enabled {
            return false;
        }

        if let Some(freq) = self.alert_frequency_seconds {
            if let Some(last_exec) = self.last_executed {
                let elapsed = Utc::now() - last_exec;
                return elapsed.num_seconds() >= freq;
            }
            // Never executed, should trigger
            return true;
        }

        false
    }

    /// Updates execution info.
    pub fn update_execution(&mut self, result_count: usize) {
        self.last_executed = Some(Utc::now());
        self.last_result_count = Some(result_count);
    }
}

/// Search analytics tracker.
#[derive(Debug)]
pub struct SearchAnalytics {
    /// Query frequency tracking
    query_counts: HashMap<String, usize>,
    /// The latest searches (query, time, number of results), oldest first
    recent_searches: VecDeque<(String, DateTime<Utc>, usize)>,
    /// Number of searches recorded
    total: usize,
    /// Results over all searches recorded
    total_results: u128,
    /// Max recent searches to track
    max_recent: usize,
}

impl SearchAnalytics {
    /// Creates a new search analytics tracker.
    pub fn new() -> Self {
        Self {
            query_counts: HashMap::new(),
            recent_searches: VecDeque::new(),
            total: 0,
            total_results: 0,
            max_recent: 1000,
        }
    }

    /// Records a search.
    pub fn record_search(&mut self, query: &str, result_count: usize) {
        // Track query frequency
        *self.query_counts.entry(query.to_string()).or_insert(0) += 1;

        // Track recent searches
        self.recent_searches
            .push_back((query.to_string(), Utc::now(), result_count));
        while self.recent_searches.len() > self.max_recent {
            self.recent_searches.pop_front();
        }

        // Track result counts
        self.total = self.total.saturating_add(1);
        self.total_results = self.total_results.saturating_add(result_count as u128);
    }

    /// Gets most popular queries.
    pub fn top_queries(&self, n: usize) -> Vec<(String, usize)> {
        let mut queries: Vec<_> = self
            .query_counts
            .iter()
            .map(|(q, c)| (q.clone(), *c))
            .collect();
        queries.sort_by_key(|b| std::cmp::Reverse(b.1));
        queries.into_iter().take(n).collect()
    }

    /// Gets average result count over all searches recorded.
    pub fn average_result_count(&self) -> f64 {
        if self.total == 0 {
            return 0.0;
        }
        self.total_results as f64 / self.total as f64
    }

    /// Gets the queries without results among the latest 1000 searches.
    pub fn zero_result_queries(&self) -> Vec<String> {
        self.recent_searches
            .iter()
            .filter(|(_, _, results)| *results == 0)
            .map(|(query, _, _)| query.clone())
            .collect()
    }

    /// Gets total searches recorded.
    pub fn total_searches(&self) -> usize {
        self.total
    }

    /// Gets how many of the latest 1000 searches were in a time range.
    pub fn searches_in_range(&self, start: DateTime<Utc>, end: DateTime<Utc>) -> usize {
        self.recent_searches
            .iter()
            .filter(|(_, ts, _)| ts >= &start && ts <= &end)
            .count()
    }
}

impl Default for SearchAnalytics {
    fn default() -> Self {
        Self::new()
    }
}

/// Semantic search over statute embeddings.
///
/// An [`EmbeddingGenerator`] (an embedding API, a local server or a model of
/// the caller) turns statutes and queries into vectors, which an
/// [`HnswIndex`] compares by cosine similarity. Without a generator,
/// [`SemanticSearch::try_search`] reports that none is configured.
#[derive(Debug)]
pub struct SemanticSearch {
    /// Enabled flag
    enabled: bool,
    /// Embedding dimension
    dimension: usize,
    state: Mutex<SemanticState>,
}

#[derive(Debug, Default)]
struct SemanticState {
    generator: Option<EmbeddingGenerator>,
    embeddings: BTreeMap<String, StatuteEmbedding>,
    index: HnswIndex,
}

impl SemanticSearch {
    /// Creates a new semantic search engine for vectors of `dimension`
    /// values; it needs a generator before it can search.
    pub fn new(dimension: usize) -> Self {
        Self {
            enabled: false,
            dimension,
            state: Mutex::new(SemanticState::default()),
        }
    }

    /// Uses `generator` to embed statutes and queries, and enables search.
    #[must_use]
    pub fn with_generator(mut self, generator: EmbeddingGenerator) -> Self {
        lock(&self.state).generator = Some(generator);
        self.enabled = true;
        self
    }

    /// Enables semantic search.
    pub fn enable(&mut self) {
        self.enabled = true;
    }

    /// Checks if enabled.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Gets embedding dimension.
    pub fn dimension(&self) -> usize {
        self.dimension
    }

    fn not_configured(&self) -> ServiceError {
        ServiceError::not_configured(if self.enabled {
            "an embedding generator for semantic search"
        } else {
            "semantic search (not enabled)"
        })
    }

    fn check(&self, embedding: &Embedding) -> ServiceResult<()> {
        if embedding.dimensions == self.dimension {
            Ok(())
        } else {
            Err(ServiceError::invalid(format!(
                "the model gives {} dimensions, this search holds {}",
                embedding.dimensions, self.dimension
            )))
        }
    }

    /// Embeds and indexes `entries`, replacing the statutes indexed before
    /// under the same id. Returns how many were indexed.
    ///
    /// # Errors
    ///
    /// Not configured without a generator; the errors of
    /// [`EmbeddingGenerator::embed_entries`]; vectors of another dimension.
    /// Nothing is indexed on error.
    pub fn index_entries(&self, entries: &[StatuteEntry]) -> ServiceResult<usize> {
        let mut state = lock(&self.state);
        let generator = state.generator.as_ref().filter(|_| self.enabled);
        let generator = generator.ok_or_else(|| self.not_configured())?;
        let embeddings = generator.embed_entries(entries)?;
        let mut checked = HnswIndex::new();
        for embedding in &embeddings {
            self.check(&embedding.embedding)?;
            checked.try_add(embedding.clone())?;
        }
        let count = embeddings.len();
        let mut replaced = false;
        for embedding in embeddings {
            let old = state
                .embeddings
                .insert(embedding.statute_id.clone(), embedding.clone());
            replaced |= old.is_some();
            if !replaced {
                state.index.try_add(embedding)?;
            }
        }
        if replaced {
            // The graph has no removal: build it again from the current set.
            let mut index = HnswIndex::new();
            for embedding in state.embeddings.values() {
                index.try_add(embedding.clone())?;
            }
            state.index = index;
        }
        Ok(count)
    }

    /// The `top_k` indexed statutes most similar to `query`, with their cosine
    /// similarity, most similar first (approximate, see [`HnswIndex`]).
    ///
    /// # Errors
    ///
    /// Not configured when disabled or without a generator; the errors of
    /// [`EmbeddingGenerator::embed_texts`]; a query vector of another
    /// dimension.
    pub fn try_search(&self, query: &str, top_k: usize) -> ServiceResult<Vec<(String, f64)>> {
        let state = lock(&self.state);
        let generator = state.generator.as_ref().filter(|_| self.enabled);
        let generator = generator.ok_or_else(|| self.not_configured())?;
        if state.index.is_empty() {
            return Ok(Vec::new());
        }
        let vector = generator
            .embed_texts(&[query.to_string()])?
            .pop()
            .ok_or_else(|| ServiceError::Internal("no embedding for the query".into()))?;
        self.check(&vector)?;
        Ok(state
            .index
            .try_search(&vector, top_k)?
            .into_iter()
            .map(|hit| (hit.statute_id, f64::from(hit.similarity)))
            .collect())
    }

    /// As [`SemanticSearch::try_search`], with every error turned into an
    /// empty result.
    #[deprecated(since = "0.1.7", note = "use SemanticSearch::try_search")]
    pub fn search(&self, query: &str, top_k: usize) -> Vec<(String, f64)> {
        self.try_search(query, top_k).unwrap_or_default()
    }
}

impl Default for SemanticSearch {
    fn default() -> Self {
        Self::new(384) // Default BERT dimension
    }
}

#[cfg(test)]
mod tests;
