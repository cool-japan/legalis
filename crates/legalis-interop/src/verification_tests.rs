//! Verification, streaming and office formats that claimed more than they
//! did in 0.1.6: every test here failed on that code.

use crate::fidelity::FidelityAnalyzer;
use crate::msword_legal::{MsWordLegalExporter, MsWordLegalImporter};
use crate::pdf_legal::{PdfLegalExporter, PdfLegalImporter};
use crate::streaming::{StreamingConverter, StreamingExporter, StreamingImporter};
use crate::streaming_v2::{ChunkConfig, ChunkedConverter, IncrementalUpdater};
use crate::{FormatExporter, FormatImporter, LegalConverter, LegalFormat};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
use std::error::Error;
use std::io::Read;

type TestResult = Result<(), Box<dyn Error>>;

fn statute(id: &str, age: u32) -> Statute {
    Statute::new(
        id,
        format!("Title {id}"),
        Effect::new(EffectType::Grant, format!("aid {id}")),
    )
    .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, age))
}

fn articles(count: usize) -> String {
    let articles: String = (0..count)
        .map(|n| {
            format!(
                "<article{}><heading>Title {n}</heading><content><p>If age &gt;= {}, the \
                 person may claim aid {n}.</p></content></article>\n",
                if n % 3 == 0 {
                    String::new()
                } else {
                    format!(" eId=\"art_{n}\"")
                },
                18 + n % 50,
            )
        })
        .collect();
    format!("<akomaNtoso><act><body>\n{articles}</body></act></akomaNtoso>")
}

/// A round trip that turns 18 into 21 is not a faithful one.
#[test]
fn a_changed_threshold_is_not_lossless() {
    let analyzer = FidelityAnalyzer::new();
    let score = analyzer.calculate_fidelity(&[statute("a", 18)], &[statute("a", 21)]);
    assert!(score.semantic < 1.0, "{score:?}");
    assert!(!score.is_lossless(), "{score:?}");
    let delta = analyzer.calculate_delta(&[statute("a", 18)], &[statute("a", 21)]);
    let change = delta.modified_statutes.first().expect("a change");
    assert!(change.original.contains("18") && change.modified.contains("21"));
}

#[test]
fn one_changed_threshold_in_a_hundred_statutes_counts() {
    let analyzer = FidelityAnalyzer::new();
    let before: Vec<Statute> = (0..100).map(|n| statute(&format!("s{n}"), 18)).collect();
    let mut after = before.clone();
    after[50] = statute("s50", 21);
    assert!(!analyzer.calculate_fidelity(&before, &after).is_lossless());
}

/// The order of statutes is not their content.
#[test]
fn statutes_are_compared_by_id() {
    let analyzer = FidelityAnalyzer::new();
    let (a, b) = (statute("a", 18), statute("b", 65));
    let delta = analyzer.calculate_delta(&[a.clone(), b.clone()], &[b, a]);
    assert!(delta.is_empty(), "{delta:?}");
}

/// Stipula writes the conditions in a form that is not read back as they
/// were; the validation has to say so.
#[test]
fn a_roundtrip_names_a_changed_condition() -> TestResult {
    let source = "RULE a WHEN age >= 18 AND zquorum IS 7 THEN Person MAY vote";
    let mut converter = LegalConverter::new();
    for target in converter.supported_exports() {
        let (original, _) = converter.import(source, LegalFormat::L4)?;
        let Ok(validation) = converter.validate_roundtrip(source, LegalFormat::L4, target) else {
            continue;
        };
        let (text, _) = converter.export(&original, target)?;
        let (back, _) = converter.import(&text, target)?;
        let same = back.len() == 1 && back[0].preconditions == original[0].preconditions;
        assert!(
            same || !validation.issues.is_empty(),
            "{target:?} changes {:?} to {:?}",
            original[0].preconditions,
            back.first().map(|s| &s.preconditions)
        );
    }
    Ok(())
}

/// Counts how much text is between two results.
struct Counted<R> {
    inner: R,
    read: std::rc::Rc<std::cell::Cell<usize>>,
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buffer)?;
        self.read.set(self.read.get() + n);
        Ok(n)
    }
}

#[test]
fn a_document_is_converted_in_chunks_to_one_document() -> TestResult {
    let directory = tempfile::tempdir()?;
    let input = directory.path().join("act.xml");
    let output = directory.path().join("act.out");
    let source = articles(200);
    std::fs::write(&input, &source)?;
    let mut converter = LegalConverter::new();
    let (expected, _) = converter.import(&source, LegalFormat::AkomaNtoso)?;
    for target in [
        LegalFormat::L4,
        LegalFormat::LegalRuleML,
        LegalFormat::Catala,
    ] {
        let config = ChunkConfig {
            chunk_size: 10,
            parallel: false,
            buffer_size: 64,
        };
        let report = ChunkedConverter::with_config(config).convert_file(
            &input,
            LegalFormat::AkomaNtoso,
            target,
            &output,
        )?;
        assert_eq!(report.statutes_converted, 200, "{target:?}");
        let written = std::fs::read_to_string(&output)?;
        let (whole, _) = converter.export(&expected, target)?;
        assert_eq!(written.trim_end(), whole.trim_end(), "{target:?}");
    }
    Ok(())
}

