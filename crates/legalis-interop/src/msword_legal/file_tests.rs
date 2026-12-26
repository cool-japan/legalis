//! Word documents. In `fixtures`, `agreement.docx` was put together with the
//! `zipfile` of Python after what Word writes (Word itself was not
//! available), `agreement-streamed.docx` is the same to a stream, and `textutil.docx` was written by textutil of macOS.

use super::*;
use crate::zip_file;
use chrono::{DateTime, Utc};
use legalis_core::ComparisonOp;
use legalis_core::clock::FixedClock;
use proptest::prelude::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const AGREEMENT: &[u8] = include_bytes!("fixtures/agreement.docx");
const MANY_TAGS: usize = 8_000_001;
const TEXTUTIL: &[u8] = include_bytes!("fixtures/textutil.docx");

fn read(file: &[u8]) -> InteropResult<(MsWordLegalDocument, ConversionReport)> {
    MsWordLegalImporter::new().read_docx(file)
}

fn json(doc: &MsWordLegalDocument) -> serde_json::Value {
    serde_json::to_value(doc).unwrap_or_default()
}

fn metadata() -> InteropResult<MsWordMetadata> {
    let time = DateTime::<Utc>::from_timestamp(1_700_000_000, 123_456_789)
        .ok_or_else(|| InteropError::ValidationError("time".into()))?;
    Ok(MsWordMetadata::new(
        "A title \u{6761}",
        &FixedClock::new(time),
    ))
}

#[test]
fn a_document_of_another_program() -> TestResult {
    let (doc, report) = read(AGREEMENT)?;
    let clause = |id: &str, clause_type: &str, title: &str, text: &str, required: bool| {
        serde_json::json!({"id": id, "clause_type": clause_type, "title": title, "text": text,
            "required": required})
    };
    let expected = serde_json::json!({
        "metadata": {"title": "Service agreement", "document_type": "Agreement", "version": "3",
            "author": "A. Drafter", "created": "2024-03-01T08:00:00Z", "modified": "",
            "jurisdiction": "DE"},
        "sections": [
            {"id": "section-1", "title": "Term", "number": "1",
             "content": "This agreement starts on 1 April 2024. It is new.",
             "clauses": [
                clause("term-1", "Termination", "Ending the agreement",
                    "Either party may terminate if the other party does not pay.\nIn writing.", true),
                clause("clause-99", "", "The customer must pay the fee.",
                    "The customer must pay the fee.", false)]},
            {"id": "section-2", "title": "Schedule", "number": "",
             "content": "Signed: \u{2612}place",
             "clauses": [clause("fee", "Fee", "Fee", "The fee is 300 euros.", false)]}
        ],
        "fields": [
            {"name": "Start", "field_type": "Date", "default_value": "1 April 2024", "required": false},
            {"name": "signed", "field_type": "Boolean", "default_value": "true", "required": false},
            {"name": "Place", "field_type": "Text", "required": false}
        ]
    });
    assert_eq!(json(&doc), expected);
    let notes = report.warnings.join("\n");
    assert!(notes.contains("not that of its custom XML"), "{notes}");
    assert!(
        notes.contains("'Notes' of the Word document is empty"),
        "{notes}"
    );

    let (statutes, report) = MsWordLegalImporter::new().import_docx(AGREEMENT)?;
    let effects: Vec<_> = statutes
        .iter()
        .map(|s| s.effect.effect_type.clone())
        .collect();
    assert_eq!(
        effects,
        [
            EffectType::Revoke,
            EffectType::Obligation,
            EffectType::Grant
        ]
    );
    assert_eq!(statutes[0].preconditions.len(), 1);
    assert_eq!(statutes[0].jurisdiction.as_deref(), Some("DE"));
    let notes = [report.unsupported_features, report.warnings]
        .concat()
        .join("\n");
    for note in [
        "text of section 'section-1' outside",
        "3 fields",
        "clause-99",
        "'Notes'",
    ] {
        assert!(notes.contains(note), "{note}: {notes}");
    }
    Ok(())
}

/// What is decided about the text, and what is left out of it, is said.
#[test]
fn what_is_decided_is_reported() -> TestResult {
    let mut parts = parts(AGREEMENT)?;
    for (_, content) in parts
        .iter_mut()
        .filter(|(name, _)| name == "word/document.xml")
    {
        *content = content
            .replace("Termination clause", "Warranty disclaimer")
            .replace("<w:sectPr/>", "<w:p><w:r><w:footnoteReference w:id='1'/></w:r><w:r><w:commentReference w:id='1'/></w:r></w:p><w:sectPr/>");
    }
    let (_, report) = read(&file(&parts)?)?;
    let notes = [report.unsupported_features, report.warnings]
        .concat()
        .join("\n");
    for note in [
        "tracked changes",
        "hidden text",
        "footnotes",
        "comments",
        "'Warranty disclaimer'",
    ] {
        assert!(notes.contains(note), "{note}: {notes}");
    }
    assert_eq!(known_type("Termination clause"), Some("Termination"));
    assert_eq!(known_type("Grant and limitation"), None);
    let (_, report) = read(AGREEMENT)?;
    let notes = report.unsupported_features.join("\n");
    assert!(
        notes.contains("tracked changes") && notes.contains("hidden text"),
        "{notes}"
    );
    assert!(!notes.contains("footnotes"), "{notes}");
    Ok(())
}

