//! Legal-domain aware diffing for statute analysis.
//!
//! This module provides specialized diff analysis for legal documents,
//! including article/section structure awareness, citation tracking,
//! and defined term propagation analysis.
//!
//! # Examples
//!
//! ```
//! use legalis_diff::legal_domain::{LegalStructure, Citation, DefinedTerm};
//!
//! // Parse legal structure from statute title
//! let structure = LegalStructure::parse("Article 5, Section 2(a)");
//! assert_eq!(structure.article, Some(5));
//! assert_eq!(structure.section, Some("2(a)".to_string()));
//!
//! // Track citations
//! let citation = Citation::new("26 U.S.C. § 501(c)(3)");
//! assert_eq!(citation.title, Some("26 U.S.C.".to_string()));
//! ```

use crate::StatuteDiff;
use legalis_core::Statute;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

mod citations;
mod cross_references;
mod terms;
mod texts;

pub use cross_references::{CrossReference, CrossReferenceTarget, find_cross_references};

/// Legal document structure information.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegalStructure {
    /// Article number (if applicable).
    pub article: Option<u32>,
    /// Section identifier.
    pub section: Option<String>,
    /// Subsection identifier.
    pub subsection: Option<String>,
    /// Paragraph identifier.
    pub paragraph: Option<String>,
    /// Chapter number (if applicable).
    pub chapter: Option<u32>,
    /// Part identifier.
    pub part: Option<String>,
}

impl LegalStructure {
    /// Creates a new empty legal structure.
    pub fn new() -> Self {
        Self {
            article: None,
            section: None,
            subsection: None,
            paragraph: None,
            chapter: None,
            part: None,
        }
    }

    /// Parses legal structure from a string.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::legal_domain::LegalStructure;
    ///
    /// let structure = LegalStructure::parse("Article 5, Section 2(a)");
    /// assert_eq!(structure.article, Some(5));
    /// ```
    pub fn parse(text: &str) -> Self {
        let mut structure = Self::new();
        let text_lower = text.to_lowercase();

        // Parse article
        if let Some(article_num) = extract_number_after(&text_lower, "article") {
            structure.article = Some(article_num);
        }

        // Parse chapter
        if let Some(chapter_num) = extract_number_after(&text_lower, "chapter") {
            structure.chapter = Some(chapter_num);
        }

        // Parse section (can be alphanumeric)
        if let Some(section_id) = extract_identifier_after(&text_lower, "section") {
            structure.section = Some(section_id);
        }

        // Parse subsection
        if let Some(subsection_id) = extract_identifier_after(&text_lower, "subsection") {
            structure.subsection = Some(subsection_id);
        }

        // Parse paragraph
        if let Some(para_id) = extract_identifier_after(&text_lower, "paragraph") {
            structure.paragraph = Some(para_id);
        }

        // Parse part
        if let Some(part_id) = extract_identifier_after(&text_lower, "part") {
            structure.part = Some(part_id);
        }

        structure
    }

    /// Checks if this structure is more specific than another.
    pub fn is_more_specific_than(&self, other: &Self) -> bool {
        let self_depth = self.depth();
        let other_depth = other.depth();
        self_depth > other_depth
    }

    /// Returns the depth of this structure (how many levels are specified).
    pub fn depth(&self) -> usize {
        let mut depth = 0;
        if self.chapter.is_some() {
            depth += 1;
        }
        if self.article.is_some() {
            depth += 1;
        }
        if self.part.is_some() {
            depth += 1;
        }
        if self.section.is_some() {
            depth += 1;
        }
        if self.subsection.is_some() {
            depth += 1;
        }
        if self.paragraph.is_some() {
            depth += 1;
        }
        depth
    }
}

impl Default for LegalStructure {
    fn default() -> Self {
        Self::new()
    }
}

/// A citation reference in a legal document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Citation {
    /// Full citation text.
    pub full_text: String,
    /// Title or code reference (e.g., "26 U.S.C.").
    pub title: Option<String>,
    /// Section reference.
    pub section: Option<String>,
    /// Type of citation.
    pub citation_type: CitationType,
}

