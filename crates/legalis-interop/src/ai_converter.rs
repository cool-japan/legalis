//! Conversion utilities: format detection, recovery, structure inference,
//! migration suggestions and format documentation.
//!
//! All of them work by rules. A language model takes part only in the
//! `*_with_model` methods, which need a [`LegalTextModel`]; without one they
//! answer with a "not configured" error.

#[cfg(feature = "llm")]
pub use crate::ai_model::ProviderModel;
pub use crate::ai_model::{LegalTextModel, ModelFuture};
use crate::labels::{Labelled, labelled};
use crate::{ConversionReport, InteropError, InteropResult, LegalConverter, LegalFormat};
use legalis_core::Statute;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// AI-powered format detector
pub struct AIFormatDetector {
    /// Confidence threshold for format detection (0.0 to 1.0)
    pub confidence_threshold: f64,
}

/// Format detection result with AI confidence
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AIFormatDetection {
    /// Detected format
    pub format: LegalFormat,
    /// Confidence score (0.0 to 1.0)
    pub confidence: f64,
    /// Reasoning for detection
    pub reasoning: String,
    /// Alternative formats considered
    pub alternatives: Vec<(LegalFormat, f64)>,
}

impl AIFormatDetector {
    /// Creates a new AI format detector with default threshold
    pub fn new() -> Self {
        Self {
            confidence_threshold: 0.7,
        }
    }

    /// Creates a new AI format detector with custom threshold
    pub fn with_threshold(threshold: f64) -> Self {
        Self {
            confidence_threshold: threshold.clamp(0.0, 1.0),
        }
    }

    /// Detects the format by the markers that the content has.
    ///
    /// The confidence of a format is the part of its markers that are in the
    /// content. This is a rule, no language model; for one, see
    /// [`Self::detect_with_model`].
    ///
    /// # Errors
    ///
    /// [`InteropError::ParseError`] when no format reaches
    /// [`Self::confidence_threshold`].
    pub fn detect(&self, content: &str) -> InteropResult<AIFormatDetection> {
        let mut scores = marker_scores(content);
        match scores.first() {
            Some(best) if best.ratio() >= self.confidence_threshold => {}
            _ => {
                return Err(InteropError::ParseError(
                    "Could not detect format with sufficient confidence".to_string(),
                ));
            }
        }
        let best = scores.remove(0);
        Ok(AIFormatDetection {
            format: best.format,
            confidence: best.ratio(),
            reasoning: format!(
                "{} of {} markers: {}",
                best.found.len(),
                best.markers,
                best.found.join(", ")
            ),
            alternatives: scores
                .iter()
                .take(3)
                .map(|m| (m.format, m.ratio()))
                .collect(),
        })
    }
}

/// The markers of the formats that the detector knows.
const MARKERS: [(LegalFormat, &[&str]); 16] = [
    (
        LegalFormat::Basel3,
        &[
            "{",
            "\"capital_requirements\"",
            "\"liquidity_requirements\"",
        ],
    ),
    (
        LegalFormat::MiFID2,
        &["{", "\"transactions\"", "\"entity_lei\""],
    ),
    (LegalFormat::Xbrl, &["{", "\"facts\"", "\"contexts\""]),
    (
        LegalFormat::FinReg,
        &["{", "\"requirements\"", "\"thresholds\""],
    ),
    (LegalFormat::CommonForm, &["{", "\"content\"", "\"form\""]),
    (LegalFormat::Cicero, &["{", "\"template\"", "\"cicero\""]),
    (LegalFormat::RegML, &["<RegML"]),
    (LegalFormat::AkomaNtoso, &["<akomaNtoso"]),
    (LegalFormat::LegalRuleML, &["LegalRuleML"]),
    (LegalFormat::Bpmn, &["<definitions", "BPMN", "<process"]),
    (
        LegalFormat::Xbrl,
        &["<xbrl", "http://www.xbrl.org/2003/instance"],
    ),
    (LegalFormat::Formex, &["<FORMEX"]),
    (LegalFormat::Niem, &["<", "xmlns:niem"]),
    (
        LegalFormat::Catala,
        &["declaration", "scope", "consequence"],
    ),
    (LegalFormat::Stipula, &["party", "asset", "agreement"]),
    (LegalFormat::L4, &["RULE ", "WHEN ", "THEN "]),
];