/// The sizes of the parts come after them, as when a file is not written
/// to a disk.
#[test]
fn a_streamed_file() -> TestResult {
    let streamed = include_bytes!("fixtures/agreement-streamed.docx");
    assert_eq!(json(&read(streamed)?.0), json(&read(AGREEMENT)?.0));
    Ok(())
}

/// Text that is typed next to the content controls is not lost silently.
#[test]
fn an_edit_outside_of_the_controls() -> TestResult {
    let (written, _) = MsWordLegalExporter::new().export_docx(&examples()[1..2], &metadata()?)?;
    let parts = parts(&written)?;
    let edited = |change: &dyn Fn(&str) -> Option<String>| -> InteropResult<String> {
        let mut parts = parts.clone();
        for (_, content) in parts
            .iter_mut()
            .filter(|(name, _)| name == "word/document.xml")
        {
            *content = change(content)
                .ok_or_else(|| InteropError::ValidationError("nothing to change".into()))?;
        }
        Ok(read(&file(&parts)?)?.1.unsupported_features.join("\n"))
    };
    assert_eq!(edited(&|c| Some(c.to_string()))?, "");
    let typed = "<w:p><w:r><w:t>Not on Sundays.</w:t></w:r></w:p><w:p><w:pPr><w:pStyle w:val=\"Heading2\"/>";
    let notes =
        edited(&|c| Some(c.replacen("<w:p><w:pPr><w:pStyle w:val=\"Heading2\"/>", typed, 1)))?;
    assert!(notes.contains("Not on Sundays."), "{notes}");
    // The control around the risk was removed, or is there twice.
    let risk = |c: &str| {
        let start = c[..c.find("legalis:risk")?].rfind("<w:sdt>")?;
        let end = start + c[start..].find("</w:sdt>")? + "</w:sdt>".len();
        Some((start, end))
    };
    let run = "<w:r><w:t>High</w:t></w:r>";
    let notes = edited(&|c| {
        let (start, end) = risk(c)?;
        Some(format!("{}{run}{}", &c[..start], &c[end..]))
    })?;
    assert!(notes.contains("Risk: High"), "{notes}");
    let notes = edited(&|c| {
        let (start, end) = risk(c)?;
        Some(format!("{}{}{}", &c[..end], &c[start..end], &c[end..]))
    })?;
    assert!(notes.contains("High"), "{notes}");
    Ok(())
}

/// Nothing is made up for a document without controls.
#[test]
fn a_document_without_controls() -> TestResult {
    let (statutes, report) = MsWordLegalImporter::new().import_docx(TEXTUTIL)?;
    assert!(statutes.is_empty());
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("No clauses found"))
    );
    let text = "outside of clauses not converted: 1. Rent The tenant must pay.";
    assert!(
        report.unsupported_features.iter().any(|n| n.contains(text)),
        "{report:?}"
    );
    Ok(())
}

fn examples() -> Vec<Statute> {
    let age = |value| Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value,
    };
    let types = TYPES.iter().map(|(_, effect)| effect.clone());
    let mut all: Vec<Statute> = types
        .enumerate()
        .map(|(n, kind)| {
            let effect = Effect::new(kind, format!("pay\t<{n}>\nthe \u{8cc3}\u{6599}  "));
            Statute::new(format!("s{n}"), format!("Title & {n}"), effect).with_jurisdiction("JP")
        })
        .collect();
    all[1].preconditions = vec![
        age(18),
        Condition::Or(
            Box::new(age(65)),
            Box::new(Condition::HasAttribute { key: "vip".into() }),
        ),
    ];
    for (name, value) in [
        ("clause_type", "Warranty"),
        ("required", "false"),
        ("risk_level", "High"),
    ] {
        all[1].effect.parameters.insert(name.into(), value.into());
    }
    all
}

