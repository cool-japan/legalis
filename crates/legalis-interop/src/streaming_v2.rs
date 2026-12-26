//! Streaming Conversion v2 - Advanced streaming capabilities for large-scale legal document conversion.
//!
//! This module provides:
//! - Chunked conversion of large files, without the whole text in memory
//! - Parallel format processing for converting to multiple formats simultaneously
//! - Incremental conversion updates for efficient re-conversion of modified documents
//! - Resumable conversion jobs with checkpoint/restore capabilities
//! - Progress reporting and time estimation for long-running conversions

use crate::record_stream::{self, Importer, Limits};
use crate::{
    ConversionReport, InteropError, InteropResult, LegalConverter, LegalFormat, join_reports,
    new_file, output_names,
};
use legalis_core::Statute;
use legalis_core::clock::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

mod incremental;

pub use incremental::{IncrementalUpdate, IncrementalUpdater};

/// The most text of one chunk, in bytes, unless a record is longer.
const CHUNK_BYTES: usize = 1 << 20;

/// Configuration for chunked conversion
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkConfig {
    /// Maximum number of records - rules, articles, requirements - in one
    /// chunk
    pub chunk_size: usize,
    /// Has no effect: a chunk is imported after the one before it, because
    /// ids and numbers continue
    pub parallel: bool,
    /// Buffer size for reading input files
    pub buffer_size: usize,
}

impl Default for ChunkConfig {
    fn default() -> Self {
        Self {
            chunk_size: 100,
            parallel: false,
            buffer_size: 8192,
        }
    }
}

/// Chunked converter for processing large documents
pub struct ChunkedConverter {
    converter: LegalConverter,
    config: ChunkConfig,
}

impl ChunkedConverter {
    /// Creates a new chunked converter with default configuration
    pub fn new() -> Self {
        Self {
            converter: LegalConverter::new(),
            config: ChunkConfig::default(),
        }
    }

    /// Creates a new chunked converter with custom configuration
    pub fn with_config(config: ChunkConfig) -> Self {
        Self {
            converter: LegalConverter::new(),
            config,
        }
    }

    /// Whether files of `format` are read in chunks: Akoma Ntoso,
    /// LegalDocML, LegalRuleML, LKIF, LegalCite, MetaLex, MPEG-21 REL,
    /// FORMEX, NIEM, L4, and the JSON formats FinReg, MiFID II, Basel III,
    /// RegML, XBRL, Salesforce, DocuSign and PDF annotations. The others are
    /// read as a whole, because their records refer to each other.
    pub fn reads_in_chunks(format: LegalFormat) -> bool {
        record_stream::from_file(format)
    }

    /// Converts a large file; the output is what
    /// [`LegalConverter::convert`] makes of the whole text.
    ///
    /// Where [`Self::reads_in_chunks`], at most `chunk_size` records - rules,
    /// articles, requirements - and about one megabyte of the text are in
    /// memory at a time. (A JSON file is read twice, and as a whole when
    /// there is much text outside of its records.) The statutes, which are
    /// smaller, are kept until the document is written.
    ///
    /// # Errors
    ///
    /// Those of the import and the export, and
    /// [`InteropError::ValidationError`] when the output is the input. The
    /// output is written in full or not at all.
    pub fn convert_file<P: AsRef<Path>>(
        &mut self,
        input_path: P,
        source_format: LegalFormat,
        target_format: LegalFormat,
        output_path: P,
    ) -> InteropResult<ConversionReport> {
        let (input_path, output_path) = (input_path.as_ref(), output_path.as_ref());
        new_file::check_distinct(input_path, output_path)?;
        let limits = Limits {
            records: self.config.chunk_size,
            bytes: CHUNK_BYTES,
        };
        let parts =
            record_stream::file_parts(input_path, source_format, limits, self.config.buffer_size)?;
        let mut importer = Importer::new(parts, source_format);
        let statutes = importer.collect()?;
        let (output, exported) = self.converter.export(&statutes, target_format)?;
        new_file::write(output_path, output.as_bytes())?;
        Ok(join_reports(importer.report().clone(), exported))
    }
}

impl Default for ChunkedConverter {
    fn default() -> Self {
        Self::new()
    }
}

/// Parallel format processor for converting to multiple formats simultaneously
pub struct ParallelFormatProcessor {
    converter: LegalConverter,
}

impl ParallelFormatProcessor {
    /// Creates a new parallel format processor
    pub fn new() -> Self {
        Self {
            converter: LegalConverter::new(),
        }
    }