struct Markers {
    format: LegalFormat,
    found: Vec<&'static str>,
    markers: usize,
}

impl Markers {
    fn ratio(&self) -> f64 {
        self.found.len() as f64 / self.markers as f64
    }
}

/// Whether `content` has `marker`; an XML element name may have a prefix.
fn has_marker(content: &str, marker: &str) -> bool {
    match marker.strip_prefix('<') {
        Some(name) if !name.is_empty() => content.match_indices(name).any(|(at, _)| {
            let before = content.get(..at).unwrap_or_default();
            let prefixed = before.strip_suffix(':').is_some_and(|b| {
                b.trim_end_matches(|c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
                    .ends_with('<')
            });
            before.ends_with('<') || prefixed
        }),
        _ => content.contains(marker),
    }
}

/// The formats with a marker in `content` other than the mere syntax, the
/// best first.
fn marker_scores(content: &str) -> Vec<Markers> {
    let mut scores: Vec<Markers> = MARKERS
        .iter()
        .map(|(format, markers)| Markers {
            format: *format,
            found: markers
                .iter()
                .copied()
                .filter(|m| has_marker(content, m))
                .collect(),
            markers: markers.len(),
        })
        .filter(|m| m.found.iter().any(|f| !matches!(*f, "{" | "<")))
        .collect();
    scores.sort_by(|a, b| {
        b.ratio()
            .total_cmp(&a.ratio())
            .then_with(|| b.found.len().cmp(&a.found.len()))
    });
    let mut seen = Vec::new();
    scores.retain(|m| {
        let new = !seen.contains(&m.format);
        seen.push(m.format);
        new
    });
    scores
}

/// The confidence of the detector that `content` is of `format`.
pub(crate) fn marker_confidence(content: &str, format: LegalFormat) -> f64 {
    marker_scores(content)
        .iter()
        .find(|m| m.format == format)
        .map_or(0.0, Markers::ratio)
}

impl Default for AIFormatDetector {
    fn default() -> Self {
        Self::new()
    }
}

/// Recovery of what a conversion lost, from the source document.
pub struct LossyConversionRecovery {
    /// Whether to also read conditions from the wording of the source for
    /// statutes that have none. This is a guess by rules and can be wrong.
    pub aggressive: bool,
}

impl LossyConversionRecovery {
    /// Creates a new recovery system with conservative settings
    pub fn new() -> Self {
        Self { aggressive: false }
    }

    /// Creates a recovery system with aggressive settings
    pub fn aggressive() -> Self {
        Self { aggressive: true }
    }

    /// Restores what `statutes` lack and `original_source` states.
    ///
    /// The source is read again in the source format of `report`; a statute
    /// gets the conditions, exceptions, discretion, dates, addressees and
    /// parameters that its counterpart with the same id has and it lacks.
    /// A jurisdiction and an effective date are also taken from labelled
    /// fields (`jurisdiction:`, `effective_date:`): one in the section of a
    /// statute for that statute, one before the first provision for all, any
    /// other for none (see [`Self::recover_with_notes`]). Each is marked in the
    /// parameters of the effect. Nothing that is there is changed, and a
    /// lossless conversion is left alone.
    ///
    /// # Errors
    ///
    /// None at present; a source that cannot be read again restores what its
    /// labelled fields say.
    pub fn recover(
        &self,
        statutes: &[Statute],
        report: &ConversionReport,
        original_source: &str,
    ) -> InteropResult<Vec<Statute>> {
        self.recover_with_notes(statutes, report, original_source)
            .map(|(recovered, _)| recovered)
    }

    /// [`Self::recover`], and what the source states without saying about
    /// which statute.
    ///
    /// # Errors
    ///
    /// As [`Self::recover`].
    pub fn recover_with_notes(
        &self,
        statutes: &[Statute],
        report: &ConversionReport,
        original_source: &str,
    ) -> InteropResult<(Vec<Statute>, Vec<String>)> {
        let mut recovered = statutes.to_vec();
        if report.warnings.is_empty() && report.unsupported_features.is_empty() {
            return Ok((recovered, Vec::new()));
        }
        if let Some(format) = report.source_format
            && let Ok((original, _)) = LegalConverter::new().import(original_source, format)
        {
            for statute in &mut recovered {
                if let Some(source) = original.iter().find(|o| o.id == statute.id) {
                    restore(statute, source);
                }
            }
        }
        let mut jurisdictions = labelled(original_source, JURISDICTION_LABEL, &recovered);
        let mut dates = labelled(original_source, DATE_LABEL, &recovered);
        for (n, statute) in recovered.iter_mut().enumerate() {
            let value = |found: &mut Labelled| found.values.get_mut(n).and_then(Option::take);
            if statute.jurisdiction.is_none()
                && let Some(jurisdiction) = value(&mut jurisdictions)
            {
                statute.jurisdiction = Some(jurisdiction);
                mark(statute, "jurisdiction");
            }
            let date = value(&mut dates)
                .and_then(|d| chrono::NaiveDate::parse_from_str(&d, "%Y-%m-%d").ok());
            if statute.temporal_validity.effective_date.is_none()
                && let Some(date) = date
            {
                statute.temporal_validity.effective_date = Some(date);
                mark(statute, "effective_date");
            }
        }
        let named = |field: &str, found: Labelled| {
            let notes = found.notes.into_iter();
            notes
                .map(|note| format!("{field} not recovered: {note}"))
                .collect::<Vec<_>>()
        };
        let mut notes = named("jurisdiction", jurisdictions);
        notes.extend(named("effective_date", dates));
        if self.aggressive {
            let inferred = SemanticStructureInference::new().infer_structure(original_source)?;
            for statute in &mut recovered {
                if statute.preconditions.is_empty()
                    && let Some(found) = inferred
                        .iter()
                        .find(|i| i.effect.description.contains(&statute.effect.description))
                    && !statute.effect.description.is_empty()
                    && !found.preconditions.is_empty()
                {
                    statute.preconditions.clone_from(&found.preconditions);
                    mark(statute, "preconditions");
                }
            }
        }
        Ok((recovered, notes))
    }
}

const JURISDICTION_LABEL: &str = r#"(?im)^[ \t]*"?(?:jurisdiction|dcterms:coverage)"?[ \t]*[:=][ \t]*"?([^"\r\n,<]+)|<dcterms:coverage>([^<]+)<"#;
const DATE_LABEL: &str = r#"(?im)^[ \t]*"?(?:effective[_ ]?date|eli:date_entry_into_force)"?[ \t]*[:=][ \t]*"?(\d{4}-\d{2}-\d{2})|<eli:date_entry_into_force[^>]*>(\d{4}-\d{2}-\d{2})<"#;

/// Notes in the statute that `field` was recovered.
fn mark(statute: &mut Statute, field: &str) {
    let parameters = &mut statute.effect.parameters;
    let list = parameters.entry("recovered".to_string()).or_default();
    if !list.is_empty() {
        list.push(',');
    }
    list.push_str(field);
}

/// The conditions that all have to hold, with the `AND`s taken apart.
fn conjuncts(conditions: &[legalis_core::Condition]) -> Vec<&legalis_core::Condition> {
    let mut open: Vec<&legalis_core::Condition> = conditions.iter().rev().collect();
    let mut found = Vec::new();
    while let Some(condition) = open.pop() {
        match condition {
            legalis_core::Condition::And(a, b) => open.extend([&**b, &**a]),
            other => found.push(other),
        }
    }
    found
}

fn restore(statute: &mut Statute, source: &Statute) {
    // What is left of the conditions is all in the source: the others were
    // lost. Conditions that differ are left alone.
    let (left, stated) = (
        conjuncts(&statute.preconditions),
        conjuncts(&source.preconditions),
    );
    if left.len() < stated.len() && left.iter().all(|c| stated.contains(c)) {
        statute.preconditions.clone_from(&source.preconditions);
    }
    for exception in &source.exceptions {
        if !statute.exceptions.iter().any(|e| e.id == exception.id) {
            statute.exceptions.push(exception.clone());
        }
    }
    if statute.discretion_logic.is_none() {
        statute
            .discretion_logic
            .clone_from(&source.discretion_logic);
    }
    let validity = &mut statute.temporal_validity;
    let from = &source.temporal_validity;
    validity.effective_date = validity.effective_date.or(from.effective_date);
    validity.expiry_date = validity.expiry_date.or(from.expiry_date);
    if statute.jurisdiction.is_none() {
        statute.jurisdiction.clone_from(&source.jurisdiction);
    }
    if statute.applies_to.is_empty() {
        statute.applies_to.clone_from(&source.applies_to);
    }
    if statute.derives_from.is_empty() {
        statute.derives_from.clone_from(&source.derives_from);
    }
    for (name, value) in &source.effect.parameters {
        statute
            .effect
            .parameters
            .entry(name.clone())
            .or_insert_with(|| value.clone());
    }
}

impl Default for LossyConversionRecovery {
    fn default() -> Self {
        Self::new()
    }
}

/// Structure inference for unstructured legal text, by rules.
pub struct SemanticStructureInference;

impl SemanticStructureInference {
    /// Creates a new semantic structure inference engine
    pub fn new() -> Self {
        Self
    }

    /// Reads provisions from plain text.
    ///
    /// Headings (`Part`, `Chapter`, `Section`, `Article`, `§`) and numbered
    /// paragraphs `(1)` and points `(a)` give the place of a provision, kept
    /// in the parameters of its effect. A block with a modal word is a
    /// provision; its modality is the effect, its conditional clauses are the
    /// preconditions, and the provisions it cites are in the parameter
    /// `citations`. Only fixed phrases are understood; other conditions are
    /// kept as text. No language model is involved; for one, see
    /// [`Self::infer_with_model`].
    ///
    /// # Errors
    ///
    /// None at present.
    pub fn infer_structure(&self, text: &str) -> InteropResult<Vec<Statute>> {
        Ok(crate::ai_inference::infer(text))
    }
}

impl Default for SemanticStructureInference {
    fn default() -> Self {
        Self::new()
    }
}

/// Format migration suggestions
pub struct FormatMigrationSuggester;

/// Migration suggestion
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationSuggestion {
    /// Source format
    pub from: LegalFormat,
    /// Target format
    pub to: LegalFormat,
    /// Confidence score (0.0 to 1.0)
    pub confidence: f64,
    /// Reasoning
    pub reasoning: String,
    /// Estimated information loss (0.0 to 1.0, where 0 is lossless)
    pub estimated_loss: f64,
    /// Recommended preprocessing steps
    pub preprocessing: Vec<String>,
}

impl FormatMigrationSuggester {
    /// Creates a new migration suggester
    pub fn new() -> Self {
        Self
    }

    /// Suggests target formats and measures what each loses of `statutes`.
    ///
    /// Candidates follow from the parameters of the statutes and from the
    /// desired features `xml` and `json`. Each is tried: the statutes are
    /// exported and read back, and `confidence` is the fidelity of the result
    /// ([`crate::fidelity::FidelityAnalyzer::calculate_fidelity`]),
    /// `estimated_loss` what it lacks. A format that cannot write or read
    /// them loses everything; the reasoning says why.
    pub fn suggest_migration(
        &self,
        statutes: &[Statute],
        current_format: LegalFormat,
        desired_features: &[String],
    ) -> Vec<MigrationSuggestion> {
        let has = |names: &[&str]| {
            statutes
                .iter()
                .any(|s| names.iter().any(|n| s.effect.parameters.contains_key(*n)))
        };
        let mut candidates: Vec<(LegalFormat, &str)> = Vec::new();
        if has(&["capital_type", "liquidity_type", "value"]) {
            candidates.push((LegalFormat::Xbrl, "financial metrics"));
            candidates.push((LegalFormat::Basel3, "capital or liquidity figures"));
        }
        if has(&["requirement_type", "regulation_id"]) {
            candidates.push((LegalFormat::RegML, "regulatory provisions"));
        }
        if has(&["party", "asset"]) {
            candidates.push((LegalFormat::Cicero, "contractual elements"));
        }
        for feature in desired_features {
            match feature.as_str() {
                "xml" => candidates.push((LegalFormat::AkomaNtoso, "XML was asked for")),
                "json" => candidates.push((LegalFormat::CommonForm, "JSON was asked for")),
                _ => {}
            }
        }

        let mut suggestions: Vec<MigrationSuggestion> = candidates
            .into_iter()
            .map(|(to, why)| {
                let (fidelity, notes, preprocessing) = match round_trip(statutes, to) {
                    Ok((fidelity, losses)) => (
                        fidelity,
                        format!("read back with fidelity {fidelity:.2}"),
                        losses,
                    ),
                    Err(error) => (0.0, format!("not convertible: {error}"), Vec::new()),
                };
                MigrationSuggestion {
                    from: current_format,
                    to,
                    confidence: fidelity,
                    reasoning: format!("Candidate for {why}; {notes}"),
                    estimated_loss: 1.0 - fidelity,
                    preprocessing,
                }
            })
            .collect();
        suggestions.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
        suggestions
    }
}

/// Exports `statutes` to `format` and reads them back: the fidelity of the
/// result and what the export says it loses.
pub(crate) fn round_trip(
    statutes: &[Statute],
    format: LegalFormat,
) -> InteropResult<(f64, Vec<String>)> {
    let mut converter = LegalConverter::new();
    let (output, report) = converter.export(statutes, format)?;
    let (back, _) = converter.import(&output, format)?;
    let score = crate::fidelity::FidelityAnalyzer::new().calculate_fidelity(statutes, &back);
    Ok((score.overall.clamp(0.0, 1.0), report.unsupported_features))
}

impl Default for FormatMigrationSuggester {
    fn default() -> Self {
        Self::new()
    }
}

/// Automated format documentation generator
pub struct FormatDocumentationGenerator;

/// Generated documentation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormatDocumentation {
    /// Format name
    pub format: LegalFormat,
    /// Summary
    pub summary: String,
    /// Supported features
    pub features: Vec<String>,
    /// Limitations
    pub limitations: Vec<String>,
    /// Example usage
    pub examples: Vec<String>,
    /// Conversion notes
    pub conversion_notes: HashMap<LegalFormat, String>,
}