#[test]
fn statutes_come_back_from_a_file() -> TestResult {
    let statutes = examples();
    let exporter = MsWordLegalExporter::new();
    let (file, report) = exporter.export_docx(&statutes, &metadata()?)?;
    assert!(report.is_lossless(), "{report:?}");
    assert_eq!(report.statutes_converted, statutes.len());
    let (doc, notes) = read(&file)?;
    assert!(notes.is_lossless(), "{notes:?}");
    assert_eq!(
        json(&doc),
        json(&exporter.document(&statutes, metadata()?)?)
    );
    let (back, _) = MsWordLegalImporter::new().import_docx(&file)?;
    assert_eq!(back.len(), statutes.len());
    for (other, original) in back.iter().zip(&statutes) {
        assert_eq!(other.id, original.id);
        assert_eq!(other.title, original.title);
        assert_eq!(other.jurisdiction, original.jurisdiction);
        assert_eq!(other.preconditions, original.preconditions);
        assert_eq!(other.effect.effect_type, original.effect.effect_type);
        assert_eq!(other.effect.description, original.effect.description);
        for (name, value) in &original.effect.parameters {
            assert_eq!(other.effect.parameters.get(name), Some(value), "{name}");
        }
    }
    // The same statutes are the same bytes.
    assert_eq!(exporter.export_docx(&statutes, &metadata()?)?.0, file);
    Ok(())
}

#[test]
fn a_whole_document_comes_back() -> TestResult {
    let clause = |id: &str| MsWordClause {
        id: id.into(),
        clause_type: "Something".into(),
        title: "T".into(),
        text: "x".into(),
        required: true,
        condition: Some("a\nb".into()),
        risk_level: Some("Low".into()),
    };
    let doc = MsWordLegalDocument {
        metadata: MsWordMetadata {
            title: "T".into(),
            document_type: "Policy".into(),
            version: "1.2".into(),
            author: "\"A\" <a>".into(),
            created: "2024-01-01T00:00:00Z".into(),
            modified: "2024-01-02".into(),
            jurisdiction: Some("JP".into()),
        },
        sections: vec![
            MsWordSection {
                id: "s-1".into(),
                title: "One".into(),
                number: "1.1".into(),
                content: "first\nsecond".into(),
                clauses: Some(vec![clause("a"), clause("b")]),
            },
            MsWordSection {
                id: "s-2".into(),
                title: String::new(),
                number: String::new(),
                content: String::new(),
                clauses: None,
            },
        ],
        clause_library: Some(vec![clause("c")]),
        fields: Some(vec![MsWordField {
            name: "rent".into(),
            field_type: "Number".into(),
            default_value: Some("100".into()),
            required: true,
            description: Some("in euros".into()),
        }]),
    };
    let (file, report) = MsWordLegalExporter::new().write_docx(&doc)?;
    assert!(report.is_lossless(), "{report:?}");
    assert_eq!(json(&read(&file)?.0), json(&doc));
    Ok(())
}

/// The parts of a file.
fn parts(file: &[u8]) -> InteropResult<Vec<(String, String)>> {
    let files = zip_file::read(file, |_| true)?.into_iter();
    Ok(files
        .map(|(name, content)| (name, String::from_utf8_lossy(&content).into_owned()))
        .collect())
}

fn file(parts: &[(String, String)]) -> InteropResult<Vec<u8>> {
    let parts: Vec<_> = parts.iter().map(|(n, c)| (n.as_str(), c.clone())).collect();
    zip_file::write(&parts)
}

/// What a person changes in Word is what is read.
#[test]
fn an_edited_document() -> TestResult {
    let (written, _) = MsWordLegalExporter::new().export_docx(&examples()[1..2], &metadata()?)?;
    let mut parts = parts(&written)?;
    for (_, content) in parts
        .iter_mut()
        .filter(|(name, _)| name == "word/document.xml")
    {
        for (from, to) in [
            ("age &gt;= 18", "age &gt;= 21"),
            (">Warranty<", ">Prohibition<"),
            (">High<", ">Low<"),
            (">no<", ">perhaps<"),
            (">Title &amp; 1<", ">New<"),
        ] {
            assert!(content.contains(from), "{from}");
            *content = content.replace(from, to);
        }
    }
    let (statutes, report) = MsWordLegalImporter::new().import_docx(&file(&parts)?)?;
    let statute = statutes.first().ok_or("no statute")?;
    assert_eq!(statute.title, "New");
    assert_eq!(statute.effect.effect_type, EffectType::Prohibition);
    assert_eq!(statute.effect.parameters["risk_level"], "Low");
    assert!(matches!(
        statute.preconditions[0],
        Condition::Age { value: 21, .. }
    ));
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("'perhaps' is neither yes nor no"))
    );
    Ok(())
}

