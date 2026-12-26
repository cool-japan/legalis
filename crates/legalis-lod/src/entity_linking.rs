//! Entity linking for legal knowledge graphs.
//!
//! This module provides functionality for linking entity mentions in text
//! to entities in a knowledge graph by their names, and an interface for a
//! language model that chooses between candidates ([`EntityDisambiguator`]).
//! This crate contains no model.

use crate::{LodError, LodResult, RdfValue, Triple};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::sync::Arc;

mod command;

pub use command::CommandDisambiguator;

/// An entity mention in text.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityMention {
    /// The text of the mention
    pub text: String,
    /// Start position in the source text
    pub start: usize,
    /// End position in the source text
    pub end: usize,
    /// Optional entity type hint
    pub entity_type: Option<String>,
}

/// A candidate entity for linking.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityCandidate {
    /// Entity URI in the knowledge graph
    pub uri: String,
    /// Entity label/name
    pub label: String,
    /// Entity type
    pub entity_type: Option<String>,
    /// Similarity score to the mention (0.0 to 1.0)
    pub similarity: f64,
    /// Context information
    pub context: Option<String>,
}

/// A linked entity (mention resolved to KB entity).
#[derive(Debug, Clone, PartialEq)]
pub struct LinkedEntity {
    /// The original mention
    pub mention: EntityMention,
    /// The linked entity
    pub entity: EntityCandidate,
    /// Confidence score (0.0 to 1.0)
    pub confidence: f64,
    /// Method used for linking
    pub method: LinkingMethod,
}

/// Method used for entity linking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkingMethod {
    /// Exact string match
    ExactMatch,
    /// Fuzzy string matching
    FuzzyMatch,
    /// Context-based disambiguation
    ContextBased,
    /// LLM-based linking
    LLMBased,
    /// Hybrid approach
    Hybrid,
}

/// Entity linker using multiple strategies.
pub struct EntityLinker {
    /// Knowledge graph entities
    entities: HashMap<String, EntityCandidate>,
    /// Alias/alternative names index
    aliases: HashMap<String, Vec<String>>,
    /// Minimum confidence threshold
    confidence_threshold: f64,
}

impl Default for EntityLinker {
    fn default() -> Self {
        Self::new()
    }
}

impl EntityLinker {
    /// Creates a new entity linker.
    pub fn new() -> Self {
        Self {
            entities: HashMap::new(),
            aliases: HashMap::new(),
            confidence_threshold: 0.5,
        }
    }

    /// Sets the confidence threshold: mentions that can only be linked with
    /// a lower confidence are not linked.
    pub fn with_threshold(mut self, threshold: f64) -> Self {
        self.confidence_threshold = threshold;
        self
    }

    /// Adds an entity to the knowledge base.
    pub fn add_entity(&mut self, entity: EntityCandidate) {
        self.entities.insert(entity.uri.clone(), entity);
    }

    /// Adds an alias for an entity.
    pub fn add_alias(&mut self, alias: impl Into<String>, entity_uri: impl Into<String>) {
        self.aliases
            .entry(alias.into())
            .or_default()
            .push(entity_uri.into());
    }

    /// Indexes entities from RDF triples.
    pub fn index_from_triples(&mut self, triples: &[Triple]) {
        for triple in triples {
            // Index entities with labels
            if (triple.predicate == "rdfs:label" || triple.predicate == "skos:prefLabel")
                && let RdfValue::Literal(ref label, _) = triple.object
            {
                let entity = EntityCandidate {
                    uri: triple.subject.clone(),
                    label: label.clone(),
                    entity_type: None,
                    similarity: 1.0,
                    context: None,
                };
                self.add_entity(entity);
                self.add_alias(label.clone(), triple.subject.clone());
            }

            // Index alternative labels
            if triple.predicate == "skos:altLabel"
                && let RdfValue::Literal(ref label, _) = triple.object
            {
                self.add_alias(label.clone(), triple.subject.clone());
            }
        }
    }

