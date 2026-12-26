//! Conversion that keeps what can be converted.

use super::{
    DetailedError, ErrorHandlingConfig, ErrorPatternAnalyzer, ErrorResolutionCallback,
    PartialConversionResult, RecoveryStrategy,
};
use crate::records::Records;
use crate::{ConversionReport, InteropError, InteropResult, LegalConverter, LegalFormat, Statute};

/// Converter with advanced error handling.
///
/// A document that cannot be imported as a whole is taken apart into its
/// records - rules, articles, requirements, statements - and each is tried on
/// its own. Those that can be read are imported together, as one document;
/// each of the others is a [`DetailedError`] with its place. This works for
/// the XML and JSON formats whose records are separate elements and for L4.
/// For other formats, and when the damage is outside the records, there is
/// one error for the whole document.
///
/// ```
/// use legalis_interop::error_handling::ResilientConverter;
/// use legalis_interop::{LegalConverter, LegalFormat};
///
/// let source = "RULE a WHEN age >= 18 THEN P MAY vote\n\
///               RULE b WHEN (age THEN P MAY vote\n\
///               RULE c WHEN member THEN P MAY speak";
/// let mut converter = ResilientConverter::with_defaults(LegalConverter::new());
/// let result = converter.import_partial(source, LegalFormat::L4)?;
/// assert_eq!(result.converted_statutes.len(), 2);
/// assert!(!result.is_complete);
/// assert_eq!(result.errors[0].location.as_deref(), Some("record 2 of 3, line 2"));
/// # Ok::<(), legalis_interop::InteropError>(())
/// ```
pub struct ResilientConverter {
    converter: LegalConverter,
    config: ErrorHandlingConfig,
    error_callback: Option<ErrorResolutionCallback>,
    default_statute: Option<Statute>,
}

impl ResilientConverter {
    /// Creates a new resilient converter.
    pub fn new(converter: LegalConverter, config: ErrorHandlingConfig) -> Self {
        Self {
            converter,
            config,
            error_callback: None,
            default_statute: None,
        }
    }

    /// Creates a resilient converter with default configuration.
    pub fn with_defaults(converter: LegalConverter) -> Self {
        Self::new(converter, ErrorHandlingConfig::default())
    }

    /// Sets an error resolution callback for interactive mode. It decides
    /// about every error in place of the configured strategies.
    pub fn with_callback<F>(mut self, callback: F) -> Self
    where
        F: Fn(&DetailedError) -> RecoveryStrategy + Send + Sync + 'static,
    {
        self.error_callback = Some(Box::new(callback));
        self
    }

    /// The statute that [`RecoveryStrategy::UseDefault`] adds, after those
    /// that were converted, for what cannot be converted. Its id gets the suffix `-1`, `-2`, ...
    /// for each time it is used, and the report names every use; the
    /// conversion is not complete.
    #[must_use]
    pub fn with_default_statute(mut self, statute: Statute) -> Self {
        self.default_statute = Some(statute);
        self
    }

    /// Attempts a partial import with error recovery.
    ///
    /// # Errors
    ///
    /// The error of the import when partial results are not allowed or a
    /// strategy is [`RecoveryStrategy::Abort`], and
    /// [`InteropError::ConversionError`] when there are as many errors as
    /// [`ErrorHandlingConfig::max_errors`].
    pub fn import_partial(
        &mut self,
        source: &str,
        format: LegalFormat,
    ) -> InteropResult<PartialConversionResult> {
        let error = match self.converter.import(source, format) {
            // Several importers answer "no rules" for text of any kind.
            Ok((statutes, _)) if statutes.is_empty() && !self.is_of(source, format) => {
                InteropError::ParseError(format!("the source is not {format:?}"))
            }
            Ok((statutes, report)) => {
                let mut result = PartialConversionResult::new();
                result.converted_statutes = statutes;
                result.report = report;
                return Ok(result);
            }
            Err(error) => error,
        };
        if !self.config.allow_partial || matches!(error, InteropError::UnsupportedFormat(_)) {
            return Err(error);
        }
        match self.import_records(source, format)? {
            Some(result) => Ok(result),
            None => self.import_failed(source, format, error),
        }
    }

    fn is_of(&self, source: &str, format: LegalFormat) -> bool {
        let mut importers = self.converter.importers.iter();
        importers.any(|i| i.format() == format && i.validate(source))
    }

