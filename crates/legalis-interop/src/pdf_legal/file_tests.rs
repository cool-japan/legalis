//! PDF files. The two files in `fixtures` have the same objects. The first
//! one was written by pypdf 6.18; the second one has them in object streams,
//! with a cross-reference stream, written with the zlib of Python. pypdf and
//! poppler read both.

use super::*;
use chrono::{DateTime, Utc};
use legalis_core::ComparisonOp;
use legalis_core::clock::FixedClock;
use proptest::prelude::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const LEASE: &[u8] = include_bytes!("fixtures/lease.pdf");
const LEASE_STREAMS: &[u8] = include_bytes!("fixtures/lease-streams.pdf");

fn read(file: &[u8]) -> InteropResult<(PdfLegalDocument, ConversionReport)> {
    PdfLegalImporter::new().read_pdf(file)
}

fn json(doc: &PdfLegalDocument) -> serde_json::Value {
    serde_json::to_value(doc).unwrap_or_default()
}

fn statute(id: &str, kind: EffectType) -> Statute {
    Statute::new(
        id,
        format!("Title of {id}"),
        Effect::new(kind, "pay\nthe rent"),
    )
}

fn metadata() -> InteropResult<PdfMetadata> {
    let time = DateTime::<Utc>::from_timestamp(1_700_000_000, 0)
        .ok_or_else(|| InteropError::ValidationError("time".into()))?;
    Ok(PdfMetadata::new("A title \u{6761}", &FixedClock::new(time)))
}

#[test]
fn a_file_of_another_program() -> TestResult {
    let expected = serde_json::json!({
        "metadata": {
            "title": "Lease \u{8cc3}\u{8cb8}\u{501f}", "author": "A. Reviewer",
            "subject": "Tenancy", "keywords": ["lease", "rent", "tokyo"],
            "created": "2024-01-31T12:00:00+09:00", "modified": "2024-02-01"
        },
        "annotations": [
            {"id": "note-1", "annotation_type": "Highlight", "page": 1,
             "author": "Mori \u{68ee}", "content": "The tenant must pay the rent (monthly)",
             "created": "2024-01-05T09:30:00Z", "legal_category": "Obligation"},
            {"id": "annotation-2-1", "annotation_type": "Stamp", "page": 2, "author": "",
             "content": "Draft", "created": ""},
            {"id": "annotation-2-2", "annotation_type": "FreeText", "page": 2, "author": "",
             "content": "Subletting \u{2014} only if the landlord agrees", "created": "2024-02"}
        ],
        "form_fields": [
            {"name": "tenant.name", "field_type": "Text", "value": "S. Kato",
             "required": true, "page": 1, "description": "Name of the tenant"},
            {"name": "tenant.signature", "field_type": "Signature", "required": true, "page": 2},
            {"name": "pets", "field_type": "CheckBox", "value": "Yes", "required": false, "page": 1},
            {"name": "term", "field_type": "RadioButton", "value": "two years",
             "required": false, "page": 2},
            {"name": "city", "field_type": "Choice", "value": "Tokyo", "required": false, "page": 2},
            {"name": "landlord", "field_type": "Signature", "value": "present, not verified",
             "required": false, "page": 2}
        ],
        "properties": {"requires_signature": true}
    });
    for file in [LEASE, LEASE_STREAMS] {
        let (doc, report) = read(file)?;
        assert_eq!(json(&doc), expected);
        let notes = [report.unsupported_features, report.warnings]
            .concat()
            .join("\n");
        for note in [
            "reply to a PDF annotation on page 1",
            "(Underline)",
            "'landlord' was not verified",
        ] {
            assert!(notes.contains(note), "{notes}");
        }
        assert_eq!(notes.lines().count(), 3, "{notes}");
    }
    let (statutes, report) = PdfLegalImporter::new().import_pdf(LEASE)?;
    assert_eq!(report.statutes_converted, 9);
    assert_eq!(statutes[0].effect.effect_type, EffectType::Obligation);
    // The condition that the sentence states is in the statute.
    assert_eq!(statutes[2].preconditions.len(), 1);
    Ok(())
}