    /// Links entity mentions in text.
    pub fn link(&self, mentions: &[EntityMention]) -> Vec<LinkedEntity> {
        let mut linked = Vec::new();

        for mention in mentions {
            if let Some(entity) = self.link_mention(mention) {
                linked.push(entity);
            }
        }

        linked
    }

    fn link_mention(&self, mention: &EntityMention) -> Option<LinkedEntity> {
        self.match_mention(mention)
            .filter(|linked| linked.confidence >= self.confidence_threshold)
    }

    fn match_mention(&self, mention: &EntityMention) -> Option<LinkedEntity> {
        // Try exact match first
        if let Some(entity) = self.exact_match(mention) {
            return Some(LinkedEntity {
                mention: mention.clone(),
                entity,
                confidence: 0.95,
                method: LinkingMethod::ExactMatch,
            });
        }

        // Try fuzzy match
        if let Some((entity, similarity)) = self.fuzzy_match(mention) {
            return Some(LinkedEntity {
                mention: mention.clone(),
                entity,
                // Below an exact match by as much as the names differ.
                confidence: 0.95 * similarity,
                method: LinkingMethod::FuzzyMatch,
            });
        }

        None
    }

    fn exact_match(&self, mention: &EntityMention) -> Option<EntityCandidate> {
        // Look up in aliases
        if let Some(uris) = self.aliases.get(&mention.text)
            && let Some(uri) = uris.first()
        {
            return self.entities.get(uri).cloned();
        }

        // Direct entity lookup
        self.entities.get(&mention.text).cloned()
    }

    /// The entity whose name is most similar, with the similarity, among
    /// those that are numbered like the mention. Between equal ones the first
    /// name in alphabetical order decides.
    fn fuzzy_match(&self, mention: &EntityMention) -> Option<(EntityCandidate, f64)> {
        let wanted = mention.text.to_lowercase();
        let mut best: Option<(&str, &EntityCandidate, f64)> = None;
        for (alias, uris) in &self.aliases {
            // "Article 6" is not a misspelled "Article 5".
            if !crate::labels::same_numbers(&wanted, alias) {
                continue;
            }
            let similarity = self.string_similarity(&wanted, &alias.to_lowercase());
            if similarity <= 0.7 {
                continue;
            }
            let Some(entity) = uris.first().and_then(|uri| self.entities.get(uri)) else {
                continue;
            };
            let better = best.is_none_or(|(name, _, known)| {
                similarity > known || (similarity == known && alias.as_str() < name)
            });
            if better {
                best = Some((alias, entity, similarity));
            }
        }
        best.map(|(_, entity, similarity)| (entity.clone(), similarity))
    }

    fn string_similarity(&self, s1: &str, s2: &str) -> f64 {
        // Simple Jaccard similarity on character trigrams
        if s1 == s2 {
            return 1.0;
        }

        let set = |s| -> BTreeSet<String> { self.get_trigrams(s).into_iter().collect() };
        let (trigrams1, trigrams2) = (set(s1), set(s2));

        if trigrams1.is_empty() && trigrams2.is_empty() {
            return 1.0;
        }

        if trigrams1.is_empty() || trigrams2.is_empty() {
            return 0.0;
        }

        let intersection: usize = trigrams1.intersection(&trigrams2).count();
        let union = trigrams1.len() + trigrams2.len() - intersection;

        intersection as f64 / union as f64
    }

    fn get_trigrams(&self, s: &str) -> Vec<String> {
        let chars: Vec<char> = s.chars().collect();
        if chars.len() < 3 {
            return vec![s.to_string()];
        }

        chars
            .windows(3)
            .map(|w| w.iter().collect::<String>())
            .collect()
    }

    /// Gets entity statistics.
    pub fn stats(&self) -> EntityLinkerStats {
        EntityLinkerStats {
            total_entities: self.entities.len(),
            total_aliases: self.aliases.values().map(|v| v.len()).sum(),
        }
    }
}

