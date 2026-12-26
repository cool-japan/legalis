//! Importing a document a few records at a time.

use crate::records::Records;
use crate::{ConversionReport, InteropResult, LegalConverter, LegalFormat};
use legalis_core::Statute;

/// The formats whose records are read without regard to the others: the
/// import of the parts is the import of the whole. (The importers of the
/// other formats number their statutes, or look at the whole document.)
/// `parts_of_a_document_are_the_document` tests every one of them.
fn has_independent_records(format: LegalFormat) -> bool {
    matches!(
        format,
        LegalFormat::FinReg
            | LegalFormat::MiFID2
            | LegalFormat::Basel3
            | LegalFormat::RegML
            | LegalFormat::Niem
    )
}

/// The statutes of a document, a part at a time: every step reads as many
/// records as fit into the chunk size (at least one) and forgets them.
/// Made by [`HighPerformanceConverter::import_lazily`].
///
/// Reading stops at the first part with an error.
///
/// [`HighPerformanceConverter::import_lazily`]:
///     super::HighPerformanceConverter::import_lazily
pub struct LazyImport<'a> {
    converter: LegalConverter,
    source: &'a str,
    format: LegalFormat,
    records: Option<Records<'a>>,
    chunk_size: usize,
    next: usize,
}

impl<'a> LazyImport<'a> {
    pub(super) fn new(source: &'a str, format: LegalFormat, chunk_size: Option<usize>) -> Self {
        let in_parts = chunk_size.filter(|_| has_independent_records(format));
        Self {
            converter: LegalConverter::new(),
            source,
            format,
            records: in_parts.and_then(|_| Records::find(source, format)),
            chunk_size: chunk_size.unwrap_or_default(),
            next: 0,
        }
    }

    /// Whether the document is read in parts. One whose format has no
    /// independent records is read in one step.
    #[must_use]
    pub fn is_in_parts(&self) -> bool {
        self.records.is_some()
    }
}

impl Iterator for LazyImport<'_> {
    type Item = InteropResult<(Vec<Statute>, ConversionReport)>;

    fn next(&mut self) -> Option<Self::Item> {
        let Some(records) = &self.records else {
            let first = self.next == 0;
            self.next = 1;
            return first.then(|| self.converter.import(self.source, self.format));
        };
        let from = self.next;
        if from >= records.len() {
            return None;
        }
        let mut size = 0;
        while self.next < records.len() {
            size += records.size(self.next);
            if size > self.chunk_size && self.next > from {
                break;
            }
            self.next += 1;
        }
        let part = from..self.next;
        let document = records.keep(|n| part.contains(&n));
        let result = self.converter.import(&document, self.format);
        if result.is_err() {
            self.next = records.len();
        }
        Some(result)
    }
}

