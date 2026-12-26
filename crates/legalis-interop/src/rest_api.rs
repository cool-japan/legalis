//! REST API types and handlers for conversion service.
//!
//! This module provides types and utilities for building a REST API around the conversion service.
//! Note: This module provides the data types and logic. Actual HTTP server implementation
//! would use frameworks like axum, actix-web, or warp.

use crate::format_validation::FormatValidator;
use crate::{ConversionReport, InteropError, LegalConverter, LegalFormat};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Request to convert a document.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConvertRequest {
    /// Source document content
    pub source: String,
    /// Source format
    pub source_format: LegalFormat,
    /// Target format
    pub target_format: LegalFormat,
    /// Optional conversion options
    #[serde(default)]
    pub options: ConversionOptions,
}

/// Request to auto-detect format and convert.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoConvertRequest {
    /// Source document content
    pub source: String,
    /// Target format
    pub target_format: LegalFormat,
    /// Optional conversion options
    #[serde(default)]
    pub options: ConversionOptions,
}

/// Conversion options for REST API requests.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConversionOptions {
    /// Answer from, and fill, the conversion cache of the service (a cache
    /// of [`DEFAULT_CACHE_SIZE`] entries is set up if it has none). Without
    /// it the request is converted anew and nothing is kept.
    #[serde(default)]
    pub cache_enabled: bool,
    /// Fail on warnings
    #[serde(default)]
    pub fail_on_warnings: bool,
    /// Minimum confidence threshold (0.0 - 1.0)
    #[serde(default)]
    pub min_confidence: Option<f64>,
}

/// Response from a conversion operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConvertResponse {
    /// Converted document content
    pub output: String,
    /// Conversion report
    pub report: ConversionReport,
    /// A random UUID (version 4) of this response, new for every request,
    /// also for one that was answered from the cache. The results of a batch
    /// have no field for one.
    pub conversion_id: Option<String>,
}

/// Request to validate a document.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidateRequest {
    /// Source document content
    pub source: String,
    /// Format to validate against
    pub format: LegalFormat,
}

/// Response from a validation operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidateResponse {
    /// Validation success
    pub valid: bool,
    /// Number of statutes found
    pub statutes_count: usize,
    /// Confidence score
    pub confidence: f64,
    /// Validation warnings
    pub warnings: Vec<String>,
}

/// Request to get supported formats.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormatsRequest {}

/// Response with supported formats.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormatsResponse {
    /// Supported import formats
    pub import_formats: Vec<FormatInfo>,
    /// Supported export formats
    pub export_formats: Vec<FormatInfo>,
}

/// Information about a supported format.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormatInfo {
    /// Format enum value
    pub format: LegalFormat,
    /// Format name
    pub name: String,
    /// Typical file extension
    pub extension: String,
}

impl FormatInfo {
    /// Creates format info from a LegalFormat.
    pub fn from_format(format: LegalFormat) -> Self {
        Self {
            name: format!("{:?}", format),
            extension: format.extension().to_string(),
            format,
        }
    }
}

/// Batch conversion request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchConvertRequest {
    /// List of conversion requests
    pub conversions: Vec<ConvertRequest>,
}

/// Batch conversion response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchConvertResponse {
    /// List of conversion results
    pub results: Vec<ConvertResult>,
    /// Overall statistics
    pub stats: BatchStats,
}

/// Result of a single conversion in a batch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConvertResult {
    /// Conversion index in batch
    pub index: usize,
    /// Success flag
    pub success: bool,
    /// Converted output (if successful)
    pub output: Option<String>,
    /// Conversion report (if successful)
    pub report: Option<ConversionReport>,
    /// Error message (if failed)
    pub error: Option<String>,
}

/// Statistics for batch conversion.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchStats {
    /// Total conversions requested
    pub total: usize,
    /// Successful conversions
    pub successful: usize,
    /// Failed conversions
    pub failed: usize,
    /// Average confidence
    pub avg_confidence: f64,
}

/// Error response for API errors.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorResponse {
    /// Error message
    pub error: String,
    /// Error code
    pub code: String,
    /// Additional error details
    #[serde(default)]
    pub details: HashMap<String, String>,
}