/// Statistics about the entity linker.
#[derive(Debug, Clone)]
pub struct EntityLinkerStats {
    /// Total number of entities
    pub total_entities: usize,
    /// Total number of aliases
    pub total_aliases: usize,
}

/// What an [`EntityDisambiguator`] is asked: which candidate a mention means.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct DisambiguationRequest {
    /// The mention.
    pub mention: EntityMention,
    /// The text around the mention.
    pub context: String,
    /// The candidates, the most similar name first.
    pub candidates: Vec<EntityCandidate>,
}

/// The answer to a [`DisambiguationRequest`].
#[derive(Debug, Clone, PartialEq)]
pub struct EntityChoice {
    /// The URI of one of the candidates.
    pub uri: String,
    /// How sure the model is, from 0 to 1.
    pub confidence: f64,
}

/// A language model, or a service with one, that decides which entity a
/// mention means. [`CommandDisambiguator`] runs one as a program.
pub trait EntityDisambiguator: Send + Sync + UnwindSafe + RefUnwindSafe {
    /// Chooses a candidate, or none when no candidate is meant.
    ///
    /// # Errors
    ///
    /// Whatever keeps the model from answering.
    fn choose(&self, request: &DisambiguationRequest) -> LodResult<Option<EntityChoice>>;
}

/// Entity linking in which a language model chooses between the candidates
/// that a name-based [`EntityLinker`] knows.
pub struct LLMEntityLinker {
    /// The known entities
    base_linker: EntityLinker,
    /// Context window size
    context_window: usize,
    model: Option<Arc<dyn EntityDisambiguator>>,
}

/// How many candidates a model is given.
const MODEL_CANDIDATES: usize = 10;

impl LLMEntityLinker {
    /// Creates a linker without a model; see [`Self::with_model`].
    pub fn new(base_linker: EntityLinker) -> Self {
        Self {
            base_linker,
            context_window: 100,
            model: None,
        }
    }

    /// Sets the context window size: how many bytes of the text before and
    /// after a mention are given to the model.
    pub fn with_context_window(mut self, size: usize) -> Self {
        self.context_window = size;
        self
    }

    /// Sets the model that is asked.
    #[must_use]
    pub fn with_model(mut self, model: Arc<dyn EntityDisambiguator>) -> Self {
        self.model = Some(model);
        self
    }

