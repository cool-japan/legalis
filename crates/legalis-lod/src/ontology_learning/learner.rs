//! Reading classes, subclasses and properties from text with lexical
//! patterns, after M. Hearst, "Automatic acquisition of hyponyms from large
//! text corpora", COLING 1992.

use super::{LearnedClass, LearnedOntology, LearnedProperty, PropertyType};
use crate::sentences::sentences;
use crate::{RdfValue, Triple};
use std::collections::{BTreeMap, BTreeSet};

/// Words that end a noun phrase.
const STOP_WORDS: &[&str] = &[
    "a",
    "an",
    "the",
    "each",
    "every",
    "any",
    "all",
    "no",
    "this",
    "that",
    "these",
    "those",
    "such",
    "some",
    "its",
    "their",
    "his",
    "her",
    "it",
    "there",
    "he",
    "she",
    "they",
    "which",
    "who",
    "whom",
    "whose",
    "what",
    "one",
    "of",
    "in",
    "on",
    "for",
    "to",
    "by",
    "with",
    "from",
    "at",
    "as",
    "under",
    "and",
    "or",
    "but",
    "if",
    "when",
    "where",
    "unless",
    "may",
    "shall",
    "must",
    "can",
    "will",
    "would",
    "should",
    "not",
    "never",
    "is",
    "are",
    "was",
    "were",
    "be",
    "been",
    "being",
    "has",
    "have",
    "contain",
    "contains",
    "reference",
    "references",
    "include",
    "includes",
    "including",
    "other",
    "also",
    "means",
];

/// Most words of a noun phrase.
const PHRASE_WORDS: usize = 4;

/// The verbs that state a property, with the name of the property and the
/// weight of one sentence.
const PROPERTY_VERBS: &[(&str, &str, f64)] = &[
    ("has", "has", 0.7),
    ("have", "has", 0.7),
    ("contains", "contains", 0.7),
    ("contain", "contains", 0.7),
    ("references", "references", 0.8),
    ("reference", "references", 0.8),
];

const DEFINITION_WEIGHT: f64 = 0.8;
const HIERARCHY_WEIGHT: f64 = 0.7;

/// How often a statement was read, and the doubt that is left: the product of
/// `1 - weight` over the sentences (noisy-or of independent evidence).
#[derive(Debug, Clone)]
struct Evidence {
    occurrences: usize,
    doubt: f64,
}

impl Evidence {
    fn new() -> Self {
        Self {
            occurrences: 0,
            doubt: 1.0,
        }
    }

    fn add(&mut self, weight: f64) {
        self.occurrences += 1;
        self.doubt *= 1.0 - weight;
    }

    fn confidence(&self) -> f64 {
        1.0 - self.doubt
    }
}

#[derive(Debug, Clone)]
struct ClassEvidence {
    evidence: Evidence,
    description: Option<String>,
    parents: BTreeSet<String>,
}

#[derive(Debug, Clone)]
struct PropertyEvidence {
    evidence: Evidence,
    domains: BTreeMap<String, usize>,
    ranges: BTreeMap<String, usize>,
}

/// What was read about a property.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct PropertySupport {
    /// The name of the property.
    pub name: String,
    /// The number of sentences that state it.
    pub occurrences: usize,
    /// The classes of its subjects, with the number of sentences for each.
    pub domains: BTreeMap<String, usize>,
    /// The classes of its objects, likewise.
    pub ranges: BTreeMap<String, usize>,
}

/// Pattern-based ontology learner.
///
/// It reads quoted definitions (`"X" means ...`), `X is a Y`, `X is a type
/// (kind, form) of Y`, `Y such as X and Z`, and `X has / contains /
/// references Y`. A noun phrase is at most four words between words such as
/// articles and prepositions; there is no grammatical analysis, instances
/// are not told apart from subclasses, and singular and plural are two
/// names.
///
/// The confidence of a class or property is `1 - (1 - w)^n` for `n`
/// sentences of the weight `w` (noisy-or): it grows with support. The
/// weights are chosen, not measured. Texts given to [`Self::learn`] one after
/// another add up.
pub struct PatternBasedLearner {
    /// Base URI for generated ontology
    pub(super) base_uri: String,
    /// Minimum confidence threshold
    pub(super) confidence_threshold: f64,
    classes: BTreeMap<String, ClassEvidence>,
    properties: BTreeMap<String, PropertyEvidence>,
}

