//! Legal document processing and structure recognition.
//!
//! This module provides tools for parsing, analyzing, and extracting information
//! from legal documents including:
//! - Hierarchical document structure (sections, articles, clauses)
//! - Clause-level parsing
//! - Cross-statute reference resolution: a citation grammar (sections and
//!   articles, the United States Code, EU instruments, case names and
//!   reporter citations, Japanese 第N条) linked to registered statutes and
//!   cases, with byte spans
//! - Legal named entity recognition: a gazetteer plus validated rules for
//!   dates, money, durations, courts, persons, organisations, statutes and
//!   cases ([`RuleKind`])
//! - Entity extraction framework
//!
//! All offsets are byte offsets into the text that was scanned.

use chrono::NaiveDate;
use std::collections::HashMap;
use std::fmt;

mod citation;
mod matching;
mod numerals;
mod rules;

pub use rules::RuleKind;

/// Type of legal document section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum SectionType {
    /// Title of the document.
    Title,
    /// Chapter division.
    Chapter,
    /// Article within a chapter.
    Article,
    /// Section within an article.
    Section,
    /// Subsection.
    Subsection,
    /// Paragraph.
    Paragraph,
    /// Clause.
    Clause,
    /// Subclause.
    Subclause,
    /// Preamble or introduction.
    Preamble,
    /// Definitions section.
    Definitions,
    /// Appendix or schedule.
    Appendix,
}

impl fmt::Display for SectionType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SectionType::Title => write!(f, "Title"),
            SectionType::Chapter => write!(f, "Chapter"),
            SectionType::Article => write!(f, "Article"),
            SectionType::Section => write!(f, "Section"),
            SectionType::Subsection => write!(f, "Subsection"),
            SectionType::Paragraph => write!(f, "Paragraph"),
            SectionType::Clause => write!(f, "Clause"),
            SectionType::Subclause => write!(f, "Subclause"),
            SectionType::Preamble => write!(f, "Preamble"),
            SectionType::Definitions => write!(f, "Definitions"),
            SectionType::Appendix => write!(f, "Appendix"),
        }
    }
}

/// A section in a legal document.
///
/// # Examples
///
/// ```
/// use legalis_core::document_processing::{DocumentSection, SectionType};
///
/// let section = DocumentSection::new(SectionType::Article, "1", "Purpose")
///     .with_content("This Act establishes the framework for...");
///
/// assert_eq!(section.number, "1");
/// assert_eq!(section.section_type, SectionType::Article);
/// ```
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DocumentSection {
    /// Type of section.
    pub section_type: SectionType,
    /// Section number (e.g., "1", "2.1", "3(a)").
    pub number: String,
    /// Section title or heading.
    pub title: String,
    /// Section content/text.
    pub content: String,
    /// Child sections.
    pub children: Vec<DocumentSection>,
    /// Cross-references to other sections.
    pub references: Vec<String>,
}

impl DocumentSection {
    /// Creates a new document section.
    pub fn new(
        section_type: SectionType,
        number: impl Into<String>,
        title: impl Into<String>,
    ) -> Self {
        Self {
            section_type,
            number: number.into(),
            title: title.into(),
            content: String::new(),
            children: Vec::new(),
            references: Vec::new(),
        }
    }

    /// Sets the content.
    pub fn with_content(mut self, content: impl Into<String>) -> Self {
        self.content = content.into();
        self
    }

    /// Adds a child section.
    pub fn with_child(mut self, child: DocumentSection) -> Self {
        self.children.push(child);
        self
    }

    /// Adds a reference.
    pub fn with_reference(mut self, reference: impl Into<String>) -> Self {
        self.references.push(reference.into());
        self
    }

    /// Returns the full section number path (e.g., "1.2.3").
    pub fn full_path(&self) -> String {
        self.number.clone()
    }

    /// Checks if this section has children.
    pub fn has_children(&self) -> bool {
        !self.children.is_empty()
    }

    /// Returns the number of child sections.
    pub fn child_count(&self) -> usize {
        self.children.len()
    }

    /// Recursively counts all descendant sections.
    pub fn total_sections(&self) -> usize {
        1 + self
            .children
            .iter()
            .map(|c| c.total_sections())
            .sum::<usize>()
    }

    /// Finds a child section by number.
    pub fn find_child(&self, number: &str) -> Option<&DocumentSection> {
        self.children.iter().find(|c| c.number == number)
    }

    /// Finds a section by path (e.g., "1.2.3").
    pub fn find_by_path(&self, path: &str) -> Option<&DocumentSection> {
        let parts: Vec<&str> = path.split('.').collect();
        if parts.is_empty() {
            return None;
        }

        if parts[0] == self.number {
            if parts.len() == 1 {
                return Some(self);
            }
            let remaining = parts[1..].join(".");
            return self
                .children
                .iter()
                .find_map(|c| c.find_by_path(&remaining));
        }

        None
    }
}

impl fmt::Display for DocumentSection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}: {}", self.section_type, self.number, self.title)
    }
}

/// A legal document with hierarchical structure.
///
/// # Examples
///
/// ```
/// use legalis_core::document_processing::{LegalDocument, DocumentSection, SectionType};
///
/// let mut doc = LegalDocument::new("Act-2025-123", "Data Protection Act 2025");
/// doc.set_jurisdiction("US");
///
/// let section = DocumentSection::new(SectionType::Article, "1", "Definitions")
///     .with_content("In this Act...");
/// doc.add_section(section);
///
/// assert_eq!(doc.section_count(), 1);
/// ```
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LegalDocument {
    /// Document ID.
    pub id: String,
    /// Document title.
    pub title: String,
    /// Jurisdiction.
    pub jurisdiction: Option<String>,
    /// Enactment date.
    pub enacted_date: Option<NaiveDate>,
    /// Root sections.
    pub sections: Vec<DocumentSection>,
    /// Document metadata.
    pub metadata: HashMap<String, String>,
}