    /// Imports the records of `source` that can be read; `None` when there
    /// is not even one.
    fn import_records(
        &self,
        source: &str,
        format: LegalFormat,
    ) -> InteropResult<Option<PartialConversionResult>> {
        let Some(records) = Records::find(source, format) else {
            return Ok(None);
        };
        let failures: Vec<Option<InteropError>> = (0..records.len())
            .map(|n| {
                let alone = records.keep(|m| m == n);
                self.converter.import_uncached(&alone, format).err()
            })
            .collect();
        if failures.iter().all(Option::is_some) {
            return Ok(None);
        }
        let mut result = PartialConversionResult::new();
        let mut defaults = Vec::new();
        for (n, failure) in failures.iter().enumerate() {
            let Some(failure) = failure else { continue };
            let error = DetailedError::new("import_error", failure.to_string())
                .with_context(format!(
                    "Importing {format:?} format: {}",
                    records.excerpt(n)
                ))
                .with_location(records.place(n))
                .with_strategy(RecoveryStrategy::Skip)
                .with_severity(8);
            let place = records.place(n);
            self.recover(error, &place, &mut result, &mut defaults)
                .map_err(|aborted| aborted.unwrap_or_else(|| copy(failure)))?;
        }
        let readable = records.keep(|n| failures.get(n).is_some_and(Option::is_none));
        // Records that can be read one by one can still contradict each
        // other; then this is a failure of the document.
        let Ok((statutes, report)) = self.converter.import_uncached(&readable, format) else {
            return Ok(None);
        };
        let notes = std::mem::replace(&mut result.report, report);
        for warning in notes.warnings {
            result.report.add_warning(warning);
        }
        result.converted_statutes = statutes;
        result.converted_statutes.extend(defaults);
        result.report.statutes_converted = result.converted_statutes.len();
        result.is_complete = false;
        Ok(Some(result))
    }

    /// Recovery when nothing of the document can be read as `format`.
    fn import_failed(
        &self,
        source: &str,
        format: LegalFormat,
        failure: InteropError,
    ) -> InteropResult<PartialConversionResult> {
        let error = DetailedError::new("import_error", failure.to_string())
            .with_context(format!("Importing {format:?} format"))
            .with_strategy(self.config.default_strategy)
            .with_severity(8);
        let mut result = PartialConversionResult::new();
        result.report = ConversionReport::new(format, LegalFormat::Legalis);
        let mut defaults = Vec::new();
        let strategy = self
            .recover(error, "the document", &mut result, &mut defaults)
            .map_err(|aborted| aborted.unwrap_or(failure))?;
        result.is_complete = false;
        if strategy == RecoveryStrategy::TryAlternative {
            match self.import_as_another(source, format) {
                Some((other, statutes, report)) => {
                    result.converted_statutes = statutes;
                    result.report = report;
                    result.report.source_format = Some(other);
                    result.report.add_warning(format!(
                        "the source is not valid {format:?} and was read as {other:?}"
                    ));
                }
                None => {
                    if let Some(error) = result.errors.last_mut() {
                        let none = "No other format reads this document";
                        error.suggestions.push(none.to_string());
                    }
                }
            }
        } else {
            result.report.confidence = 0.0;
            result.report.statutes_converted = defaults.len();
            result.converted_statutes = defaults;
        }
        Ok(result)
    }

    /// The best import of `source` as a format other than `format`: the one
    /// with the highest confidence.
    fn import_as_another(
        &self,
        source: &str,
        format: LegalFormat,
    ) -> Option<(LegalFormat, Vec<Statute>, ConversionReport)> {
        let mut best: Option<(LegalFormat, Vec<Statute>, ConversionReport)> = None;
        for importer in &self.converter.importers {
            let other = importer.format();
            if other == format || !importer.validate(source) {
                continue;
            }
            let Ok((statutes, report)) = self.converter.import_uncached(source, other) else {
                continue;
            };
            let better = best
                .as_ref()
                .is_none_or(|(_, _, found)| report.confidence > found.confidence);
            if better && !statutes.is_empty() {
                best = Some((other, statutes, report));
            }
        }
        best
    }

