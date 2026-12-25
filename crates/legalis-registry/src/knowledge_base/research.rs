//! Ranked research over the concepts, cases and statutes of a knowledge base.
//!
//! Every concept, case and statute is one text document. The relevance of a
//! document is the share of the query's terms it contains, each weighted by
//! its BM25 inverse document frequency (so a rare term counts more than a
//! common one; a term found in no document weighs as much as the average term
//! that is found, and is named in the insights), scaled by `0.75 + 0.25 * s / max`, where `s` is its Okapi
//! BM25 score (legalis-core's `Bm25Index`) and `max` the best score among the
//! candidates. It lies in `[0, 1]`: 1 for the best document holding every
//! term. Terms are words; a query in Chinese or Japanese is compared by
//! character bigrams.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use legalis_core::text::ranking::Bm25Index;
use legalis_core::text::tokenize::{CharNgramTokenizer, Tokenizer, WordTokenizer};
use uuid::Uuid;

use super::{
    KnowledgeBaseManager, KnowledgeNode, LegalConcept, LegalResearchQuery, LegalResearchResult,
};
use crate::StatuteEntry;

const RELATED_HITS: usize = 3;

#[derive(Default)]
struct Document {
    text: String,
    jurisdiction: Option<String>,
    concepts: HashSet<Uuid>,
}

impl Document {
    fn add(&mut self, text: &str) {
        self.text.push_str(text);
        self.text.push('\n');
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Key<'a> {
    Concept(Uuid),
    Case(&'a str),
    Statute(&'a str),
}

fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30FF}' | '\u{3400}'..='\u{9FFF}' | '\u{AC00}'..='\u{D7AF}' | '\u{F900}'..='\u{FAFF}')
}

impl KnowledgeBaseManager {
    /// The concept `id` of any ontology (the one with the smallest ontology id
    /// when several hold it).
    pub(super) fn concept(&self, id: Uuid) -> Option<&LegalConcept> {
        let ontologies: BTreeMap<_, _> = self.ontologies.iter().collect();
        ontologies.values().find_map(|o| o.concepts.get(&id))
    }

    /// Researches the concepts, cases and statutes of this knowledge base.
    ///
    /// The statutes are those linked to a concept or a case, or present in a
    /// knowledge graph; their text is their graph title and the names of what
    /// they are linked to. [`KnowledgeBaseManager::research_with_statutes`]
    /// reads the statutes themselves.
    pub fn research(&self, query: &LegalResearchQuery) -> LegalResearchResult {
        self.research_with_statutes(query, &[])
    }

