//! The defects of the 0.1.6 pre-release review, one test each. Every test
//! failed on the code it was written against.

use crate::cache::ConversionCache;
use crate::incremental::StatuteDiff;
use crate::schema::{MigrationStep, SchemaMigration, SchemaMigrator};
use crate::streaming_v2::{ParallelFormatProcessor, ResumableJob};
use crate::universal_format::{UniversalLegalDocument, VersionMigrator};
use crate::{ConversionReport, LegalConverter, LegalFormat};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

fn l4(source: &str) -> crate::InteropResult<(Vec<Statute>, ConversionReport)> {
    LegalConverter::new().import(source, LegalFormat::L4)
}

fn only_condition(source: &str) -> Result<Condition, Box<dyn Error>> {
    let (statutes, _) = l4(source)?;
    let [statute] = statutes.as_slice() else {
        return Err(format!("{} statutes", statutes.len()).into());
    };
    let [condition] = statute.preconditions.as_slice() else {
        return Err(format!("{:?}", statute.preconditions).into());
    };
    Ok(condition.clone())
}

fn flag(key: &str) -> Condition {
    Condition::attribute_equals(key, "true")
}

#[test]
fn l4_reads_text_that_is_not_ascii() -> TestResult {
    let condition = only_condition("RULE Adult WHEN 年齢 >= 18 AND x IS y THEN Person MAY vote")?;
    let Condition::And(left, right) = condition else {
        return Err(format!("{condition:?}").into());
    };
    assert!(left.to_string().contains("年齢"), "{left}");
    assert_eq!(*right, Condition::attribute_equals("x", "y"));
    // Names and parties too; 'ß' and 'ŉ' change their length in upper case.
    let (statutes, _) = l4("RULE 成年 WHEN straße IS ŉ THEN 国民 MAY 投票する")?;
    assert_eq!(statutes[0].title, "成年");
    assert_eq!(
        statutes[0].preconditions,
        vec![Condition::attribute_equals("straße", "ŉ")]
    );
    assert_eq!(statutes[0].effect.description, "投票する");
    Ok(())
}

#[test]
fn l4_not_binds_tighter_than_or_and_and() -> TestResult {
    assert_eq!(
        only_condition("RULE A WHEN NOT a OR b THEN P MAY x")?,
        Condition::Or(
            Box::new(Condition::Not(Box::new(flag("a")))),
            Box::new(flag("b"))
        )
    );
    assert_eq!(
        only_condition("RULE A WHEN NOT (a OR b) AND (c) THEN P MAY x")?,
        Condition::And(
            Box::new(Condition::Not(Box::new(Condition::Or(
                Box::new(flag("a")),
                Box::new(flag("b"))
            )))),
            Box::new(flag("c"))
        )
    );
    Ok(())
}

#[test]
fn l4_nesting_is_limited() {
    for n in [101, 200_000] {
        let nested = format!(
            "RULE A WHEN {}age >= 18{} THEN P MAY x",
            "(".repeat(n),
            ")".repeat(n)
        );
        assert!(l4(&nested).is_err(), "{n} parentheses");
        let negated = format!("RULE A WHEN {}a THEN P MAY x", "NOT ".repeat(n));
        assert!(l4(&negated).is_err(), "{n} negations");
    }
    // A long flat list is not nested.
    let flat = vec!["a"; 5_000].join(" AND ");
    let (statutes, _) = l4(&format!("RULE A WHEN {flat} THEN P MAY x")).expect("flat list");
    assert!(statutes[0].preconditions[0].check_nesting().is_ok());
}

#[test]
fn l4_shall_not_is_a_prohibition() -> TestResult {
    for modality in ["SHALL NOT", "MUST NOT", "MAY NOT", "SHANT"] {
        let (statutes, _) = l4(&format!("RULE A WHEN a THEN P {modality} smoke"))?;
        assert_eq!(
            statutes[0].effect.effect_type,
            EffectType::Prohibition,
            "{modality}"
        );
        assert_eq!(statutes[0].effect.description, "smoke");
    }
    Ok(())
}

#[test]
fn l4_only_age_is_age() -> TestResult {
    for field in ["wage", "mortgage_percentage"] {
        let condition = only_condition(&format!("RULE A WHEN {field} >= 18 THEN P MAY x"))?;
        assert!(!matches!(condition, Condition::Age { .. }), "{condition:?}");
        assert!(condition.to_string().contains(field));
    }
    Ok(())
}