/// Type of legal citation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CitationType {
    /// U.S. Code citation.
    USCode,
    /// Code of Federal Regulations.
    CFR,
    /// Public Law.
    PublicLaw,
    /// Case citation.
    Case,
    /// Internal reference.
    Internal,
    /// Other/Unknown.
    Other,
}

impl Citation {
    /// Creates a new citation.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::legal_domain::Citation;
    ///
    /// let citation = Citation::new("26 U.S.C. § 501(c)(3)");
    /// assert!(!citation.full_text.is_empty());
    /// ```
    pub fn new(text: &str) -> Self {
        let citation_type = Self::detect_type(text);
        let (title, section) = Self::parse_citation(text, citation_type);

        Self {
            full_text: text.to_string(),
            title,
            section,
            citation_type,
        }
    }

    /// Detects the type of citation.
    fn detect_type(text: &str) -> CitationType {
        let text_upper = text.to_uppercase();
        if text_upper.contains("U.S.C.") {
            CitationType::USCode
        } else if text_upper.contains("C.F.R.") {
            CitationType::CFR
        } else if text_upper.contains("PUB.") && text_upper.contains("L.") {
            CitationType::PublicLaw
        } else if text_upper.contains(" V. ") || text_upper.contains(" VS. ") {
            CitationType::Case
        } else if text.starts_with("§") || text.contains("Section") {
            CitationType::Internal
        } else {
            CitationType::Other
        }
    }

    /// Parses citation into components.
    fn parse_citation(text: &str, citation_type: CitationType) -> (Option<String>, Option<String>) {
        match citation_type {
            CitationType::USCode | CitationType::CFR => {
                // Format: "26 U.S.C. § 501"
                if let Some(section_idx) = text.find('§') {
                    let title = text[..section_idx].trim().to_string();
                    let section = text[section_idx..].trim().to_string();
                    (Some(title), Some(section))
                } else {
                    (Some(text.to_string()), None)
                }
            }
            CitationType::Internal => {
                if let Some(section_idx) = text.find('§') {
                    (None, Some(text[section_idx..].trim().to_string()))
                } else {
                    (None, Some(text.to_string()))
                }
            }
            _ => (Some(text.to_string()), None),
        }
    }
}

/// A defined term in a legal document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefinedTerm {
    /// The term being defined.
    pub term: String,
    /// The definition.
    pub definition: String,
    /// Location where it's defined.
    pub defined_in: Option<LegalStructure>,
    /// References to this term in the document.
    pub references: Vec<String>,
}

impl DefinedTerm {
    /// Creates a new defined term.
    pub fn new(term: &str, definition: &str) -> Self {
        Self {
            term: term.to_string(),
            definition: definition.to_string(),
            defined_in: None,
            references: Vec::new(),
        }
    }

    /// Adds a reference location for this term.
    pub fn add_reference(&mut self, location: String) {
        if !self.references.contains(&location) {
            self.references.push(location);
        }
    }
}

/// Analysis of citation impacts in a diff.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CitationImpactAnalysis {
    /// Citations added.
    pub added_citations: Vec<Citation>,
    /// Citations removed.
    pub removed_citations: Vec<Citation>,
    /// Citations that may be affected by the changes.
    pub affected_citations: Vec<Citation>,
    /// Summary of citation impacts.
    pub impact_summary: String,
}

/// Analysis of defined term impacts in a diff.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DefinedTermImpactAnalysis {
    /// Terms added.
    pub added_terms: Vec<DefinedTerm>,
    /// Terms removed.
    pub removed_terms: Vec<DefinedTerm>,
    /// Terms whose definitions changed.
    pub modified_terms: Vec<(DefinedTerm, DefinedTerm)>,
    /// Terms whose usage may be affected.
    pub affected_terms: Vec<DefinedTerm>,
    /// Summary of term impacts.
    pub impact_summary: String,
}