/// A table that is wrong, missing, or cut off.
#[test]
fn a_damaged_file_is_searched() -> TestResult {
    for file in [LEASE, LEASE_STREAMS] {
        let (doc, _) = read(file)?;
        let end = file
            .windows(9)
            .rposition(|w| w == b"startxref")
            .ok_or("no table")?;
        let mut shifted = file.to_vec();
        shifted.splice(9..9, *b"% one more line\n");
        for damaged in [&file[..end], &shifted] {
            let (other, report) = read(damaged)?;
            assert_eq!(json(&other), json(&doc));
            assert!(report.warnings.iter().any(|w| w.contains("damaged")));
        }
    }
    Ok(())
}

fn examples() -> Vec<Statute> {
    let age = |value| Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value,
    };
    let mut annotated = statute("b", EffectType::Obligation)
        .with_precondition(age(18))
        .with_precondition(Condition::Or(
            Box::new(age(65)),
            Box::new(Condition::HasAttribute { key: "vip".into() }),
        ));
    for (name, value) in [
        ("annotation_type", "Highlight"),
        ("page", "3"),
        ("author", "Mori \u{68ee}"),
        ("created", "2024-01-05T09:30:00+09:00"),
        ("subject", "Rent"),
        ("legal_category", "Requirement"),
    ] {
        annotated
            .effect
            .parameters
            .insert(name.into(), value.into());
    }
    let mut sly = statute("c", EffectType::Prohibition);
    sly.title = "Condition: age >= 99".into();
    let mut same = statute("d", EffectType::Custom);
    same.effect.description = same.title.clone();
    let mut all = vec![
        statute("a \u{6761}", EffectType::Grant),
        annotated,
        sly,
        same,
    ];
    all.push(statute("e", EffectType::MonetaryTransfer));
    all.push(statute("f", EffectType::StatusChange));
    all.push(statute("g", EffectType::Revoke));
    all
}

#[test]
fn statutes_come_back_from_a_file() -> TestResult {
    let statutes = examples();
    let exporter = PdfLegalExporter::new();
    let (file, report) = exporter.export_pdf(&statutes, &metadata()?)?;
    assert_eq!(report.statutes_converted, statutes.len());
    // All that is not there: the font has no such character.
    assert_eq!(report.unsupported_features, Vec::<String>::new());
    assert_eq!(report.warnings.len(), 2, "{report:?}");
    assert!(report.warnings[0].contains('\u{6761}'));

    let (doc, notes) = read(&file)?;
    assert!(notes.is_lossless(), "{notes:?}");
    assert_eq!(doc.metadata.title, "A title \u{6761}");
    assert_eq!(doc.metadata.author, "");
    assert_eq!(doc.metadata.created, "2023-11-14T22:13:20Z");
    let (back, _) = PdfLegalImporter::new().import_pdf(&file)?;
    assert_eq!(back.len(), statutes.len());
    for original in &statutes {
        let other = back.iter().find(|s| s.id == original.id).ok_or("lost")?;
        assert_eq!(other.title, original.title);
        assert_eq!(other.preconditions, original.preconditions);
        assert_eq!(other.effect.effect_type, original.effect.effect_type);
        assert_eq!(other.effect.description, original.effect.description);
        for (name, value) in &original.effect.parameters {
            assert_eq!(other.effect.parameters.get(name), Some(value), "{name}");
        }
    }
    // The same statutes are the same bytes.
    assert_eq!(exporter.export_pdf(&statutes, &metadata()?)?.0, file);
    Ok(())
}