#[test]
fn an_export_in_batches_is_one_document() -> TestResult {
    let statutes: Vec<Statute> = (0..25).map(|n| statute(&format!("s{n}"), 18)).collect();
    let mut converter = LegalConverter::new();
    for format in [
        LegalFormat::AkomaNtoso,
        LegalFormat::LegalRuleML,
        LegalFormat::FinReg,
        LegalFormat::L4,
    ] {
        let statutes: Vec<Statute> = statutes
            .iter()
            .map(|s| crate::probe::for_format(s, format))
            .collect();
        let mut output = Vec::new();
        StreamingExporter::new(format)
            .with_batch_size(10)
            .export(&statutes, &mut output)?;
        let text = String::from_utf8(output)?;
        let (back, _) = converter.import(&text, format)?;
        assert_eq!(back.len(), 25, "{format:?}");
    }
    Ok(())
}

/// The importer must not need the whole text at once.
#[test]
fn the_source_is_not_read_into_one_buffer() -> TestResult {
    let source = articles(3000);
    let mut importer = StreamingImporter::new(LegalFormat::AkomaNtoso).with_chunk_size(4096);
    let (statutes, _) = importer.import(source.as_bytes())?;
    assert_eq!(statutes.len(), 3000);
    assert!(importer.peak_buffer() < source.len() / 10);
    let read = std::rc::Rc::default();
    let inner = Counted {
        inner: source.as_bytes(),
        read: std::rc::Rc::clone(&read),
    };
    let mut output = Vec::new();
    StreamingConverter::new(LegalFormat::AkomaNtoso, LegalFormat::LegalRuleML)
        .convert(inner, &mut output)?;
    assert_eq!(read.get(), source.len());
    let text = String::from_utf8(output)?;
    let (back, _) = LegalConverter::new().import(&text, LegalFormat::LegalRuleML)?;
    assert_eq!(back.len(), 3000);
    Ok(())
}

#[test]
fn an_update_is_noticed_by_its_content() -> TestResult {
    let directory = tempfile::tempdir()?;
    let state = directory.path().join("state.json");
    let input = directory.path().join("a.l4");
    let output = directory.path().join("a.out");
    std::fs::write(&input, "RULE a WHEN age >= 18 THEN P MAY vote")?;
    let modified = std::fs::metadata(&input)?.modified()?;
    let convert = |target| -> Result<bool, Box<dyn Error>> {
        let mut updater = IncrementalUpdater::new(&state);
        let done = updater.convert_if_modified(&input, LegalFormat::L4, target, &output)?;
        Ok(done.is_some())
    };
    assert!(convert(LegalFormat::Catala)?);
    assert!(!convert(LegalFormat::Catala)?);
    // SHA-256 of the source, computed with `shasum -a 256`.
    assert!(
        std::fs::read_to_string(&state)?
            .contains("b2590a259cad94b30106d8fe53c5a5e8f8c55c1a6c9ec4b3dafa9d9de63073a3")
    );
    // Another content with the same time of modification.
    std::fs::write(&input, "RULE a WHEN age >= 21 THEN P MAY vote")?;
    std::fs::File::options()
        .write(true)
        .open(&input)?
        .set_modified(modified)?;
    assert!(convert(LegalFormat::Catala)?);
    // Another target, and an output that is gone.
    assert!(convert(LegalFormat::AkomaNtoso)?);
    std::fs::remove_file(&output)?;
    assert!(convert(LegalFormat::AkomaNtoso)?);
    Ok(())
}

/// Nobody called "System" wrote the document, and nobody asked for a
/// signature.
#[test]
fn office_exports_invent_nothing() -> TestResult {
    let statutes = [statute("a", 18)];
    let (word, _) = MsWordLegalExporter::new().export(&statutes)?;
    let (pdf, _) = PdfLegalExporter::new().export(&statutes)?;
    for text in [&word, &pdf] {
        for invented in [
            "System",
            "requires_signature",
            "Draft",
            "Agreement",
            "Terms and Conditions",
            "contract",
        ] {
            assert!(!text.contains(invented), "{invented}:\n{text}");
        }
    }
    Ok(())
}

#[test]
fn a_word_condition_comes_back() -> TestResult {
    let mut original = statute("a", 18);
    original.effect.effect_type = EffectType::Prohibition;
    let (text, report) = MsWordLegalExporter::new().export(std::slice::from_ref(&original))?;
    assert!(report.is_lossless(), "{report:?}");
    let (back, _) = MsWordLegalImporter::new().import(&text)?;
    assert_eq!(back[0].preconditions, original.preconditions);
    assert_eq!(back[0].effect.effect_type, EffectType::Prohibition);
    assert_eq!(back[0].effect.description, original.effect.description);
    Ok(())
}

/// An unknown kind of clause is not a permission.
#[test]
fn an_unknown_clause_type_is_not_a_grant() -> TestResult {
    let source = r#"{"metadata": {"title": "", "document_type": "", "version": "",
        "author": "", "created": "", "modified": ""}, "sections": [], "clause_library": [
        {"id": "c", "clause_type": "Miscellaneous", "title": "Smoking",
         "text": "Visitors must not smoke.", "required": true}]}"#;
    let (statutes, _) = MsWordLegalImporter::new().import(source)?;
    assert_eq!(statutes[0].effect.effect_type, EffectType::Prohibition);
    Ok(())
}

/// The text interface says where a real document goes.
#[test]
fn a_binary_document_given_as_text_is_explained() {
    let word = MsWordLegalImporter::new().import("PK\u{3}\u{4}...");
    let pdf = PdfLegalImporter::new().import("%PDF-1.7\n");
    assert!(word.is_err_and(|e| e.to_string().contains("import_docx")));
    assert!(pdf.is_err_and(|e| e.to_string().contains("import_pdf")));
}