/// The citations in a text, in the order in which they stand: U.S. Code, Code
/// of Federal Regulations, public laws, cases, `Article N`, `Section N`,
/// `§ N` and Japanese `第N条`.
///
/// ```
/// use legalis_diff::legal_domain::{CitationType, citations_in};
///
/// let found = citations_in("Under 26 U.S.C. § 501(c)(3) and Article 9.");
/// assert_eq!(found.len(), 2);
/// assert_eq!(found[0].citation_type, CitationType::USCode);
/// assert_eq!(found[1].full_text, "Article 9");
/// ```
#[must_use]
pub fn citations_in(text: &str) -> Vec<Citation> {
    citations::find(text)
}

/// The citations of the old and of the new values of the changes of a diff.
fn changed_citations(diff: &StatuteDiff) -> (Vec<Citation>, Vec<Citation>) {
    let (mut before, mut after) = (Vec::new(), Vec::new());
    for change in &diff.changes {
        for (value, found) in [
            (&change.old_value, &mut before),
            (&change.new_value, &mut after),
        ] {
            let Some(value) = value else { continue };
            for text in texts::value_texts(change, value) {
                found.extend(citations::find(&text));
            }
        }
    }
    (before, after)
}

/// Analyzes citation impacts in a diff: which citations the changed values
/// gained or lost, and which stand in a changed text both before and after
/// (`affected_citations`). A diff carries only what changed, so citations in
/// unchanged parts of the statute are not seen.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::{diff, legal_domain::analyze_citation_impact};
///
/// let old = Statute::new("law", "Refers to 26 U.S.C. § 501", Effect::new(EffectType::Grant, "Benefit"));
/// let new = Statute::new("law", "Refers to 42 U.S.C. § 1983", Effect::new(EffectType::Grant, "Benefit"));
///
/// let diff_result = diff(&old, &new).unwrap();
/// let citation_impact = analyze_citation_impact(&diff_result);
/// assert_eq!(citation_impact.added_citations.len(), 1);
/// ```
#[must_use]
pub fn analyze_citation_impact(diff: &StatuteDiff) -> CitationImpactAnalysis {
    let (before, after) = changed_citations(diff);
    let unique = |list: &[Citation]| -> BTreeMap<String, Citation> {
        list.iter()
            .map(|c| (c.full_text.clone(), c.clone()))
            .collect()
    };
    let (before, after) = (unique(&before), unique(&after));
    let added_citations: Vec<Citation> = after
        .iter()
        .filter(|(text, _)| !before.contains_key(*text))
        .map(|(_, c)| c.clone())
        .collect();
    let removed_citations: Vec<Citation> = before
        .iter()
        .filter(|(text, _)| !after.contains_key(*text))
        .map(|(_, c)| c.clone())
        .collect();
    let affected_citations: Vec<Citation> = after
        .iter()
        .filter(|(text, _)| before.contains_key(*text))
        .map(|(_, c)| c.clone())
        .collect();

    let impact_summary = format!(
        "{} citation(s) added, {} citation(s) removed",
        added_citations.len(),
        removed_citations.len()
    );

    CitationImpactAnalysis {
        added_citations,
        removed_citations,
        affected_citations,
        impact_summary,
    }
}

/// The definitions of the old and of the new values of the changes.
fn changed_definitions(diff: &StatuteDiff) -> [BTreeMap<String, String>; 2] {
    let mut sides: [Vec<String>; 2] = [Vec::new(), Vec::new()];
    for change in &diff.changes {
        for (side, value) in sides.iter_mut().zip([&change.old_value, &change.new_value]) {
            if let Some(value) = value {
                side.extend(texts::value_texts(change, value));
            }
        }
    }
    sides.map(|texts| terms::definitions(texts.iter().map(String::as_str)))
}