#[test]
fn form_fields_come_back() -> TestResult {
    let importer = PdfLegalImporter::new();
    let (doc, _) = read(LEASE)?;
    let (statutes, _) = importer.import_document(&doc);
    let (file, report) = PdfLegalExporter::new().export_pdf(&statutes, &doc.metadata)?;
    let notes = report.unsupported_features.join("\n");
    assert!(
        notes.contains("signature of form field 'landlord' is not in"),
        "{notes}"
    );
    let (back, _) = read(&file)?;
    let by_name = |doc: &PdfLegalDocument| {
        let mut fields = doc.form_fields.clone().unwrap_or_default();
        fields.sort_by(|a, b| a.name.cmp(&b.name));
        for field in fields.iter_mut().filter(|f| f.field_type == "Signature") {
            field.value = None;
        }
        serde_json::to_value(fields).unwrap_or_default()
    };
    assert_eq!(by_name(&back), by_name(&doc));
    assert_eq!(json(&back)["annotations"], json(&doc)["annotations"]);
    Ok(())
}

#[test]
fn names_that_no_field_can_have() -> TestResult {
    let field = |name: &str, field_type: &str, value: Option<&str>| PdfFormField {
        name: name.into(),
        field_type: field_type.into(),
        value: value.map(String::from),
        required: false,
        page: 0,
        description: None,
    };
    let fields = vec![
        field("a", "Text", Some("x\ny")),
        field("a.b", "Text", None),
        field("a", "CheckBox", Some("Off")),
        field("c..d", "Choice", None),
        field("e.f.g", "Unheard", Some("\u{6761}")),
        field("e.f.h", "RadioButton", Some("\u{6761}")),
    ];
    let doc = PdfLegalDocument {
        metadata: PdfMetadata::empty(),
        annotations: Vec::new(),
        form_fields: Some(fields),
        properties: None,
    };
    let (file, report) = PdfLegalExporter::new().write_pdf(&doc)?;
    let renamed = report.warnings.iter().filter(|w| w.contains("is called"));
    assert_eq!(renamed.count(), 3, "{report:?}");
    let (back, _) = read(&file)?;
    let mut found: Vec<_> = back
        .form_fields
        .iter()
        .flatten()
        .map(|f| (f.name.as_str(), f.field_type.as_str(), f.value.as_deref()))
        .collect();
    found.sort_unstable();
    assert_eq!(
        found,
        [
            ("a", "Text", Some("x\ny")),
            ("a-3", "CheckBox", Some("Off")),
            ("a_b-2", "Text", None),
            ("c__d-4", "Text", None),
            ("e.f.g", "Text", Some("\u{6761}")),
            ("e.f.h", "RadioButton", Some("\u{6761}")),
        ]
    );
    Ok(())
}

/// What a person changes in a viewer counts, not what is hidden behind it.
#[test]
fn what_is_shown_has_the_last_word() -> TestResult {
    let mut statute = statute("a", EffectType::Obligation);
    statute.effect.description = "x".into();
    let (file, _) = PdfLegalExporter::new().export_pdf(&[statute], &metadata()?)?;
    let edit = |from: &str, to: &str| -> Result<Statute, Box<dyn std::error::Error>> {
        assert_eq!(from.len(), to.len());
        let at = file.windows(from.len()).position(|w| w == from.as_bytes());
        let at = at.ok_or("not found")?;
        let mut file = file.clone();
        file.splice(at..at + from.len(), to.bytes());
        let (statutes, _) = PdfLegalImporter::new().import_pdf(&file)?;
        Ok(statutes.into_iter().next().ok_or("no statute")?)
    };
    let edited = edit("/Subj (Obligation) ", "/Subj (Prohibition)")
        .or_else(|_| edit("/Subj (Obligation)/", "/Subj(Prohibition)/"))?;
    assert_eq!(edited.effect.effect_type, EffectType::Prohibition);
    Ok(())
}