    /// Links entities by name only; no model is asked.
    #[deprecated(
        since = "0.1.7",
        note = "asks no model; use `try_link_with_llm` with a model, or `EntityLinker::link`"
    )]
    pub fn link_with_llm(&self, _text: &str, mentions: &[EntityMention]) -> Vec<LinkedEntity> {
        self.base_linker.link(mentions)
    }

    /// Links each mention to the candidate the model chooses, with the
    /// confidence the model gives. Mentions for which it chooses none, or is
    /// less sure than the threshold of the base linker, are left out.
    ///
    /// # Errors
    ///
    /// [`LodError::is_not_configured`] without a model; the error of the
    /// model; [`LodError::SerializationError`] when the model chooses
    /// something that is not a candidate or gives a confidence outside of
    /// 0 to 1.
    pub fn try_link_with_llm(
        &self,
        text: &str,
        mentions: &[EntityMention],
    ) -> LodResult<Vec<LinkedEntity>> {
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| LodError::not_configured("a language model for entity linking"))?;
        let mut linked = Vec::new();
        for mention in mentions {
            let request = DisambiguationRequest {
                mention: mention.clone(),
                context: self.extract_context(text, mention).ok_or_else(|| {
                    LodError::SerializationError(format!(
                        "the mention {:?} ends before it starts",
                        mention.text
                    ))
                })?,
                candidates: self.get_candidates(mention, MODEL_CANDIDATES),
            };
            if request.candidates.is_empty() {
                continue;
            }
            let Some(choice) = model.choose(&request)? else {
                continue;
            };
            if !(0.0..=1.0).contains(&choice.confidence) {
                return Err(LodError::SerializationError(format!(
                    "the model gave the confidence {}",
                    choice.confidence
                )));
            }
            let entity = request
                .candidates
                .into_iter()
                .find(|candidate| candidate.uri == choice.uri)
                .ok_or_else(|| {
                    LodError::SerializationError(format!(
                        "the model chose <{}>, which is not a candidate",
                        choice.uri
                    ))
                })?;
            if choice.confidence >= self.base_linker.confidence_threshold {
                linked.push(LinkedEntity {
                    mention: mention.clone(),
                    entity,
                    confidence: choice.confidence,
                    method: LinkingMethod::LLMBased,
                });
            }
        }
        Ok(linked)
    }

    /// The text around a mention, cut between characters.
    fn extract_context(&self, text: &str, mention: &EntityMention) -> Option<String> {
        let start = text.floor_char_boundary(mention.start.saturating_sub(self.context_window));
        let end = text.ceil_char_boundary(mention.end.saturating_add(self.context_window));
        text.get(start..end).map(str::to_string)
    }

    /// The known entities with the names most similar to a mention, the best
    /// first. Their `similarity` is that of the name to the mention.
    pub fn get_candidates(
        &self,
        mention: &EntityMention,
        max_candidates: usize,
    ) -> Vec<EntityCandidate> {
        let wanted = mention.text.to_lowercase();
        let mut best: BTreeMap<&str, f64> = BTreeMap::new();
        let labels = self
            .base_linker
            .entities
            .values()
            .map(|entity| (entity.label.as_str(), entity.uri.as_str()));
        let aliases =
            self.base_linker.aliases.iter().flat_map(|(alias, uris)| {
                uris.iter().map(move |uri| (alias.as_str(), uri.as_str()))
            });
        for (name, uri) in labels.chain(aliases) {
            let similarity = self
                .base_linker
                .string_similarity(&wanted, &name.to_lowercase());
            let known = best.entry(uri).or_insert(similarity);
            *known = known.max(similarity);
        }
        let mut candidates: Vec<EntityCandidate> = best
            .into_iter()
            .filter_map(|(uri, similarity)| {
                let mut entity = self.base_linker.entities.get(uri)?.clone();
                entity.similarity = similarity;
                Some(entity)
            })
            .collect();
        // The sort is stable, so equal ones stay in the order of their URIs.
        candidates.sort_by(|a, b| b.similarity.total_cmp(&a.similarity));
        candidates.truncate(max_candidates);
        candidates
    }
}

/// Most characters of a mention after the word that begins it. Every such
/// word begins a mention, so without a bound the mentions of a text would
/// grow with the square of its length.
const MAX_NAME_CHARS: usize = 100;

/// The bytes of `text` up to its first punctuation mark; when that is too
/// far away, up to the last space within [`MAX_NAME_CHARS`].
fn following_name(text: &str) -> usize {
    let mut last_space = None;
    for (count, (at, c)) in text.char_indices().enumerate() {
        if !c.is_alphanumeric() && c != ' ' && c != '-' {
            return at;
        }
        if count == MAX_NAME_CHARS {
            return last_space.unwrap_or(at);
        }
        if c == ' ' {
            last_space = Some(at);
        }
    }
    text.len()
}

/// Extracts entity mentions from text (simple pattern-based): the words
/// `Article`, `Act` and the like with the text that follows them, up to the
/// next punctuation mark or about 100 characters.
pub struct MentionExtractor {
    /// Entity type patterns
    patterns: HashMap<String, Vec<String>>,
}

impl Default for MentionExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl MentionExtractor {
    /// Creates a new mention extractor.
    pub fn new() -> Self {
        let mut extractor = Self {
            patterns: HashMap::new(),
        };
        extractor.add_default_patterns();
        extractor
    }