/// Compares two sets of definitions and looks for uses of the terms that
/// differ in the located texts.
fn term_impact(
    old: &BTreeMap<String, String>,
    new: &BTreeMap<String, String>,
    used_in: &[texts::Located],
) -> DefinedTermImpactAnalysis {
    let mut added_terms = Vec::new();
    let mut removed_terms = Vec::new();
    let mut modified_terms = Vec::new();
    let mut affected_terms = Vec::new();
    let names: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    for name in names {
        let (before, after) = (old.get(name), new.get(name));
        if before == after {
            continue;
        }
        let mut references = Vec::new();
        for located in used_in {
            if !references.contains(&located.location) && terms::uses(&located.text, name) {
                references.push(located.location.clone());
            }
        }
        let term = |definition: &String| DefinedTerm {
            references: references.clone(),
            ..DefinedTerm::new(name, definition)
        };
        match (before, after) {
            (Some(a), Some(b)) => modified_terms.push((term(a), term(b))),
            (None, Some(b)) => added_terms.push(term(b)),
            (Some(a), None) => removed_terms.push(term(a)),
            (None, None) => {}
        }
        if let Some(definition) = after.or(before)
            && !references.is_empty()
        {
            affected_terms.push(term(definition));
        }
    }

    let impact_summary = format!(
        "{} term(s) added, {} removed, {} modified",
        added_terms.len(),
        removed_terms.len(),
        modified_terms.len()
    );

    DefinedTermImpactAnalysis {
        added_terms,
        removed_terms,
        modified_terms,
        affected_terms,
        impact_summary,
    }
}

/// Analyzes defined term impacts in a diff.
///
/// Definitions are read from `"Term" means ...` (also `shall mean`,
/// `is defined as`, `refers to`) and `「用語」とは...`. A term that was added,
/// removed or redefined is listed in `affected_terms`, with the places in
/// `references`, when a changed text uses it. A diff carries only what
/// changed; [`analyze_defined_terms_in`] searches the whole statutes.
#[must_use]
pub fn analyze_defined_terms(diff: &StatuteDiff) -> DefinedTermImpactAnalysis {
    let [old, new] = changed_definitions(diff);
    let mut used_in = Vec::new();
    for change in &diff.changes {
        for value in [&change.old_value, &change.new_value].into_iter().flatten() {
            for text in texts::value_texts(change, value) {
                used_in.push(texts::Located {
                    location: change.target.to_string(),
                    text,
                });
            }
        }
    }
    term_impact(&old, &new, &used_in)
}

/// [`analyze_defined_terms`] over two whole versions of a statute: the
/// definitions of each and the uses in the new version.
#[must_use]
pub fn analyze_defined_terms_in(old: &Statute, new: &Statute) -> DefinedTermImpactAnalysis {
    let define =
        |texts: &[texts::Located]| terms::definitions(texts.iter().map(|t| t.text.as_str()));
    let (before, after) = (texts::statute_texts(old), texts::statute_texts(new));
    term_impact(&define(&before), &define(&after), &after)
}

/// What follows each occurrence of a keyword, or of its plural, as a word of
/// its own: "subsection" is not a section, and a party is not a part.
fn after_keyword<'a>(text: &'a str, keyword: &'a str) -> impl Iterator<Item = &'a str> {
    let in_word = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
    text.match_indices(keyword).filter_map(move |(at, _)| {
        let after = &text[at + keyword.len()..];
        let after = after.strip_prefix('s').unwrap_or(after);
        let whole = !text[..at].ends_with(in_word) && !after.starts_with(char::is_alphabetic);
        whole.then_some(after)
    })
}

/// The number after a keyword, before the next keyword.
fn extract_number_after(text: &str, keyword: &str) -> Option<u32> {
    const LEVELS: [&str; 6] = [
        "article",
        "section",
        "subsection",
        "paragraph",
        "chapter",
        "part",
    ];
    after_keyword(text, keyword).find_map(|after| {
        after
            .split_whitespace()
            .take_while(|word| !LEVELS.contains(&word.trim_end_matches('s')))
            .find_map(|word| word.trim_matches(|c: char| !c.is_numeric()).parse().ok())
    })
}