#[test]
fn annotations_are_added_to_a_file() -> TestResult {
    let exporter = PdfLegalExporter::new();
    let mut new = statute("new", EffectType::Obligation);
    new.effect.parameters.insert("page".into(), "2".into());
    for file in [LEASE, LEASE_STREAMS] {
        let (updated, report) = exporter.annotate_pdf(file, &[new.clone()])?;
        assert_eq!(updated.get(..file.len()), Some(file));
        assert!(report.warnings.iter().any(|w| w.contains("signed")));
        let (before, after) = (read(file)?.0, read(&updated)?);
        assert!(!after.1.warnings.iter().any(|w| w.contains("damaged")));
        let after = after.0;
        assert_eq!(after.annotations.len(), before.annotations.len() + 1);
        let added = after.annotations.last().ok_or("none")?;
        assert_eq!((added.id.as_str(), added.page), ("new", 2));
        assert_eq!(json(&after)["form_fields"], json(&before)["form_fields"]);
        // An update of the update, on a page whose list is an array now.
        let (again, _) = exporter.annotate_pdf(&updated, &[statute("more", EffectType::Grant)])?;
        assert_eq!(
            read(&again)?.0.annotations.len(),
            before.annotations.len() + 2
        );
    }
    new.effect.parameters.insert("page".into(), "3".into());
    let missing = exporter.annotate_pdf(LEASE, &[new.clone()]);
    assert!(matches!(missing, Err(InteropError::ValidationError(_))));
    new.effect.parameters.insert("page".into(), "10001".into());
    let far = exporter.export_pdf(&[new], &metadata()?);
    assert!(matches!(far, Err(InteropError::ValidationError(_))));
    Ok(())
}

#[test]
fn many_annotations_have_a_page_each() -> TestResult {
    let mut statutes: Vec<Statute> = (0..25)
        .map(|n| statute(&format!("s{n}"), EffectType::Grant))
        .collect();
    for statute in statutes.iter_mut().take(100) {
        statute.effect.description = "word ".repeat(2_000);
    }
    let (file, _) = PdfLegalExporter::new().export_pdf(&statutes, &metadata()?)?;
    let pages: Vec<i32> = read(&file)?.0.annotations.iter().map(|a| a.page).collect();
    assert_eq!((pages[0], pages[10], pages[24]), (1, 2, 3));
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    /// Every damaged file is read or refused, and what is read is written.
    #[test]
    fn a_damaged_file_is_no_panic(
        streams in any::<bool>(),
        changes in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..6),
        cut in prop::option::of(any::<prop::sample::Index>()),
    ) {
        let mut file = if streams { LEASE_STREAMS } else { LEASE }.to_vec();
        for (at, byte) in changes {
            let at = at.index(file.len());
            file[at] = byte;
        }
        if let Some(cut) = cut {
            file.truncate(cut.index(file.len()));
        }
        if let Ok((doc, _)) = read(&file) {
            let written = PdfLegalExporter::new().write_pdf(&doc);
            if let Ok((written, _)) = written {
                let (back, _) = read(&written)?;
                prop_assert_eq!(back.annotations.len(), doc.annotations.len());
            }
            let _ = PdfLegalExporter::new().annotate_pdf(&file, &examples());
        }
    }

    #[test]
    fn any_text_comes_back(title in "\\PC{1,80}", effect in "(\\PC|\n){1,80}", key in "\\PC{1,10}") {
        let mut statute = statute("a", EffectType::Obligation)
            .with_precondition(Condition::HasAttribute { key: key.clone() });
        statute.title = title.trim().to_string();
        statute.effect.description = effect;
        prop_assume!(!statute.title.is_empty());
        let (file, _) = PdfLegalExporter::new()
            .export_pdf(std::slice::from_ref(&statute), &metadata()?)?;
        let (back, _) = PdfLegalImporter::new().import_pdf(&file)?;
        prop_assert_eq!(&back[0].title, &statute.title);
        prop_assert_eq!(&back[0].preconditions, &statute.preconditions);
        let words = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
        prop_assert_eq!(words(&back[0].effect.description), words(&statute.effect.description));
    }
}
