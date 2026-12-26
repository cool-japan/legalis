use super::*;
use crate::records::Records;
use legalis_core::{ComparisonOp, Condition, Effect, EffectType};
use proptest::prelude::*;
use std::collections::BTreeSet;
use std::io::Read;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const FROM_READER: [LegalFormat; 10] = [
    LegalFormat::AkomaNtoso,
    LegalFormat::LegalDocML,
    LegalFormat::LegalRuleML,
    LegalFormat::LKIF,
    LegalFormat::LegalCite,
    LegalFormat::MetaLex,
    LegalFormat::Mpeg21Rel,
    LegalFormat::Formex,
    LegalFormat::Niem,
    LegalFormat::L4,
];

const FROM_FILE: [LegalFormat; 8] = [
    LegalFormat::FinReg,
    LegalFormat::MiFID2,
    LegalFormat::Basel3,
    LegalFormat::RegML,
    LegalFormat::Xbrl,
    LegalFormat::SalesforceContract,
    LegalFormat::DocuSign,
    LegalFormat::PdfLegal,
];

/// Gives a few bytes at a time, so that characters and tags are split.
struct Trickle<'a>(&'a [u8], usize);

impl Read for Trickle<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let n = self.1.min(buffer.len()).min(self.0.len());
        let (now, rest) = self.0.split_at(n);
        buffer[..n].copy_from_slice(now);
        self.0 = rest;
        Ok(n)
    }
}

type Imported = InteropResult<(Vec<Statute>, ConversionReport)>;

fn in_parts(parts: Box<dyn Parts + '_>, format: LegalFormat) -> Imported {
    let mut importer = Importer::new(parts, format);
    let statutes = importer.collect()?;
    Ok((statutes, importer.report().clone()))
}

fn from_text(source: &str, format: LegalFormat, records: usize, bytes: usize) -> Imported {
    let reader = BufReader::with_capacity(bytes, Trickle(source.as_bytes(), bytes));
    let limits = Limits {
        records,
        bytes: usize::MAX,
    };
    in_parts(parts(reader, format, limits), format)
}

fn whole(source: &str, format: LegalFormat) -> Imported {
    LegalConverter::new().import(source, format)
}

fn notes(report: &ConversionReport) -> BTreeSet<&String> {
    let warnings = report.warnings.iter();
    warnings.chain(&report.unsupported_features).collect()
}

/// For a comparison that does not depend on the order in a map.
fn json(statutes: &Vec<Statute>) -> serde_json::Value {
    serde_json::to_value(statutes).unwrap_or_default()
}

/// The two imports are the same: the statutes, and the notes on them.
fn same(source: &str, format: LegalFormat, records: usize, bytes: usize) -> Result<(), String> {
    let (whole, parts) = (
        whole(source, format),
        from_text(source, format, records, bytes),
    );
    match (whole, parts) {
        (Ok((whole, a)), Ok((parts, b))) => {
            let [whole, parts] = [&whole, &parts].map(json);
            if whole != parts {
                return Err(format!("{format:?}\n{source}\n{whole:#}\n{parts:#}"));
            }
            if a.statutes_converted != b.statutes_converted {
                return Err(format!("{format:?}: {a:?} {b:?}"));
            }
            Ok(())
        }
        (Err(_), Err(_)) => Ok(()),
        (a, b) => Err(format!("{format:?}\n{source}\n{a:?}\n{b:?}")),
    }
}

/// Statutes of every kind, some with a condition and one twice.
fn statutes(n: usize) -> Vec<Statute> {
    (0..n)
        .map(|i| {
            let (kind, text) = match i % 3 {
                0 => (EffectType::Grant, "vote <&> \u{6295}\u{7968}"),
                1 => (EffectType::Obligation, "pay {[, \"a\\\" ]}"),
                _ => (EffectType::Prohibition, "leave RULE x"),
            };
            let id = format!("s-{}", if i == 4 { 3 } else { i });
            let statute = Statute::new(id, format!("Title {i}"), Effect::new(kind, text))
                .with_jurisdiction("JP");
            if i % 2 == 0 {
                return statute;
            }
            statute.with_precondition(Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: 18 + i as u32,
            })
        })
        .collect()
}