#[test]
fn l4_reads_back_every_rule_it_writes() -> TestResult {
    let statutes: Vec<Statute> = (1..=3)
        .map(|n| {
            Statute::new(
                format!("rule{n}"),
                format!("Rule{n}"),
                Effect::new(EffectType::Grant, format!("act {n}")),
            )
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, n))
        })
        .collect();
    let mut converter = LegalConverter::new();
    let (text, _) = converter.export(&statutes, LegalFormat::L4)?;
    let (back, _) = converter.import(&text, LegalFormat::L4)?;
    assert_eq!(back.len(), 3);
    for (one, other) in statutes.iter().zip(&back) {
        assert_eq!(one.preconditions, other.preconditions);
        assert_eq!(one.effect.description, other.effect.description);
    }
    Ok(())
}

#[test]
fn l4_a_condition_that_cannot_be_read_is_not_dropped() -> TestResult {
    let (statutes, report) =
        l4("RULE A WHEN age >= 18 AND the applicant looks trustworthy THEN P MAY x")?;
    assert_eq!(statutes[0].preconditions[0].count_conditions(), 3);
    assert!(!report.is_lossless());
    Ok(())
}

#[test]
fn a_cache_never_answers_for_another_text() {
    // Two texts with the same 64-bit FNV-1a hash.
    let (one, other) = ("8yn0iYCKYHlIj4-BwPqk", "GReLUrM4wMqfg9yzV3KQ");
    let mut cache = ConversionCache::new();
    let report = ConversionReport::new(LegalFormat::L4, LegalFormat::Legalis);
    cache.put_import(one, LegalFormat::L4, Vec::new(), report.clone());
    assert!(cache.get_import(one, LegalFormat::L4).is_some());
    assert!(cache.get_import(other, LegalFormat::L4).is_none());
    cache.put_export(
        one,
        LegalFormat::L4,
        LegalFormat::Catala,
        "out".into(),
        report,
    );
    assert!(
        cache
            .get_export(other, LegalFormat::L4, LegalFormat::Catala)
            .is_none()
    );
}

fn migrator(steps: Vec<MigrationStep>) -> SchemaMigrator {
    let mut migrator = SchemaMigrator::new();
    migrator.register_migration(SchemaMigration {
        from_version: "1".into(),
        to_version: "2".into(),
        steps,
    });
    migrator
}

#[test]
fn schema_migration_touches_only_the_field() -> TestResult {
    let rename = migrator(vec![MigrationStep::Rename {
        from: "age".into(),
        to: "years".into(),
    }]);
    let out = rename.migrate(r#"{"age": 1, "page": "age of wage"}"#, "1", "2")?;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&out)?,
        serde_json::json!({"years": 1, "page": "age of wage"})
    );
    let out = rename.migrate(r#"<r page="1" age="2"><age>age</age></r>"#, "1", "2")?;
    assert_eq!(out, r#"<r page="1" years="2"><years>age</years></r>"#);
    let remove = migrator(vec![MigrationStep::RemoveField { name: "age".into() }]);
    let out = remove.migrate(r#"{"age": 1, "page": "age"}"#, "1", "2")?;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&out)?,
        serde_json::json!({"page": "age"})
    );
    Ok(())
}

#[test]
fn schema_migration_does_what_it_says_or_fails() -> TestResult {
    let add = migrator(vec![MigrationStep::AddField {
        name: "status".into(),
        default_value: "active".into(),
    }]);
    let out = add.migrate(r#"{"a": 1}"#, "1", "2")?;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&out)?,
        serde_json::json!({"a": 1, "status": "active"})
    );
    let unknown = migrator(vec![MigrationStep::Transform {
        field: "a".into(),
        function: "no such function".into(),
    }]);
    assert!(unknown.migrate(r#"{"a": 1}"#, "1", "2").is_err());
    Ok(())
}

#[test]
fn ulf_versions_without_a_schema_are_refused() {
    for target in ["1.1.0", "2.0.0"] {
        let mut document = UniversalLegalDocument::new("a", "A", LegalFormat::L4);
        assert!(VersionMigrator::migrate(&mut document, target).is_err());
        assert_eq!(document.ulf_version, "1.0.0");
    }
}

const RULE_1: &str = "RULE One WHEN age >= 1 THEN P MAY one";
const RULE_2: &str = "RULE Two WHEN age >= 2 THEN P MAY two";

#[test]
fn files_with_one_stem_do_not_overwrite_each_other() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (input, output) = (dir.path().join("in"), dir.path().join("out"));
    std::fs::create_dir_all(&input)?;
    std::fs::write(input.join("law.l4"), RULE_1)?;
    std::fs::write(input.join("law.txt"), RULE_2)?;
    ParallelFormatProcessor::new().process_directory(
        &input,
        LegalFormat::L4,
        // Both formats use the extension "xml".
        &[LegalFormat::AkomaNtoso, LegalFormat::LegalRuleML],
        &output,
    )?;
    assert_eq!(std::fs::read_dir(&output)?.count(), 4);

    let jobs = dir.path().join("jobs");
    std::fs::create_dir_all(&jobs)?;
    let files = [input.join("law.l4"), input.join("law.txt")];
    ResumableJob::new("job".into(), &jobs).process_files(
        &files,
        LegalFormat::L4,
        LegalFormat::L4,
        dir.path().join("job-out"),
    )?;
    assert_eq!(std::fs::read_dir(dir.path().join("job-out"))?.count(), 2);
    Ok(())
}

#[test]
fn a_resumed_job_converts_the_files_that_are_missing() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (one, two) = (dir.path().join("one.l4"), dir.path().join("two.l4"));
    std::fs::write(&one, RULE_1)?;
    std::fs::write(&two, RULE_2)?;
    let out = dir.path().join("out");
    let run = |files: &[std::path::PathBuf]| {
        ResumableJob::new("job".into(), dir.path()).process_files(
            files,
            LegalFormat::L4,
            LegalFormat::Catala,
            out.clone(),
        )
    };
    assert_eq!(run(std::slice::from_ref(&two))?.len(), 1);
    // The list now starts with a file that was never converted.
    assert_eq!(run(&[one, two])?.len(), 1);
    assert!(out.join("one.catala_en").exists());
    Ok(())
}

#[test]
fn a_changed_threshold_is_a_change() {
    let at = |value| {
        Statute::new("s", "S", Effect::new(EffectType::Grant, "g"))
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, value))
    };
    assert!(StatuteDiff::compute(&[at(18)], &[at(21)]).has_changes());
    assert!(!StatuteDiff::compute(&[at(18)], &[at(18)]).has_changes());
}

