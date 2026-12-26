//! Functions that claimed more than they did in 0.1.6: every test here
//! failed on that code.

use crate::dmn::{DmnExporter, DmnImporter};
use crate::error_handling::{ErrorHandlingConfig, RecoveryStrategy, ResilientConverter};
use crate::performance::{BufferedFileReader, PersistentCache};
use crate::{ConversionReport, FormatExporter, FormatImporter, LegalConverter, LegalFormat};
use legalis_core::{
    ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException, TemporalValidity,
};
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

fn adult() -> Condition {
    Condition::age(ComparisonOp::GreaterOrEqual, 18)
}

fn statute(id: &str) -> Statute {
    Statute::new(
        id,
        format!("Title {id}"),
        Effect::new(EffectType::Grant, format!("aid {id}")),
    )
}

/// The dinner table of the Camunda documentation, in its shape.
const DISH: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<definitions xmlns="https://www.omg.org/spec/DMN/20191111/MODEL/" id="d" name="Dinner" namespace="http://camunda.org/schema/1.0/dmn">
  <decision id="dish" name="Dish">
    <decisionTable id="t" hitPolicy="UNIQUE">
      <input id="i1" label="Season"><inputExpression id="e1" typeRef="string"><text>season</text></inputExpression></input>
      <input id="i2" label="Guests"><inputExpression id="e2" typeRef="integer"><text>guestCount</text></inputExpression></input>
      <output id="o1" label="Dish" name="desiredDish" typeRef="string"/>
      <rule id="r1"><inputEntry id="a"><text>"Fall"</text></inputEntry><inputEntry id="b"><text>&lt;= 8</text></inputEntry><outputEntry id="c"><text>"Spareribs"</text></outputEntry></rule>
      <rule id="r2"><inputEntry id="f"><text>"Winter"</text></inputEntry><inputEntry id="g"><text>-</text></inputEntry><outputEntry id="h"><text>"Roastbeef"</text></outputEntry></rule>
    </decisionTable>
  </decision>
</definitions>"#;

#[test]
fn dmn_rules_are_read() -> TestResult {
    let (statutes, _) = DmnImporter::new().import(DISH)?;
    assert_eq!(statutes.len(), 2, "one statute a rule");
    assert_eq!(
        statutes[0].preconditions,
        vec![
            Condition::attribute_equals("season", "Fall"),
            Condition::Threshold {
                attributes: vec![("guestCount".into(), 1.0)],
                operator: ComparisonOp::LessOrEqual,
                value: 8.0,
            },
        ]
    );
    assert_eq!(
        statutes[1].preconditions,
        vec![Condition::attribute_equals("season", "Winter")]
    );
    assert_eq!(
        statutes[0]
            .effect
            .get_parameter("desiredDish")
            .map(String::as_str),
        Some("Spareribs")
    );
    Ok(())
}

#[test]
fn dmn_without_a_decision_is_an_error() {
    let importer = DmnImporter::new();
    for source in [
        "<definitions xmlns='https://www.omg.org/spec/DMN/20191111/MODEL/' name='dmn'/>",
        "<dmn><decision id='a' name='b'></dmn>",
    ] {
        assert!(importer.import(source).is_err(), "{source}");
    }
}

#[test]
fn dmn_keeps_conditions_and_escapes() -> TestResult {
    let original = Statute::new(
        "s1",
        "A < B & \"C\"",
        Effect::new(EffectType::Prohibition, "x"),
    )
    .with_precondition(adult());
    let (output, _) = DmnExporter::new().export(std::slice::from_ref(&original))?;
    let (back, _) = DmnImporter::new().import(&output)?;
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].title, original.title);
    assert_eq!(back[0].preconditions, original.preconditions);
    assert_eq!(back[0].effect, original.effect);
    Ok(())
}

const RULES: &str = r#"<lrml:LegalRuleML xmlns:lrml="http://docs.oasis-open.org/legalruleml/ns/v1.0/">
<lrml:Rule key="a"><Name>A</Name><Conclusion>x</Conclusion></lrml:Rule>
<lrml:Rule key="b"><Name>B &broken; </Name><Conclusion>x</Conclusion></lrml:Rule>
<lrml:Rule key="c"><Name>C</Name><Conclusion>x</Conclusion></lrml:Rule>
</lrml:LegalRuleML>"#;

fn resilient(strategy: RecoveryStrategy) -> ResilientConverter {
    let config = ErrorHandlingConfig::new().with_default_strategy(strategy);
    ResilientConverter::new(LegalConverter::new(), config)
}