impl LegalDocument {
    /// Creates a new legal document.
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            jurisdiction: None,
            enacted_date: None,
            sections: Vec::new(),
            metadata: HashMap::new(),
        }
    }

    /// Sets the jurisdiction.
    pub fn set_jurisdiction(&mut self, jurisdiction: impl Into<String>) {
        self.jurisdiction = Some(jurisdiction.into());
    }

    /// Sets the enactment date.
    pub fn set_enacted_date(&mut self, date: NaiveDate) {
        self.enacted_date = Some(date);
    }

    /// Adds a section.
    pub fn add_section(&mut self, section: DocumentSection) {
        self.sections.push(section);
    }

    /// Adds metadata.
    pub fn add_metadata(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.metadata.insert(key.into(), value.into());
    }

    /// Returns the number of root sections.
    pub fn section_count(&self) -> usize {
        self.sections.len()
    }

    /// Returns the total number of sections (including nested).
    pub fn total_sections(&self) -> usize {
        self.sections.iter().map(|s| s.total_sections()).sum()
    }

    /// Finds a section by path.
    pub fn find_section(&self, path: &str) -> Option<&DocumentSection> {
        self.sections.iter().find_map(|s| s.find_by_path(path))
    }

    /// Extracts all references from the document.
    pub fn all_references(&self) -> Vec<String> {
        let mut refs = Vec::new();
        fn collect_refs(section: &DocumentSection, refs: &mut Vec<String>) {
            refs.extend(section.references.clone());
            for child in &section.children {
                collect_refs(child, refs);
            }
        }
        for section in &self.sections {
            collect_refs(section, &mut refs);
        }
        refs
    }
}

/// Type of legal reference.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum ReferenceType {
    /// Reference to a statute.
    Statute,
    /// Reference to a case.
    Case,
    /// Reference to a regulation.
    Regulation,
    /// Reference to a treaty.
    Treaty,
    /// Internal reference (within same document).
    Internal,
    /// Reference to a definition.
    Definition,
}

impl fmt::Display for ReferenceType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReferenceType::Statute => write!(f, "Statute"),
            ReferenceType::Case => write!(f, "Case"),
            ReferenceType::Regulation => write!(f, "Regulation"),
            ReferenceType::Treaty => write!(f, "Treaty"),
            ReferenceType::Internal => write!(f, "Internal"),
            ReferenceType::Definition => write!(f, "Definition"),
        }
    }
}

/// A parsed legal reference.
///
/// # Examples
///
/// ```
/// use legalis_core::document_processing::{LegalReference, ReferenceType};
///
/// let reference = LegalReference::new(
///     "Section 123 of the Data Protection Act 2025",
///     ReferenceType::Statute,
/// )
/// .with_target_id("DPA-2025")
/// .with_section("123");
///
/// assert_eq!(reference.reference_type, ReferenceType::Statute);
/// ```
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LegalReference {
    /// Raw reference text.
    pub text: String,
    /// Type of reference.
    pub reference_type: ReferenceType,
    /// Target document ID (if resolved).
    pub target_id: Option<String>,
    /// Target section (if applicable).
    pub target_section: Option<String>,
    /// Confidence score (0.0 to 1.0).
    pub confidence: f64,
}

impl LegalReference {
    /// Creates a new legal reference.
    pub fn new(text: impl Into<String>, reference_type: ReferenceType) -> Self {
        Self {
            text: text.into(),
            reference_type,
            target_id: None,
            target_section: None,
            confidence: 1.0,
        }
    }

    /// Sets the target ID.
    pub fn with_target_id(mut self, target_id: impl Into<String>) -> Self {
        self.target_id = Some(target_id.into());
        self
    }

    /// Sets the target section.
    pub fn with_section(mut self, section: impl Into<String>) -> Self {
        self.target_section = Some(section.into());
        self
    }

    /// Sets the confidence score.
    pub fn with_confidence(mut self, confidence: f64) -> Self {
        self.confidence = confidence.clamp(0.0, 1.0);
        self
    }

    /// Checks if this reference is resolved.
    pub fn is_resolved(&self) -> bool {
        self.target_id.is_some()
    }
}

/// A reference found in a text together with its position.
///
/// `start` and `end` are byte offsets into the scanned text:
/// `&text[start..end]` is the reference text.
#[derive(Debug, Clone)]
pub struct ResolvedReference {
    /// The reference and the target it was linked to, if any.
    pub reference: LegalReference,
    /// Byte offset of the first character.
    pub start: usize,
    /// Byte offset after the last character.
    pub end: usize,
}