    /// Records `error`, and does what its strategy says. The strategy that
    /// was carried out is returned; `Err(None)` means to abort with the
    /// original error.
    fn recover(
        &self,
        mut error: DetailedError,
        place: &str,
        result: &mut PartialConversionResult,
        defaults: &mut Vec<Statute>,
    ) -> Result<RecoveryStrategy, Option<InteropError>> {
        if self.config.collect_diagnostics {
            error = ErrorPatternAnalyzer::new().enhance_error(error);
        }
        let mut strategy = self.resolve_error(&error);
        match strategy {
            RecoveryStrategy::Abort => return Err(None),
            RecoveryStrategy::UseDefault => match &self.default_statute {
                Some(default) => {
                    let mut statute = default.clone();
                    statute.id = format!("{}-{}", default.id, defaults.len() + 1);
                    result.report.add_warning(format!(
                        "{place} was replaced by the default statute '{}'",
                        statute.id
                    ));
                    defaults.push(statute);
                }
                None => {
                    error.suggestions.push(
                        "No default statute is configured; set one with \
                         ResilientConverter::with_default_statute"
                            .to_string(),
                    );
                    strategy = RecoveryStrategy::Skip;
                }
            },
            RecoveryStrategy::AskUser => {
                error.suggestions.push(
                    "Nobody decided about this error; ResilientConverter::with_callback sets \
                     who is asked"
                        .to_string(),
                );
                strategy = RecoveryStrategy::Skip;
            }
            RecoveryStrategy::Skip | RecoveryStrategy::TryAlternative => {}
        }
        if strategy != RecoveryStrategy::UseDefault {
            result.report.add_warning(format!("{place} was left out"));
        }
        result.errors.push(error);
        match self.config.max_errors {
            Some(max) if result.errors.len() >= max => Err(Some(InteropError::ConversionError(
                format!("Maximum error count ({max}) reached"),
            ))),
            _ => Ok(strategy),
        }
    }

    /// Attempts a partial export with error recovery.
    ///
    /// The output is one document with every statute that can be exported.
    /// `converted_statutes` are these statutes; there is no output when
    /// there are none.
    ///
    /// # Errors
    ///
    /// As [`Self::import_partial`].
    pub fn export_partial(
        &mut self,
        statutes: &[Statute],
        format: LegalFormat,
    ) -> InteropResult<PartialConversionResult> {
        let mut result = PartialConversionResult::new();
        let failure = match self.converter.export(statutes, format) {
            Ok((output, report)) => {
                result.converted_statutes = statutes.to_vec();
                result.report = report;
                result.output = Some(output);
                return Ok(result);
            }
            Err(error) => error,
        };
        if !self.config.allow_partial || matches!(failure, InteropError::UnsupportedFormat(_)) {
            return Err(failure);
        }

        let mut defaults = Vec::new();
        let mut exportable = Vec::new();
        for (idx, statute) in statutes.iter().enumerate() {
            let alone = self.converter.export(std::slice::from_ref(statute), format);
            let Err(error) = alone else {
                exportable.push(statute.clone());
                continue;
            };
            let place = format!("Statute #{idx}: {}", statute.id);
            let detailed =
                DetailedError::new("export_error", format!("Failed to export statute: {error}"))
                    .with_context(format!("Exporting to {format:?} format"))
                    .with_location(place.clone())
                    .with_strategy(RecoveryStrategy::Skip)
                    .with_severity(6);
            self.recover(detailed, &place, &mut result, &mut defaults)
                .map_err(|aborted| {
                    aborted.unwrap_or_else(|| {
                        InteropError::ConversionError(format!(
                            "Conversion aborted at statute #{idx}: {error}"
                        ))
                    })
                })?;
        }
        result.is_complete = false;
        let notes = std::mem::replace(
            &mut result.report,
            ConversionReport::new(LegalFormat::Legalis, format),
        );
        result.report.confidence = 0.0;
        let mut written = exportable.clone();
        written.extend(defaults);
        if !written.is_empty() {
            match self.converter.export(&written, format) {
                Ok((output, report)) => {
                    result.report = report;
                    result.output = Some(output);
                    result.converted_statutes = exportable;
                }
                Err(error) => result.errors.push(
                    DetailedError::new(
                        "export_error",
                        format!("The statutes cannot be exported together: {error}"),
                    )
                    .with_context(format!("Exporting to {format:?} format"))
                    .with_severity(8),
                ),
            }
        }
        for warning in notes.warnings {
            result.report.add_warning(warning);
        }
        Ok(result)
    }