#[test]
fn one_malformed_rule_does_not_lose_the_others() -> TestResult {
    let result =
        resilient(RecoveryStrategy::Skip).import_partial(RULES, LegalFormat::LegalRuleML)?;
    assert_eq!(result.converted_statutes.len(), 2);
    assert_eq!(result.errors.len(), 1);
    assert!(!result.is_complete);
    let place = result.errors[0].location.clone().unwrap_or_default();
    assert!(place.contains("line 3"), "{place}");
    Ok(())
}

#[test]
fn an_alternative_format_is_not_a_complete_import() -> TestResult {
    let l4 = "RULE Adult WHEN age >= 18 THEN Person MAY vote";
    let result =
        resilient(RecoveryStrategy::TryAlternative).import_partial(l4, LegalFormat::LKIF)?;
    assert_eq!(result.report.source_format, Some(LegalFormat::L4));
    assert!(!result.is_complete, "the document is not LKIF");
    assert_eq!(result.errors.len(), 1);
    Ok(())
}

#[test]
fn a_partial_export_is_one_document() -> TestResult {
    let statutes = [statute("a"), statute("b")];
    let result =
        resilient(RecoveryStrategy::Skip).export_partial(&statutes, LegalFormat::AkomaNtoso)?;
    let output = result.output.ok_or("no output")?;
    assert_eq!(output.matches("<akomaNtoso").count(), 1, "{output}");
    let (back, _) = LegalConverter::new().import(&output, LegalFormat::AkomaNtoso)?;
    assert_eq!(back.len(), 2);
    assert!(result.report.confidence > 0.0);
    Ok(())
}

#[test]
fn the_disk_cache_is_on_the_disk() -> TestResult {
    let dir = tempfile::tempdir()?;
    let report = ConversionReport::new(LegalFormat::L4, LegalFormat::Legalis);
    let original = statute("a").with_precondition(adult());
    PersistentCache::with_disk_cache(10, dir.path())?.put(
        "source",
        LegalFormat::L4,
        vec![original.clone()],
        report,
    );
    let later = PersistentCache::with_disk_cache(10, dir.path())?;
    let (statutes, _) = later.get("source", LegalFormat::L4).ok_or("not stored")?;
    assert_eq!(statutes[0].preconditions, original.preconditions);
    Ok(())
}

#[test]
fn the_least_recently_used_entry_is_evicted() {
    let cache = PersistentCache::new(8);
    let put = |n: usize| {
        let report = ConversionReport::new(LegalFormat::L4, LegalFormat::Legalis);
        cache.put(&format!("source {n}"), LegalFormat::L4, vec![], report);
    };
    let held = |n: usize| cache.get(&format!("source {n}"), LegalFormat::L4).is_some();
    (0..8).for_each(put);
    assert!(held(0));
    // 0 was read last, so 1 to 7 go first, in this order.
    for n in 1..8 {
        put(7 + n);
        assert!(!held(n), "{n} is the oldest");
        assert!(held(0), "after {n}");
    }
}

#[test]
fn a_range_outside_the_file_is_an_error() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("f.txt");
    std::fs::write(&path, "0123")?;
    let reader = BufferedFileReader::open(&path)?;
    assert_eq!(reader.read_range(1, 2)?, "12");
    // The old code reserved the memory first.
    assert!(reader.read_range(2, 1 << 33).is_err());
    assert!(reader.read_range(u64::MAX, 1).is_err());
    Ok(())
}

#[cfg(feature = "parallel")]
#[test]
fn a_parallel_parser_has_the_threads_it_was_given() {
    let parser = crate::performance::ParallelParser::with_workers(3);
    let results = parser.parse_batch(vec!["x".into(); 6], |_| {
        assert_eq!(rayon::current_num_threads(), 3);
        Ok(Vec::new())
    });
    assert!(results.iter().all(Result::is_ok));
}

#[cfg(feature = "schema")]
mod schemas {
    use super::TestResult;
    use crate::LegalFormat;
    use crate::schema::{
        JsonSchemaValidator, Schema, SchemaCompatibilityChecker, SchemaType, XmlSchemaValidator,
    };

    const XSD: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="act"><xs:complexType><xs:sequence>
    <xs:element name="title" type="xs:string"/>
    <xs:element name="year" type="xs:gYear" minOccurs="0"/>
  </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#;