    fn add_default_patterns(&mut self) {
        // Legal document patterns
        self.add_pattern("LegalDocument", "Article");
        self.add_pattern("LegalDocument", "Section");
        self.add_pattern("LegalDocument", "Paragraph");
        self.add_pattern("LegalDocument", "Chapter");

        // Act names
        self.add_pattern("Act", "Act");
        self.add_pattern("Act", "Law");
        self.add_pattern("Act", "Statute");
    }

    fn add_pattern(&mut self, entity_type: &str, pattern: &str) {
        self.patterns
            .entry(entity_type.to_string())
            .or_default()
            .push(pattern.to_string());
    }

    /// Extracts entity mentions from text.
    pub fn extract(&self, text: &str) -> Vec<EntityMention> {
        let mut mentions = Vec::new();

        // Simple pattern matching
        for (entity_type, patterns) in &self.patterns {
            for pattern in patterns {
                let mut start = 0;
                while let Some(pos) = text[start..].find(pattern) {
                    let abs_pos = start + pos;
                    let end = abs_pos + pattern.len();

                    // Extract the full entity (pattern + following number/text)
                    let entity_end = following_name(&text[end..]);

                    let full_mention = &text[abs_pos..end + entity_end];

                    mentions.push(EntityMention {
                        text: full_mention.trim().to_string(),
                        start: abs_pos,
                        end: end + entity_end,
                        entity_type: Some(entity_type.clone()),
                    });

                    start = abs_pos + 1;
                }
            }
        }

        // Remove duplicates and overlaps
        mentions.sort_by(|a, b| {
            (a.start, a.end, &a.entity_type).cmp(&(b.start, b.end, &b.entity_type))
        });
        mentions.dedup_by(|a, b| a.start == b.start && a.end == b.end);

        mentions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_entity_mention_creation() {
        let mention = EntityMention {
            text: "Article 5".to_string(),
            start: 10,
            end: 19,
            entity_type: Some("LegalDocument".to_string()),
        };

        assert_eq!(mention.text, "Article 5");
        assert_eq!(mention.start, 10);
        assert_eq!(mention.end, 19);
    }

    #[test]
    fn test_entity_linker_creation() {
        let linker = EntityLinker::new();
        assert_eq!(linker.entities.len(), 0);
        assert_eq!(linker.confidence_threshold, 0.5);
    }

    #[test]
    fn test_add_entity() {
        let mut linker = EntityLinker::new();
        let entity = EntityCandidate {
            uri: "http://example.org/article5".to_string(),
            label: "Article 5".to_string(),
            entity_type: Some("LegalDocument".to_string()),
            similarity: 1.0,
            context: None,
        };

        linker.add_entity(entity);
        assert_eq!(linker.entities.len(), 1);
    }

    #[test]
    fn test_add_alias() {
        let mut linker = EntityLinker::new();
        linker.add_alias("Art. 5", "http://example.org/article5");

        assert_eq!(linker.aliases.len(), 1);
        assert_eq!(linker.aliases["Art. 5"][0], "http://example.org/article5");
    }

    #[test]
    fn test_exact_match() {
        let mut linker = EntityLinker::new();
        let entity = EntityCandidate {
            uri: "http://example.org/article5".to_string(),
            label: "Article 5".to_string(),
            entity_type: Some("LegalDocument".to_string()),
            similarity: 1.0,
            context: None,
        };

        linker.add_entity(entity);
        linker.add_alias("Article 5", "http://example.org/article5");

        let mention = EntityMention {
            text: "Article 5".to_string(),
            start: 0,
            end: 9,
            entity_type: None,
        };

        let linked = linker.link(&[mention]);
        assert_eq!(linked.len(), 1);
        assert_eq!(linked[0].method, LinkingMethod::ExactMatch);
    }

    #[test]
    fn test_fuzzy_match() {
        let mut linker = EntityLinker::new();
        let entity = EntityCandidate {
            uri: "http://example.org/article5".to_string(),
            label: "Article 5".to_string(),
            entity_type: Some("LegalDocument".to_string()),
            similarity: 1.0,
            context: None,
        };

        linker.add_entity(entity);
        linker.add_alias("Article 5", "http://example.org/article5");

        let mention = EntityMention {
            text: "article 5".to_string(), // lowercase
            start: 0,
            end: 9,
            entity_type: None,
        };

        let linked = linker.link(&[mention]);
        assert!(!linked.is_empty());
    }

    #[test]
    fn a_repeated_trigram_counts_once() {
        let mut linker = EntityLinker::new();
        linker.add_entity(EntityCandidate {
            uri: "ex:a".to_string(),
            label: "aaab".to_string(),
            entity_type: None,
            similarity: 1.0,
            context: None,
        });
        linker.add_alias("aaab", "ex:a");
        let mention = EntityMention {
            text: "aaaaaa".to_string(),
            start: 0,
            end: 6,
            entity_type: None,
        };
        for linked in linker.link(&[mention]) {
            assert!(linked.confidence <= 1.0, "{}", linked.confidence);
        }
    }

    #[test]
    fn test_string_similarity() {
        let linker = EntityLinker::new();
        assert_eq!(linker.string_similarity("test", "test"), 1.0);
        assert!(linker.string_similarity("test", "tests") > 0.5);
        assert!(linker.string_similarity("hello", "world") < 0.5);
    }

    #[test]
    fn test_trigrams() {
        let linker = EntityLinker::new();
        let trigrams = linker.get_trigrams("test");

        assert_eq!(trigrams.len(), 2);
        assert!(trigrams.contains(&"tes".to_string()));
        assert!(trigrams.contains(&"est".to_string()));
    }

    #[test]
    fn test_mention_extractor() {
        let extractor = MentionExtractor::new();
        let text = "Article 5 of the Constitution states that Section 10 applies.";

        let mentions = extractor.extract(text);
        assert!(!mentions.is_empty());
        assert!(mentions.iter().any(|m| m.text.contains("Article")));
        assert!(mentions.iter().any(|m| m.text.contains("Section")));
    }

    #[test]
    fn test_llm_entity_linker() {
        let base_linker = EntityLinker::new();
        let llm_linker = LLMEntityLinker::new(base_linker);

        assert_eq!(llm_linker.context_window, 100);
    }

    #[test]
    fn test_extract_context() {
        let base_linker = EntityLinker::new();
        let llm_linker = LLMEntityLinker::new(base_linker).with_context_window(10);

        let text = "This is a test document with Article 5 mentioned.";
        let mention = EntityMention {
            text: "Article 5".to_string(),
            start: 29,
            end: 38,
            entity_type: None,
        };

        let context = llm_linker.extract_context(text, &mention);
        assert!(context.is_some());
        assert!(context.unwrap().contains("Article 5"));
    }

    #[test]
    fn test_index_from_triples() {
        let mut linker = EntityLinker::new();

        let triples = vec![
            Triple {
                subject: "http://example.org/article5".to_string(),
                predicate: "rdfs:label".to_string(),
                object: RdfValue::Literal("Article 5".to_string(), None),
            },
            Triple {
                subject: "http://example.org/article5".to_string(),
                predicate: "skos:altLabel".to_string(),
                object: RdfValue::Literal("Art. 5".to_string(), None),
            },
        ];

        linker.index_from_triples(&triples);

        assert_eq!(linker.entities.len(), 1);
        assert!(linker.aliases.contains_key("Article 5"));
        assert!(linker.aliases.contains_key("Art. 5"));
    }

    #[test]
    fn test_linker_stats() {
        let mut linker = EntityLinker::new();

        linker.add_entity(EntityCandidate {
            uri: "http://example.org/1".to_string(),
            label: "Entity 1".to_string(),
            entity_type: None,
            similarity: 1.0,
            context: None,
        });

        linker.add_alias("E1", "http://example.org/1");
        linker.add_alias("Entity One", "http://example.org/1");

        let stats = linker.stats();
        assert_eq!(stats.total_entities, 1);
        assert_eq!(stats.total_aliases, 2);
    }

    #[test]
    fn test_get_candidates() {
        let mut linker = EntityLinker::new();

        for i in 0..10 {
            linker.add_entity(EntityCandidate {
                uri: format!("http://example.org/{}", i),
                label: format!("Entity {}", i),
                entity_type: None,
                similarity: 1.0,
                context: None,
            });
        }

        let llm_linker = LLMEntityLinker::new(linker);
        let mention = EntityMention {
            text: "Entity 5".to_string(),
            start: 0,
            end: 8,
            entity_type: None,
        };

        let candidates = llm_linker.get_candidates(&mention, 5);
        assert_eq!(candidates.len(), 5);
    }

    #[test]
    fn test_linking_method() {
        assert_eq!(LinkingMethod::ExactMatch, LinkingMethod::ExactMatch);
        assert_ne!(LinkingMethod::ExactMatch, LinkingMethod::FuzzyMatch);
    }

    #[test]
    fn test_confidence_threshold() {
        let linker = EntityLinker::new().with_threshold(0.8);
        assert_eq!(linker.confidence_threshold, 0.8);
    }

    struct Model(Option<EntityChoice>);

    impl EntityDisambiguator for Model {
        fn choose(&self, request: &DisambiguationRequest) -> LodResult<Option<EntityChoice>> {
            assert!(request.context.contains(&request.mention.text));
            assert!(request.candidates[0].similarity >= request.candidates[1].similarity);
            Ok(self.0.clone())
        }
    }

    #[test]
    fn a_model_decides_and_is_checked() {
        let link = |choice: Option<(&str, f64)>| {
            let mut linker = EntityLinker::new();
            for (uri, label) in [
                ("ex:jp", "Civil Code (Japan)"),
                ("ex:de", "Civil Code (Germany)"),
            ] {
                linker.add_entity(EntityCandidate {
                    uri: uri.to_string(),
                    label: label.to_string(),
                    entity_type: None,
                    similarity: 1.0,
                    context: None,
                });
            }
            let text = "In Germany the Civil Code applies.";
            let mention = EntityMention {
                text: "Civil Code".to_string(),
                start: 15,
                end: 25,
                entity_type: None,
            };
            let choice = choice.map(|(uri, confidence)| EntityChoice {
                uri: uri.to_string(),
                confidence,
            });
            LLMEntityLinker::new(linker)
                .with_model(Arc::new(Model(choice)))
                .try_link_with_llm(text, &[mention])
        };
        let linked = link(Some(("ex:de", 0.8))).unwrap();
        assert_eq!(linked[0].entity.uri, "ex:de");
        assert_eq!(linked[0].confidence, 0.8);
        assert_eq!(linked[0].method, LinkingMethod::LLMBased);
        assert!(link(None).unwrap().is_empty());
        assert!(link(Some(("ex:de", 0.1))).unwrap().is_empty());
        assert!(link(Some(("ex:other", 0.9))).is_err());
        assert!(link(Some(("ex:de", 9.0))).is_err());
        let without = LLMEntityLinker::new(EntityLinker::new());
        assert!(
            without
                .try_link_with_llm("", &[])
                .unwrap_err()
                .is_not_configured()
        );
    }

    #[test]
    fn the_confidence_of_a_similar_name_is_its_similarity() {
        let mut linker = EntityLinker::new();
        linker.index_from_triples(&[Triple {
            subject: "ex:court".to_string(),
            predicate: "rdfs:label".to_string(),
            object: RdfValue::string("Supreme Court of Justice"),
        }]);
        let mention = EntityMention {
            text: "Supreme Court of Justic".to_string(),
            start: 0,
            end: 23,
            entity_type: None,
        };
        let linked = linker.link(std::slice::from_ref(&mention));
        assert_eq!(linked[0].method, LinkingMethod::FuzzyMatch);
        assert!(linked[0].confidence > 0.85 && linked[0].confidence < 0.95);
        assert!(linker.with_threshold(0.95).link(&[mention]).is_empty());
    }
}