/// The form that is one XML text goes through the text interface.
#[test]
fn a_document_that_is_one_text() -> TestResult {
    let mut source = String::from(
        "<?xml version='1.0'?><pkg:package \
         xmlns:pkg='http://schemas.microsoft.com/office/2006/xmlPackage'>",
    );
    for (name, content) in parts(AGREEMENT)? {
        let (_, content) = content.split_once("?>").ok_or("no declaration")?;
        source.push_str(&format!(
            "<pkg:part pkg:name='/{name}'><pkg:xmlData>{content}</pkg:xmlData></pkg:part>"
        ));
    }
    source.push_str("</pkg:package>");
    let importer = MsWordLegalImporter::new();
    assert!(importer.validate(&source));
    let (flat, _) = importer.import(&source)?;
    let (statutes, _) = importer.import_docx(AGREEMENT)?;
    let json = |s: &[Statute]| serde_json::to_value(s);
    assert_eq!(json(&flat)?, json(&statutes)?);
    Ok(())
}

#[test]
fn what_is_refused() -> TestResult {
    let error = |data: &[u8]| match read(data) {
        Ok(_) => String::new(),
        Err(error) => error.to_string(),
    };
    for none in [&b""[..], b"PK\x03\x04", b"text"] {
        assert!(!error(none).is_empty());
    }
    let old = [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0, 0];
    assert!(matches!(
        read(&old),
        Err(InteropError::UnsupportedFeature(_))
    ));
    assert!(error(&file(&[("a.xml".into(), "<a/>".into())])?).contains("no main part"));
    let mut parts = parts(AGREEMENT)?;
    // Another kind of Office document.
    for (_, content) in parts
        .iter_mut()
        .filter(|(name, _)| name == "word/document.xml")
    {
        *content = "<workbook/>".into();
    }
    assert!(error(&file(&parts)?).contains("not the text of a Word document"));
    // A part that expands to more than is read.
    parts.push(("bomb.xml".into(), " ".repeat(129 << 20)));
    assert!(error(&file(&parts)?).contains("expand to more than"));
    parts.pop();
    parts.push(("many.xml".into(), "<a/>".repeat(MANY_TAGS)));
    assert!(error(&file(&parts)?).contains("tags and attributes"));
    // Two parts with one name.
    let twice = [
        ("a.xml".to_string(), "<a/>".to_string()),
        ("a.xml".into(), "<b/>".into()),
    ];
    assert!(error(&file(&twice)?).contains("there twice"));
    Ok(())
}

#[test]
fn control_characters_are_reported() -> TestResult {
    let statute = Statute::new("a", "x\u{1}y", Effect::new(EffectType::Grant, "\u{ffff}"));
    let (file, report) = MsWordLegalExporter::new().export_docx(&[statute], &metadata()?)?;
    assert!(!report.is_lossless());
    assert_eq!(
        read(&file)?.0.sections[0]
            .clauses
            .as_ref()
            .map(|c| c[0].title.as_str()),
        Some("xy")
    );
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    /// Damage to the ZIP file, and to the XML in it.
    #[test]
    fn a_damaged_file_is_no_panic(
        changes in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..5),
        part in any::<prop::sample::Index>(),
        at in any::<prop::sample::Index>(),
        length in 0usize..60,
        to in prop_oneof![Just(""), Just("<w:p>"), Just("</w:p>"), Just("\""), Just("/../"), Just("<w:sdt/>")],
        cut in prop::option::of(any::<prop::sample::Index>()),
    ) {
        let mut damaged = AGREEMENT.to_vec();
        for (at, byte) in changes {
            let at = at.index(damaged.len());
            damaged[at] = byte;
        }
        if let Some(cut) = cut {
            damaged.truncate(cut.index(damaged.len()));
        }
        let _ = MsWordLegalImporter::new().import_docx(&damaged);

        let mut parts = parts(AGREEMENT)?;
        let part = part.index(parts.len());
        let content = &mut parts[part].1;
        let places: Vec<usize> = content.char_indices().map(|(n, _)| n).collect();
        let from = *at.get(&places);
        let end = content.char_indices().map(|(n, _)| n).find(|n| *n >= from + length);
        content.replace_range(from..end.unwrap_or(content.len()), to);
        if let Ok((doc, _)) = read(&file(&parts)?) {
            let (written, _) = MsWordLegalExporter::new().write_docx(&doc)?;
            read(&written)?;
        }
    }

    #[test]
    fn any_text_comes_back(title in "\\PC{1,60}", text in "(\\PC|[\n\t]){1,60}", key in "\\PC{1,10}") {
        prop_assume!(!title.trim().is_empty() && !text.trim().is_empty());
        let statute = Statute::new("a", &title, Effect::new(EffectType::Obligation, &text))
            .with_precondition(Condition::HasAttribute { key });
        let (file, _) = MsWordLegalExporter::new()
            .export_docx(std::slice::from_ref(&statute), &metadata()?)?;
        let (back, _) = MsWordLegalImporter::new().import_docx(&file)?;
        prop_assert_eq!(&back[0].title, &title);
        prop_assert_eq!(&back[0].effect.description, &text);
        prop_assert_eq!(&back[0].preconditions, &statute.preconditions);
    }
}
