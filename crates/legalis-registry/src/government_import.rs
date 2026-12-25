//! Bulk import of statutes from government databases.
//!
//! [`BulkImporter::import_from`] reads an [`ImportSource`] with a
//! [`SourceReader`] (a file or an https GET), parses it in its declared
//! [`GovernmentDataFormat`] ([`parse_source`]) and stores the records under
//! an [`ImportStrategy`]. [`BulkImporter::import`] does the last step only, for
//! records the caller already has.
//!
//! ```no_run
//! use legalis_registry::StatuteRegistry;
//! use legalis_registry::government_import::{
//!     BulkImporter, GovernmentDataFormat, ImportSource, ImportStrategy, SourceReader,
//! };
//!
//! # fn main() -> Result<(), legalis_registry::ServiceError> {
//! let mut registry = StatuteRegistry::new();
//! let source = ImportSource::new(
//!     "gazette",
//!     "https://laws.example.org/export.csv",
//!     GovernmentDataFormat::Csv,
//! )
//! .with_metadata("jurisdiction", "JP");
//! let result = BulkImporter::new()
//!     .with_strategy(ImportStrategy::NewVersion)
//!     .import_from(&mut registry, &source, &SourceReader::new()?)?;
//! println!("{} imported, {} unchanged", result.imported, result.skipped);
//! # Ok(())
//! # }
//! ```

use std::fmt;
use std::ops::ControlFlow;

use super::*;
use crate::crypto_contexts::statute_content_digest;
use crate::error::ServiceResult;

pub(crate) mod akn;
mod parse;
mod source;
#[cfg(test)]
mod tests;

pub use parse::{JURISDICTION_METADATA_KEY, NOT_FORMALISED, ParsedSource, parse_source};
pub use source::{DEFAULT_MAX_SOURCE_BYTES, SourceReader};

/// Format of government database export ([`parse_source`] defines what is
/// read from each).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GovernmentDataFormat {
    /// JSON format (common in modern APIs)
    Json,
    /// The statute XML of `legalis_core::formats`
    Xml,
    /// CSV format (simple tabular data)
    Csv,
    /// Custom delimiter-separated values
    Dsv { delimiter: char },
    /// Akoma Ntoso (legislative XML standard)
    AkomaNtoso,
    /// LegalDocML (the OASIS name of Akoma Ntoso)
    LegalDocML,
}

/// Import source configuration.
///
/// `Debug` hides the credentials, also those inside the URL; serialization
/// writes them.
#[derive(Clone, Serialize, Deserialize)]
pub struct ImportSource {
    /// Source name
    pub name: String,
    /// Source URL or file path
    pub location: String,
    /// Data format
    pub format: GovernmentDataFormat,
    /// Bearer token sent to an https source (if needed)
    pub credentials: Option<String>,
    /// Additional metadata ([`JURISDICTION_METADATA_KEY`] is the default
    /// jurisdiction of the records)
    pub metadata: HashMap<String, String>,
}

impl fmt::Debug for ImportSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImportSource")
            .field("name", &self.name)
            .field("location", &legalis_net::redact::redact_url(&self.location))
            .field("format", &self.format)
            .field(
                "credentials",
                &self.credentials.as_ref().map(|_| "<redacted>"),
            )
            .field("metadata", &self.metadata)
            .finish()
    }
}

impl ImportSource {
    /// Creates a new import source.
    pub fn new(
        name: impl Into<String>,
        location: impl Into<String>,
        format: GovernmentDataFormat,
    ) -> Self {
        Self {
            name: name.into(),
            location: location.into(),
            format,
            credentials: None,
            metadata: HashMap::new(),
        }
    }

    /// Sets authentication credentials.
    pub fn with_credentials(mut self, credentials: impl Into<String>) -> Self {
        self.credentials = Some(credentials.into());
        self
    }

    /// Adds metadata.
    pub fn with_metadata(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.metadata.insert(key.into(), value.into());
        self
    }
}

/// Result of a bulk import operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BulkImportResult {
    /// Source name
    pub source: String,
    /// Number of statutes imported successfully
    pub imported: usize,
    /// Number of statutes skipped (duplicates, etc.)
    pub skipped: usize,
    /// Number of statutes that failed to import
    pub failed: usize,
    /// Errors encountered during import
    pub errors: Vec<String>,
    /// Import timestamp
    pub timestamp: DateTime<Utc>,
    /// Import duration in milliseconds
    pub duration_ms: u64,
}