impl FormatDocumentationGenerator {
    /// Creates a new documentation generator
    pub fn new() -> Self {
        Self
    }

    /// Generates documentation for a format from
    /// [`crate::coverage::FormatCoverage`] and
    /// [`crate::fidelity::FormatCapabilityMatrix`].
    pub fn generate(&self, format: LegalFormat) -> FormatDocumentation {
        let coverage = crate::coverage::FormatCoverage::new(format);
        let converter = LegalConverter::new();
        let reads = converter.supported_imports().contains(&format);
        let writes = converter.supported_exports().contains(&format);
        let directions = match (reads, writes) {
            (true, true) => "read and written",
            (true, false) => "read only",
            (false, true) => "written only",
            (false, false) => "neither read nor written",
        };
        let mut features = coverage.supported_features;
        let mut partial: Vec<String> = coverage
            .partial_features
            .iter()
            .map(|(name, note)| format!("{name} (partial: {note})"))
            .collect();
        partial.sort();
        features.extend(partial);
        let mut examples = Vec::new();
        if reads {
            examples.push(format!(
                "LegalConverter::new().import(source, LegalFormat::{format:?})"
            ));
        }
        if writes {
            examples.push(format!(
                "LegalConverter::new().export(&statutes, LegalFormat::{format:?})"
            ));
        }
        let matrix = crate::fidelity::FormatCapabilityMatrix::new();
        let conversion_notes = converter
            .supported_exports()
            .into_iter()
            .filter(|other| *other != format && matrix.get_capabilities(*other).is_some())
            .filter_map(|other| {
                let lost = matrix.get_incompatibilities(format, other);
                (!lost.is_empty()).then(|| (other, format!("does not carry: {}", lost.join(", "))))
            })
            .collect();
        FormatDocumentation {
            format,
            summary: format!(
                "{format:?} (.{}), {directions}; {:.0}% of the features listed for it are supported",
                format.extension(),
                coverage.coverage_percentage
            ),
            features,
            limitations: coverage.unsupported_features,
            examples,
            conversion_notes,
        }
    }