#[cfg(feature = "net")]
#[test]
fn a_webhook_is_sent() -> TestResult {
    use crate::webhooks::{HttpWebhook, WebhookDelivery, WebhookPayload};
    let server = legalis_net::test_util::MockHttpServer::start()?;
    server
        .on("POST", "/hook")
        .respond(legalis_net::test_util::MockResponse::ok());
    let payload =
        WebhookPayload::conversion_started("c1".into(), LegalFormat::L4, LegalFormat::Catala);
    HttpWebhook::new(server.url("/hook")).send(&payload)?;
    assert_eq!(server.request_count(), 1);
    // Nobody listens: this is not a success.
    assert!(
        HttpWebhook::new("http://127.0.0.1:1/hook".into())
            .send(&payload)
            .is_err()
    );
    Ok(())
}

/// Imports `source` and returns its conditions with the report.
fn conditions(
    source: &str,
    format: LegalFormat,
) -> TestResultOf<(Vec<Condition>, ConversionReport)> {
    let (mut statutes, report) = LegalConverter::new().import(source, format)?;
    if statutes.len() != 1 {
        return Err(format!("{} statutes", statutes.len()).into());
    }
    Ok((statutes.remove(0).preconditions, report))
}

type TestResultOf<T> = Result<T, Box<dyn Error>>;

#[test]
fn importers_do_not_invent_thresholds() -> TestResult {
    let source = r#"<lkif><rule id="r"><head><atom pred="may"/></head>
        <body><atom pred="age_verified"/></body></rule></lkif>"#;
    let (found, _) = conditions(source, LegalFormat::LKIF)?;
    assert!(
        !found.contains(&Condition::age(ComparisonOp::GreaterOrEqual, 18)),
        "{found:?}"
    );
    let source = "declaration scope A:\n  context input_age content integer\n";
    let (found, _) = conditions(source, LegalFormat::Catala)?;
    assert!(
        !found.contains(&Condition::age(ComparisonOp::GreaterOrEqual, 0)),
        "{found:?}"
    );
    Ok(())
}

#[test]
fn cicero_shall_not_is_a_prohibition() -> TestResult {
    let (statutes, _) = LegalConverter::new().import(
        "The tenant shall not sublet the flat to {{person}}.",
        LegalFormat::Cicero,
    )?;
    assert_eq!(statutes[0].effect.effect_type, EffectType::Prohibition);
    Ok(())
}