impl BulkImportResult {
    /// Creates a new bulk import result.
    pub fn new(source: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            imported: 0,
            skipped: 0,
            failed: 0,
            errors: Vec::new(),
            timestamp: Utc::now(),
            duration_ms: 0,
        }
    }

    /// Returns total number of statutes processed.
    pub fn total_processed(&self) -> usize {
        self.imported + self.skipped + self.failed
    }

    /// Returns success rate (0.0-1.0).
    pub fn success_rate(&self) -> f64 {
        let total = self.total_processed();
        if total == 0 {
            1.0
        } else {
            self.imported as f64 / total as f64
        }
    }

    /// Returns whether the import was fully successful.
    pub fn is_success(&self) -> bool {
        self.failed == 0
    }
}

/// Import strategy for handling duplicates.
///
/// An existing statute keeps its version history under every strategy. A
/// record of another jurisdiction than the statute registered under its id
/// fails under [`Update`](ImportStrategy::Update) and
/// [`NewVersion`](ImportStrategy::NewVersion): it is another statute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImportStrategy {
    /// Skip duplicate statutes
    Skip,
    /// Bring the whole record up to date: a new version when the statute
    /// changed, and the source's dates, status, tags, metadata and references.
    /// What the source does not state stays: tags, metadata keys, references
    /// and dates it lacks, and the status when it says none or `Draft`.
    /// Skipped when nothing differs.
    Update,
    /// Create a new version when the statute itself changed, leaving the
    /// registry's own dates, status, tags and metadata alone. Skipped when
    /// the statute is the one on record.
    NewVersion,
    /// Fail on duplicates
    FailOnDuplicate,
}

/// The state of an import after one batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct BatchReport {
    /// The number of the batch, from 1.
    pub batch: usize,
    /// How many batches there are.
    pub batches: usize,
    /// Records imported so far.
    pub imported: usize,
    /// Records skipped so far.
    pub skipped: usize,
    /// Records failed so far.
    pub failed: usize,
}

/// Bulk importer for government databases.
#[derive(Debug)]
pub struct BulkImporter {
    /// Import strategy
    strategy: ImportStrategy,
    /// Batch size for processing
    batch_size: usize,
    /// Validate before import
    validate: bool,
    /// Auto-enrich imported statutes
    auto_enrich: bool,
    /// Store a batch only when every record of it can be stored
    atomic_batches: bool,
}

impl BulkImporter {
    /// Creates a new bulk importer with default settings.
    pub fn new() -> Self {
        Self {
            strategy: ImportStrategy::Skip,
            batch_size: 100,
            validate: true,
            auto_enrich: false,
            atomic_batches: false,
        }
    }

    /// Sets the import strategy.
    pub fn with_strategy(mut self, strategy: ImportStrategy) -> Self {
        self.strategy = strategy;
        self
    }

    /// Sets the number of records per batch (0 counts as 1): the unit of
    /// [`BulkImporter::with_atomic_batches`] and of the reports of
    /// [`BulkImporter::import_batches`].
    pub fn with_batch_size(mut self, batch_size: usize) -> Self {
        self.batch_size = batch_size;
        self
    }

    /// Enables or disables validation.
    pub fn with_validation(mut self, validate: bool) -> Self {
        self.validate = validate;
        self
    }

    /// Makes each batch atomic: when one of its records fails, none of the
    /// batch is stored and all of its records count as failed. The other
    /// batches are not affected. Off by default (each record stands alone).
    pub fn with_atomic_batches(mut self, atomic: bool) -> Self {
        self.atomic_batches = atomic;
        self
    }

    /// Enables or disables auto-enrichment: statutes stored by the import get
    /// the subject tags that [`StatuteRegistry::analyze_enrichment`] suggests
    /// from their title with a confidence of at least
    /// [`AUTO_TAG_CONFIDENCE`]. Its metadata suggestions are remarks for an
    /// editor and are not stored.
    pub fn with_auto_enrich(mut self, auto_enrich: bool) -> Self {
        self.auto_enrich = auto_enrich;
        self
    }