    /// Converts with partial conversion support.
    ///
    /// The result is complete when both the import and the export are; its
    /// report has what was lost in either.
    ///
    /// # Errors
    ///
    /// As [`Self::import_partial`].
    pub fn convert_partial(
        &mut self,
        source: &str,
        from: LegalFormat,
        to: LegalFormat,
    ) -> InteropResult<PartialConversionResult> {
        let imported = self.import_partial(source, from)?;
        if imported.converted_statutes.is_empty() {
            return Ok(imported);
        }
        let exported = self.export_partial(&imported.converted_statutes, to)?;

        let mut report = imported.report;
        report.target_format = Some(to);
        report
            .unsupported_features
            .extend(exported.report.unsupported_features);
        report.warnings.extend(exported.report.warnings);
        report.confidence = (report.confidence * exported.report.confidence).max(0.0);
        report.statutes_converted = exported.converted_statutes.len();
        let mut errors = imported.errors;
        errors.extend(exported.errors);
        Ok(PartialConversionResult {
            converted_statutes: exported.converted_statutes,
            report,
            errors,
            is_complete: imported.is_complete && exported.is_complete,
            output: exported.output,
        })
    }

    /// Resolves an error using the configured strategy and optional callback.
    fn resolve_error(&self, error: &DetailedError) -> RecoveryStrategy {
        match &self.error_callback {
            Some(callback) => callback(error),
            None => self.config.strategy_for(&error.error_type),
        }
    }

    /// Returns a reference to the inner converter.
    pub fn converter(&self) -> &LegalConverter {
        &self.converter
    }

    /// Returns a mutable reference to the inner converter.
    pub fn converter_mut(&mut self) -> &mut LegalConverter {
        &mut self.converter
    }
}