/// The identifier after a keyword: a word with a digit, a single letter, a
/// Roman numeral or a number in words. "As part of" names no part.
fn extract_identifier_after(text: &str, keyword: &str) -> Option<String> {
    const IN_WORDS: [&str; 12] = [
        "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven",
        "twelve",
    ];
    let is_identifier = |word: &&str| {
        let mut chars = word.chars();
        word.contains(char::is_numeric)
            || (chars.next().is_some_and(char::is_alphabetic) && chars.next().is_none())
            || word.chars().all(|c| "ivxlcdm".contains(c))
            || IN_WORDS.contains(word)
    };
    after_keyword(text, keyword)
        .filter_map(|after| {
            after
                .split_whitespace()
                .map(|word| word.trim_matches([',', '.', ';']))
                .find(|word| !word.is_empty())
        })
        .find(is_identifier)
        .map(str::to_string)
}

/// Which of the other diffs belong to a statute that refers to the statute of
/// `diff`: their texts name its id as a whole word, or their derivation
/// sources do. Nothing is reported for a diff without changes. The answer is
/// sorted and has no duplicates.
///
/// A diff holds changed texts only; to search whole statutes, and for
/// citations of sections, use [`find_cross_references`].
#[must_use]
pub fn analyze_cross_reference_impact(
    diff: &StatuteDiff,
    all_statutes: &[crate::StatuteDiff],
) -> Vec<String> {
    if diff.changes.is_empty() {
        return Vec::new();
    }
    let id = diff.statute_id.as_str();
    let cites = |other: &StatuteDiff| {
        other.changes.iter().any(|change| {
            [&change.old_value, &change.new_value]
                .into_iter()
                .flatten()
                .flat_map(|value| texts::value_texts(change, value))
                .any(|text| cross_references::names(&text, id))
        })
    };
    all_statutes
        .iter()
        .filter(|other| other.statute_id != id && cites(other))
        .map(|other| other.statute_id.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_legal_structure_parse() {
        let structure = LegalStructure::parse("Article 5, Section 2(a)");
        assert_eq!(structure.article, Some(5));
        assert_eq!(structure.section, Some("2(a)".to_string()));
    }

    #[test]
    fn test_legal_structure_depth() {
        let mut structure = LegalStructure::new();
        assert_eq!(structure.depth(), 0);

        structure.article = Some(1);
        assert_eq!(structure.depth(), 1);

        structure.section = Some("2".to_string());
        assert_eq!(structure.depth(), 2);
    }

    #[test]
    fn test_citation_usc() {
        let citation = Citation::new("26 U.S.C. § 501(c)(3)");
        assert_eq!(citation.citation_type, CitationType::USCode);
        assert!(citation.title.is_some());
    }

    #[test]
    fn test_citation_cfr() {
        let citation = Citation::new("26 C.F.R. § 1.501");
        assert_eq!(citation.citation_type, CitationType::CFR);
    }

    #[test]
    fn test_citation_internal() {
        let citation = Citation::new("§ 123");
        assert_eq!(citation.citation_type, CitationType::Internal);
    }

    #[test]
    fn test_defined_term() {
        let mut term = DefinedTerm::new(
            "Qualified Benefit",
            "A benefit meeting criteria X, Y, and Z",
        );
        assert_eq!(term.term, "Qualified Benefit");
        assert_eq!(term.references.len(), 0);

        term.add_reference("Section 5".to_string());
        assert_eq!(term.references.len(), 1);

        term.add_reference("Section 5".to_string());
        assert_eq!(term.references.len(), 1); // Should not duplicate
    }

    #[test]
    fn test_extract_citations_usc() {
        let text = "This refers to 26 U.S.C. § 501";
        let citations = citations_in(text);
        assert!(!citations.is_empty());
    }

    #[test]
    fn test_extract_citations_section() {
        let text = "See § 123 for details";
        let citations = citations_in(text);
        assert!(!citations.is_empty());
    }
}