impl PatternBasedLearner {
    /// Creates a new pattern-based learner.
    pub fn new(base_uri: impl Into<String>) -> Self {
        Self {
            base_uri: base_uri.into(),
            confidence_threshold: 0.5,
            classes: BTreeMap::new(),
            properties: BTreeMap::new(),
        }
    }

    /// Sets the confidence threshold.
    pub fn with_threshold(mut self, threshold: f64) -> Self {
        self.confidence_threshold = threshold;
        self
    }

    /// Learns from text and returns all that was learned so far with at
    /// least the threshold's confidence.
    ///
    /// A property has a domain or range in the result only where all its
    /// sentences agree on one; [`Self::property_support`] has all of them,
    /// and [`Self::union_triples`] writes them.
    pub fn learn(&mut self, text: &str) -> LearnedOntology {
        for sentence in sentences(text) {
            self.read_definition(sentence);
            let words = words(sentence);
            self.read_hierarchy(&words);
            self.read_properties(&words);
        }

        let mut ontology = LearnedOntology::new(self.base_uri.clone(), "Learned Legal Ontology");
        for (name, class) in &self.classes {
            if class.evidence.confidence() >= self.confidence_threshold {
                ontology.add_class(LearnedClass {
                    uri: name.clone(),
                    label: name.clone(),
                    description: class.description.clone(),
                    parents: class.parents.iter().cloned().collect(),
                    examples: Vec::new(),
                    confidence: class.evidence.confidence(),
                });
            }
        }
        let only = |names: &BTreeMap<String, usize>| {
            names.keys().next().filter(|_| names.len() == 1).cloned()
        };
        for (name, property) in &self.properties {
            if property.evidence.confidence() >= self.confidence_threshold {
                ontology.add_property(LearnedProperty {
                    uri: name.clone(),
                    label: name.clone(),
                    description: None,
                    domain: only(&property.domains),
                    range: only(&property.ranges),
                    property_type: PropertyType::ObjectProperty,
                    confidence: property.evidence.confidence(),
                });
            }
        }
        ontology
    }

    /// Everything that was read about the properties, ordered by name.
    pub fn property_support(&self) -> Vec<PropertySupport> {
        self.properties
            .iter()
            .map(|(name, property)| PropertySupport {
                name: name.clone(),
                occurrences: property.evidence.occurrences,
                domains: property.domains.clone(),
                ranges: property.ranges.clone(),
            })
            .collect()
    }

    /// The domains and ranges of the properties that have more than one, as
    /// `owl:unionOf` classes. (Several `rdfs:domain` statements would say that
    /// a subject is in all of them.) To be written beside
    /// [`LearnedOntology::to_triples`].
    pub fn union_triples(&self) -> Vec<Triple> {
        let mut triples = Vec::new();
        let class_iri =
            |name: &str| format!("{}{}", self.base_uri, crate::iri::encode_segment(name));
        let mut blank = 0usize;
        let mut node = || {
            blank += 1;
            format!("union{blank}")
        };
        let uri = |s: &str, p: &str, o: RdfValue| Triple {
            subject: s.to_string(),
            predicate: p.to_string(),
            object: o,
        };
        for (name, property) in &self.properties {
            if property.evidence.confidence() < self.confidence_threshold {
                continue;
            }
            for (predicate, names) in [
                ("rdfs:domain", &property.domains),
                ("rdfs:range", &property.ranges),
            ] {
                if names.len() < 2 {
                    continue;
                }
                let union = node();
                let cells: Vec<String> = names.keys().map(|_| node()).collect();
                let Some(first) = cells.first() else {
                    continue;
                };
                triples.push(uri(
                    &class_iri(name),
                    predicate,
                    RdfValue::BlankNode(union.clone()),
                ));
                let union = format!("_:{union}");
                triples.push(uri(
                    &union,
                    "rdf:type",
                    RdfValue::Uri("owl:Class".to_string()),
                ));
                triples.push(uri(
                    &union,
                    "owl:unionOf",
                    RdfValue::BlankNode(first.clone()),
                ));
                for (i, member) in names.keys().enumerate() {
                    let cell = format!("_:{}", cells[i]);
                    triples.push(uri(&cell, "rdf:first", RdfValue::Uri(class_iri(member))));
                    let rest = match cells.get(i + 1) {
                        Some(next) => RdfValue::BlankNode(next.clone()),
                        None => RdfValue::Uri("rdf:nil".to_string()),
                    };
                    triples.push(uri(&cell, "rdf:rest", rest));
                }
            }
        }
        triples
    }