/// Reference resolver for cross-statute citations.
///
/// The resolver recognises the citation grammar of the `citation` module
/// (sections and articles, `5 U.S.C. § 552`, `Regulation (EU) 2016/679`,
/// `Brown v. Board of Education, 347 U.S. 483`, `第709条`) and the titles
/// and aliases of registered statutes, and links them:
///
/// * `Section 5 of the Data Protection Act 2025`, `the Data Protection Act
///   2025, section 5` and `民法第709条` become one statute reference with the
///   target section;
/// * a US Code or EU citation is linked to the statute registered with
///   that code as an alias ([`ReferenceResolver::register_statute_alias`],
///   `"5 U.S.C."` and `"5 USC"` are the same code), otherwise it is a
///   reference without target;
/// * a case citation is linked to the registered case with that name
///   (exactly, or when one name is a word prefix of the other and only one
///   registered case fits) or that reporter citation
///   ([`ReferenceResolver::register_case_citation`]);
/// * a bare section or article with no instrument is an internal reference.
///
/// Titles and aliases match without regard to case and only as whole words.
/// The `confidence` of a reference is the strength of the match, not a
/// probability: 0.95 exact-case title, 0.85 title in other case, 0.90 and
/// 0.80 for aliases, +0.05 when a section is attached; 0.95 for a code or
/// case resolved to a registered target, 0.97 for a reporter citation
/// equal to a registered one, 0.80 for a case matched by name prefix;
/// 0.50 for a recognised citation that points to nothing registered; 0.70
/// for an internal section.
///
/// # Examples
///
/// ```
/// use legalis_core::document_processing::ReferenceResolver;
///
/// let mut resolver = ReferenceResolver::new();
/// resolver.register_statute("DPA-2025", "Data Protection Act 2025");
/// resolver.register_statute("GDPR", "General Data Protection Regulation");
///
/// let text = "See Section 5 of the Data Protection Act 2025";
/// let references = resolver.resolve_with_spans(text);
/// assert_eq!(references.len(), 1);
/// assert_eq!(references[0].reference.target_id.as_deref(), Some("DPA-2025"));
/// assert_eq!(references[0].reference.target_section.as_deref(), Some("5"));
/// assert_eq!(&text[references[0].start..references[0].end], "Section 5 of the Data Protection Act 2025");
/// ```
#[derive(Debug, Clone, Default)]
pub struct ReferenceResolver {
    /// Known statutes (ID -> title).
    statutes: HashMap<String, String>,
    /// Known cases (ID -> name).
    cases: HashMap<String, String>,
    /// Extra names of statutes: (ID, alias).
    aliases: Vec<(String, String)>,
    /// Reporter citations of cases: (ID, citation).
    case_citations: Vec<(String, String)>,
}

/// A registered statute name found in the text.
#[derive(Debug, Clone)]
struct TitleHit {
    id: String,
    start: usize,
    end: usize,
    exact_case: bool,
    alias: bool,
}

/// A candidate reference before overlaps are resolved.
#[derive(Debug, Clone)]
struct Candidate {
    start: usize,
    end: usize,
    reference: LegalReference,
}

impl ReferenceResolver {
    /// Creates a new reference resolver.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a statute.
    pub fn register_statute(&mut self, id: impl Into<String>, title: impl Into<String>) {
        self.statutes.insert(id.into(), title.into());
    }

    /// Registers a case.
    pub fn register_case(&mut self, id: impl Into<String>, name: impl Into<String>) {
        self.cases.insert(id.into(), name.into());
    }

    /// Registers another name or citation code of a statute: a short name
    /// ("GDPR"), a US Code title ("5 U.S.C.") or an EU instrument
    /// ("Regulation (EU) 2016/679").
    pub fn register_statute_alias(&mut self, id: impl Into<String>, alias: impl Into<String>) {
        self.aliases.push((id.into(), alias.into()));
    }

    /// Registers the reporter citation of a case ("347 U.S. 483").
    pub fn register_case_citation(&mut self, id: impl Into<String>, citation: impl Into<String>) {
        self.case_citations.push((id.into(), citation.into()));
    }

    /// Resolves references in text.
    ///
    /// The same as [`ReferenceResolver::resolve_with_spans`] without the
    /// positions.
    pub fn resolve_text(&self, text: &str) -> Vec<LegalReference> {
        self.resolve_with_spans(text)
            .into_iter()
            .map(|r| r.reference)
            .collect()
    }

    /// Resolves references in text, in order of position, with their byte
    /// spans. References do not overlap: where two readings of the same
    /// words compete the longer one wins.
    pub fn resolve_with_spans(&self, text: &str) -> Vec<ResolvedReference> {
        let hits = self.title_hits(text);
        let mut candidates: Vec<Candidate> = Vec::new();

        for found in citation::scan(text) {
            match found.kind {
                citation::CitationKind::Section => {
                    let section = found.section.clone().unwrap_or_default();
                    if let Some((hit, end)) = self.title_after_section(text, found.end, &hits) {
                        let reference = self
                            .statute_reference(&text[found.start..end], hit, true)
                            .with_section(section);
                        candidates.push(Candidate {
                            start: found.start,
                            end,
                            reference,
                        });
                    } else {
                        candidates.push(Candidate {
                            start: found.start,
                            end: found.end,
                            reference: LegalReference::new(
                                &text[found.start..found.end],
                                ReferenceType::Internal,
                            )
                            .with_section(section)
                            .with_confidence(0.7),
                        });
                    }
                }
                citation::CitationKind::UsCode | citation::CitationKind::EuInstrument => {
                    let reference_type = if found.kind == citation::CitationKind::UsCode {
                        ReferenceType::Statute
                    } else {
                        ReferenceType::Regulation
                    };
                    let mut reference =
                        LegalReference::new(&text[found.start..found.end], reference_type);
                    if let Some(section) = &found.section {
                        reference = reference.with_section(section.clone());
                    }
                    let key = found.code.as_deref().map(citation::code_key);
                    let target = key.as_ref().and_then(|key| {
                        self.aliases
                            .iter()
                            .find(|(_, alias)| &citation::code_key(alias) == key)
                            .map(|(id, _)| id.clone())
                    });
                    reference = match target {
                        Some(id) => reference.with_target_id(id).with_confidence(0.95),
                        None => reference.with_confidence(0.5),
                    };
                    candidates.push(Candidate {
                        start: found.start,
                        end: found.end,
                        reference,
                    });
                }
                citation::CitationKind::JapaneseArticle => {
                    candidates.push(Candidate {
                        start: found.start,
                        end: found.end,
                        reference: LegalReference::new(
                            &text[found.start..found.end],
                            ReferenceType::Internal,
                        )
                        .with_section(found.section.clone().unwrap_or_default())
                        .with_confidence(0.7),
                    });
                }
                citation::CitationKind::Case => {
                    candidates.push(Candidate {
                        start: found.start,
                        end: found.end,
                        reference: self.case_reference(text, &found),
                    });
                }
            }
        }

        // After the citations: where a title and a citation have the same
        // span (an alias that is itself a citation) the citation wins, as
        // the sort below is stable.
        for hit in &hits {
            candidates.push(self.title_candidate(text, hit));
        }

        candidates.sort_by_key(|c| (c.start, std::cmp::Reverse(c.end)));
        let mut out: Vec<ResolvedReference> = Vec::new();
        let mut covered = 0usize;
        for candidate in candidates {
            if candidate.start < covered {
                continue;
            }
            covered = candidate.end;
            out.push(ResolvedReference {
                reference: candidate.reference,
                start: candidate.start,
                end: candidate.end,
            });
        }
        out
    }