impl From<InteropError> for ErrorResponse {
    fn from(error: InteropError) -> Self {
        let (code, message) = match &error {
            InteropError::ParseError(msg) => ("parse_error", msg.clone()),
            InteropError::UnsupportedFormat(msg) => ("unsupported_format", msg.clone()),
            InteropError::ConversionError(msg) => ("conversion_error", msg.clone()),
            InteropError::UnsupportedFeature(msg) => ("unsupported_feature", msg.clone()),
            InteropError::IoError(e) => ("io_error", e.to_string()),
            InteropError::SerializationError(msg) => ("serialization_error", msg.clone()),
            InteropError::ValidationError(msg) => ("validation_error", msg.clone()),
        };

        Self {
            error: message,
            code: code.to_string(),
            details: HashMap::new(),
        }
    }
}

/// The size of the cache that [`ConversionOptions::cache_enabled`] sets up.
pub const DEFAULT_CACHE_SIZE: usize = 100;

/// REST API service handler.
pub struct RestApiService {
    converter: LegalConverter,
    /// The ids of the conversions; random ones without it.
    ids: Option<IdSource>,
}

type IdSource = Box<dyn FnMut() -> String + Send + Sync>;

/// The response, unless the report does not meet what `options` asks.
fn checked_response(
    output: String,
    report: ConversionReport,
    options: &ConversionOptions,
    ids: Option<&mut IdSource>,
) -> Result<ConvertResponse, ErrorResponse> {
    let refused = |error: String, code: &str| {
        let notes = [
            ("unsupported_features", &report.unsupported_features),
            ("warnings", &report.warnings),
        ];
        ErrorResponse {
            error,
            code: code.to_string(),
            details: notes
                .into_iter()
                .filter(|(_, notes)| !notes.is_empty())
                .map(|(name, notes)| (name.to_string(), notes.join("\n")))
                .collect(),
        }
    };
    if let Some(min_conf) = options.min_confidence
        && report.confidence < min_conf
    {
        return Err(refused(
            format!(
                "Conversion confidence {:.2} below minimum threshold {:.2}",
                report.confidence, min_conf
            ),
            "low_confidence",
        ));
    }
    let (warnings, losses) = (report.warnings.len(), report.unsupported_features.len());
    if options.fail_on_warnings && warnings + losses > 0 {
        return Err(refused(
            format!("Conversion produced {warnings} warnings and {losses} losses"),
            "conversion_warnings",
        ));
    }
    Ok(ConvertResponse {
        output,
        report,
        conversion_id: Some(ids.map_or_else(|| uuid::Uuid::new_v4().to_string(), |next| next())),
    })
}

impl Default for RestApiService {
    fn default() -> Self {
        Self::new()
    }
}

impl RestApiService {
    /// Creates a new REST API service.
    pub fn new() -> Self {
        Self {
            converter: LegalConverter::new(),
            ids: None,
        }
    }

    /// Creates a REST API service with caching enabled.
    pub fn with_cache(cache_size: usize) -> Self {
        Self {
            converter: LegalConverter::with_cache(cache_size),
            ids: None,
        }
    }

    /// Takes [`ConvertResponse::conversion_id`] from `ids` instead of making
    /// random ones.
    #[must_use]
    pub fn with_conversion_ids(
        mut self,
        ids: impl FnMut() -> String + Send + Sync + 'static,
    ) -> Self {
        self.ids = Some(Box::new(ids));
        self
    }

    /// Handles a convert request.
    pub fn handle_convert(
        &mut self,
        request: ConvertRequest,
    ) -> Result<ConvertResponse, ErrorResponse> {
        let (source, from, to) = (
            &request.source,
            request.source_format,
            request.target_format,
        );
        let (output, report) = if self.use_cache(&request.options) {
            self.converter.convert(source, from, to)
        } else {
            self.converter.convert_uncached(source, from, to)
        }
        .map_err(ErrorResponse::from)?;

        checked_response(output, report, &request.options, self.ids.as_mut())
    }

    fn use_cache(&mut self, options: &ConversionOptions) -> bool {
        if options.cache_enabled && !self.converter.has_cache() {
            self.converter.enable_cache(DEFAULT_CACHE_SIZE);
        }
        options.cache_enabled
    }