    /// Converts statutes to multiple target formats in parallel
    #[cfg(feature = "parallel")]
    pub fn convert_to_multiple_formats(
        &self,
        statutes: &[Statute],
        target_formats: &[LegalFormat],
    ) -> InteropResult<Vec<(LegalFormat, String, ConversionReport)>> {
        use rayon::prelude::*;

        let results: Vec<_> = target_formats
            .par_iter()
            .map(|&format| {
                let mut converter = LegalConverter::new();
                match converter.export(statutes, format) {
                    Ok((output, report)) => (format, output, report),
                    Err(e) => {
                        let mut report = ConversionReport::new(LegalFormat::Legalis, format);
                        report.add_warning(format!("Export failed: {}", e));
                        report.confidence = 0.0;
                        (format, String::new(), report)
                    }
                }
            })
            .collect();

        Ok(results)
    }

    /// Converts statutes to multiple target formats sequentially
    #[cfg(not(feature = "parallel"))]
    pub fn convert_to_multiple_formats(
        &mut self,
        statutes: &[Statute],
        target_formats: &[LegalFormat],
    ) -> InteropResult<Vec<(LegalFormat, String, ConversionReport)>> {
        let mut results = Vec::with_capacity(target_formats.len());

        for &format in target_formats {
            match self.converter.export(statutes, format) {
                Ok((output, report)) => results.push((format, output, report)),
                Err(e) => {
                    let mut report = ConversionReport::new(LegalFormat::Legalis, format);
                    report.add_warning(format!("Export failed: {}", e));
                    report.confidence = 0.0;
                    results.push((format, String::new(), report));
                }
            }
        }

        Ok(results)
    }

    /// Processes a directory of files to multiple formats.
    ///
    /// An output is called `stem.extension`. Where two outputs would have
    /// the same name (inputs with the same stem, formats with the same
    /// extension), or an output that of an input, the name of the format or
    /// the full input name is added.
    pub fn process_directory<P: AsRef<Path>>(
        &mut self,
        input_dir: P,
        source_format: LegalFormat,
        target_formats: &[LegalFormat],
        output_dir: P,
    ) -> InteropResult<HashMap<PathBuf, Vec<(LegalFormat, ConversionReport)>>> {
        let input_dir = input_dir.as_ref();
        let output_dir = output_dir.as_ref();

        std::fs::create_dir_all(output_dir)?;

        let mut jobs = Vec::new();
        for entry in std::fs::read_dir(input_dir)? {
            let path = entry?.path();
            if path.is_file() {
                jobs.push((path, output_dir.to_path_buf()));
            }
        }
        jobs.sort();
        let outputs = output_names::plan(&jobs, target_formats)?;

        let mut results = HashMap::new();
        for ((path, _), output_paths) in jobs.into_iter().zip(outputs) {
            let source = std::fs::read_to_string(&path)?;
            let (statutes, imported) = self.converter.import(&source, source_format)?;
            let format_results = self.convert_to_multiple_formats(&statutes, target_formats)?;

            let mut file_results = Vec::new();
            for ((format, output, mut report), output_path) in
                format_results.into_iter().zip(output_paths)
            {
                // An export that failed has no output; its report says why.
                if !output.is_empty() {
                    std::fs::write(&output_path, output)?;
                }
                // What the import lost is missing from the file as well.
                report.source_format = Some(source_format);
                report
                    .unsupported_features
                    .extend(imported.unsupported_features.iter().cloned());
                report.warnings.extend(imported.warnings.iter().cloned());
                report.confidence *= imported.confidence;
                file_results.push((format, report));
            }
            results.insert(path, file_results);
        }

        Ok(results)
    }
}

impl Default for ParallelFormatProcessor {
    fn default() -> Self {
        Self::new()
    }
}

/// Resumable conversion job with checkpoint/restore
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobCheckpoint {
    /// Job ID
    pub job_id: String,
    /// Files processed so far
    pub processed_files: Vec<PathBuf>,
    /// Total files to process
    pub total_files: usize,
    /// Current progress (0.0 - 1.0)
    pub progress: f64,
    /// Start time
    pub start_time: std::time::SystemTime,
    /// Last checkpoint time
    pub last_checkpoint: std::time::SystemTime,
}

pub struct ResumableJob {
    job_id: String,
    checkpoint_file: PathBuf,
    checkpoint: Option<JobCheckpoint>,
    converter: LegalConverter,
    clock: Arc<dyn Clock>,
}