#[test]
fn the_lists_are_those_of_the_code() {
    for format in LegalConverter::new().supported_imports() {
        assert_eq!(from_reader(format), FROM_READER.contains(&format));
        let file = FROM_READER.contains(&format) || FROM_FILE.contains(&format);
        assert_eq!(from_file(format), file);
    }
}

#[test]
fn parts_of_what_the_exporters_write() -> TestResult {
    for format in FROM_READER {
        let (source, _) = LegalConverter::new().export(&statutes(9), format)?;
        assert_eq!(whole(&source, format)?.0.len(), 9, "{format:?}");
        for records in [1, 2, 4, 100] {
            same(&source, format, records, 1)?;
        }
        let limits = Limits {
            records: 2,
            bytes: usize::MAX,
        };
        let mut parts = parts(source.as_bytes(), format, limits);
        let mut n = 0;
        while parts.next_part()?.is_some() {
            n += 1;
        }
        assert_eq!(n, 5, "{format:?}");
        assert!(parts.peak() < source.len(), "{format:?}");
    }
    Ok(())
}

#[test]
fn parts_of_json_files() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("source");
    let facts = r#"{"metadata": {"document_id": "d", "entity_id": "e", "period": "p", "schema_ref": "s",
        "currency": null}, "facts": [
        {"concept": "a:b", "context_ref": "c1", "unit": null, "value": "1", "decimals": 2},
        {"concept": "a:b", "context_ref": "c2", "unit": "EUR", "value": "]", "decimals": null}
        ], "contexts": [
        {"id": "c1", "entity": "e", "period": {"type": "Instant", "date": "2024-01-01"}, "dimensions": {}},
        {"id": "c2", "entity": "e", "period": {"type": "Duration", "start": "2024-01-01", "end": "2024-12-31"}, "dimensions": {}}
        ]}"#;
    let mifid = r#"{"metadata": {"report_id": "r", "entity_lei": "L", "period": "p",
        "submission_date": "d", "competent_authority": "BaFin"}, "transactions": [
        {"transaction_id": "1", "instrument_id": "i", "buy_sell": "BUY", "quantity": 1.5,
         "price": 2.0, "venue": "v", "trading_datetime": "t", "client_lei": null,
         "additional_fields": {}},
        {"transaction_id": "2", "instrument_id": "i", "buy_sell": "BUY", "quantity": 1.5,
         "price": 2.0, "venue": "v", "trading_datetime": "t", "client_lei": null,
         "additional_fields": {}}],
        "best_execution": [{"report_id": "3", "instrument_class": "c",
        "top_venues": ["a", "b"], "quality_metrics": {"m": 1.0}}]}"#;
    let basel = r#"{"metadata": {"report_id": "r", "bank_lei": "L", "reporting_date": "d",
        "jurisdiction": "EU", "supervisor": "ECB"}, "capital_requirements": [
        {"id": "1", "name": "n", "capital_type": "CET1", "minimum_ratio": 4.5, "current_ratio": null,
         "risk_weighted_assets": null, "capital_amount": 1.0}], "liquidity_requirements": [
        {"id": "2", "name": "n", "liquidity_type": "LCR", "minimum_ratio": 100.0,
         "current_ratio": null, "hqla": null, "net_cash_outflows": 2.0}]}"#;
    let export = |format| {
        let complete: Vec<_> = statutes(9)
            .iter()
            .map(|s| crate::probe::for_format(s, format))
            .collect();
        LegalConverter::new().export(&complete, format)
    };
    let mut sources = vec![
        (LegalFormat::Xbrl, facts.to_string(), 2),
        (LegalFormat::MiFID2, mifid.to_string(), 3),
        (LegalFormat::Basel3, basel.to_string(), 2),
    ];
    for format in FROM_FILE {
        // These have no place for a statute without their parameters.
        // An XBRL instance is XML, which is read as a whole.
        let formal = format == LegalFormat::Xbrl;
        let records = if formal { 0 } else { 9 };
        sources.push((format, export(format)?.0, records));
    }
    for (format, source, records) in sources {
        std::fs::write(&path, &source)?;
        let limits = Limits {
            records: 1,
            bytes: usize::MAX,
        };
        let (expected, _) = whole(&source, format).map_err(|e| format!("{format:?} {e}"))?;
        let mut parts = file_parts(&path, format, limits, 1)?;
        let mut n = 0;
        while let Some(part) = parts.next_part()? {
            n += part.records;
        }
        assert_eq!(n, records, "{format:?}");
        let (statutes, _) = in_parts(file_parts(&path, format, limits, 1)?, format)?;
        assert_eq!(json(&statutes), json(&expected));
    }
    Ok(())
}

