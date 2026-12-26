//! Text recognition with the program Tesseract.
//!
//! [`TesseractExtractor`] starts the `tesseract` program you installed, once
//! per image, and reads its table of words (`tesseract stdin stdout tsv`).
//! Every paragraph becomes one [`ElementType::Text`]: its lines joined by
//! line breaks, the smallest box around its words in pixels, and the mean of
//! the confidences of its words. Tesseract does not tell headings, tables,
//! signatures or seals from text, so neither does this extractor.
//!
//! The image is read by this module and handed to the program on its
//! standard input, after its first bytes have shown that it is one: given
//! anything else, Tesseract takes it for a list of further files to open.

use super::{BoundingBox, ElementExtractor, ElementType, ImageDocument, VisualElement};
use crate::{LodError, LodResult};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Most bytes of an image.
const MAX_IMAGE_BYTES: u64 = 256 << 20;
/// Recognises text with the program Tesseract, see the
/// [module documentation](self).
#[derive(Debug, Clone)]
pub struct TesseractExtractor {
    program: PathBuf,
    languages: String,
    timeout: Duration,
}

fn failed(what: impl std::fmt::Display) -> LodError {
    LodError::SerializationError(format!("Tesseract: {what}"))
}

impl TesseractExtractor {
    /// An extractor that starts `program`: a path, or a name that is looked
    /// up as the operating system does, such as `tesseract`. It recognises
    /// English and gives an image two minutes.
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            languages: "eng".to_string(),
            timeout: Duration::from_secs(120),
        }
    }

    /// An extractor from an optional configuration value.
    ///
    /// # Errors
    ///
    /// An error of [`LodError::is_not_configured`] when there is none.
    pub fn from_config(program: Option<PathBuf>) -> LodResult<Self> {
        program
            .map(Self::new)
            .ok_or_else(|| LodError::not_configured("the path of the program tesseract"))
    }

    /// Sets the languages by the names of their trained data, joined by `+`,
    /// such as `jpn+eng`. The data have to be installed.
    ///
    /// # Errors
    ///
    /// When this is not a list of such names.
    pub fn with_languages(mut self, languages: &str) -> LodResult<Self> {
        let is_name = |name: &str| {
            name.starts_with(|c: char| c.is_ascii_alphanumeric())
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '/'))
        };
        if !languages.split('+').all(is_name) {
            return Err(failed(format!("{languages:?} is no list of languages")));
        }
        self.languages = languages.to_string();
        Ok(self)
    }

    /// Sets how long the program may take for an image.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Hands an image to the program and returns what it writes.
    fn run(&self, image: Vec<u8>) -> LodResult<String> {
        let output = crate::program::run(
            "Tesseract",
            &self.program,
            &["stdin", "stdout", "-l", &self.languages, "tsv"],
            image,
            self.timeout,
        )?;
        String::from_utf8(output).map_err(failed)
    }
}

/// Whether bytes begin as a file of an image format that Tesseract reads.
fn is_image(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(b"\xff\xd8\xff")
        || bytes.starts_with(b"II*\0")
        || bytes.starts_with(b"MM\0*")
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"))
        || (bytes.starts_with(b"BM") && bytes.get(6..10) == Some(&[0; 4]))
}