impl ResumableJob {
    /// Creates a new resumable job
    pub fn new<P: AsRef<Path>>(job_id: String, checkpoint_dir: P) -> Self {
        let checkpoint_file = checkpoint_dir
            .as_ref()
            .join(format!("{}.checkpoint", job_id));
        let checkpoint = Self::load_checkpoint(&checkpoint_file).ok();

        Self {
            job_id,
            checkpoint_file,
            checkpoint,
            converter: LegalConverter::new(),
            clock: Arc::new(SystemClock),
        }
    }

    /// The clock for the times in the checkpoints.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Processes a batch of files with checkpointing.
    ///
    /// A file that an earlier run of the job converted, and whose output is
    /// still there, is not converted again; the reports are those of the
    /// files converted now. Outputs are named as by
    /// [`ParallelFormatProcessor::process_directory`].
    pub fn process_files<P: AsRef<Path>>(
        &mut self,
        input_files: &[PathBuf],
        source_format: LegalFormat,
        target_format: LegalFormat,
        output_dir: P,
    ) -> InteropResult<Vec<ConversionReport>> {
        let output_dir = output_dir.as_ref();
        std::fs::create_dir_all(output_dir)?;
        // Before the work, not after it, is the time to find out.
        if let Some(directory) = self.checkpoint_file.parent() {
            std::fs::create_dir_all(directory)?;
        }

        let (mut processed_files, start_time) = match &self.checkpoint {
            Some(c) => (c.processed_files.clone(), c.start_time),
            None => (Vec::new(), self.clock.now().into()),
        };
        // The files of earlier runs keep their output names.
        let mut all_files = processed_files.clone();
        let mut known: HashSet<PathBuf> = processed_files.iter().cloned().collect();
        all_files.extend(
            input_files
                .iter()
                .filter(|f| known.insert((*f).clone()))
                .cloned(),
        );
        let total_files = all_files.len();
        let jobs: Vec<_> = all_files
            .into_iter()
            .map(|f| (f, output_dir.to_path_buf()))
            .collect();
        let outputs = output_names::plan(&jobs, &[target_format])?;
        let done: HashSet<PathBuf> = processed_files.iter().cloned().collect();
        let wanted: HashSet<&PathBuf> = input_files.iter().collect();

        let mut reports = Vec::new();

        for ((input_path, _), output_path) in jobs.iter().zip(outputs.iter().flatten()) {
            // Done means that its output is there, for this format and
            // directory, not only that a checkpoint names the file.
            let is_done = done.contains(input_path);
            if !wanted.contains(input_path) || (is_done && output_path.exists()) {
                continue;
            }
            let source = std::fs::read_to_string(input_path)?;
            let (output, report) = self
                .converter
                .convert(&source, source_format, target_format)?;
            std::fs::write(output_path, output)?;
            reports.push(report);
            if !is_done {
                processed_files.push(input_path.clone());
            }

            // Save checkpoint every 10 files
            if reports.len() % 10 == 0 {
                self.save_checkpoint(processed_files.clone(), total_files, start_time)?;
            }
        }

        // Final checkpoint
        self.save_checkpoint(processed_files, total_files, start_time)?;

        Ok(reports)
    }

    /// Saves a checkpoint
    fn save_checkpoint(
        &mut self,
        processed_files: Vec<PathBuf>,
        total_files: usize,
        start_time: std::time::SystemTime,
    ) -> InteropResult<()> {
        let progress = if total_files == 0 {
            1.0
        } else {
            processed_files.len() as f64 / total_files as f64
        };

        let checkpoint = JobCheckpoint {
            job_id: self.job_id.clone(),
            processed_files,
            total_files,
            progress,
            start_time,
            last_checkpoint: self.clock.now().into(),
        };

        let content = serde_json::to_string_pretty(&checkpoint)
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        std::fs::write(&self.checkpoint_file, content)?;
        self.checkpoint = Some(checkpoint);

        Ok(())
    }

    /// Loads a checkpoint from file
    fn load_checkpoint(path: &Path) -> InteropResult<JobCheckpoint> {
        let content = std::fs::read_to_string(path)?;
        serde_json::from_str(&content).map_err(|e| InteropError::SerializationError(e.to_string()))
    }

    /// Returns current progress (0.0 - 1.0)
    pub fn progress(&self) -> f64 {
        self.checkpoint.as_ref().map(|c| c.progress).unwrap_or(0.0)
    }