/// One result for the parts of a document.
pub(super) fn join(
    parts: impl Iterator<Item = InteropResult<(Vec<Statute>, ConversionReport)>>,
) -> Option<(Vec<Statute>, ConversionReport)> {
    let mut all: Option<(Vec<Statute>, ConversionReport)> = None;
    for part in parts {
        let (statutes, report) = part.ok()?;
        match &mut all {
            None => all = Some((statutes, report)),
            Some((before, sum)) => {
                before.extend(statutes);
                sum.unsupported_features.extend(report.unsupported_features);
                sum.warnings.extend(report.warnings);
                // Every note takes its share of the confidence.
                sum.confidence = (sum.confidence - (1.0 - report.confidence)).max(0.0);
                sum.statutes_converted += report.statutes_converted;
            }
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::performance::HighPerformanceConverter;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A document of each format with independent records; some of the
    /// records leave a note in the report.
    fn documents() -> Vec<(LegalFormat, String)> {
        let list = |record: &dyn Fn(usize) -> String, separator: &str| {
            (0..40).map(record).collect::<Vec<_>>().join(separator)
        };
        let finreg = |n: usize| {
            let operator = if n.is_multiple_of(9) { "about" } else { ">=" };
            format!(
                r#"{{"id": "r{n}", "title": "T{n}", "requirement_type": "reporting",
                "conditions": [{{"description": "d", "parameter": "p", "operator": "{operator}",
                "value": "{n}"}}], "obligation": "o", "thresholds": {{"t": {n}.5}},
                "penalties": []}}"#
            )
        };
        let transaction = |n: usize| {
            format!(
                r#"{{"transaction_id": "t{n}", "trading_datetime": "2026-01-01T00:00:00Z",
                "instrument_id": "i", "buy_sell": "B", "quantity": {n}, "price": 1.5,
                "venue": "v", "client_lei": null, "additional_fields": {{}}}}"#
            )
        };
        let execution = |n: usize| {
            format!(
                r#"{{"report_id": "b{n}", "instrument_class": "c", "top_venues": ["v"],
                "quality_metrics": {{}}}}"#
            )
        };
        let capital = |n: usize| {
            format!(
                r#"{{"id": "c{n}", "name": "N", "capital_type": "CET1", "minimum_ratio": {n}.5,
                "current_ratio": null, "risk_weighted_assets": null, "capital_amount": null}}"#
            )
        };
        let liquidity = |n: usize| {
            format!(
                r#"{{"id": "l{n}", "name": "N", "liquidity_type": "LCR", "minimum_ratio": {n}.5,
                "current_ratio": null, "hqla": null, "net_cash_outflows": null}}"#
            )
        };
        let provision = |n: usize| {
            format!(
                r#"{{"id": "p{n}", "title": "T", "text": "x", "provision_type": "prohibition",
                "conditions": [], "sanctions": []}}"#
            )
        };
        let niem = |n: usize| {
            format!(
                "<Statute><StatuteCodeIdentification>{n}</StatuteCodeIdentification>\
                 <StatuteDescriptionText>If the moon is {n}, they must report.\
                 </StatuteDescriptionText></Statute>"
            )
        };
        vec![
            (
                LegalFormat::FinReg,
                format!(
                    r#"{{"metadata": {{"id": "d", "title": "t", "framework": "f",
                    "jurisdiction": "EU", "version": "1"}}, "requirements": [{}]}}"#,
                    list(&finreg, ",\n")
                ),
            ),
            (
                LegalFormat::MiFID2,
                format!(
                    r#"{{"metadata": {{"report_id": "r", "entity_lei": "e", "period": "p",
                    "submission_date": "s", "competent_authority": "c"}}, "transactions": [{}],
                    "best_execution": [{}]}}"#,
                    list(&transaction, ","),
                    list(&execution, ",")
                ),
            ),
            (
                LegalFormat::Basel3,
                format!(
                    r#"{{"metadata": {{"report_id": "r", "bank_lei": "b", "reporting_date": "d",
                    "jurisdiction": "j", "supervisor": "s"}}, "capital_requirements": [{}],
                    "liquidity_requirements": [{}]}}"#,
                    list(&capital, ","),
                    list(&liquidity, " , ")
                ),
            ),
            (
                LegalFormat::RegML,
                format!(
                    r#"{{"metadata": {{"regulation_id": "r", "title": "t", "authority": "a",
                    "jurisdiction": "j"}}, "provisions": [{}]}}"#,
                    list(&provision, ",")
                ),
            ),
            (
                LegalFormat::Niem,
                format!("<ExchangeContent>{}</ExchangeContent>", list(&niem, "\n")),
            ),
        ]
    }

    #[test]
    fn parts_of_a_document_are_the_document() -> TestResult {
        let documents = documents();
        for format in LegalConverter::new().supported_imports() {
            let tested = documents.iter().any(|(f, _)| *f == format);
            assert_eq!(has_independent_records(format), tested, "{format:?}");
        }
        for (format, source) in &documents {
            let (whole, report) = LegalConverter::new().import(source, *format)?;
            assert!(whole.len() >= 40, "{format:?}");
            for chunk_size in [0, 700, 3_000, usize::MAX] {
                let parts = LazyImport::new(source, *format, Some(chunk_size));
                assert!(parts.is_in_parts(), "{format:?}");
                let (statutes, joined) = join(parts).ok_or("a part cannot be read")?;
                assert_eq!(
                    serde_json::to_value(&statutes)?,
                    serde_json::to_value(&whole)?,
                    "{format:?}"
                );
                assert_eq!(joined.warnings, report.warnings);
                assert_eq!(joined.unsupported_features, report.unsupported_features);
                assert!((joined.confidence - report.confidence).abs() < 1e-9);
                assert_eq!(joined.statutes_converted, report.statutes_converted);
            }
        }
        Ok(())
    }

    #[test]
    fn a_part_is_read_when_it_is_asked_for() -> TestResult {
        let (format, source) = documents().remove(0);
        // Record 30 is broken: the parts before it are there.
        let source = source.replace(r#""id": "r30""#, r#""id": 30"#);
        let mut converter = HighPerformanceConverter::new();
        converter.set_chunk_size(2_000);
        let mut parts = converter.import_lazily(&source, format);
        let (first, _) = parts.next().ok_or("empty")??;
        assert!((1..40).contains(&first.len()), "{}", first.len());
        let rest: Vec<_> = parts.collect();
        assert!(rest.last().is_some_and(Result::is_err));
        let read: usize = rest.iter().flatten().map(|(s, _)| s.len()).sum();
        assert!(first.len() + read <= 30);

        converter.set_lazy_parsing(false);
        let mut whole = converter.import_lazily(&source, format);
        assert!(!whole.is_in_parts());
        assert!(whole.next().is_some_and(|r| r.is_err()) && whole.next().is_none());
        Ok(())
    }

    #[test]
    fn the_converter_uses_its_settings_and_its_cache() -> TestResult {
        for (format, source) in documents() {
            let mut lazy = HighPerformanceConverter::new();
            lazy.set_chunk_size(900);
            let mut whole = HighPerformanceConverter::new();
            whole.set_lazy_parsing(false);
            let (one, _) = lazy.import(&source, format)?;
            let (other, _) = whole.import(&source, format)?;
            assert_eq!(serde_json::to_value(&one)?, serde_json::to_value(&other)?);
            assert_eq!(lazy.cache_stats().entries, 1);
            assert!(lazy.get_cached(&source, format).is_some());
            assert!(!lazy.has_source_changed(&source));
        }
        let mut converter = HighPerformanceConverter::new();
        assert!(converter.import("{", LegalFormat::FinReg).is_err());
        assert_eq!(converter.cache_stats().entries, 0);
        assert!(converter.has_source_changed("{"));
        Ok(())
    }
}