    fn schema(schema_type: SchemaType, content: &str) -> Schema {
        Schema {
            schema_type,
            content: content.into(),
            version: "1".into(),
        }
    }

    #[test]
    fn xml_is_validated_against_the_schema() -> TestResult {
        let mut validator = XmlSchemaValidator::new();
        validator.register_schema(LegalFormat::Niem, schema(SchemaType::Xsd, XSD));
        assert!(
            validator
                .validate(LegalFormat::Niem, "<act><title>A</title></act>")?
                .valid
        );
        let result = validator.validate(LegalFormat::Niem, "<act>\n  <year>2026</year>\n</act>")?;
        assert!(!result.valid, "the title is missing");
        assert!(result.errors[0].contains("title"), "{:?}", result.errors);
        assert!(result.errors[0].contains("line 2"), "{:?}", result.errors);
        Ok(())
    }

    #[test]
    fn json_is_validated_against_the_schema() -> TestResult {
        let mut validator = JsonSchemaValidator::new();
        let content =
            r#"{"type":"object","required":["id"],"properties":{"id":{"type":"string"}}}"#;
        validator.register_schema(LegalFormat::FinReg, schema(SchemaType::JsonSchema, content));
        assert!(
            validator
                .validate(LegalFormat::FinReg, r#"{"id":"a"}"#)?
                .valid
        );
        assert!(!validator.validate(LegalFormat::FinReg, "{}")?.valid);
        assert!(
            !validator
                .validate(LegalFormat::FinReg, r#"{"id":1}"#)?
                .valid
        );
        Ok(())
    }

    #[test]
    fn a_new_required_member_is_not_compatible() -> TestResult {
        let old = r#"{"type":"object","properties":{"id":{"type":"string"}}}"#;
        let new = r#"{"type":"object","properties":{"id":{"type":"string"}},"required":["id"]}"#;
        let (old, new) = (
            schema(SchemaType::JsonSchema, old),
            schema(SchemaType::JsonSchema, new),
        );
        let checker = SchemaCompatibilityChecker::new();
        assert!(!checker.check_compatibility(&old, &new)?.valid);
        assert!(checker.check_compatibility(&new, &old)?.valid);
        Ok(())
    }
}

#[test]
fn what_a_format_drops_is_named() -> TestResult {
    let mut full = statute("s")
        .with_precondition(Condition::has_attribute("zquorum"))
        .with_discretion("zcommittee decides");
    full.exceptions.push(StatuteException::new(
        "e",
        "zemergency",
        Condition::has_attribute("zemergency"),
    ));
    full.temporal_validity = TemporalValidity::new()
        .with_effective_date(chrono::NaiveDate::from_ymd_opt(2031, 4, 1).ok_or("date")?);
    let exporters: [Box<dyn FormatExporter>; 14] = [
        Box::new(crate::ruleml::RuleMLExporter::new()),
        Box::new(crate::cmmn::CmmnExporter::new()),
        Box::new(crate::sbvr::SbvrExporter::new()),
        Box::new(crate::xbrl::XbrlExporter::new()),
        Box::new(crate::basel3::Basel3Exporter::new()),
        Box::new(crate::mifid2::MiFID2Exporter::new()),
        Box::new(crate::regml::RegMLExporter::new()),
        Box::new(crate::niem::NiemExporter::new()),
        Box::new(crate::spdx::SpdxExporter::new()),
        Box::new(crate::pdf_legal::PdfLegalExporter::new()),
        Box::new(crate::msword_legal::MsWordLegalExporter::new()),
        Box::new(crate::docusign::DocuSignExporter::new()),
        Box::new(crate::finreg::FinRegExporter::new()),
        Box::new(crate::sap_legal::SapLegalExporter::new()),
    ];
    for exporter in &exporters {
        let format = exporter.format();
        let full = crate::probe::for_format(&full, format);
        let lost = exporter.can_represent(&full);
        let (output, report) = exporter.export(std::slice::from_ref(&full))?;
        for mark in ["zquorum", "zcommittee", "zemergency", "2031"] {
            assert!(
                output.contains(mark) || lost.iter().any(|l| l.contains(mark)),
                "{format:?} drops {mark}: {lost:?}"
            );
        }
        assert!(
            !report.is_lossless() && report.confidence < 1.0,
            "{format:?}"
        );
        for line in &lost {
            assert!(
                report.unsupported_features.contains(line),
                "{format:?}: {line}"
            );
        }
    }
    Ok(())
}