/// Exports a statute, imports the result, and looks at what came back: the
/// same threshold and the same modality, or a report that says otherwise.
#[test]
fn no_format_turns_a_condition_or_a_modality_around() {
    let mut converter = LegalConverter::new();
    let imports = converter.supported_imports();
    let mut wrong = Vec::new();
    for format in converter.supported_exports() {
        if !imports.contains(&format) {
            continue;
        }
        for operator in [
            ComparisonOp::GreaterOrEqual,
            ComparisonOp::GreaterThan,
            ComparisonOp::LessOrEqual,
            ComparisonOp::LessThan,
            ComparisonOp::Equal,
            ComparisonOp::NotEqual,
        ] {
            for effect_type in [
                EffectType::Grant,
                EffectType::Obligation,
                EffectType::Prohibition,
            ] {
                let expected = Condition::age(operator, 37);
                let statute = Statute::new(
                    "s1",
                    "Rule one",
                    Effect::new(effect_type.clone(), "drive a vehicle"),
                )
                .with_precondition(expected.clone());
                let Ok((text, exported)) = converter.export(&[statute], format) else {
                    continue;
                };
                let Ok((back, imported)) = converter.import(&text, format) else {
                    wrong.push(format!("{format:?} cannot read its own output"));
                    continue;
                };
                let lossless = exported.is_lossless() && imported.is_lossless();
                let Some(back) = back.first() else {
                    if lossless {
                        wrong.push(format!("{format:?} {operator:?}: nothing came back"));
                    }
                    continue;
                };
                for condition in &back.preconditions {
                    if matches!(condition, Condition::Age { .. }) && *condition != expected {
                        wrong.push(format!("{format:?}: {expected} became {condition}"));
                    }
                }
                if lossless && back.preconditions.is_empty() {
                    wrong.push(format!("{format:?}: {expected} disappeared"));
                }
                if lossless && back.effect.effect_type != effect_type {
                    wrong.push(format!(
                        "{format:?}: {effect_type:?} became {:?}",
                        back.effect.effect_type
                    ));
                }
            }
        }
    }
    wrong.dedup();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn catala_reads_the_condition_of_a_scope() -> TestResult {
    let mut converter = LegalConverter::new();
    let expected = [
        Condition::age(ComparisonOp::LessThan, 65),
        Condition::attribute_equals("role", "farmer"),
    ];
    let mut statute = Statute::new("aid", "Aid", Effect::new(EffectType::Grant, "aid"));
    statute.preconditions = expected.to_vec();
    let mut other = statute.clone();
    other.id = "other".into();
    let (text, _) = converter.export(&[statute, other], LegalFormat::Catala)?;
    let (back, _) = converter.import(&text, LegalFormat::Catala)?;
    assert_eq!(back[0].preconditions, expected);

    let source = "declaration scope A:\n  context x content boolean\n\
                  scope A:\n  rule ok under condition input.age >= 18 consequence not fulfilled\n";
    let (found, _) = conditions(source, LegalFormat::Catala)?;
    let adult = Condition::age(ComparisonOp::GreaterOrEqual, 18);
    assert_eq!(found, [Condition::Not(Box::new(adult))]);

    // Two rules are alternatives: nothing is decided about them.
    let source = "declaration scope A:\nscope A:\n  rule a under condition x consequence fulfilled\n  \
                  rule b under condition y consequence fulfilled\n";
    let (found, report) = conditions(source, LegalFormat::Catala)?;
    assert!(found.len() == 2 && found.iter().all(|c| matches!(c, Condition::Custom { .. })));
    assert!(!report.is_lossless());
    Ok(())
}

#[test]
fn every_section_of_a_document_is_read_with_its_condition() -> TestResult {
    let source = r#"<legalDoc><section eId="a"><heading>A &amp; B</heading><content>
          <p>A person under the age of 16 may not drive.</p></content></section>
        <section eId="b"><content><p>Where income &lt; 100, then aid is granted.</p></content>
        </section></legalDoc>"#;
    for format in [LegalFormat::LegalDocML, LegalFormat::AkomaNtoso] {
        let (statutes, _) = LegalConverter::new().import(source, format)?;
        assert_eq!(statutes.len(), 2);
        assert_eq!(statutes[0].title, "A & B");
        assert_eq!(statutes[0].effect.effect_type, EffectType::Prohibition);
        assert_eq!(
            statutes[0].preconditions,
            [Condition::age(ComparisonOp::LessThan, 16)]
        );
        assert_eq!(
            statutes[1].preconditions,
            [Condition::income(ComparisonOp::LessThan, 100)]
        );
    }
    Ok(())
}

#[test]
fn escaped_signs_in_xml_are_signs() -> TestResult {
    let source = "<LegalRuleML><Rule key='r'><if><Premise>age &gt;= 18</Premise>\
        <Premise>a judge agrees</Premise></if><then><Conclusion>x must pay</Conclusion></then>\
        </Rule></LegalRuleML>";
    let (found, report) = conditions(source, LegalFormat::LegalRuleML)?;
    assert_eq!(
        found,
        [
            Condition::age(ComparisonOp::GreaterOrEqual, 18),
            Condition::custom("a judge agrees")
        ]
    );
    assert!(!report.is_lossless());
    Ok(())
}

#[test]
fn guards_in_contract_code_are_conditions() -> TestResult {
    for (format, source) in [
        (
            LegalFormat::Vyper,
            "# @version 0.3.0\n@external\ndef pay(x: uint256):\n    assert x > 0, \"zero\"\n",
        ),
        (
            LegalFormat::Cadence,
            "pub contract C {\n  pub fun pay(x: Int) {\n    pre {\n      x > 0: \"zero\"\n    }\n  }\n}\n",
        ),
        (
            LegalFormat::Move,
            "module 0x1::m {\n  public fun pay(x: u64) {\n    assert!(x > 0, 1);\n  }\n}\n",
        ),
    ] {
        let (found, report) = conditions(source, format)?;
        assert!(
            found.iter().any(|c| c.to_string().contains("x > 0")),
            "{format:?}: {found:?}"
        );
        assert!(!report.is_lossless());
    }
    Ok(())
}

#[test]
fn numbers_and_operators_of_finreg_are_not_invented() -> TestResult {
    let source = |operator: &str, value: &str| {
        serde_json::json!({
            "metadata": {"id": "d", "title": "d", "framework": "f", "jurisdiction": "j", "version": "1"},
            "requirements": [{
                "id": "r", "title": "t", "requirement_type": "reporting", "obligation": "o",
                "thresholds": {}, "penalties": [],
                "conditions": [{"description": "", "parameter": "age",
                                "operator": operator, "value": value}],
            }],
        })
        .to_string()
    };
    for (operator, value) in [
        ("~", "5"),
        (">=", "-5"),
        (">=", "4294967297"),
        ("!=", "old"),
    ] {
        let (found, _) = conditions(&source(operator, value), LegalFormat::FinReg)?;
        assert_eq!(
            found,
            [Condition::custom(format!("age {operator} {value}"))]
        );
    }
    Ok(())
}

#[test]
fn spdx_parentheses_and_long_expressions() -> TestResult {
    let read = |text: &str| LegalConverter::new().import(text, LegalFormat::Spdx);
    let (statutes, report) = read("(ISC OR Zlib) AND 0BSD")?;
    let ids: Vec<_> = statutes.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["isc", "zlib", "0bsd"]);
    assert!(!report.is_lossless());
    assert!(read(&vec!["ISC"; 100_000].join(" OR ")).is_err());
    assert!(read(&"(".repeat(100_000)).is_err());
    for broken in ["", "ISC OR", "(ISC", "ISC Zlib"] {
        assert!(read(broken).is_err(), "{broken}");
    }
    Ok(())
}