    /// Reads, parses and imports a source, blocking the calling thread.
    ///
    /// Records that cannot be parsed count as failed, like records that
    /// cannot be stored.
    ///
    /// # Errors
    ///
    /// Everything [`SourceReader::read_async`] and [`parse_source`] report;
    /// the registry is then unchanged.
    pub fn import_from(
        &self,
        registry: &mut StatuteRegistry,
        source: &ImportSource,
        reader: &SourceReader,
    ) -> ServiceResult<BulkImportResult> {
        let start = std::time::Instant::now();
        let bytes = reader.read(source)?;
        self.import_bytes(registry, source, &bytes, start)
    }

    /// [`BulkImporter::import_from`] for async callers.
    ///
    /// # Errors
    ///
    /// As [`BulkImporter::import_from`].
    pub async fn import_from_async(
        &self,
        registry: &mut StatuteRegistry,
        source: &ImportSource,
        reader: &SourceReader,
    ) -> ServiceResult<BulkImportResult> {
        let start = std::time::Instant::now();
        let bytes = reader.read_async(source).await?;
        self.import_bytes(registry, source, &bytes, start)
    }

    fn import_bytes(
        &self,
        registry: &mut StatuteRegistry,
        source: &ImportSource,
        bytes: &[u8],
        start: std::time::Instant,
    ) -> ServiceResult<BulkImportResult> {
        let parsed = parse_source(source, bytes)?;
        let mut result = self.import(registry, source, parsed.entries);
        result.failed += parsed.errors.len();
        result.errors.splice(0..0, parsed.errors);
        result.duration_ms = elapsed_ms(start);
        Ok(result)
    }

    /// Imports statutes the caller already read from `source`. This method
    /// opens nothing: [`BulkImporter::import_from`] reads the source itself.
    pub fn import(
        &self,
        registry: &mut StatuteRegistry,
        source: &ImportSource,
        statutes: Vec<StatuteEntry>,
    ) -> BulkImportResult {
        self.import_batches(registry, source, statutes, |_| ControlFlow::Continue(()))
    }

    /// [`BulkImporter::import`], calling `after_batch` after every batch, to
    /// show progress, to save the registry, or to stop: after
    /// [`ControlFlow::Break`] the remaining records are neither stored nor
    /// counted.
    pub fn import_batches(
        &self,
        registry: &mut StatuteRegistry,
        source: &ImportSource,
        statutes: Vec<StatuteEntry>,
        mut after_batch: impl FnMut(&BatchReport) -> ControlFlow<()>,
    ) -> BulkImportResult {
        let start = std::time::Instant::now();
        let mut result = BulkImportResult::new(&source.name);
        let size = self.batch_size.max(1);
        let batches = statutes.len().div_ceil(size);
        // Atomic batches are tried on a copy first, so neither the registry
        // nor its webhook subscribers see a batch that fails.
        let mut trial = self.atomic_batches.then(|| registry.detached_copy());

        for (index, batch) in statutes.chunks(size).enumerate() {
            let refused = trial.as_mut().is_some_and(|copy| {
                let mut tried = BulkImportResult::new(&source.name);
                self.store(copy, batch, &mut tried);
                if tried.failed == 0 {
                    return false;
                }
                result.failed += batch.len();
                result.errors.push(format!(
                    "batch {} not stored: {} of its {} records failed",
                    index + 1,
                    tried.failed,
                    batch.len()
                ));
                result.errors.append(&mut tried.errors);
                *copy = registry.detached_copy();
                true
            });
            if !refused {
                self.store(registry, batch, &mut result);
            }
            let report = BatchReport {
                batch: index + 1,
                batches,
                imported: result.imported,
                skipped: result.skipped,
                failed: result.failed,
            };
            if after_batch(&report).is_break() {
                break;
            }
        }

        result.duration_ms = elapsed_ms(start);
        result
    }

    fn store(
        &self,
        registry: &mut StatuteRegistry,
        batch: &[StatuteEntry],
        result: &mut BulkImportResult,
    ) {
        for entry in batch {
            match self.import_single(registry, entry.clone()) {
                Ok(true) => result.imported += 1,
                Ok(false) => result.skipped += 1,
                Err(e) => {
                    result.failed += 1;
                    result.errors.push(format!("{}: {}", entry.statute.id, e));
                }
            }
        }
    }