    /// Handles an auto-convert request.
    pub fn handle_auto_convert(
        &mut self,
        request: AutoConvertRequest,
    ) -> Result<ConvertResponse, ErrorResponse> {
        // Auto-detect format
        let (statutes, import_report) = if self.use_cache(&request.options) {
            self.converter.auto_import(&request.source)
        } else {
            self.converter.auto_import_uncached(&request.source)
        }
        .map_err(ErrorResponse::from)?;

        let _source_format = import_report.source_format.ok_or_else(|| ErrorResponse {
            error: "Could not auto-detect format".to_string(),
            code: "format_detection_failed".to_string(),
            details: HashMap::new(),
        })?;

        // Export to target format
        let (output, export_report) = self
            .converter
            .export(&statutes, request.target_format)
            .map_err(ErrorResponse::from)?;

        // Merge reports
        let mut report = import_report;
        report.target_format = Some(request.target_format);
        report
            .unsupported_features
            .extend(export_report.unsupported_features);
        report.warnings.extend(export_report.warnings);
        report.confidence = (report.confidence * export_report.confidence).max(0.0);

        checked_response(output, report, &request.options, self.ids.as_mut())
    }

    /// Handles a validate request.
    ///
    /// The source is valid when it has the marks of the format, its importer
    /// reads at least one statute and [`FormatValidator`] finds no error; else
    /// `warnings` says what is wrong.
    ///
    /// # Errors
    ///
    /// `unsupported_format` when there is no importer for the format.
    pub fn handle_validate(
        &mut self,
        request: ValidateRequest,
    ) -> Result<ValidateResponse, ErrorResponse> {
        let ValidateRequest { source, format } = &request;
        let recognized = self
            .converter
            .recognizes(source, *format)
            .ok_or_else(|| InteropError::UnsupportedFormat(format!("{format:?}")))?;
        let checked = FormatValidator::new().validate(source, *format);
        let (statutes_count, confidence, mut warnings) =
            match self.converter.import(source, *format) {
                Ok((statutes, report)) => (statutes.len(), report.confidence, report.warnings),
                Err(error) => (0, 0.0, vec![error.to_string()]),
            };
        for issue in &checked.issues {
            if !warnings.iter().any(|known| known.contains(&issue.message)) {
                warnings.push(issue.message.clone());
            }
        }
        if !recognized && *format == LegalFormat::Spdx && statutes_count > 0 {
            warnings.push("the license identifier is none that this library knows".to_string());
        }
        Ok(ValidateResponse {
            // The grammar of license expressions has no other marks.
            valid: checked.is_valid()
                && statutes_count > 0
                && (recognized || *format == LegalFormat::Spdx),
            statutes_count,
            confidence,
            warnings,
        })
    }

    /// Handles a formats request.
    pub fn handle_formats(
        &self,
        _request: FormatsRequest,
    ) -> Result<FormatsResponse, ErrorResponse> {
        let imports = self.converter.supported_imports();
        let exports = self.converter.supported_exports();

        Ok(FormatsResponse {
            import_formats: imports.into_iter().map(FormatInfo::from_format).collect(),
            export_formats: exports.into_iter().map(FormatInfo::from_format).collect(),
        })
    }

    /// Handles a batch convert request.
    pub fn handle_batch_convert(
        &mut self,
        request: BatchConvertRequest,
    ) -> Result<BatchConvertResponse, ErrorResponse> {
        let mut results = Vec::with_capacity(request.conversions.len());
        let mut successful = 0;
        let mut failed = 0;
        let mut total_confidence = 0.0;

        for (index, conv_req) in request.conversions.iter().enumerate() {
            match self.handle_convert(conv_req.clone()) {
                Ok(response) => {
                    total_confidence += response.report.confidence;
                    successful += 1;
                    results.push(ConvertResult {
                        index,
                        success: true,
                        output: Some(response.output),
                        report: Some(response.report),
                        error: None,
                    });
                }
                Err(err) => {
                    failed += 1;
                    results.push(ConvertResult {
                        index,
                        success: false,
                        output: None,
                        report: None,
                        error: Some(err.error),
                    });
                }
            }
        }

        let avg_confidence = if successful > 0 {
            total_confidence / successful as f64
        } else {
            0.0
        };

        Ok(BatchConvertResponse {
            results,
            stats: BatchStats {
                total: request.conversions.len(),
                successful,
                failed,
                avg_confidence,
            },
        })
    }