    /// Finds the target statute for a reference.
    pub fn find_target(&self, reference: &LegalReference) -> Option<String> {
        reference.target_id.clone()
    }

    /// Every title and alias occurrence, the longest names first and no
    /// overlaps.
    fn title_hits(&self, text: &str) -> Vec<TitleHit> {
        let mut names: Vec<(&str, &str, bool)> = self
            .statutes
            .iter()
            .map(|(id, title)| (id.as_str(), title.as_str(), false))
            .chain(
                self.aliases
                    .iter()
                    .map(|(id, alias)| (id.as_str(), alias.as_str(), true)),
            )
            .collect();
        names.sort_by(|a, b| {
            b.1.chars()
                .count()
                .cmp(&a.1.chars().count())
                .then_with(|| a.0.cmp(b.0))
                .then_with(|| a.1.cmp(b.1))
        });
        let mut hits: Vec<TitleHit> = Vec::new();
        for (id, name, alias) in names {
            for m in matching::find_name(text, name) {
                let overlaps = hits.iter().any(|h| m.start < h.end && h.start < m.end);
                if !overlaps {
                    hits.push(TitleHit {
                        id: id.to_string(),
                        start: m.start,
                        end: m.end,
                        exact_case: m.exact_case,
                        alias,
                    });
                }
            }
        }
        hits.sort_by_key(|h| h.start);
        hits
    }

    fn statute_reference(&self, text: &str, hit: &TitleHit, with_section: bool) -> LegalReference {
        let base = match (hit.alias, hit.exact_case) {
            (false, true) => 0.95,
            (false, false) => 0.85,
            (true, true) => 0.90,
            (true, false) => 0.80,
        };
        let bonus = if with_section { 0.05 } else { 0.0 };
        LegalReference::new(text, ReferenceType::Statute)
            .with_target_id(hit.id.clone())
            .with_confidence(f64::min(base + bonus, 1.0))
    }

    /// A title hit, extended by an adjacent section ("Title, section 5",
    /// "民法第709条").
    fn title_candidate(&self, text: &str, hit: &TitleHit) -> Candidate {
        let rest = &text[hit.end..];
        let mut end = hit.end;
        let mut section = None;
        let trimmed = rest.trim_start_matches([' ', '\t', ',']);
        let skipped = rest.len() - trimmed.len();
        let japanese = citation::scan(head(rest, 48));
        if let Some(first) = japanese
            .iter()
            .find(|c| c.kind == citation::CitationKind::JapaneseArticle && c.start == 0)
        {
            end = hit.end + first.end;
            section = first.section.clone();
        } else if let Some(first) = citation::scan(head(trimmed, 48))
            .into_iter()
            .find(|c| c.kind == citation::CitationKind::Section && c.start == 0)
        {
            end = hit.end + skipped + first.end;
            section = first.section;
        }
        let mut reference = self.statute_reference(&text[hit.start..end], hit, section.is_some());
        if let Some(section) = section {
            reference = reference.with_section(section);
        }
        Candidate {
            start: hit.start,
            end,
            reference,
        }
    }

    /// The title that follows "of the" / "in the" right after a section.
    fn title_after_section<'a>(
        &self,
        text: &str,
        position: usize,
        hits: &'a [TitleHit],
    ) -> Option<(&'a TitleHit, usize)> {
        let rest = text.get(position..)?;
        let trimmed = rest.trim_start();
        let whitespace = rest.len() - trimmed.len();
        if whitespace == 0 {
            return None;
        }
        for connector in ["of the ", "in the ", "of ", "in "] {
            let Some(head) = trimmed.get(..connector.len()) else {
                continue;
            };
            if head.eq_ignore_ascii_case(connector) {
                let at = position + whitespace + connector.len();
                if let Some(hit) = hits.iter().find(|h| h.start == at) {
                    return Some((hit, hit.end));
                }
            }
        }
        None
    }

    fn case_reference(&self, text: &str, found: &citation::Citation) -> LegalReference {
        let mut reference = LegalReference::new(&text[found.start..found.end], ReferenceType::Case);
        if let Some(reporter) = &found.reporter {
            let key = citation::code_key(reporter);
            if let Some((id, _)) = self
                .case_citations
                .iter()
                .find(|(_, cite)| citation::code_key(cite) == key)
            {
                return reference.with_target_id(id.clone()).with_confidence(0.97);
            }
        }
        if let Some(name) = &found.name {
            let wanted = normalise_case_name(name);
            let mut exact: Vec<&String> = Vec::new();
            let mut prefix: Vec<&String> = Vec::new();
            for (id, registered) in &self.cases {
                let candidate = normalise_case_name(registered);
                if candidate == wanted {
                    exact.push(id);
                } else if candidate.starts_with(&format!("{wanted} "))
                    || wanted.starts_with(&format!("{candidate} "))
                {
                    prefix.push(id);
                }
            }
            if exact.len() == 1 {
                reference = reference
                    .with_target_id(exact[0].clone())
                    .with_confidence(0.95);
                return reference;
            }
            if exact.is_empty() && prefix.len() == 1 {
                reference = reference
                    .with_target_id(prefix[0].clone())
                    .with_confidence(0.8);
                return reference;
            }
        }
        reference.with_confidence(0.5)
    }
}