    /// As [`KnowledgeBaseManager::research`], also searching the full text of
    /// `statutes`.
    ///
    /// The jurisdiction filter keeps what is known to belong to one of the
    /// given jurisdictions; the concept filter keeps those concepts, and the
    /// cases and statutes linked to one of them. Results below
    /// `min_relevance` are left out.
    pub fn research_with_statutes(
        &self,
        query: &LegalResearchQuery,
        statutes: &[StatuteEntry],
    ) -> LegalResearchResult {
        let mut result = LegalResearchResult::empty();
        let documents = self.documents(statutes);
        let (scored, unmatched) = rank(&query.query, &documents);

        let wanted = |d: &Document| {
            query.concepts.is_empty() || query.concepts.iter().any(|c| d.concepts.contains(c))
        };
        let mut unknown_jurisdiction = 0usize;
        let mut hits: Vec<(Key<'_>, Score)> = Vec::new();
        for ((key, document), score) in documents.iter().zip(scored) {
            let hidden = matches!(key, Key::Case(_)) && !query.include_cases;
            if score.coverage <= 0.0 || hidden || !wanted(document) {
                continue;
            }
            if !query.jurisdictions.is_empty() {
                match &document.jurisdiction {
                    Some(own) => {
                        let own = own.to_lowercase();
                        if !query.jurisdictions.iter().any(|j| j.to_lowercase() == own) {
                            continue;
                        }
                    }
                    None => {
                        unknown_jurisdiction += 1;
                        continue;
                    }
                }
            }
            hits.push((*key, score));
        }
        // Scale against the best candidate that passed the filters.
        let best = hits.iter().map(|(_, s)| s.bm25).fold(0.0_f64, f64::max);
        let mut hits: Vec<(Key<'_>, f64)> = hits
            .into_iter()
            .map(|(key, score)| (key, score.relevance(best)))
            .filter(|(_, score)| *score >= query.min_relevance)
            .collect();
        hits.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        for (key, score) in hits {
            match key {
                Key::Concept(id) => result.concepts.push((id, score)),
                Key::Case(id) => result.cases.push((id.to_string(), score)),
                Key::Statute(id) => result.statutes.push((id.to_string(), score)),
            }
        }
        result.statutes.truncate(query.max_results);
        result.concepts.truncate(query.max_results);
        result.cases.truncate(query.max_results);

        for (count, what) in [
            (result.statutes.len(), "statutes"),
            (result.concepts.len(), "legal concepts"),
            (result.cases.len(), "case law references"),
        ] {
            if count > 0 {
                result
                    .insights
                    .push(format!("Found {count} relevant {what}"));
            }
        }
        if unknown_jurisdiction > 0 {
            result.insights.push(format!(
                "{unknown_jurisdiction} matches of unknown jurisdiction were left out"
            ));
        }
        if !unmatched.is_empty() {
            result
                .insights
                .push(format!("Found nowhere: {}", unmatched.join(", ")));
        }
        result.related_queries = self.related_queries(&result, &query.query);
        result
    }

    fn documents<'a>(&'a self, statutes: &'a [StatuteEntry]) -> BTreeMap<Key<'a>, Document> {
        let mut documents: BTreeMap<Key<'a>, Document> = BTreeMap::new();
        let ontologies: BTreeMap<_, _> = self.ontologies.iter().collect();
        for ontology in ontologies.values() {
            for concept in ontology.concepts.values() {
                let document = documents
                    .entry(Key::Concept(concept.concept_id))
                    .or_default();
                // The name counts twice: it says what the concept is.
                document.add(&concept.name);
                document.add(&concept.name);
                document.add(&concept.synonyms.join("\n"));
                document.add(&concept.description);
                document.jurisdiction = Some(ontology.jurisdiction.clone());
                document.concepts.insert(concept.concept_id);
            }
        }
        for case in self.case_references.values() {
            let document = documents.entry(Key::Case(&case.case_id)).or_default();
            document.add(&case.case_name);
            document.add(&case.case_name);
            document.add(&case.citation);
            document.add(&case.summary);
            document.add(&case.principles.join("\n"));
            document.jurisdiction = Some(case.jurisdiction.clone());
            document.concepts.extend(case.concepts.iter().copied());
        }

        for entry in statutes {
            let document = documents
                .entry(Key::Statute(&entry.statute.id))
                .or_default();
            document.add(&entry.statute.title);
            document.add(&crate::ai_features::statute_text::full_text(entry));
            document.jurisdiction = Some(entry.jurisdiction.clone()).filter(|j| !j.is_empty());
        }
        let graphs: BTreeMap<_, _> = self.graphs.iter().collect();
        for graph in graphs.values() {
            let nodes: BTreeMap<_, _> = graph.nodes.iter().collect();
            for node in nodes.values() {
                if let KnowledgeNode::Statute {
                    statute_id,
                    title,
                    jurisdiction,
                } = node
                {
                    let document = documents.entry(Key::Statute(statute_id)).or_default();
                    document.add(title);
                    if document.jurisdiction.is_none() && !jurisdiction.is_empty() {
                        document.jurisdiction = Some(jurisdiction.clone());
                    }
                }
            }
        }
        for link in &self.statute_concept_links {
            let document = documents.entry(Key::Statute(&link.statute_id)).or_default();
            document.concepts.insert(link.concept_id);
            if let Some(concept) = self.concept(link.concept_id) {
                document.add(&concept.name);
                document.add(&concept.synonyms.join("\n"));
            }
        }
        for link in &self.statute_case_links {
            let document = documents.entry(Key::Statute(&link.statute_id)).or_default();
            if let Some(case) = self.case_references.get(&link.case_id) {
                document.add(&case.case_name);
            }
        }
        documents
    }

    /// The names of the parents, children and related concepts of the best
    /// concept hits.
    fn related_queries(&self, result: &LegalResearchResult, query: &str) -> Vec<String> {
        let ontologies: BTreeMap<_, _> = self.ontologies.iter().collect();
        let mut seen: HashSet<String> = HashSet::from([query.to_lowercase()]);
        let mut related = Vec::new();
        for &(id, _) in result.concepts.iter().take(RELATED_HITS) {
            let mut neighbours = BTreeSet::new();
            for ontology in ontologies.values() {
                neighbours.extend(ontology.hierarchy.get(&id).copied());
                neighbours.extend(
                    ontology
                        .hierarchy
                        .iter()
                        .filter(|(_, parent)| **parent == id)
                        .map(|(child, _)| *child),
                );
                neighbours.extend(ontology.relationships.get(&id).into_iter().flatten());
            }
            neighbours.extend(self.concept(id).iter().flat_map(|c| &c.related_concepts));
            neighbours.remove(&id);
            let mut names: Vec<&str> = neighbours
                .into_iter()
                .filter_map(|n| self.concept(n))
                .map(|c| c.name.as_str())
                .collect();
            names.sort_unstable();
            for name in names {
                if seen.insert(name.to_lowercase()) {
                    related.push(name.to_string());
                }
            }
        }
        related
    }
}

/// What one document holds of the query.
#[derive(Clone, Copy)]
struct Score {
    /// The IDF-weighted share of the query terms it holds.
    coverage: f64,
    /// Its BM25 score.
    bm25: f64,
}

impl Score {
    fn relevance(self, best_bm25: f64) -> f64 {
        let share = if best_bm25 > 0.0 {
            self.bm25 / best_bm25
        } else {
            1.0
        };
        self.coverage * (0.75 + 0.25 * share)
    }
}

/// The score of every document, in the order of `documents`, and the query
/// terms no document holds.
fn rank(query: &str, documents: &BTreeMap<Key<'_>, Document>) -> (Vec<Score>, Vec<String>) {
    let cjk = query.chars().any(is_cjk);
    let tokenizer = |text: &str| {
        if cjk {
            CharNgramTokenizer::bigrams().tokenize(text)
        } else {
            WordTokenizer::default().tokenize(text)
        }
    };
    let terms: BTreeSet<String> = tokenizer(query).into_iter().collect();
    let held: Vec<HashSet<String>> = documents
        .values()
        .map(|d| tokenizer(&d.text).into_iter().collect())
        .collect();
    let count = held.len() as f64;
    let mut weights: Vec<(&String, f64)> = Vec::new();
    let mut unmatched = Vec::new();
    for term in &terms {
        let frequency = held.iter().filter(|h| h.contains(term)).count() as f64;
        if frequency > 0.0 {
            let idf = (1.0 + (count - frequency + 0.5) / (frequency + 0.5)).ln();
            weights.push((term, idf));
        } else {
            unmatched.push(term.clone());
        }
    }
    let present: f64 = weights.iter().map(|(_, w)| w).sum();
    // An absent term weighs as the average present one.
    let total = present + present / weights.len().max(1) as f64 * unmatched.len() as f64;

    let mut index = if cjk {
        Bm25Index::new(CharNgramTokenizer::bigrams())
    } else {
        Bm25Index::new(WordTokenizer::default())
    };
    for (position, document) in documents.values().enumerate() {
        index.add_document(position.to_string(), &document.text);
    }
    let scores = held
        .iter()
        .zip(index.scores(query))
        .map(|(held, bm25)| {
            let matched: f64 = weights
                .iter()
                .filter(|(term, _)| held.contains(*term))
                .map(|(_, w)| w)
                .sum();
            Score {
                coverage: if total > 0.0 { matched / total } else { 0.0 },
                bm25: bm25.max(0.0),
            }
        })
        .collect();
    (scores, unmatched)
}

#[cfg(test)]
mod tests;