/// The error of a record, to return it while the others are still listed.
fn copy(error: &InteropError) -> InteropError {
    let text = |message: &String| message.clone();
    match error {
        InteropError::ParseError(m) => InteropError::ParseError(text(m)),
        InteropError::UnsupportedFormat(m) => InteropError::UnsupportedFormat(text(m)),
        InteropError::ConversionError(m) => InteropError::ConversionError(text(m)),
        InteropError::UnsupportedFeature(m) => InteropError::UnsupportedFeature(text(m)),
        InteropError::SerializationError(m) => InteropError::SerializationError(text(m)),
        InteropError::ValidationError(m) => InteropError::ValidationError(text(m)),
        InteropError::IoError(e) => {
            InteropError::IoError(std::io::Error::new(e.kind(), e.to_string()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Statement 2 is malformed.
    const L4: &str = "RULE a WHEN age >= 18 THEN P MAY vote\n\
                      RULE b WHEN (age THEN P MAY vote\n\
                      RULE c WHEN member THEN P MAY speak";

    fn converter(strategy: RecoveryStrategy) -> ResilientConverter {
        let config = ErrorHandlingConfig::new().with_default_strategy(strategy);
        ResilientConverter::new(LegalConverter::new(), config)
    }

    fn statute(id: &str) -> Statute {
        Statute::new(id, id, Effect::new(EffectType::Grant, id))
    }

    /// Deeper than any exporter of conditions accepts.
    fn too_deep() -> Statute {
        let deep = (0..=legalis_core::MAX_CONDITION_DEPTH)
            .fold(Condition::custom("x"), |c, _| Condition::Not(Box::new(c)));
        statute("deep").with_precondition(deep)
    }

    #[test]
    fn a_json_record_of_the_wrong_type_is_left_out() -> TestResult {
        let record = |id: &str| {
            format!(
                r#"{{"id": {id}, "title": "T", "requirement_type": "reporting",
                "conditions": [], "obligation": "report", "thresholds": {{}}, "penalties": []}}"#
            )
        };
        let source = format!(
            r#"{{"metadata": {{"id": "d", "title": "t", "framework": "f", "jurisdiction": "EU",
                "version": "1"}}, "requirements": [{}, {}, {}]}}"#,
            record("\"a\""),
            record("7"),
            record("\"c\"")
        );
        let source = source.as_str();
        let result = converter(RecoveryStrategy::Skip).import_partial(source, LegalFormat::FinReg);
        let result = match result {
            Ok(result) if !result.converted_statutes.is_empty() => result,
            other => return Err(format!("{other:?}").into()),
        };
        let ids: Vec<&str> = result
            .converted_statutes
            .iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(ids, ["a", "c"]);
        assert_eq!(result.errors.len(), 1);
        assert_eq!(
            result.errors[0].location.as_deref(),
            Some("record 2 of 3, line 3")
        );
        assert!(result.report.confidence < 1.0);
        Ok(())
    }

    #[test]
    fn the_strategy_decides_what_happens_to_a_record() -> TestResult {
        let result = converter(RecoveryStrategy::UseDefault)
            .with_default_statute(statute("fallback"))
            .import_partial(L4, LegalFormat::L4)?;
        let ids: Vec<&str> = result
            .converted_statutes
            .iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(ids.len(), 3);
        assert_eq!(ids[2], "fallback-1");
        assert!(!result.is_complete && result.errors.len() == 1);
        assert!(
            result
                .report
                .warnings
                .iter()
                .any(|w| w.contains("fallback-1"))
        );

        // Not configured: the error says so, and nothing is made up.
        let result = converter(RecoveryStrategy::UseDefault).import_partial(L4, LegalFormat::L4)?;
        assert_eq!(result.converted_statutes.len(), 2);
        let said = &result.errors[0].suggestions;
        assert!(
            said.iter().any(|s| s.contains("with_default_statute")),
            "{said:?}"
        );

        let error = converter(RecoveryStrategy::Abort).import_partial(L4, LegalFormat::L4);
        assert!(matches!(error, Err(InteropError::ParseError(_))));

        let result = converter(RecoveryStrategy::Abort)
            .with_callback(|error| match error.location.as_deref() {
                Some("record 2 of 3, line 2") => RecoveryStrategy::Skip,
                _ => RecoveryStrategy::Abort,
            })
            .import_partial(L4, LegalFormat::L4)?;
        assert_eq!(result.converted_statutes.len(), 2);
        Ok(())
    }

    #[test]
    fn errors_are_counted_and_partial_results_can_be_refused() {
        let config = ErrorHandlingConfig::new().with_max_errors(1);
        let mut limited = ResilientConverter::new(LegalConverter::new(), config);
        let error = limited.import_partial(L4, LegalFormat::L4);
        assert!(matches!(error, Err(InteropError::ConversionError(_))));
        let config = ErrorHandlingConfig::new().with_partial(false);
        let mut whole = ResilientConverter::new(LegalConverter::new(), config);
        assert!(whole.import_partial(L4, LegalFormat::L4).is_err());
        assert!(
            whole
                .export_partial(&[too_deep()], LegalFormat::L4)
                .is_err()
        );
    }

    #[test]
    fn a_document_that_cannot_be_read_has_one_error() -> TestResult {
        for (source, format) in [
            ("<lkif><rule>a</rule>", LegalFormat::LKIF),
            ("nothing", LegalFormat::Catala),
        ] {
            let result = converter(RecoveryStrategy::Skip).import_partial(source, format)?;
            assert!(result.converted_statutes.is_empty() && !result.is_complete);
            assert_eq!((result.errors.len(), result.success_rate()), (1, 0.0));
        }
        let none = converter(RecoveryStrategy::TryAlternative)
            .import_partial("nothing", LegalFormat::LKIF)?;
        assert!(none.converted_statutes.is_empty());
        Ok(())
    }

    #[test]
    fn what_can_be_exported_is_one_document() -> TestResult {
        let good = statute("a").with_precondition(Condition::age(ComparisonOp::LessThan, 18));
        let statutes = [good, too_deep(), statute("c")];
        let result =
            converter(RecoveryStrategy::Skip).export_partial(&statutes, LegalFormat::L4)?;
        assert_eq!(result.converted_statutes.len(), 2);
        assert!(!result.is_complete);
        let place = result.errors[0].location.as_deref();
        assert_eq!((result.errors.len(), place), (1, Some("Statute #1: deep")));
        let output = result.output.ok_or("no output")?;
        let (back, _) = LegalConverter::new().import(&output, LegalFormat::L4)?;
        assert_eq!(back.len(), 2);

        let none =
            converter(RecoveryStrategy::Skip).export_partial(&[too_deep()], LegalFormat::L4)?;
        assert!(none.output.is_none() && none.converted_statutes.is_empty());
        assert_eq!(none.success_rate(), 0.0);
        Ok(())
    }

    #[test]
    fn a_conversion_is_complete_only_when_its_import_was() -> TestResult {
        let result = converter(RecoveryStrategy::Skip).convert_partial(
            L4,
            LegalFormat::L4,
            LegalFormat::LKIF,
        )?;
        assert!(!result.is_complete);
        assert_eq!(result.converted_statutes.len(), 2);
        assert_eq!(result.report.source_format, Some(LegalFormat::L4));
        assert_eq!(result.report.target_format, Some(LegalFormat::LKIF));
        assert!(
            result
                .output
                .is_some_and(|o| o.matches("<rule").count() == 2)
        );
        Ok(())
    }
}