    fn import_single(
        &self,
        registry: &mut StatuteRegistry,
        entry: StatuteEntry,
    ) -> RegistryResult<bool> {
        // Validate if enabled
        if self.validate {
            let validator = Validator::with_defaults();
            if let Err(errors) = validator.validate(&entry) {
                return Err(RegistryError::InvalidOperation(format!(
                    "Validation failed: {:?}",
                    errors
                )));
            }
        }

        let statute_id = entry.statute.id.clone();
        let stored = match registry.statutes.get(&statute_id) {
            None => {
                registry.register(entry)?;
                true
            }
            Some(existing) => match self.strategy {
                ImportStrategy::Skip => false,
                ImportStrategy::FailOnDuplicate => {
                    return Err(RegistryError::DuplicateId(statute_id));
                }
                ImportStrategy::Update | ImportStrategy::NewVersion => {
                    if existing.jurisdiction != entry.jurisdiction {
                        return Err(RegistryError::InvalidOperation(format!(
                            "'{statute_id}' is registered for {}, the source has it for {}",
                            existing.jurisdiction, entry.jurisdiction
                        )));
                    }
                    let changed =
                        statute_content_digest(existing)? != statute_content_digest(&entry)?;
                    let refreshed = self.strategy == ImportStrategy::Update
                        && refresh_record(registry, &statute_id, &entry)?;
                    if changed {
                        registry.update(&statute_id, entry.statute)?;
                    }
                    changed || refreshed
                }
            },
        };
        if stored && self.auto_enrich {
            tag_by_title(registry, &statute_id)?;
        }
        Ok(stored)
    }
}

/// The confidence from which auto-enrichment stores a suggested tag: half of
/// the tag's keywords are in the title.
pub const AUTO_TAG_CONFIDENCE: f64 = 0.5;

fn tag_by_title(registry: &mut StatuteRegistry, statute_id: &str) -> RegistryResult<()> {
    let config = EnrichmentConfig::new()
        .with_metadata_inference(false)
        .with_jurisdiction_inference(false);
    let analysis = registry.analyze_enrichment(statute_id, &config)?;
    for suggestion in analysis.high_confidence_suggestions(AUTO_TAG_CONFIDENCE) {
        if suggestion.enrichment_type == EnrichmentType::AutoTag {
            registry.add_tag(statute_id, suggestion.suggestion.as_str())?;
        }
    }
    Ok(())
}

/// Takes over the bookkeeping of `incoming`; whether anything differed.
fn refresh_record(
    registry: &mut StatuteRegistry,
    statute_id: &str,
    incoming: &StatuteEntry,
) -> RegistryResult<bool> {
    let Some(old) = registry.statutes.get(statute_id).cloned() else {
        return Err(RegistryError::StatuteNotFound(statute_id.to_string()));
    };
    let mut changed = false;
    // Draft is also what a record without a status has.
    if old.status != incoming.status && incoming.status != StatuteStatus::Draft {
        registry.set_status(statute_id, incoming.status)?;
        changed = true;
    }
    for tag in incoming.tags.iter().filter(|t| !old.tags.contains(t)) {
        registry.add_tag(statute_id, tag.as_str())?;
        changed = true;
    }
    for (key, value) in &incoming.metadata {
        if old.metadata.get(key) != Some(value) {
            registry.add_metadata(statute_id, key.as_str(), value.as_str())?;
            changed = true;
        }
    }

    let merge = |mine: &[String], theirs: &[String]| -> Vec<String> {
        let mut all = mine.to_vec();
        for id in theirs {
            if !all.contains(id) {
                all.push(id.clone());
            }
        }
        all
    };
    let effective_date = incoming.effective_date.or(old.effective_date);
    let expiry_date = incoming.expiry_date.or(old.expiry_date);
    let amends = incoming.amends.clone().or_else(|| old.amends.clone());
    let references = merge(&old.references, &incoming.references);
    let supersedes = merge(&old.supersedes, &incoming.supersedes);
    if effective_date != old.effective_date
        || expiry_date != old.expiry_date
        || amends != old.amends
        || references != old.references
        || supersedes != old.supersedes
    {
        let now = registry.now();
        if let Some(entry) = registry.statutes.get_mut(statute_id) {
            entry.effective_date = effective_date;
            entry.expiry_date = expiry_date;
            entry.amends = amends;
            entry.references = references;
            entry.supersedes = supersedes;
            entry.modified_at = now;
            entry.update_etag();
        }
        registry.cache.pop(statute_id);
        changed = true;
    }
    Ok(changed)
}

fn elapsed_ms(start: std::time::Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

impl Default for BulkImporter {
    fn default() -> Self {
        Self::new()
    }
}