/// The first `limit` bytes of `text`, cut at a character boundary.
fn head(text: &str, limit: usize) -> &str {
    let mut end = limit.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Lower-cased case name without full stops, "vs" and "v." unified.
fn normalise_case_name(name: &str) -> String {
    name.to_lowercase()
        .replace('.', "")
        .split_whitespace()
        .map(|w| if w == "vs" { "v" } else { w })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Type of legal entity in text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum EntityType {
    /// Person name.
    Person,
    /// Organization name.
    Organization,
    /// Court name.
    Court,
    /// Date.
    Date,
    /// Location/jurisdiction.
    Location,
    /// Statute or law name.
    Statute,
    /// Case name.
    Case,
    /// Legal term or concept.
    LegalTerm,
    /// Monetary amount.
    Money,
    /// Time period.
    Duration,
}

impl fmt::Display for EntityType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EntityType::Person => write!(f, "Person"),
            EntityType::Organization => write!(f, "Organization"),
            EntityType::Court => write!(f, "Court"),
            EntityType::Date => write!(f, "Date"),
            EntityType::Location => write!(f, "Location"),
            EntityType::Statute => write!(f, "Statute"),
            EntityType::Case => write!(f, "Case"),
            EntityType::LegalTerm => write!(f, "LegalTerm"),
            EntityType::Money => write!(f, "Money"),
            EntityType::Duration => write!(f, "Duration"),
        }
    }
}

/// A named entity extracted from legal text.
///
/// # Examples
///
/// ```
/// use legalis_core::document_processing::{NamedEntity, EntityType};
///
/// let entity = NamedEntity::new("Supreme Court", EntityType::Court, 0, 13)
///     .with_confidence(0.95);
///
/// assert_eq!(entity.entity_type, EntityType::Court);
/// assert_eq!(entity.text, "Supreme Court");
/// ```
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct NamedEntity {
    /// Entity text.
    pub text: String,
    /// Entity type.
    pub entity_type: EntityType,
    /// Start position in source text.
    pub start: usize,
    /// End position in source text.
    pub end: usize,
    /// Confidence score (0.0 to 1.0).
    pub confidence: f64,
    /// Additional metadata.
    pub metadata: HashMap<String, String>,
}

impl NamedEntity {
    /// Creates a new named entity.
    pub fn new(text: impl Into<String>, entity_type: EntityType, start: usize, end: usize) -> Self {
        Self {
            text: text.into(),
            entity_type,
            start,
            end,
            confidence: 1.0,
            metadata: HashMap::new(),
        }
    }

    /// Sets the confidence score.
    pub fn with_confidence(mut self, confidence: f64) -> Self {
        self.confidence = confidence.clamp(0.0, 1.0);
        self
    }

    /// Adds metadata.
    pub fn with_metadata(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.metadata.insert(key.into(), value.into());
        self
    }

    /// Returns the length of the entity text.
    pub fn len(&self) -> usize {
        self.end - self.start
    }

    /// Checks if the entity is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Legal named entity recognizer (NER).
///
/// Two sources of entities are combined:
///
/// * a **gazetteer** of patterns added with [`LegalNER::add_pattern`],
///   matched without regard to case and only as whole words (a pattern
///   that starts or ends with an ASCII letter or digit does not match
///   inside a longer word). A match in exactly the case of the pattern
///   scores 0.9, one in other case 0.7;
/// * **rules** ([`RuleKind`]): validated recognisers of dates, money,
///   durations, courts, persons, organisations, statutes and cases. They
///   are off for [`LegalNER::new`] and on for [`LegalNER::with_defaults`];
///   switch them with [`LegalNER::with_rules`] and
///   [`LegalNER::without_rules`]. The rules and their metadata are listed
///   in the `rules` module.
///
/// Where two entities overlap the longer one is kept (the gazetteer wins a
/// tie). Entities are returned in order of position; `start` and `end` are
/// byte offsets. There is no statistical model: names of persons and
/// organisations that no title, suffix or gazetteer entry introduces are
/// not found.
///
/// # Examples
///
/// ```
/// use legalis_core::document_processing::{LegalNER, EntityType};
///
/// let mut ner = LegalNER::new();
/// ner.add_pattern(EntityType::Court, "Supreme Court");
/// ner.add_pattern(EntityType::Court, "Court of Appeals");
///
/// let text = "The Supreme Court ruled that...";
/// let entities = ner.extract(text);
///
/// assert_eq!(entities.len(), 1);
/// assert_eq!(entities[0].entity_type, EntityType::Court);
///
/// let ner = LegalNER::with_defaults();
/// let entities = ner.extract("The deadline is 2025-03-31 and the fine is $500.");
/// assert_eq!(entities[0].entity_type, EntityType::Date);
/// assert_eq!(entities[1].entity_type, EntityType::Money);
/// ```
#[derive(Debug, Clone, Default)]
pub struct LegalNER {
    /// Known patterns for each entity type.
    patterns: HashMap<EntityType, Vec<String>>,
    /// Enabled rule groups.
    rules: Vec<RuleKind>,
}

impl LegalNER {
    /// Creates a new legal NER with an empty gazetteer and no rules.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a NER with default legal patterns and every rule group.
    pub fn with_defaults() -> Self {
        let mut ner = Self::new();

        // Courts
        ner.add_pattern(EntityType::Court, "Supreme Court");
        ner.add_pattern(EntityType::Court, "Court of Appeals");
        ner.add_pattern(EntityType::Court, "District Court");
        ner.add_pattern(EntityType::Court, "High Court");

        // Legal terms
        ner.add_pattern(EntityType::LegalTerm, "plaintiff");
        ner.add_pattern(EntityType::LegalTerm, "defendant");
        ner.add_pattern(EntityType::LegalTerm, "jurisdiction");
        ner.add_pattern(EntityType::LegalTerm, "statute");
        ner.add_pattern(EntityType::LegalTerm, "precedent");

        ner.rules = RuleKind::ALL.to_vec();
        ner
    }