    /// Generates comparison documentation between two formats
    pub fn compare(&self, format1: LegalFormat, format2: LegalFormat) -> String {
        let doc1 = self.generate(format1);
        let doc2 = self.generate(format2);

        format!(
            "# Comparison: {:?} vs {:?}\n\n\
            ## {:?}\n{}\n\n\
            Features:\n{}\n\n\
            ## {:?}\n{}\n\n\
            Features:\n{}\n\n\
            ## Conversion Notes\n\
            When converting from {:?} to {:?}:\n{}",
            format1,
            format2,
            format1,
            doc1.summary,
            doc1.features
                .iter()
                .map(|f| format!("- {}", f))
                .collect::<Vec<_>>()
                .join("\n"),
            format2,
            doc2.summary,
            doc2.features
                .iter()
                .map(|f| format!("- {}", f))
                .collect::<Vec<_>>()
                .join("\n"),
            format1,
            format2,
            doc1.conversion_notes
                .get(&format2)
                .unwrap_or(&"No specific notes".to_string())
        )
    }
}

impl Default for FormatDocumentationGenerator {
    fn default() -> Self {
        Self::new()
    }
}

/// AI-enhanced converter combining all AI features
pub struct AIEnhancedConverter {
    /// Base converter
    pub converter: LegalConverter,
    /// Format detector
    pub detector: AIFormatDetector,
    /// Lossy conversion recovery
    pub recovery: LossyConversionRecovery,
    /// Semantic inference
    pub inference: SemanticStructureInference,
    /// Migration suggester
    pub suggester: FormatMigrationSuggester,
    /// Documentation generator
    pub doc_generator: FormatDocumentationGenerator,
}