    fn class(&mut self, name: &str, weight: f64) -> &mut ClassEvidence {
        let class = self
            .classes
            .entry(name.to_string())
            .or_insert_with(|| ClassEvidence {
                evidence: Evidence::new(),
                description: None,
                parents: BTreeSet::new(),
            });
        class.evidence.add(weight);
        class
    }

    fn subclass(&mut self, subclass: &str, parent: &str) {
        if subclass != parent {
            self.class(subclass, HIERARCHY_WEIGHT)
                .parents
                .insert(parent.to_string());
            self.class(parent, HIERARCHY_WEIGHT);
        }
    }

    fn read_definition(&mut self, sentence: &str) {
        let Some(verb) = sentence
            .find(" means")
            .or_else(|| sentence.find(" is defined as"))
        else {
            return;
        };
        let before = &sentence[..verb];
        // The verb has to follow the term: in `A "lease" obtained by means of
        // fraud` it does not.
        if let Some(term) = self
            .extract_quoted(before)
            .filter(|_| before.trim_end().ends_with('"'))
        {
            let term = term.trim().to_lowercase();
            if !term.is_empty() {
                let text = sentence.trim().to_string();
                self.class(&term, DEFINITION_WEIGHT)
                    .description
                    .get_or_insert(text);
            }
        }
    }

    fn read_hierarchy(&mut self, words: &[Word]) {
        for at in 0..words.len() {
            // "No lease is a sale" says the opposite.
            if is_negated(&words[..at]) {
                continue;
            }
            let rest = |from: usize| words.get(at + from).map(|w| w.text.as_str());
            if words[at].text == "is" && matches!(rest(1), Some("a" | "an")) {
                let kind =
                    matches!(rest(2), Some("type" | "kind" | "form")) && rest(3) == Some("of");
                let parent = object_phrase(&words[at + if kind { 4 } else { 2 }..]);
                if let (Some(subclass), Some(parent)) = (subject_phrase(&words[..at]), parent) {
                    self.subclass(&subclass, &parent);
                }
            }
            if words[at].text == "such" && rest(1) == Some("as") {
                let Some(parent) = subject_phrase(&words[..at]) else {
                    continue;
                };
                let mut from = at + 2;
                while from < words.len() {
                    let Some((member, used)) = phrase_at(&words[from..]) else {
                        break;
                    };
                    self.subclass(&member, &parent);
                    let end = from + used;
                    let listed = words[end - 1].comma;
                    let and = words
                        .get(end)
                        .is_some_and(|w| w.text == "and" || w.text == "or");
                    if !listed && !and {
                        break;
                    }
                    from = end + usize::from(and);
                }
            }
        }
    }

    fn read_properties(&mut self, words: &[Word]) {
        for at in 0..words.len() {
            let Some((_, property, weight)) = PROPERTY_VERBS
                .iter()
                .find(|(verb, _, _)| *verb == words[at].text)
            else {
                continue;
            };
            // "no contract has", "has no party" and "does not have" say the
            // opposite.
            let negated = words[..at]
                .iter()
                .rev()
                .take(5)
                .chain(words[at + 1..].iter().take(1))
                .any(|w| matches!(w.text.as_str(), "no" | "not" | "never"));
            if negated {
                continue;
            }
            let (Some(domain), Some(range)) = (
                subject_phrase(&words[..at]),
                object_phrase(&words[at + 1..]),
            ) else {
                continue;
            };
            let entry = self
                .properties
                .entry((*property).to_string())
                .or_insert_with(|| PropertyEvidence {
                    evidence: Evidence::new(),
                    domains: BTreeMap::new(),
                    ranges: BTreeMap::new(),
                });
            entry.evidence.add(*weight);
            *entry.domains.entry(domain).or_default() += 1;
            *entry.ranges.entry(range).or_default() += 1;
        }
    }

    pub(super) fn extract_quoted(&self, text: &str) -> Option<String> {
        if let Some(start) = text.find('"')
            && let Some(end) = text[start + 1..].find('"')
        {
            return Some(text[start + 1..start + 1 + end].to_string());
        }
        None
    }

    #[cfg(test)]
    pub(super) fn knows_class(&self, name: &str) -> bool {
        self.classes.contains_key(name)
    }

    #[cfg(test)]
    pub(super) fn knows_property(&self, name: &str) -> bool {
        self.properties.contains_key(name)
    }