    /// Adds a pattern for an entity type.
    pub fn add_pattern(&mut self, entity_type: EntityType, pattern: impl Into<String>) {
        self.patterns
            .entry(entity_type)
            .or_default()
            .push(pattern.into());
    }

    /// Switches rule groups on.
    #[must_use]
    pub fn with_rules(mut self, kinds: &[RuleKind]) -> Self {
        for kind in kinds {
            if !self.rules.contains(kind) {
                self.rules.push(*kind);
            }
        }
        self
    }

    /// Switches rule groups off.
    #[must_use]
    pub fn without_rules(mut self, kinds: &[RuleKind]) -> Self {
        self.rules.retain(|k| !kinds.contains(k));
        self
    }

    /// The enabled rule groups.
    pub fn enabled_rules(&self) -> &[RuleKind] {
        &self.rules
    }

    /// Extracts entities from text.
    pub fn extract(&self, text: &str) -> Vec<NamedEntity> {
        let mut candidates: Vec<NamedEntity> = Vec::new();

        let mut types: Vec<&EntityType> = self.patterns.keys().collect();
        types.sort_by_key(|t| t.to_string());
        for entity_type in types {
            let Some(patterns) = self.patterns.get(entity_type) else {
                continue;
            };
            for pattern in patterns {
                for hit in matching::find_name(text, pattern) {
                    let confidence = if hit.exact_case { 0.9 } else { 0.7 };
                    candidates.push(
                        NamedEntity::new(
                            &text[hit.start..hit.end],
                            *entity_type,
                            hit.start,
                            hit.end,
                        )
                        .with_confidence(confidence)
                        .with_metadata("rule", "gazetteer"),
                    );
                }
            }
        }
        candidates.extend(rules::run(text, &self.rules));

        // Longest first at the same start; a stable sort keeps the
        // gazetteer ahead of the rules on a tie.
        candidates.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));
        let mut entities: Vec<NamedEntity> = Vec::new();
        let mut covered = 0usize;
        for candidate in candidates {
            if candidate.start < covered {
                continue;
            }
            covered = candidate.end;
            entities.push(candidate);
        }
        entities
    }

    /// Extracts entities of a specific type.
    pub fn extract_type(&self, text: &str, entity_type: EntityType) -> Vec<NamedEntity> {
        self.extract(text)
            .into_iter()
            .filter(|e| e.entity_type == entity_type)
            .collect()
    }

    /// Returns the number of patterns registered.
    pub fn pattern_count(&self) -> usize {
        self.patterns.values().map(|v| v.len()).sum()
    }
}

/// Clause parser for legal documents.
///
/// # Examples
///
/// ```
/// use legalis_core::document_processing::ClauseParser;
///
/// let parser = ClauseParser::new();
/// let clauses = parser.parse_clauses(
///     "The party shall provide notice; The party shall maintain records; The party shall comply."
/// );
///
/// assert!(clauses.len() >= 3);
/// ```
#[derive(Debug, Clone, Default)]
pub struct ClauseParser {
    /// Minimum clause length.
    min_length: usize,
}

impl ClauseParser {
    /// Creates a new clause parser.
    pub fn new() -> Self {
        Self { min_length: 10 }
    }

    /// Sets the minimum clause length.
    pub fn with_min_length(mut self, length: usize) -> Self {
        self.min_length = length;
        self
    }

    /// Parses clauses from text.
    pub fn parse_clauses(&self, text: &str) -> Vec<String> {
        let mut clauses = Vec::new();

        // Split by semicolons and periods
        let parts: Vec<&str> = text.split([';', '.']).collect();

        for part in parts {
            let trimmed = part.trim();
            if trimmed.len() >= self.min_length {
                clauses.push(trimmed.to_string());
            }
        }

        // Also try to extract enumerated clauses (a), (b), (c)
        let enum_pattern = regex::Regex::new(r"\(([a-z])\)\s*([^(;.]+)").ok();
        if let Some(re) = enum_pattern {
            for cap in re.captures_iter(text) {
                if let Some(clause_text) = cap.get(2) {
                    let trimmed = clause_text.as_str().trim();
                    if trimmed.len() >= self.min_length {
                        clauses.push(trimmed.to_string());
                    }
                }
            }
        }

        // Remove duplicates while preserving order
        let mut seen = std::collections::HashSet::new();
        clauses.retain(|c| seen.insert(c.clone()));

        clauses
    }