impl AIEnhancedConverter {
    /// Creates a new AI-enhanced converter
    pub fn new() -> Self {
        Self {
            converter: LegalConverter::new(),
            detector: AIFormatDetector::new(),
            recovery: LossyConversionRecovery::new(),
            inference: SemanticStructureInference::new(),
            suggester: FormatMigrationSuggester::new(),
            doc_generator: FormatDocumentationGenerator::new(),
        }
    }

    /// Auto-detects format and imports
    pub fn auto_import(
        &mut self,
        content: &str,
    ) -> InteropResult<(Vec<Statute>, ConversionReport, AIFormatDetection)> {
        let detection = self.detector.detect(content)?;

        let (mut statutes, mut report) = self.converter.import(content, detection.format)?;

        let (recovered, notes) = self
            .recovery
            .recover_with_notes(&statutes, &report, content)?;
        for note in notes {
            report.add_warning(note);
        }
        let changed = recovered
            .iter()
            .zip(&statutes)
            .filter(|(a, b)| serde_json::to_value(a).ok() != serde_json::to_value(b).ok())
            .count();
        if changed > 0 {
            statutes = recovered;
            report.add_warning(format!(
                "Recovered from the source what {changed} statute(s) lacked"
            ));
        }

        Ok((statutes, report, detection))
    }