#[test]
fn the_enhanced_converter_does_not_touch_the_source() -> TestResult {
    let source = "RULE \"a\" WHEN AGE >= 18 THEN Person MAY vote -- comment\n\
                  RULE \"b\" WHEN AGE < 18 THEN Person SHANT vote\n";
    let (expected, _) = LegalConverter::new().import(source, LegalFormat::L4)?;
    let (found, _) = crate::enhanced::EnhancedConverter::new().import(source, LegalFormat::L4)?;
    assert_eq!(expected.len(), 2);
    assert_eq!(format!("{found:?}"), format!("{expected:?}"));
    Ok(())
}

#[test]
fn a_compound_condition_kept_as_text_is_named() -> TestResult {
    let mut converter = LegalConverter::new();
    let either = Condition::Or(
        Box::new(Condition::age(ComparisonOp::LessThan, 18)),
        Box::new(Condition::has_attribute("disabled")),
    );
    let statute =
        Statute::new("s", "S", Effect::new(EffectType::Grant, "aid")).with_precondition(either);
    for format in [
        LegalFormat::LlmNative,
        LegalFormat::Embedding,
        LegalFormat::NeuralDocument,
        LegalFormat::AttentionMarkup,
        LegalFormat::SemanticChunk,
        LegalFormat::VrArAnnotation,
        LegalFormat::SpatialDocument3D,
        LegalFormat::Holographic,
        LegalFormat::SpatialMarkup,
        LegalFormat::MetaverseLegal,
    ] {
        // What the format can write exactly is not called lost.
        for exact in [
            Condition::age(ComparisonOp::GreaterOrEqual, 18),
            Condition::custom("a \"judge\" agrees \\ é"),
        ] {
            let plain = Statute::new("s", "18", Effect::new(EffectType::Grant, "aid"))
                .with_precondition(exact.clone());
            let (text, exported) = converter.export(&[plain], format)?;
            let (back, _) = converter.import(&text, format)?;
            assert_eq!(back[0].preconditions, [exact], "{format:?}");
            assert!(exported.is_lossless(), "{format:?}: {exported:?}");
        }
        let (text, exported) = converter.export(std::slice::from_ref(&statute), format)?;
        let (back, imported) = converter.import(&text, format)?;
        assert!(matches!(
            back[0].preconditions[..],
            [Condition::Custom { .. }]
        ));
        assert!(!exported.is_lossless(), "{format:?}");
        assert!(!imported.is_lossless(), "{format:?}");
    }
    Ok(())
}