    #[cfg(test)]
    pub(super) fn class_count(&self) -> usize {
        self.classes.len()
    }

    #[cfg(test)]
    pub(super) fn property_count(&self) -> usize {
        self.properties.len()
    }
}

/// Whether one of the last five words denies what follows. "No 5" is a
/// number, not a denial.
fn is_negated(before: &[Word]) -> bool {
    let from = before.len().saturating_sub(5);
    before[from..].iter().enumerate().any(|(i, word)| {
        let numbering = before
            .get(from + i + 1)
            .is_some_and(|next| next.text.starts_with(|c: char| c.is_ascii_digit()));
        matches!(
            word.text.as_str(),
            "no" | "not" | "never" | "neither" | "nor"
        ) && !(word.text == "no" && numbering)
    })
}

/// A word in lower case without its punctuation.
struct Word {
    text: String,
    /// Whether punctuation follows it.
    comma: bool,
}

fn words(sentence: &str) -> Vec<Word> {
    sentence
        .split_whitespace()
        .filter_map(|raw| {
            let text = raw
                .trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase();
            (!text.is_empty()).then(|| Word {
                text,
                comma: raw.ends_with([',', ':', ')']),
            })
        })
        .collect()
}

fn is_stop(word: &Word) -> bool {
    STOP_WORDS.contains(&word.text.as_str())
}

/// The noun phrase that the words end with.
fn subject_phrase(words: &[Word]) -> Option<String> {
    let mut phrase: Vec<&str> = words
        .iter()
        .rev()
        .enumerate()
        .take_while(|(i, w)| !is_stop(w) && (*i == 0 || !w.comma))
        .map(|(_, w)| w.text.as_str())
        .take(PHRASE_WORDS)
        .collect();
    phrase.reverse();
    (!phrase.is_empty()).then(|| phrase.join(" "))
}

/// The noun phrase at the start of the words, with the number of words of it.
fn phrase_at(words: &[Word]) -> Option<(String, usize)> {
    let skipped = words.iter().take_while(|w| is_stop(w) && !w.comma).count();
    let mut phrase = Vec::new();
    for word in words[skipped..].iter().take(PHRASE_WORDS) {
        if is_stop(word) {
            break;
        }
        phrase.push(word.text.as_str());
        if word.comma {
            break;
        }
    }
    (!phrase.is_empty()).then(|| (phrase.join(" "), skipped + phrase.len()))
}

fn object_phrase(words: &[Word]) -> Option<String> {
    phrase_at(words).map(|(phrase, _)| phrase)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn learner() -> PatternBasedLearner {
        PatternBasedLearner::new("https://example.org/")
    }

    #[test]
    fn support_raises_confidence_and_domains_add_up() {
        let mut learner = learner();
        let once = learner.learn("A contract has a party.");
        assert!((once.properties[0].confidence - 0.7).abs() < 1e-12);
        assert_eq!(once.properties[0].domain.as_deref(), Some("contract"));
        let twice = learner.learn("Each statute has a short title, and no contract has a court.");
        // 1 - 0.3 * 0.3
        assert!((twice.properties[0].confidence - 0.91).abs() < 1e-12);
        assert_eq!(twice.properties[0].domain, None);
        let support = &learner.property_support()[0];
        assert_eq!(support.occurrences, 2);
        assert_eq!(
            support.domains.keys().collect::<Vec<_>>(),
            ["contract", "statute"]
        );
        assert_eq!(
            support.ranges.keys().collect::<Vec<_>>(),
            ["party", "short title"]
        );
        let union = learner.union_triples();
        assert_eq!(
            union
                .iter()
                .filter(|t| t.predicate == "owl:unionOf")
                .count(),
            2
        );
        assert!(union.iter().any(|t| t.predicate == "rdfs:domain"));
    }

    #[test]
    fn hierarchies_keep_definitions() {
        let mut learner = learner();
        let ontology = learner.learn(
            "\"Lease\" means a grant of possession. A lease is a type of contract. \
             Courts such as tribunals, registries and arbitral bodies may sit. \
             It is not a lease.",
        );
        let class = |name: &str| ontology.classes.iter().find(|c| c.uri == name).expect(name);
        assert_eq!(class("lease").parents, ["contract"]);
        assert!(class("lease").description.is_some());
        for member in ["tribunals", "registries", "arbitral bodies"] {
            assert_eq!(class(member).parents, ["courts"], "{member}");
        }
        assert!(ontology.classes.iter().all(|c| c.uri != "it"));
    }
}