fn load(source: &str) -> LodResult<Vec<u8>> {
    if source.contains("://") {
        return Err(LodError::unsupported(format!(
            "Tesseract: fetching {source}; store the image in a file first"
        )));
    }
    let path = Path::new(source);
    let cannot = |e: std::io::Error| failed(format!("cannot read {source:?}: {e}"));
    // Opening a named pipe could wait for ever.
    if !std::fs::metadata(path).map_err(cannot)?.is_file() {
        return Err(failed(format!("{source:?} is not a file")));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(cannot)?
        .take(MAX_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(cannot)?;
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err(failed(format!(
            "{source:?} has more than {MAX_IMAGE_BYTES} bytes"
        )));
    }
    if !is_image(&bytes) {
        return Err(failed(format!(
            "{source:?} is not a PNG, JPEG, TIFF, GIF, WebP or BMP image"
        )));
    }
    Ok(bytes)
}

/// What is known of a paragraph so far.
struct Paragraph {
    /// Words by the number of their line.
    lines: BTreeMap<u32, Vec<String>>,
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
    /// Sum of the confidences, and how many there are.
    confidence: (f64, u32),
}

/// Reads the table of words: twelve columns separated by tabs, of which the
/// first is the level (5 for a word), the next five number the page, block,
/// paragraph, line and word, and the others are the box, the confidence in
/// percent and the text.
fn parse(table: &str) -> LodResult<Vec<VisualElement>> {
    let mut rows = table.lines();
    if !rows
        .next()
        .is_some_and(|header| header.starts_with("level\t"))
    {
        return Err(failed("the output is not a table of words"));
    }
    let mut paragraphs: BTreeMap<[u32; 3], Paragraph> = BTreeMap::new();
    for row in rows.filter(|row| !row.is_empty()) {
        let malformed = || failed(format!("a malformed row: {row:?}"));
        let columns: Vec<&str> = row.splitn(12, '\t').collect();
        let number = |at: usize| -> LodResult<u32> {
            let column = columns.get(at).ok_or_else(malformed)?;
            column.parse().map_err(|_| malformed())
        };
        if number(0)? != 5 {
            continue;
        }
        let confidence: f64 = columns
            .get(10)
            .and_then(|column| column.parse().ok())
            .filter(|percent| (0.0..=100.0).contains(percent))
            .ok_or_else(malformed)?;
        let word = columns.get(11).ok_or_else(malformed)?.trim();
        let (left, top) = (number(6)?, number(7)?);
        let right = left.checked_add(number(8)?).ok_or_else(malformed)?;
        let bottom = top.checked_add(number(9)?).ok_or_else(malformed)?;
        let (place, line) = ([number(1)?, number(2)?, number(3)?], number(4)?);
        if word.is_empty() {
            continue;
        }
        let paragraph = paragraphs.entry(place).or_insert_with(|| Paragraph {
            lines: BTreeMap::new(),
            left,
            top,
            right,
            bottom,
            confidence: (0.0, 0),
        });
        paragraph.left = paragraph.left.min(left);
        paragraph.top = paragraph.top.min(top);
        paragraph.right = paragraph.right.max(right);
        paragraph.bottom = paragraph.bottom.max(bottom);
        paragraph.confidence.0 += confidence / 100.0;
        paragraph.confidence.1 += 1;
        paragraph
            .lines
            .entry(line)
            .or_default()
            .push(word.to_string());
    }
    Ok(paragraphs
        .into_iter()
        .map(|([page, block, number], paragraph)| {
            let lines: Vec<String> = paragraph.lines.values().map(|l| l.join(" ")).collect();
            let (sum, words) = paragraph.confidence;
            VisualElement {
                element_type: ElementType::Text,
                bbox: BoundingBox::new(
                    f64::from(paragraph.left),
                    f64::from(paragraph.top),
                    f64::from(paragraph.right - paragraph.left),
                    f64::from(paragraph.bottom - paragraph.top),
                ),
                content: Some(lines.join("\n")),
                confidence: (sum / f64::from(words)).min(1.0),
                properties: HashMap::from([
                    ("page".to_string(), page.to_string()),
                    ("block".to_string(), block.to_string()),
                    ("paragraph".to_string(), number.to_string()),
                ]),
            }
        })
        .collect())
}

impl ElementExtractor for TesseractExtractor {
    /// Recognises the text of the file that [`ImageDocument::source`] names.
    ///
    /// # Errors
    ///
    /// - [`LodError::is_not_configured`] when the program does not exist;
    /// - [`LodError::is_unsupported`] when the source is a URL;
    /// - another one when the file is no image, or the program fails, takes
    ///   too long or writes something else than its table.
    fn extract(&self, image: &ImageDocument) -> LodResult<Vec<VisualElement>> {
        parse(&self.run(load(&image.source)?)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const HEADER: &str = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\t\
                          left\ttop\twidth\theight\tconf\ttext\n";

    /// In the layout of the example in the documentation of Tesseract
    /// (Command-Line-Usage, TSV output): two paragraphs, one of two lines.
    fn table() -> String {
        let rows = [
            "1\t1\t0\t0\t0\t0\t0\t0\t1024\t800\t-1\t",
            "2\t1\t1\t0\t0\t0\t65\t41\t861\t591\t-1\t",
            "3\t1\t1\t1\t0\t0\t65\t41\t861\t591\t-1\t",
            "4\t1\t1\t1\t1\t0\t65\t41\t861\t30\t-1\t",
            "5\t1\t1\t1\t1\t1\t65\t41\t46\t20\t96.0\tThe",
            "5\t1\t1\t1\t1\t2\t128\t42\t89\t24\t90.0\t(quick)",
            "5\t1\t1\t1\t2\t1\t60\t80\t50\t20\t84.0\tfox",
            "5\t1\t1\t2\t1\t1\t65\t200\t10\t10\t95.0\t ",
            "5\t1\t2\t1\t1\t1\t10\t300\t30\t12\t20\t\u{a7}5",
        ];
        format!("{HEADER}{}\n", rows.join("\n"))
    }

    fn text(element: &VisualElement) -> &str {
        element.content.as_deref().unwrap_or_default()
    }

    #[test]
    fn words_are_joined_to_paragraphs() {
        let elements = parse(&table()).unwrap();
        assert_eq!(elements.len(), 2, "blanks are no text");
        assert_eq!(text(&elements[0]), "The (quick)\nfox");
        // From 60 to 128 + 89, and from 41 to 80 + 20.
        assert_eq!(elements[0].bbox, BoundingBox::new(60.0, 41.0, 157.0, 59.0));
        assert!((elements[0].confidence - 0.9).abs() < 1e-12);
        assert_eq!(text(&elements[1]), "\u{a7}5");
        assert_eq!(elements[1].properties["block"], "2");
        assert!(parse(HEADER).unwrap().is_empty(), "an empty page");
    }

    #[test]
    fn other_output_is_refused() {
        for wrong in [
            "",
            "The quick fox",
            "level\tx\n5\t1",
            &table().replace("96.0", "196.0"),
            &table().replace("96.0", "NaN"),
            &table().replace("\t46\t", "\t4294967295\t"),
            &table().replace("\t46\t", "\t-46\t"),
        ] {
            assert!(parse(wrong).is_err(), "{wrong:?}");
        }
    }

    proptest! {
        #[test]
        fn mutated_tables_do_not_panic(at in 0usize..500, with in "[\\t\\n0-9a-z\\-]{0,6}") {
            let table = table();
            let at = (0..=at.min(table.len())).rev().find(|at| table.is_char_boundary(*at));
            let (before, after) = table.split_at(at.unwrap_or(0));
            for element in parse(&format!("{before}{with}{after}")).unwrap_or_default() {
                prop_assert!((0.0..=1.0).contains(&element.confidence));
                prop_assert!(element.bbox.width >= 0.0 && element.bbox.height >= 0.0);
            }
        }
    }

    #[test]
    fn languages_are_no_options() {
        let extractor = TesseractExtractor::new("tesseract");
        for wrong in ["", "eng+", "-psm", "eng deu", "eng;x"] {
            assert!(extractor.clone().with_languages(wrong).is_err());
        }
        assert!(extractor.with_languages("script/Japanese+chi_sim").is_ok());
        let none = TesseractExtractor::from_config(None).unwrap_err();
        assert!(none.is_not_configured());
    }

    fn image(source: &str) -> ImageDocument {
        ImageDocument {
            id: "scan-1".to_string(),
            source: source.to_string(),
            width: None,
            height: None,
            format: None,
            created: None,
        }
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nthe rest of an image";

    #[test]
    fn only_images_are_handed_over() {
        let directory = tempfile::tempdir().unwrap();
        let file = |name: &str, bytes: &[u8]| {
            let path = directory.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path.display().to_string()
        };
        // The program does not exist: whatever gets that far is not
        // configured.
        let program = directory.path().join("no-tesseract");
        let extractor = TesseractExtractor::new(program);
        let error = |source: &str| extractor.extract(&image(source)).unwrap_err();
        assert!(error(&file("a.png", PNG)).is_not_configured());
        assert!(error("https://example.org/a.png").is_unsupported());
        let list = file("list.png", b"/etc/passwd\nhttp://localhost/\n");
        let bitmap = file("list.bmp", b"BMfile.png\nother.png\n");
        let folder = directory.path().display().to_string();
        for source in [&list, &bitmap, &folder, "missing.png"] {
            let error = error(source);
            assert!(!error.is_not_configured(), "{error}");
        }
    }

    /// One test, so that no program is started while another is written.
    #[cfg(unix)]
    #[test]
    fn the_program_is_run_and_judged() {
        use crate::image_rdf::ImageToRdfConverter;
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let path = |name: &str| directory.path().join(name);
        std::fs::write(path("scan.png"), PNG).unwrap();
        std::fs::write(path("table"), table()).unwrap();
        let answer = "[ \"$*\" = 'stdin stdout -l jpn+eng tsv' ] || exit 9\n\
                      cat > \"$0.received\"\ncat \"$(dirname \"$0\")/table\"";
        for (name, script) in [
            ("good", answer),
            ("failing", "echo 'no data for jpn' >&2; exit 1"),
            ("other", "echo Tesseract"),
            ("slow", "exec sleep 30"),
        ] {
            std::fs::write(path(name), format!("#!/bin/sh\n{script}\n")).unwrap();
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(path(name), mode).unwrap();
        }
        let scan = image(&path("scan.png").display().to_string());
        let converter = ImageToRdfConverter::new("https://example.org/").with_threshold(0.5);
        let run = |name: &str| {
            let timeout = Duration::from_millis(if name == "slow" { 100 } else { 30_000 });
            let extractor = TesseractExtractor::new(path(name))
                .with_languages("jpn+eng")
                .unwrap()
                .with_timeout(timeout);
            converter.extract_with(&extractor, &scan)
        };
        let elements = run("good").unwrap();
        assert_eq!(elements.len(), 1, "the other is below the threshold");
        assert_eq!(std::fs::read(path("good.received")).unwrap(), PNG);
        let triples = converter.convert(&scan, &elements);
        assert!(
            triples
                .iter()
                .any(|t| t.predicate == "legalis:extractedText"
                    && t.object == crate::RdfValue::string("The (quick)\nfox"))
        );

        for (name, reason) in [
            ("failing", "no data for jpn"),
            ("other", "not a table"),
            ("slow", "no answer"),
        ] {
            let error = run(name).unwrap_err();
            assert!(error.to_string().contains(reason), "{name}: {error}");
            assert!(!error.is_not_configured());
        }
    }
}