    /// Parses numbered sections (1., 2., 3., etc.).
    pub fn parse_numbered_sections(&self, text: &str) -> Vec<(usize, String)> {
        let mut sections = Vec::new();

        let pattern = regex::Regex::new(r"(\d+)\.\s+([^0-9]+(?:[0-9]+[^0-9]+)*)").ok();
        if let Some(re) = pattern {
            for cap in re.captures_iter(text) {
                if let (Some(num), Some(content)) = (cap.get(1), cap.get(2))
                    && let Ok(number) = num.as_str().parse::<usize>()
                {
                    let trimmed = content.as_str().trim();
                    if trimmed.len() >= self.min_length {
                        sections.push((number, trimmed.to_string()));
                    }
                }
            }
        }

        sections
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_document_section() {
        let section = DocumentSection::new(SectionType::Article, "1", "Purpose")
            .with_content("This establishes...");

        assert_eq!(section.section_type, SectionType::Article);
        assert_eq!(section.number, "1");
        assert!(!section.content.is_empty());
    }

    #[test]
    fn test_legal_document() {
        let mut doc = LegalDocument::new("Act-2025", "Test Act");
        doc.add_section(DocumentSection::new(SectionType::Article, "1", "Test"));

        assert_eq!(doc.section_count(), 1);
        assert_eq!(doc.total_sections(), 1);
    }

    #[test]
    fn test_reference_resolver() {
        let mut resolver = ReferenceResolver::new();
        resolver.register_statute("DPA", "Data Protection Act");

        let refs = resolver.resolve_text("See the Data Protection Act");
        assert!(!refs.is_empty());
    }

    #[test]
    fn test_legal_ner() {
        let mut ner = LegalNER::new();
        ner.add_pattern(EntityType::Court, "Supreme Court");

        let entities = ner.extract("The Supreme Court ruled...");
        assert_eq!(entities.len(), 1);
        assert_eq!(entities[0].entity_type, EntityType::Court);
    }

    #[test]
    fn test_clause_parser() {
        let parser = ClauseParser::new();
        let clauses = parser.parse_clauses("Clause one; Clause two; Clause three.");

        assert_eq!(clauses.len(), 3);
    }

    fn dpa_resolver() -> ReferenceResolver {
        let mut r = ReferenceResolver::new();
        r.register_statute("DPA-2025", "Data Protection Act 2025");
        r.register_statute("MINPO", "民法");
        r.register_statute_alias("FOIA", "5 U.S.C.");
        r.register_statute_alias("GDPR", "Regulation (EU) 2016/679");
        r.register_statute_alias("DPA-2025", "DPA");
        r.register_case("BROWN", "Brown v. Board of Education");
        r.register_case_citation("ROE", "410 U.S. 113");
        r
    }

    fn assert_spans(text: &str, refs: &[ResolvedReference]) {
        let mut last = 0;
        for r in refs {
            assert_eq!(text.get(r.start..r.end), Some(r.reference.text.as_str()));
            assert!(r.start >= last, "overlap in {refs:?}");
            last = r.end;
            assert!((0.0..=1.0).contains(&r.reference.confidence));
        }
    }

    #[test]
    fn section_of_a_registered_title_is_one_reference() {
        let r = dpa_resolver();
        let text = "See Section 5(2) of the data protection act 2025 and, later, Data Protection Act 2025, s. 7.";
        let refs = r.resolve_with_spans(text);
        assert_spans(text, &refs);
        assert_eq!(refs.len(), 2);
        assert_eq!(
            &text[refs[0].start..refs[0].end],
            "Section 5(2) of the data protection act 2025"
        );
        assert_eq!(refs[0].reference.target_id.as_deref(), Some("DPA-2025"));
        assert_eq!(refs[0].reference.target_section.as_deref(), Some("5(2)"));
        // Title in another case: 0.85 plus 0.05 for the section.
        assert!((refs[0].reference.confidence - 0.90).abs() < 1e-9);
        assert_eq!(refs[1].reference.target_section.as_deref(), Some("7"));
        assert!((refs[1].reference.confidence - 1.0).abs() < 1e-9);
    }

    #[test]
    fn confidence_depends_on_the_match() {
        let r = dpa_resolver();
        let exact = r.resolve_text("the Data Protection Act 2025 applies");
        let other_case = r.resolve_text("the DATA PROTECTION ACT 2025 applies");
        let alias = r.resolve_text("under the DPA");
        assert!((exact[0].confidence - 0.95).abs() < 1e-9);
        assert!((other_case[0].confidence - 0.85).abs() < 1e-9);
        assert!((alias[0].confidence - 0.90).abs() < 1e-9);
    }

    #[test]
    fn names_match_whole_words_only() {
        let r = dpa_resolver();
        assert!(r.resolve_text("the DPAs and the DPAX").is_empty());
        assert!(r.resolve_text("nothing relevant here").is_empty());
    }

    #[test]
    fn us_code_and_eu_citations_are_linked_through_aliases() {
        let r = dpa_resolver();
        let text = "5 USC § 552(b), 7 U.S.C. § 136, Regulation (EU) 2016/679, Directive 95/46/EC";
        let refs = r.resolve_with_spans(text);
        assert_spans(text, &refs);
        assert_eq!(refs.len(), 4);
        assert_eq!(refs[0].reference.target_id.as_deref(), Some("FOIA"));
        assert_eq!(refs[0].reference.target_section.as_deref(), Some("552(b)"));
        // Title 7 is not registered: recognised but unresolved.
        assert_eq!(refs[1].reference.target_id, None);
        assert!((refs[1].reference.confidence - 0.5).abs() < 1e-9);
        assert_eq!(refs[2].reference.target_id.as_deref(), Some("GDPR"));
        assert_eq!(refs[2].reference.reference_type, ReferenceType::Regulation);
        assert_eq!(refs[3].reference.target_id, None);
    }

    #[test]
    fn japanese_articles_link_to_the_named_law() {
        let r = dpa_resolver();
        let text = "民法第709条及び第90条の2第1項、民法 第七百十条";
        let refs = r.resolve_with_spans(text);
        assert_spans(text, &refs);
        assert_eq!(refs.len(), 4);
        assert_eq!(refs[0].reference.target_id.as_deref(), Some("MINPO"));
        assert_eq!(refs[0].reference.target_section.as_deref(), Some("709"));
        assert_eq!(&text[refs[0].start..refs[0].end], "民法第709条");
        // A bare article is internal.
        assert_eq!(refs[1].reference.reference_type, ReferenceType::Internal);
        assert_eq!(refs[1].reference.target_section.as_deref(), Some("90-2(1)"));
        // The law name alone, then the article that follows after a space.
        assert_eq!(refs[2].reference.target_id.as_deref(), Some("MINPO"));
        assert_eq!(refs[3].reference.target_section.as_deref(), Some("710"));
    }

    #[test]
    fn cases_are_linked_by_name_and_by_reporter() {
        let r = dpa_resolver();
        let text = "See Brown v. Board of Education, 347 U.S. 483 (1954); also Brown v. Board; \
                    Roe v. Wade, 410 U.S. 113 (1973); Doe v. Smith.";
        let refs = r.resolve_with_spans(text);
        assert_spans(text, &refs);
        assert_eq!(refs.len(), 4);
        assert_eq!(refs[0].reference.target_id.as_deref(), Some("BROWN"));
        assert!((refs[0].reference.confidence - 0.95).abs() < 1e-9);
        assert_eq!(refs[1].reference.target_id.as_deref(), Some("BROWN"));
        assert!((refs[1].reference.confidence - 0.8).abs() < 1e-9);
        assert_eq!(refs[2].reference.target_id.as_deref(), Some("ROE"));
        assert!((refs[2].reference.confidence - 0.97).abs() < 1e-9);
        assert_eq!(refs[3].reference.target_id, None);
        assert!((refs[3].reference.confidence - 0.5).abs() < 1e-9);
    }

    #[test]
    fn an_ambiguous_case_prefix_is_not_resolved() {
        let mut r = ReferenceResolver::new();
        r.register_case("A", "Smith v. Jones Holdings");
        r.register_case("B", "Smith v. Jones Brothers");
        let refs = r.resolve_text("Smith v. Jones was cited.");
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].target_id, None);
    }

    #[test]
    fn bare_sections_stay_internal_and_old_behaviour_is_kept() {
        let r = ReferenceResolver::new();
        let refs = r.resolve_text("as in Section 12 above");
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].reference_type, ReferenceType::Internal);
        assert_eq!(refs[0].target_section.as_deref(), Some("12"));
    }

    #[test]
    fn resolver_never_panics_on_mutated_text() {
        use crate::sim_rng::SimRng;
        let r = dpa_resolver();
        let seed: Vec<char> = "Section 5(2) of the Data Protection Act 2025; 5 U.S.C. § 552; \
            Brown v. Board of Education, 347 U.S. 483 (1954); 民法第709条; Regulation (EU) 2016/679"
            .chars()
            .collect();
        let noise = [
            '§', '民', '第', '条', 'é', '(', ')', ' ', '.', 'v', '9', '\u{0}',
        ];
        let mut rng = SimRng::seed_from_u64(99);
        for _ in 0..600 {
            let mut text = seed.clone();
            for _ in 0..rng.gen_range_u64(1, 6).unwrap_or(1) {
                let pos = rng.gen_range_u64(0, text.len() as u64).unwrap_or(0) as usize;
                match rng.gen_range_u64(0, 3).unwrap_or(0) {
                    0 => {
                        text.remove(pos);
                    }
                    1 => {
                        let c =
                            noise[rng.gen_range_u64(0, noise.len() as u64).unwrap_or(0) as usize];
                        text.insert(pos, c);
                    }
                    _ => {
                        let c =
                            noise[rng.gen_range_u64(0, noise.len() as u64).unwrap_or(0) as usize];
                        text[pos] = c;
                    }
                }
            }
            let text: String = text.into_iter().collect();
            let refs = r.resolve_with_spans(&text);
            assert_spans(&text, &refs);
            let ner = LegalNER::with_defaults();
            let entities = ner.extract(&text);
            let mut last = 0;
            for e in &entities {
                assert_eq!(text.get(e.start..e.end), Some(e.text.as_str()));
                assert!(e.start >= last);
                last = e.end;
            }
        }
    }

    #[test]
    fn gazetteer_is_word_bounded_and_case_aware() {
        let mut ner = LegalNER::new();
        ner.add_pattern(EntityType::Court, "Supreme Court");
        let text = "The Supreme Court, the supreme court and the Supreme Courtroom.";
        let found = ner.extract(text);
        assert_eq!(found.len(), 2);
        assert!((found[0].confidence - 0.9).abs() < 1e-9);
        assert!((found[1].confidence - 0.7).abs() < 1e-9);
        assert!(found[0].start < found[1].start);
        // Without rules, nothing but the gazetteer is found.
        assert!(ner.extract("2021-03-04 and $5").is_empty());
    }

    #[test]
    fn defaults_find_dates_money_durations_and_citations() {
        let ner = LegalNER::with_defaults();
        let text = "On March 5, 2022 the Supreme Court fined Acme Holdings Inc. $2.5 million \
                    and gave it thirty (30) days under 5 U.S.C. § 552; 令和3年4月1日、三百万円。";
        let entities = ner.extract(text);
        let kinds: Vec<(EntityType, &str)> = entities
            .iter()
            .map(|e| (e.entity_type, e.text.as_str()))
            .collect();
        assert_eq!(
            kinds,
            vec![
                (EntityType::Date, "March 5, 2022"),
                (EntityType::Court, "Supreme Court"),
                (EntityType::Organization, "Acme Holdings Inc."),
                (EntityType::Money, "$2.5 million"),
                (EntityType::Duration, "thirty (30) days"),
                (EntityType::Statute, "5 U.S.C. § 552"),
                (EntityType::Date, "令和3年4月1日"),
                (EntityType::Money, "三百万円"),
            ]
        );
        // The same court span is found by the gazetteer and the rule: one
        // entity, and the gazetteer's.
        assert_eq!(
            entities[1].metadata.get("rule").map(String::as_str),
            Some("gazetteer")
        );
        // Confidence is not one constant.
        let distinct: std::collections::BTreeSet<u64> = entities
            .iter()
            .map(|e| (e.confidence * 100.0).round() as u64)
            .collect();
        assert!(distinct.len() > 2);
    }

    #[test]
    fn rules_can_be_switched_off() {
        let ner = LegalNER::with_defaults().without_rules(&[RuleKind::Date, RuleKind::Money]);
        let found = ner.extract("2021-03-04 and $5 and 10 days");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].entity_type, EntityType::Duration);
        assert_eq!(ner.enabled_rules().len(), RuleKind::ALL.len() - 2);
    }
}
