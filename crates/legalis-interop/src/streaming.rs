//! Reading documents from any reader and writing them to any writer.
//!
//! [`StreamingImporter`] reads a document of a format whose records stand
//! for themselves (see [`StreamingImporter::is_incremental`]) a chunk at a
//! time, so that a document can be longer than the memory that is spent on
//! its text. The statutes are collected; [`StreamingImporter::import_each`]
//! hands them over as they come. Documents of the other formats have to be
//! read as a whole.

use crate::record_stream::{self, Importer, Limits, Parts};
use crate::{ConversionReport, InteropResult, LegalConverter, LegalFormat, join_reports};
use legalis_core::Statute;
use std::io::{BufRead, BufReader, Read};

/// Chunk size for streaming reads (64KB)
const CHUNK_SIZE: usize = 65536;

/// Streaming importer that processes documents in chunks.
pub struct StreamingImporter {
    format: LegalFormat,
    chunk_size: usize,
    peak: usize,
}

impl StreamingImporter {
    /// Creates a new streaming importer for the specified format.
    pub fn new(format: LegalFormat) -> Self {
        Self {
            format,
            chunk_size: CHUNK_SIZE,
            peak: 0,
        }
    }

    /// Sets a custom chunk size, in bytes. A chunk has whole records, so
    /// that it is longer when a record is.
    pub fn with_chunk_size(mut self, chunk_size: usize) -> Self {
        self.chunk_size = chunk_size;
        self
    }

    /// Imports from a reader, in chunks where [`Self::is_incremental`].
    ///
    /// The statutes are those that [`LegalConverter::import`] makes of the
    /// whole text. A note that is the same for several chunks is once in the
    /// report.
    ///
    /// # Arguments
    /// * `reader` - Any type that implements Read (File, stdin, network stream, etc.)
    ///
    /// # Returns
    /// A tuple of (statutes, conversion_report)
    pub fn import<R: Read>(
        &mut self,
        reader: R,
    ) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        self.import_lines(BufReader::with_capacity(self.chunk_size.max(1), reader))
    }

    /// [`Self::import`] from a reader that is buffered already.
    ///
    /// # Arguments
    /// * `reader` - A buffered reader
    ///
    /// # Returns
    /// A tuple of (statutes, conversion_report)
    pub fn import_lines<R: BufRead>(
        &mut self,
        reader: R,
    ) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let mut statutes = Vec::new();
        let report = self.import_each(reader, |statute| {
            statutes.push(statute);
            Ok(())
        })?;
        Ok((statutes, report))
    }

    /// Imports from a buffered reader and hands every statute to `take`.
    /// Where [`Self::is_incremental`], those of one chunk are in memory at a
    /// time.
    ///
    /// # Errors
    ///
    /// Those of the import, after the statutes before the error were handed
    /// over, and those of `take`.
    pub fn import_each<R: BufRead>(
        &mut self,
        reader: R,
        mut take: impl FnMut(Statute) -> InteropResult<()>,
    ) -> InteropResult<ConversionReport> {
        let mut importer = Importer::new(self.parts(reader), self.format);
        let mut run = || {
            while let Some(statutes) = importer.next_statutes()? {
                statutes.into_iter().try_for_each(&mut take)?;
            }
            Ok(())
        };
        let result = run();
        self.peak = importer.peak();
        result.map(|()| importer.report().clone())
    }

    fn parts<'r, R: BufRead + 'r>(&self, reader: R) -> Box<dyn Parts + 'r> {
        let limits = Limits {
            records: usize::MAX,
            bytes: self.chunk_size,
        };
        record_stream::parts(reader, self.format, limits)
    }

    /// Whether documents of this format are read a chunk at a time. That is
    /// so for Akoma Ntoso, LegalDocML, LegalRuleML, LKIF, LegalCite,
    /// MetaLex, MPEG-21 REL, FORMEX, NIEM and L4.
    pub fn is_incremental(&self) -> bool {
        record_stream::from_reader(self.format)
    }

    /// The most text, in bytes, that the last import held at a time, besides
    /// the buffer of the reader.
    pub fn peak_buffer(&self) -> usize {
        self.peak
    }

    /// Returns the format this importer handles.
    pub fn format(&self) -> LegalFormat {
        self.format
    }
}

/// Writes documents to any writer.
pub struct StreamingExporter {
    format: LegalFormat,
}

impl StreamingExporter {
    /// Creates a new streaming exporter for the specified format.
    pub fn new(format: LegalFormat) -> Self {
        Self { format }
    }

    /// Has no effect: all statutes go into one document, which is made as a
    /// whole. (Before 0.1.7 every batch became a document of its own, and
    /// the output was one after the other.)
    pub fn with_batch_size(self, _batch_size: usize) -> Self {
        self
    }

    /// Exports statutes to a writer, as one document.
    ///
    /// # Arguments
    /// * `statutes` - The statutes to export
    /// * `writer` - Any type that implements Write
    ///
    /// # Returns
    /// A conversion report
    pub fn export<W: std::io::Write>(
        &self,
        statutes: &[Statute],
        mut writer: W,
    ) -> InteropResult<ConversionReport> {
        let (output, report) = LegalConverter::new().export(statutes, self.format)?;
        writer.write_all(output.as_bytes())?;
        writer.flush()?;
        Ok(report)
    }