    /// Returns whether job is complete
    pub fn is_complete(&self) -> bool {
        self.checkpoint
            .as_ref()
            .map(|c| c.processed_files.len() >= c.total_files)
            .unwrap_or(false)
    }
}

/// Progress tracker with time estimation
#[derive(Debug, Clone)]
pub struct ProgressTracker {
    total_items: usize,
    processed_items: Arc<Mutex<usize>>,
    start_time: Instant,
    last_update: Arc<Mutex<Instant>>,
}

/// The value behind `mutex`; a counter is valid even if a thread panicked.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ProgressTracker {
    /// Creates a new progress tracker
    pub fn new(total_items: usize) -> Self {
        Self {
            total_items,
            processed_items: Arc::new(Mutex::new(0)),
            start_time: Instant::now(),
            last_update: Arc::new(Mutex::new(Instant::now())),
        }
    }

    /// Increments the processed item count
    pub fn increment(&self) {
        let mut processed = locked(&self.processed_items);
        *processed += 1;
        *locked(&self.last_update) = Instant::now();
    }

    /// Returns current progress (0.0 - 1.0)
    pub fn progress(&self) -> f64 {
        let processed = *locked(&self.processed_items);
        if self.total_items == 0 {
            return 1.0;
        }
        processed as f64 / self.total_items as f64
    }

    /// Returns number of items processed
    pub fn processed(&self) -> usize {
        *locked(&self.processed_items)
    }

    /// Returns total number of items
    pub fn total(&self) -> usize {
        self.total_items
    }

    /// Returns elapsed time
    pub fn elapsed(&self) -> Duration {
        self.start_time.elapsed()
    }

    /// Estimates remaining time
    pub fn estimated_remaining(&self) -> Option<Duration> {
        let processed = *locked(&self.processed_items);
        if processed == 0 {
            return None;
        }

        let elapsed = self.elapsed();
        let remaining = self.total_items.saturating_sub(processed);
        let time_per_item = elapsed.as_secs_f64() / processed as f64;

        Some(Duration::from_secs_f64(time_per_item * remaining as f64))
    }

    /// Returns estimated total time
    pub fn estimated_total(&self) -> Option<Duration> {
        let processed = *locked(&self.processed_items);
        if processed == 0 {
            return None;
        }

        let elapsed = self.elapsed();
        let time_per_item = elapsed.as_secs_f64() / processed as f64;

        Some(Duration::from_secs_f64(
            time_per_item * self.total_items as f64,
        ))
    }

    /// Returns current throughput (items per second)
    pub fn throughput(&self) -> f64 {
        let processed = *locked(&self.processed_items);
        let elapsed = self.elapsed().as_secs_f64();

        if elapsed == 0.0 {
            return 0.0;
        }

        processed as f64 / elapsed
    }

    /// Formats progress as a percentage string
    pub fn format_progress(&self) -> String {
        format!("{:.1}%", self.progress() * 100.0)
    }

    /// Formats a detailed progress report
    pub fn format_report(&self) -> String {
        let processed = self.processed();
        let total = self.total();
        let progress = self.format_progress();
        let elapsed = self.elapsed();
        let throughput = self.throughput();

        let remaining_str = match self.estimated_remaining() {
            Some(remaining) => format!("{:.1}s", remaining.as_secs_f64()),
            None => "unknown".to_string(),
        };

        format!(
            "[{}/{}] {} | Elapsed: {:.1}s | Remaining: {} | {:.1} items/s",
            processed,
            total,
            progress,
            elapsed.as_secs_f64(),
            remaining_str,
            throughput
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{Effect, EffectType};
    use tempfile::TempDir;

    #[test]
    fn test_chunk_config_default() {
        let config = ChunkConfig::default();
        assert_eq!(config.chunk_size, 100);
        assert!(!config.parallel);
        assert_eq!(config.buffer_size, 8192);
    }

    #[test]
    fn test_chunked_converter_new() {
        let converter = ChunkedConverter::new();
        assert_eq!(converter.config.chunk_size, 100);
    }

    #[test]
    fn test_chunked_converter_with_config() {
        let config = ChunkConfig {
            chunk_size: 50,
            parallel: true,
            buffer_size: 4096,
        };
        let converter = ChunkedConverter::with_config(config.clone());
        assert_eq!(converter.config.chunk_size, 50);
        assert_eq!(converter.config.buffer_size, 4096);
    }

    #[test]
    fn test_parallel_format_processor_new() {
        let processor = ParallelFormatProcessor::new();
        assert!(!processor.converter.supported_exports().is_empty());
    }

    #[test]
    #[allow(unused_mut)]
    fn test_parallel_format_processor_convert() {
        let mut processor = ParallelFormatProcessor::new();

        let statute = Statute::new(
            "test",
            "Test Statute",
            Effect::new(EffectType::Grant, "test"),
        );

        let formats = vec![LegalFormat::Catala, LegalFormat::L4];
        let results = processor
            .convert_to_multiple_formats(&[statute], &formats)
            .unwrap();

        assert_eq!(results.len(), 2);
        assert_eq!(results[0].0, LegalFormat::Catala);
        assert_eq!(results[1].0, LegalFormat::L4);
        assert!(!results[0].1.is_empty());
        assert!(!results[1].1.is_empty());
    }

    #[test]
    fn test_resumable_job_new() {
        let temp_dir = TempDir::new().unwrap();
        let job = ResumableJob::new("test-job".to_string(), temp_dir.path());

        assert_eq!(job.job_id, "test-job");
        assert_eq!(job.progress(), 0.0);
        assert!(!job.is_complete());
    }

    #[test]
    fn test_resumable_job_progress() {
        let temp_dir = TempDir::new().unwrap();
        let mut job = ResumableJob::new("test-job".to_string(), temp_dir.path());

        // Manually create a checkpoint
        let checkpoint = JobCheckpoint {
            job_id: "test-job".to_string(),
            processed_files: vec![PathBuf::from("file1.txt")],
            total_files: 10,
            progress: 0.1,
            start_time: std::time::SystemTime::now(),
            last_checkpoint: std::time::SystemTime::now(),
        };
        job.checkpoint = Some(checkpoint);

        assert_eq!(job.progress(), 0.1);
        assert!(!job.is_complete());
    }

    #[test]
    fn test_progress_tracker_new() {
        let tracker = ProgressTracker::new(100);
        assert_eq!(tracker.total(), 100);
        assert_eq!(tracker.processed(), 0);
        assert_eq!(tracker.progress(), 0.0);
    }

    #[test]
    fn test_progress_tracker_increment() {
        let tracker = ProgressTracker::new(10);

        tracker.increment();
        assert_eq!(tracker.processed(), 1);
        assert_eq!(tracker.progress(), 0.1);

        tracker.increment();
        assert_eq!(tracker.processed(), 2);
        assert_eq!(tracker.progress(), 0.2);
    }

    #[test]
    fn test_progress_tracker_progress() {
        let tracker = ProgressTracker::new(100);

        for _ in 0..50 {
            tracker.increment();
        }

        assert_eq!(tracker.processed(), 50);
        assert_eq!(tracker.progress(), 0.5);
    }

    #[test]
    fn test_progress_tracker_format() {
        let tracker = ProgressTracker::new(100);

        for _ in 0..25 {
            tracker.increment();
        }

        let progress_str = tracker.format_progress();
        assert!(progress_str.contains("25"));
    }

    #[test]
    fn test_progress_tracker_report() {
        let tracker = ProgressTracker::new(100);

        for _ in 0..10 {
            tracker.increment();
        }

        let report = tracker.format_report();
        assert!(report.contains("10/100"));
        assert!(report.contains("10.0%"));
    }

    #[test]
    fn test_progress_tracker_zero_items() {
        let tracker = ProgressTracker::new(0);
        assert_eq!(tracker.progress(), 1.0);
    }

    #[test]
    fn test_progress_tracker_throughput() {
        let tracker = ProgressTracker::new(100);

        tracker.increment();
        tracker.increment();

        let throughput = tracker.throughput();
        assert!(throughput >= 0.0);
    }

    #[test]
    fn test_job_checkpoint_serialization() {
        let checkpoint = JobCheckpoint {
            job_id: "test-123".to_string(),
            processed_files: vec![PathBuf::from("file1.txt"), PathBuf::from("file2.txt")],
            total_files: 10,
            progress: 0.2,
            start_time: std::time::SystemTime::now(),
            last_checkpoint: std::time::SystemTime::now(),
        };

        let json = serde_json::to_string(&checkpoint).unwrap();
        let deserialized: JobCheckpoint = serde_json::from_str(&json).unwrap();

        assert_eq!(checkpoint.job_id, deserialized.job_id);
        assert_eq!(checkpoint.total_files, deserialized.total_files);
        assert_eq!(
            checkpoint.processed_files.len(),
            deserialized.processed_files.len()
        );
    }
}