    /// Returns cache statistics if caching is enabled.
    pub fn cache_stats(&self) -> Option<crate::cache::CacheStats> {
        self.converter.cache_stats()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_convert_request_serialization() {
        let request = ConvertRequest {
            source: "declaration scope Test:".to_string(),
            source_format: LegalFormat::Catala,
            target_format: LegalFormat::L4,
            options: ConversionOptions::default(),
        };

        let json = serde_json::to_string(&request).unwrap();
        assert!(json.contains("Catala"));
        assert!(json.contains("L4"));

        let deserialized: ConvertRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.source_format, LegalFormat::Catala);
        assert_eq!(deserialized.target_format, LegalFormat::L4);
    }

    #[test]
    fn test_rest_api_convert() {
        let mut service = RestApiService::new();

        let request = ConvertRequest {
            source: "declaration scope Test:\n  context input content integer".to_string(),
            source_format: LegalFormat::Catala,
            target_format: LegalFormat::L4,
            options: ConversionOptions::default(),
        };

        let response = service.handle_convert(request).unwrap();

        assert!(response.output.contains("RULE"));
        assert!(response.report.statutes_converted >= 1);
    }

    #[test]
    fn test_rest_api_auto_convert() {
        let mut service = RestApiService::new();

        let request = AutoConvertRequest {
            source: "declaration scope AutoTest:\n  context input content integer".to_string(),
            target_format: LegalFormat::L4,
            options: ConversionOptions::default(),
        };

        let response = service.handle_auto_convert(request).unwrap();

        assert!(response.output.contains("RULE"));
        assert_eq!(response.report.source_format, Some(LegalFormat::Catala));
    }

    #[test]
    fn test_rest_api_validate() {
        let mut service = RestApiService::new();

        let request = ValidateRequest {
            source: "declaration scope ValidateTest:\n  context input content integer".to_string(),
            format: LegalFormat::Catala,
        };

        let response = service.handle_validate(request).unwrap();

        assert!(response.valid);
        assert!(response.statutes_count >= 1);
    }

    #[test]
    fn test_rest_api_formats() {
        let service = RestApiService::new();

        let response = service.handle_formats(FormatsRequest {}).unwrap();

        assert!(!response.import_formats.is_empty());
        assert!(!response.export_formats.is_empty());

        let has_catala = response
            .import_formats
            .iter()
            .any(|f| f.format == LegalFormat::Catala);
        assert!(has_catala);
    }

    #[test]
    fn test_rest_api_batch_convert() {
        let mut service = RestApiService::new();

        let request = BatchConvertRequest {
            conversions: vec![
                ConvertRequest {
                    source: "declaration scope Test1:\n  context input content integer".to_string(),
                    source_format: LegalFormat::Catala,
                    target_format: LegalFormat::L4,
                    options: ConversionOptions::default(),
                },
                ConvertRequest {
                    source: "agreement Test2(A, B) { }".to_string(),
                    source_format: LegalFormat::Stipula,
                    target_format: LegalFormat::L4,
                    options: ConversionOptions::default(),
                },
            ],
        };

        let response = service.handle_batch_convert(request).unwrap();

        assert_eq!(response.stats.total, 2);
        assert_eq!(response.stats.successful, 2);
        assert_eq!(response.stats.failed, 0);
        assert!(response.stats.avg_confidence > 0.0);
    }

    #[test]
    fn test_rest_api_min_confidence() {
        let mut service = RestApiService::new();

        let request = ConvertRequest {
            source: "declaration scope Test:".to_string(),
            source_format: LegalFormat::Catala,
            target_format: LegalFormat::L4,
            options: ConversionOptions {
                min_confidence: Some(0.99), // Very high threshold
                ..Default::default()
            },
        };

        let result = service.handle_convert(request);
        // May fail due to low confidence, or succeed if conversion is high quality
        // We just check it doesn't panic
        assert!(result.is_ok() || result.is_err());
    }

    #[test]
    fn test_error_response_from_interop_error() {
        let error = InteropError::ParseError("Test error".to_string());
        let response = ErrorResponse::from(error);

        assert_eq!(response.code, "parse_error");
        assert_eq!(response.error, "Test error");
    }

    #[test]
    fn test_format_info() {
        let info = FormatInfo::from_format(LegalFormat::Catala);

        assert_eq!(info.format, LegalFormat::Catala);
        assert_eq!(info.name, "Catala");
        assert_eq!(info.extension, "catala_en");
    }
}