    /// Returns the format this exporter produces.
    pub fn format(&self) -> LegalFormat {
        self.format
    }
}

/// Converts from any reader to any writer: a [`StreamingImporter`], then a
/// [`StreamingExporter`].
pub struct StreamingConverter {
    source_format: LegalFormat,
    target_format: LegalFormat,
    buffer_size: usize,
}

impl StreamingConverter {
    /// Creates a new streaming converter.
    pub fn new(source_format: LegalFormat, target_format: LegalFormat) -> Self {
        Self {
            source_format,
            target_format,
            buffer_size: CHUNK_SIZE,
        }
    }

    /// Sets the chunk size of the import, in bytes.
    pub fn with_buffer_size(mut self, buffer_size: usize) -> Self {
        self.buffer_size = buffer_size;
        self
    }

    /// Converts from a reader to a writer.
    ///
    /// # Arguments
    /// * `reader` - Input reader
    /// * `writer` - Output writer
    ///
    /// # Returns
    /// A conversion report
    pub fn convert<R: Read, W: std::io::Write>(
        &self,
        reader: R,
        writer: W,
    ) -> InteropResult<ConversionReport> {
        let mut importer =
            StreamingImporter::new(self.source_format).with_chunk_size(self.buffer_size);
        let (statutes, imported) = importer.import(reader)?;
        let exported = StreamingExporter::new(self.target_format).export(&statutes, writer)?;
        Ok(join_reports(imported, exported))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn test_streaming_importer_catala() {
        let catala_source = r#"
declaration scope VotingRights:
  context input content Input
  context output content Output

scope VotingRights:
  definition output.eligible equals
    input.age >= 18
"#;

        let reader = Cursor::new(catala_source.as_bytes());
        let mut importer = StreamingImporter::new(LegalFormat::Catala);

        let (statutes, report) = importer.import(reader).unwrap();

        assert!(!statutes.is_empty());
        assert_eq!(report.source_format, Some(LegalFormat::Catala));
    }

    #[test]
    fn test_streaming_importer_l4() {
        let l4_source = "RULE VotingAge WHEN age >= 18 THEN Person MAY vote";

        let reader = Cursor::new(l4_source.as_bytes());
        let mut importer = StreamingImporter::new(LegalFormat::L4);

        let (statutes, report) = importer.import(reader).unwrap();

        assert!(!statutes.is_empty());
        assert_eq!(report.source_format, Some(LegalFormat::L4));
    }

    #[test]
    fn test_streaming_exporter() {
        use legalis_core::{ComparisonOp, Condition, Effect, EffectType};

        let statute = Statute::new(
            "voting-rights",
            "Voting Rights",
            Effect::new(EffectType::Grant, "vote"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        });

        let mut output = Vec::new();
        let exporter = StreamingExporter::new(LegalFormat::L4);

        let report = exporter.export(&[statute], &mut output).unwrap();

        assert!(report.statutes_converted > 0);
        assert!(!output.is_empty());

        let output_str = String::from_utf8(output).unwrap();
        assert!(output_str.contains("RULE"));
    }

    #[test]
    fn test_streaming_exporter_batching() {
        use legalis_core::{Effect, EffectType, Statute};

        // Create many statutes to test batching
        let statutes: Vec<Statute> = (0..250)
            .map(|i| {
                Statute::new(
                    format!("statute-{}", i),
                    format!("Statute {}", i),
                    Effect::new(EffectType::Grant, "test"),
                )
            })
            .collect();

        let mut output = Vec::new();
        let exporter = StreamingExporter::new(LegalFormat::L4).with_batch_size(50);

        let report = exporter.export(&statutes, &mut output).unwrap();

        assert_eq!(report.statutes_converted, 250);
        assert!(!output.is_empty());
    }

    #[test]
    fn test_streaming_converter() {
        let catala_source = r#"
declaration scope Test:
  context input content Input
"#;

        let reader = Cursor::new(catala_source.as_bytes());
        let mut output = Vec::new();

        let converter = StreamingConverter::new(LegalFormat::Catala, LegalFormat::L4);
        let report = converter.convert(reader, &mut output).unwrap();

        assert!(report.statutes_converted > 0);
        assert!(!output.is_empty());

        let output_str = String::from_utf8(output).unwrap();
        assert!(output_str.contains("RULE"));
    }

    #[test]
    fn test_streaming_importer_custom_chunk_size() {
        let l4_source = "RULE Test WHEN age >= 18 THEN Person MAY test";

        let reader = Cursor::new(l4_source.as_bytes());
        let mut importer = StreamingImporter::new(LegalFormat::L4).with_chunk_size(128);

        let (statutes, _report) = importer.import(reader).unwrap();

        assert!(!statutes.is_empty());
    }

    #[test]
    fn test_streaming_importer_lines() {
        let catala_source = r#"declaration scope Test:
  context input content Input"#;

        let reader = Cursor::new(catala_source.as_bytes());
        let mut importer = StreamingImporter::new(LegalFormat::Catala);

        let (statutes, _report) = importer.import_lines(reader).unwrap();

        assert!(!statutes.is_empty());
    }
}