/// The example of the README.
#[test]
fn the_readme_example_works() -> TestResult {
    let mut converter = LegalConverter::new();
    let source = r#"RULE "voting" WHEN AGE >= 18 THEN Person MAY vote"#;
    let (statutes, report) = converter.import(source, LegalFormat::L4)?;
    assert_eq!(statutes.len(), 1);
    assert!(report.is_lossless(), "{report:?}");
    let (output, _) = converter.export(&statutes, LegalFormat::Catala)?;
    assert!(output.contains(">= 18"));
    Ok(())
}

/// Every format's own output, cut, spliced and garbled.
mod mutated {
    use super::*;
    use proptest::prelude::*;
    use std::sync::LazyLock;

    static SOURCES: LazyLock<Vec<(LegalFormat, String)>> = LazyLock::new(|| {
        let mut converter = LegalConverter::new();
        let mut statutes = Vec::new();
        for (n, effect) in [EffectType::Grant, EffectType::Prohibition]
            .into_iter()
            .enumerate()
        {
            let mut statute = Statute::new(
                format!("rule-{n}"),
                "Straße <1> & \"co\"",
                Effect::new(effect, "drive a vehicle"),
            )
            .with_jurisdiction("JP");
            statute.preconditions = vec![
                Condition::age(ComparisonOp::GreaterOrEqual, 18),
                Condition::income(ComparisonOp::LessThan, 50_000),
                Condition::custom("運転免許を持つ"),
            ];
            statutes.push(statute);
        }
        let mut sources = Vec::new();
        for format in converter.supported_exports() {
            let complete: Vec<Statute> = statutes
                .iter()
                .map(|s| crate::probe::for_format(s, format))
                .collect();
            if let Ok((text, _)) = converter.export(&complete, format) {
                sources.push((format, text));
            }
        }
        for required in [LegalFormat::Xbrl, LegalFormat::MiFID2] {
            assert!(sources.iter().any(|(f, _)| *f == required), "{required:?}");
        }
        sources
    });

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 3000,
            failure_persistence: None,
            rng_seed: proptest::test_runner::RngSeed::Fixed(7),
            ..ProptestConfig::default()
        })]

        #[test]
        fn no_importer_panics(
            pick in any::<prop::sample::Index>(),
            at in any::<prop::sample::Index>(),
            length in 0usize..12,
            piece in prop_oneof![
                Just(String::new()),
                Just("\u{130}é漢".to_string()),
                Just("-9999999999999999999999".to_string()),
                Just("<!-- ".to_string()),
                Just("\"".to_string()),
                Just("((".to_string()),
                Just("\n".to_string()),
                "\\PC{0,6}",
            ],
        ) {
            let (format, source) = pick.get(&SOURCES);
            let mut text: Vec<char> = source.chars().collect();
            let at = at.index(text.len() + 1);
            let end = (at + length).min(text.len());
            text.splice(at..end, piece.chars());
            let text: String = text.into_iter().collect();
            let _ = LegalConverter::new().import(&text, *format);
            let _ = LegalConverter::new().auto_import(&text);
        }
    }
}