    /// Infers structure from unstructured text
    pub fn infer_from_text(&self, text: &str) -> InteropResult<Vec<Statute>> {
        self.inference.infer_structure(text)
    }

    /// Suggests migration paths
    pub fn suggest_migrations(
        &self,
        statutes: &[Statute],
        current_format: LegalFormat,
        desired_features: &[String],
    ) -> Vec<MigrationSuggestion> {
        self.suggester
            .suggest_migration(statutes, current_format, desired_features)
    }

    /// Generates format documentation
    pub fn document_format(&self, format: LegalFormat) -> FormatDocumentation {
        self.doc_generator.generate(format)
    }
}

impl Default for AIEnhancedConverter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ai_format_detection_basel3() {
        let detector = AIFormatDetector::new();
        let source = r#"{
            "metadata": {"bank_lei": "123"},
            "capital_requirements": [{"id": "cet1", "capital_type": "CET1", "minimum_ratio": 4.5}],
            "liquidity_requirements": []
        }"#;

        let result = detector.detect(source).unwrap();
        assert_eq!(result.format, LegalFormat::Basel3);
        assert!(result.confidence > 0.8);
    }

    #[test]
    fn test_ai_format_detection_xbrl() {
        let detector = AIFormatDetector::new();
        let source = r#"{"metadata": {}, "contexts": [], "facts": []}"#;

        let result = detector.detect(source).unwrap();
        assert_eq!(result.format, LegalFormat::Xbrl);
    }

    #[test]
    fn test_ai_format_detection_regml_xml() {
        let detector = AIFormatDetector::new();
        let source = "<RegML><provision id='p1'><text>Must comply</text></provision></RegML>";

        let result = detector.detect(source).unwrap();
        assert_eq!(result.format, LegalFormat::RegML);
    }

    #[test]
    fn test_lossy_conversion_recovery() {
        let recovery = LossyConversionRecovery::new();
        let mut report = ConversionReport::new(LegalFormat::Catala, LegalFormat::Legalis);
        report.add_warning("Lost metadata during conversion");

        let source = "jurisdiction: EU\ndate: 2024-01-01";
        let statutes = vec![Statute::new(
            "test",
            "Test",
            legalis_core::Effect::new(legalis_core::EffectType::Obligation, "Test"),
        )];

        let recovered = recovery.recover(&statutes, &report, source).unwrap();
        assert_eq!(recovered.len(), 1);
        // Check if jurisdiction was recovered
        assert!(recovered[0].jurisdiction.is_some() || !recovered[0].effect.parameters.is_empty());
    }

    #[test]
    fn test_semantic_structure_inference() {
        let inference = SemanticStructureInference::new();
        let text = "Article 1: Parties shall comply with all regulations.\n\n\
                    Article 2: Users may not engage in prohibited activities.";

        let statutes = inference.infer_structure(text).unwrap();
        assert_eq!(statutes.len(), 2);
        assert_eq!(
            statutes[0].effect.effect_type,
            legalis_core::EffectType::Obligation
        );
        assert_eq!(
            statutes[1].effect.effect_type,
            legalis_core::EffectType::Prohibition
        );
    }

    #[test]
    fn test_migration_suggestions() {
        let suggester = FormatMigrationSuggester::new();

        let mut statute = Statute::new(
            "cap1",
            "Capital Requirement",
            legalis_core::Effect::new(legalis_core::EffectType::Obligation, "Maintain capital"),
        );
        statute
            .effect
            .parameters
            .insert("capital_type".to_string(), "CET1".to_string());

        let suggestions =
            suggester.suggest_migration(&[statute], LegalFormat::Legalis, &["xml".to_string()]);

        assert!(!suggestions.is_empty());
        assert!(
            suggestions
                .iter()
                .any(|s| s.to == LegalFormat::Xbrl || s.to == LegalFormat::Basel3)
        );
    }

    #[test]
    fn test_format_documentation() {
        let generator = FormatDocumentationGenerator::new();

        let doc = generator.generate(LegalFormat::Basel3);
        assert_eq!(doc.format, LegalFormat::Basel3);
        assert!(!doc.summary.is_empty());
        assert!(!doc.features.is_empty());

        let comparison = generator.compare(LegalFormat::Basel3, LegalFormat::Xbrl);
        assert!(comparison.contains("Basel3"));
        assert!(comparison.contains("Xbrl"));
    }

    #[test]
    fn test_ai_enhanced_converter_auto_import() {
        let mut converter = AIEnhancedConverter::new();
        let source = r#"{
            "metadata": {
                "report_id": "BASEL3-TEST-001",
                "bank_lei": "123",
                "reporting_date": "2024-12-31",
                "jurisdiction": "Global",
                "supervisor": "BIS"
            },
            "capital_requirements": [{"id": "cet1", "name": "CET1", "capital_type": "CET1", "minimum_ratio": 4.5, "current_ratio": null, "risk_weighted_assets": null, "capital_amount": null}],
            "liquidity_requirements": []
        }"#;

        let (statutes, report, detection) = converter.auto_import(source).unwrap();
        assert_eq!(detection.format, LegalFormat::Basel3);
        assert!(!statutes.is_empty());
        assert!(report.statutes_converted > 0);
    }

    #[test]
    fn test_ai_enhanced_converter_infer_from_text() {
        let converter = AIEnhancedConverter::new();
        let text = "Section 1: All entities must maintain adequate capital.\n\n\
                    Section 2: Entities shall not exceed leverage limits.";

        let statutes = converter.infer_from_text(text).unwrap();
        assert_eq!(statutes.len(), 2);
    }
}