/// Documents that cannot be taken apart are read as a whole.
#[test]
fn json_that_stays_whole() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("source");
    let lists: &[&[&str]] = &[&["a"], &["b", "c"]];
    let limits = Limits {
        records: 1,
        bytes: 10,
    };
    let parts_of = |text: &str| -> InteropResult<Option<Vec<String>>> {
        std::fs::write(&path, text)?;
        let Some(mut parts) = json::JsonParts::open(&path, lists, limits, 3)? else {
            return Ok(None);
        };
        let mut texts = Vec::new();
        while let Some(part) = parts.next_part()? {
            texts.push(part.text);
        }
        Ok(Some(texts))
    };
    let long = format!(r#"{{"x": "{}", "a": [1]}}"#, "x".repeat(70_000));
    for text in [
        "",
        "null",
        "[1, 2]",
        "{",
        "}",
        r#"{"a": [1}"#,
        r#"{"a": [1"#,
        r#"{"a": [1,]}"#,
        r#"{"a": [,1]}"#,
        r#"{"a": []}"#,
        r#"{"b": {"c": [1]}, "a": [2]}"#,
        r#"{"a": [1], "a": [2]}"#,
        r#"{"a": [1], "b": {"\u0063": [2]}}"#,
        &long,
        &"[".repeat(100_000),
        &format!("{{\"a\": [{}", "[".repeat(100_000)),
    ] {
        assert_eq!(parts_of(text)?, None, "{}", excerpt(text));
    }
    let text = r#"{"b2": [9], "a": [1, {"a": [2]}], "b": {"x": {"c": [8]}, "c": ["],"]}, "z": 1}"#;
    let part = |a: &str, b: &str| {
        format!(r#"{{"b2": [9], "a": [{a}], "b": {{"x": {{"c": [8]}}, "c": [{b}]}}, "z": 1}}"#)
    };
    let expected = [
        part("1", ""),
        part(r#" {"a": [2]}"#, ""),
        part("", r#""],""#),
    ];
    assert_eq!(parts_of(text)?, Some(expected.to_vec()));
    Ok(())
}

/// Sections with articles are containers, others are records; what is beside
/// the articles is noted once.
#[test]
fn containers_stay_around_their_records() -> TestResult {
    let source = "\u{feff}<?xml version='1.0'?><!DOCTYPE a><!-- <article> --><a:a xmlns:a='u'>\
        <section eId=\"one\"><heading>H</heading><content>first may</content></section>\
        <section eId=\"two\">beside <![CDATA[<article>]]>&amp;\
        <article eId='x>y'><content>second must</content></article>\
        <section><article/><article><content>third</content></article></section >\
        after</section><paragraph>fourth</paragraph><article/>\
        <section><p/><article><num>9.</num>\u{6761}</article></section></a:a>";
    for records in 1..8 {
        same(source, LegalFormat::AkomaNtoso, records, 1)?;
    }
    let (statutes, report) = from_text(source, LegalFormat::AkomaNtoso, 1, 1)?;
    assert_eq!(statutes.len(), 5);
    let (_, expected) = whole(source, LegalFormat::AkomaNtoso)?;
    let beside = |r: &ConversionReport| {
        let notes = r.unsupported_features.iter();
        notes.filter(|n| n.starts_with("text beside")).count()
    };
    assert_eq!((beside(&report), beside(&expected)), (2, 1));
    Ok(())
}

#[test]
fn the_report_notes_a_feature_of_the_document_once() -> TestResult {
    let article = "<article><content>pay</content><condition/></article>";
    let source = format!("<akomaNtoso>{}</akomaNtoso>", article.repeat(5));
    let (_, whole) = whole(&source, LegalFormat::AkomaNtoso)?;
    let (_, parts) = from_text(&source, LegalFormat::AkomaNtoso, 1, 100)?;
    assert_eq!(notes(&whole), notes(&parts));
    let feature = "Akoma Ntoso condition elements".to_string();
    let count = parts.unsupported_features.iter().filter(|n| **n == feature);
    assert_eq!(count.count(), 1);
    assert!((whole.confidence - parts.confidence).abs() < 1e-9);
    Ok(())
}

#[test]
fn errors_say_where_they_are() {
    let source =
        "RULE a WHEN x THEN P MAY y\n\n-- c\nRULE b\nRULE c WHEN x THEN P MAY y\nx\nRULE a";
    let texts = [
        whole(source, LegalFormat::L4),
        from_text(source, LegalFormat::L4, 1, 1),
    ]
    .map(|r| r.map_or_else(|e| e.to_string(), |_| String::new()));
    assert!(texts[0].contains("line 4"), "{texts:?}");
    assert!(texts[1].contains("line 4"), "{texts:?}");
    for (format, source) in [
        (LegalFormat::L4, ""),
        (LegalFormat::L4, "nothing here"),
        (LegalFormat::AkomaNtoso, "<a/>"),
        (LegalFormat::AkomaNtoso, "<a><article/><article/></a>"),
    ] {
        let [a, b] = [whole(source, format), from_text(source, format, 1, 1)]
            .map(|r| r.map_or_else(|e| e.to_string(), |_| String::new()));
        assert!(!a.is_empty(), "{source}");
        assert_eq!(a, b);
    }
    let bytes: &[u8] = b"RULE a WHEN x THEN P MAY \xff";
    let limits = Limits {
        records: 1,
        bytes: 1,
    };
    assert!(in_parts(parts(bytes, LegalFormat::L4, limits), LegalFormat::L4).is_err());
    // Too deep, and never closed.
    let deep = "<a>".repeat(100_000);
    assert!(from_text(&deep, LegalFormat::AkomaNtoso, 1, 100).is_err());
    assert!(from_text("<a><article>x</article>", LegalFormat::AkomaNtoso, 1, 1).is_err());
}

fn xml_piece() -> impl Strategy<Value = String> {
    let leaf = prop_oneof![
        Just("text may \u{6761}".to_string()),
        Just("<!-- </section> -->".to_string()),
        Just("<![CDATA[<article>]]>".to_string()),
        Just("<article/>".to_string()),
        Just("<num>1.</num>".to_string()),
        Just("&lt;".to_string()),
    ];
    leaf.prop_recursive(4, 30, 4, |inner| {
        let name = prop_oneof![
            Just("article"),
            Just("section"),
            Just("paragraph"),
            Just("rule"),
            Just("chapter")
        ];
        (name, prop::collection::vec(inner, 0..4))
            .prop_map(|(name, children)| format!("<{name} a='>'>{}</{name}>", children.concat()))
    })
}

proptest! {
    #[test]
    fn any_nesting_gives_the_same_statutes(
        pieces in prop::collection::vec(xml_piece(), 0..5),
        records in 1usize..5,
        bytes in 1usize..9,
    ) {
        let source = format!("<akomaNtoso>{}</akomaNtoso>", pieces.concat());
        let checked = same(&source, LegalFormat::AkomaNtoso, records, bytes);
        prop_assert!(checked.is_ok(), "{checked:?}");
        // The records are those of the lexical search.
        let reader = Trickle(source.as_bytes(), bytes);
        let limits = Limits { records, bytes: usize::MAX };
        let mut parts = parts(BufReader::new(reader), LegalFormat::AkomaNtoso, limits);
        let mut found = 0;
        while let Some(part) = parts.next_part()? {
            prop_assert!(part.records <= records);
            found += part.records;
        }
        let expected = Records::find(&source, LegalFormat::AkomaNtoso).map_or(0, |r| r.len());
        prop_assert_eq!(found, expected, "{}", source);
    }

    #[test]
    fn a_damaged_document_is_no_panic(
        format in prop::sample::select(FROM_READER.to_vec()),
        at in any::<prop::sample::Index>(),
        to in prop_oneof![Just(""), Just("<"), Just(">"), Just("</"), Just("\""), Just("RULE\n"), Just("\u{6761}")],
        cut in any::<bool>(),
    ) {
        let (source, _) = LegalConverter::new().export(&statutes(5), format)?;
        let places: Vec<usize> = source.char_indices().map(|(n, _)| n).collect();
        let at = *at.get(&places);
        let (before, after) = source.split_at(at);
        let mut rest = after.chars();
        rest.next();
        let damaged = format!("{before}{to}{}", if cut { "" } else { rest.as_str() });
        let checked = same(&damaged, format, 1, 7);
        prop_assert!(checked.is_ok(), "{checked:?}");
    }
}
