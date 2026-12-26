//! Tests of the converters that used to invent data or drop it silently:
//! each failed on the code it was written against.

use crate::ai_converter::{
    AIFormatDetector, FormatDocumentationGenerator, FormatMigrationSuggester,
    LossyConversionRecovery, SemanticStructureInference,
};
use crate::universal_format::{FormatNegotiator, UniversalLegalDocument, VersionMigrator};
use crate::{ConversionReport, LegalConverter, LegalFormat};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

fn import(source: &str, format: LegalFormat) -> crate::InteropResult<Vec<Statute>> {
    Ok(LegalConverter::new().import(source, format)?.0)
}

fn adult() -> Condition {
    Condition::age(ComparisonOp::GreaterOrEqual, 18)
}

fn statute(id: &str) -> Statute {
    Statute::new(id, id, Effect::new(EffectType::Grant, "vote"))
}

#[test]
fn the_detector_honours_its_threshold() {
    let detector = AIFormatDetector::with_threshold(0.99);
    assert!(detector.detect("a party gives an asset").is_err());
}

#[test]
fn recovery_restores_dropped_conditions() -> TestResult {
    let source = "RULE adult WHEN age >= 18 THEN Person MAY vote";
    let mut statutes = import(source, LegalFormat::L4)?;
    statutes[0].preconditions.clear();
    let mut report = ConversionReport::new(LegalFormat::L4, LegalFormat::Legalis);
    report.add_unsupported("a condition was dropped");
    let recovered = LossyConversionRecovery::new().recover(&statutes, &report, source)?;
    assert_eq!(recovered[0].preconditions, vec![adult()]);
    Ok(())
}

#[test]
fn a_jurisdiction_is_read_from_a_label_only() -> TestResult {
    let mut report = ConversionReport::new(LegalFormat::Catala, LegalFormat::Legalis);
    report.add_warning("Lost metadata during conversion");
    let found = LossyConversionRecovery::new().recover(
        &[statute("a")],
        &report,
        "REUSE of the text of 2024-01-01 is allowed",
    )?;
    assert_eq!(found[0].jurisdiction, None);
    assert!(found[0].effect.parameters.is_empty());
    Ok(())
}

#[test]
fn inference_finds_hierarchy_and_conditions() -> TestResult {
    let text = "Article 1\n\n(1) A person may vote if age is at least 18.\n\n\
                (2) A person shall not vote twice.";
    let found = SemanticStructureInference::new().infer_structure(text)?;
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].preconditions, vec![adult()]);
    assert_eq!(
        found[0]
            .effect
            .parameters
            .get("article")
            .map(String::as_str),
        Some("1")
    );
    assert_eq!(
        found[1]
            .effect
            .parameters
            .get("paragraph")
            .map(String::as_str),
        Some("2")
    );
    Ok(())
}

#[test]
fn a_suggestion_measures_the_loss_of_these_statutes() {
    let suggester = FormatMigrationSuggester::new();
    let loss = |statutes: &[Statute]| {
        suggester
            .suggest_migration(statutes, LegalFormat::Legalis, &["xml".to_string()])
            .iter()
            .find(|s| s.to == LegalFormat::AkomaNtoso)
            .map(|s| s.estimated_loss)
    };
    let plain = loss(&[statute("a")]);
    let mut hard = statute("a").with_precondition(Condition::custom("x"));
    hard.effect.parameters.insert("p".into(), "v".into());
    assert!(loss(&[hard]) > plain, "{plain:?}");
}

#[test]
fn every_format_has_its_own_documentation() {
    let generator = FormatDocumentationGenerator::new();
    for format in LegalConverter::new().supported_imports() {
        let doc = generator.generate(format);
        assert_ne!(
            doc.features,
            vec!["General legal document support".to_string()],
            "{format:?}"
        );
    }
}

#[test]
fn a_bpmn_task_is_no_precondition() -> TestResult {
    let source = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL">
  <process id="p" name="P">
    <startEvent id="s"/>
    <exclusiveGateway id="g"/>
    <userTask id="t" name="T"/>
    <endEvent id="e"/>
    <sequenceFlow id="f1" sourceRef="s" targetRef="g"/>
    <sequenceFlow id="f2" sourceRef="g" targetRef="t">
      <conditionExpression>age &gt;= 18</conditionExpression>
    </sequenceFlow>
    <sequenceFlow id="f3" sourceRef="t" targetRef="e"/>
  </process>
</definitions>"#;
    let found = import(source, LegalFormat::Bpmn)?;
    assert!(
        found.iter().any(|s| s.preconditions == vec![adult()]),
        "{found:?}"
    );
    assert!(
        import(
            r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"/>"#,
            LegalFormat::Bpmn
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn a_cmmn_sentry_is_a_condition() -> TestResult {
    let source = r#"<definitions xmlns="http://www.omg.org/spec/CMMN/20151109/MODEL">
  <case id="c" name="C"><casePlanModel id="m">
    <planItem id="i" definitionRef="t"><entryCriterion sentryRef="y"/></planItem>
    <sentry id="y"><ifPart><condition>age &gt;= 18</condition></ifPart></sentry>
    <task id="t" name="Vote"/>
  </casePlanModel></case>
</definitions>"#;
    let found = import(source, LegalFormat::Cmmn)?;
    assert!(
        found.iter().any(|s| s.preconditions == vec![adult()]),
        "{found:?}"
    );
    assert!(import("<definitions/>", LegalFormat::Cmmn).is_err());
    let original = statute("a").with_precondition(adult());
    let (text, _) = LegalConverter::new().export(&[original], LegalFormat::Cmmn)?;
    assert_eq!(
        import(&text, LegalFormat::Cmmn)?[0].preconditions,
        vec![adult()]
    );
    Ok(())
}

#[test]
fn ruleml_atoms_are_read_and_written() -> TestResult {
    let source = "<RuleML><Assert><Implies>\
        <if><Atom><Rel>adult</Rel><Var>x</Var></Atom></if>\
        <then><Atom><Rel>mayVote</Rel><Var>x</Var></Atom></then>\
        </Implies></Assert></RuleML>";
    let found = import(source, LegalFormat::RuleML)?;
    assert_eq!(
        found[0].preconditions,
        vec![Condition::has_attribute("adult")]
    );
    assert!(import("<RuleML/>", LegalFormat::RuleML).is_err());
    let original = statute("a").with_precondition(adult());
    let (text, _) = LegalConverter::new().export(&[original], LegalFormat::RuleML)?;
    assert_eq!(
        import(&text, LegalFormat::RuleML)?[0].preconditions,
        vec![adult()]
    );
    Ok(())
}

#[test]
fn sbvr_modality_is_kept() -> TestResult {
    let found = import(
        "It is prohibited that a person votes twice.",
        LegalFormat::Sbvr,
    )?;
    assert_eq!(found[0].effect.effect_type, EffectType::Prohibition);
    let found = import(
        "It is obligatory that a person registers.",
        LegalFormat::Sbvr,
    )?;
    assert_eq!(found[0].effect.effect_type, EffectType::Obligation);
    assert!(import("nothing here", LegalFormat::Sbvr).is_err());
    Ok(())
}

#[test]
fn a_contract_signature_over_several_lines_is_read() -> TestResult {
    let source = "contract C {\n  function move(\n    address publicKey,\n    uint256 amount\n  )\n    internal\n    returns (bool ok)\n  { return true; }\n}";
    let found = import(source, LegalFormat::Solidity)?;
    let parameters = &found[0].effect.parameters;
    assert_eq!(
        parameters.get("parameters").map(String::as_str),
        Some("address publicKey, uint256 amount")
    );
    assert_eq!(
        parameters.get("returns").map(String::as_str),
        Some("bool ok")
    );
    assert!(
        found[0]
            .preconditions
            .contains(&Condition::custom("Visibility: internal"))
    );
    Ok(())
}

#[test]
fn ulf_keeps_every_condition() -> TestResult {
    for condition in [
        Condition::age(ComparisonOp::NotEqual, 30),
        Condition::income(ComparisonOp::LessThan, 50_000),
        Condition::Not(Box::new(Condition::has_attribute("k"))),
        Condition::Or(
            Box::new(adult()),
            Box::new(Condition::attribute_equals("a", "1")),
        ),
    ] {
        let original = statute("a").with_precondition(condition);
        let doc = UniversalLegalDocument::from_statute(&original, LegalFormat::Legalis);
        let back = UniversalLegalDocument::from_json(&doc.to_json()?)?.to_statute()?;
        assert_eq!(back.preconditions, original.preconditions);
    }
    Ok(())
}

#[test]
fn a_patch_version_without_a_migration_is_refused() {
    let mut doc = UniversalLegalDocument::from_statute(&statute("a"), LegalFormat::Legalis);
    assert!(VersionMigrator::migrate(&mut doc, "1.0.7").is_err());
    assert_eq!(doc.ulf_version, "1.0.0");
}

#[test]
fn ulf_confidence_depends_on_the_formats() {
    let negotiator = FormatNegotiator::new();
    let lossy = negotiator.negotiate(LegalFormat::Legalis, LegalFormat::Spdx);
    let better = negotiator.negotiate(LegalFormat::Legalis, LegalFormat::Dmn);
    assert!(lossy.confidence < better.confidence, "{lossy:?} {better:?}");
}

#[test]
fn xbrl_is_read_from_the_document_only() -> TestResult {
    let source = r#"<xbrli:xbrl xmlns:xbrli="http://www.xbrl.org/2003/instance"
  xmlns:iso4217="http://www.xbrl.org/2003/iso4217" xmlns:ex="urn:ex">
  <link:schemaRef xmlns:link="http://www.xbrl.org/2003/linkbase" xmlns:xlink="http://www.w3.org/1999/xlink" xlink:type="simple" xlink:href="ex.xsd"/>
  <xbrli:context id="c"><xbrli:entity>
    <xbrli:identifier scheme="urn:cik">0001</xbrli:identifier></xbrli:entity>
    <xbrli:period><xbrli:instant>2019-03-31</xbrli:instant></xbrli:period></xbrli:context>
  <xbrli:unit id="u"><xbrli:measure>iso4217:JPY</xbrli:measure></xbrli:unit>
  <ex:Cash contextRef="c" unitRef="u" decimals="0">5</ex:Cash>
</xbrli:xbrl>"#;
    let found = import(source, LegalFormat::Xbrl)?;
    let parameters = &found[0].effect.parameters;
    assert_eq!(
        parameters.get("instant_date").map(String::as_str),
        Some("2019-03-31")
    );
    assert_eq!(parameters.get("currency").map(String::as_str), Some("JPY"));
    assert_eq!(parameters.get("value").map(String::as_str), Some("5"));
    let no_context = source.replace("contextRef=\"c\"", "contextRef=\"missing\"");
    assert!(import(&no_context, LegalFormat::Xbrl).is_err());
    Ok(())
}

#[test]
fn an_xbrl_export_invents_nothing() {
    let error = LegalConverter::new().export(&[statute("a")], LegalFormat::Xbrl);
    assert!(error.is_err(), "{error:?}");
}

#[test]
fn a_mifid_export_invents_nothing() {
    let mut s = statute("a");
    for (k, v) in [
        ("transaction_id", "T1"),
        ("instrument_id", "US0378331005"),
        ("buy_sell", "BUY"),
        ("quantity", "1"),
        ("price", "2"),
        ("venue", "XNYS"),
    ] {
        s.effect.parameters.insert(k.into(), v.into());
    }
    let error = LegalConverter::new().export(&[s], LegalFormat::MiFID2);
    assert!(error.is_err(), "{error:?}");
}

fn every_leaf() -> Result<Vec<Condition>, Box<dyn Error>> {
    use legalis_core::{DurationUnit, RegionType, RelationshipType};
    let date = chrono::NaiveDate::from_ymd_opt(2030, 5, 6).ok_or("date")?;
    let operator = ComparisonOp::LessOrEqual;
    let key = "18".to_string();
    Ok(vec![
        Condition::HasAttribute { key: key.clone() },
        Condition::DateRange {
            start: Some(date),
            end: None,
        },
        Condition::Geographic {
            region_type: RegionType::Country,
            region_id: "JP".into(),
        },
        Condition::EntityRelationship {
            relationship_type: RelationshipType::Employment,
            target_entity_id: None,
        },
        Condition::ResidencyDuration {
            operator,
            months: 6,
        },
        Condition::Duration {
            operator,
            value: 2,
            unit: DurationUnit::Years,
        },
        Condition::Percentage {
            operator,
            value: 25,
            context: "true".into(),
        },
        Condition::SetMembership {
            attribute: "s".into(),
            values: vec!["a,b".into(), String::new()],
            negated: true,
        },
        Condition::Pattern {
            attribute: "a".into(),
            pattern: "^x$".into(),
            negated: false,
        },
        Condition::Calculation {
            formula: "income * 2".into(),
            operator,
            value: 1.5,
        },
        Condition::Composite {
            conditions: vec![(0.25, Box::new(adult()))],
            threshold: 0.2,
        },
        Condition::Threshold {
            attributes: vec![("a".into(), 2.0)],
            operator,
            value: 3.0,
        },
        Condition::Fuzzy {
            attribute: "a".into(),
            membership_points: vec![(0.0, 0.0), (1.0, 1.0)],
            min_membership: 0.5,
        },
        Condition::Probabilistic {
            condition: Box::new(adult()),
            probability: 0.5,
            threshold: 0.5,
        },
        Condition::Temporal {
            base_value: 1.0,
            reference_time: -5,
            rate: 0.1,
            operator,
            target_value: 2.0,
        },
        Condition::custom("described"),
    ])
}

#[test]
fn ulf_keeps_every_variant_and_a_deep_tree() -> TestResult {
    let mut conditions = every_leaf()?;
    let mut deep = adult();
    for n in 1..legalis_core::MAX_CONDITION_DEPTH {
        deep = if n % 2 == 0 {
            Condition::Not(Box::new(deep))
        } else {
            Condition::And(Box::new(deep), Box::new(Condition::has_attribute("k")))
        };
    }
    deep.check_nesting()?;
    conditions.push(deep);
    let mut original = statute("a");
    original.preconditions = conditions;
    original.effect.effect_type = EffectType::Revoke;
    original.effect.parameters.insert("p".into(), "v".into());
    original
        .exceptions
        .push(legalis_core::StatuteException::new(
            "e",
            "unless a minor",
            Condition::age(ComparisonOp::LessThan, 18),
        ));
    original.discretion_logic = Some("ask".into());
    original.applies_to = vec!["Person".into()];
    original.derives_from = vec!["b".into()];
    original.version = 7;
    original.temporal_validity.effective_date = chrono::NaiveDate::from_ymd_opt(2030, 1, 2);
    original.temporal_validity.expiry_date = chrono::NaiveDate::from_ymd_opt(2031, 1, 2);
    original.jurisdiction = Some("JP".into());

    let doc = UniversalLegalDocument::from_statute(&original, LegalFormat::Legalis);
    let back = UniversalLegalDocument::from_json(&doc.to_json()?)?.to_statute()?;
    assert_eq!(back.preconditions, original.preconditions);
    assert_eq!(back.effect, original.effect);
    assert_eq!(back.exceptions.len(), 1);
    assert_eq!(back.exceptions[0].id, "e");
    assert_eq!(
        back.exceptions[0].condition,
        original.exceptions[0].condition
    );
    assert_eq!(back.discretion_logic, original.discretion_logic);
    assert_eq!(back.applies_to, original.applies_to);
    assert_eq!(back.derives_from, original.derives_from);
    assert_eq!(back.version, 7);
    assert_eq!(back.temporal_validity, original.temporal_validity);
    assert_eq!(back.jurisdiction, original.jurisdiction);
    Ok(())
}

#[test]
fn a_ulf_condition_with_a_missing_parameter_is_refused() -> TestResult {
    for condition in every_leaf()?.into_iter().chain([adult()]) {
        if matches!(condition, Condition::Custom { .. }) {
            continue;
        }
        let original = statute("a").with_precondition(condition);
        let doc = UniversalLegalDocument::from_statute(&original, LegalFormat::Legalis);
        let names: Vec<String> = doc.provisions[0].conditions[0]
            .parameters
            .keys()
            .filter(|k| *k != "variant" && *k != "json")
            .cloned()
            .collect();
        assert!(!names.is_empty(), "{:?}", original.preconditions);
        for name in names {
            let mut broken = doc.clone();
            broken.provisions[0].conditions[0].parameters.remove(&name);
            assert!(
                broken.to_statute().is_err(),
                "{name} of {:?}",
                original.preconditions
            );
        }
    }
    Ok(())
}

struct Scripted(&'static str);

impl crate::ai_converter::LegalTextModel for Scripted {
    fn complete<'a>(&'a self, _prompt: &'a str) -> crate::ai_converter::ModelFuture<'a> {
        let answer = self.0.to_string();
        Box::pin(async move { Ok(answer) })
    }
}

#[tokio::test]
async fn without_a_model_the_model_methods_are_not_configured() {
    let error = AIFormatDetector::new().detect_with_model("x", None).await;
    assert!(error.is_err_and(|e| e.is_not_configured()));
    let error = SemanticStructureInference::new()
        .infer_with_model("x", None)
        .await;
    assert!(error.is_err_and(|e| e.is_not_configured()));
    let report = ConversionReport::new(LegalFormat::L4, LegalFormat::Legalis);
    let error = LossyConversionRecovery::new()
        .recover_with_model(&[], &report, "x", None)
        .await;
    assert!(error.is_err_and(|e| e.is_not_configured()));
}

#[tokio::test]
async fn what_a_model_says_is_checked() -> TestResult {
    let l4 = "RULE adult WHEN age >= 18 THEN Person MAY vote";
    let detector = AIFormatDetector::new();
    let found = detector
        .detect_with_model(l4, Some(&Scripted("L4")))
        .await?;
    assert_eq!(found.format, LegalFormat::L4);
    for wrong in ["AkomaNtoso", "poetry"] {
        let error = detector.detect_with_model(l4, Some(&Scripted(wrong))).await;
        assert!(error.is_err(), "{wrong}");
    }

    let text = "A person may vote if age is at least 18.";
    let inference = SemanticStructureInference::new();
    let honest = Scripted(
        r#"```json
[{"text": "A person may vote if age is at least 18.", "conditions": ["if age is at least 18"]}]
```"#,
    );
    let found = inference.infer_with_model(text, Some(&honest)).await?;
    assert_eq!(found[0].preconditions, vec![adult()]);
    let invented = Scripted(r#"[{"text": "A person must pay.", "conditions": []}]"#);
    let error = inference.infer_with_model(text, Some(&invented)).await;
    assert!(error.is_err());
    let error = inference
        .infer_with_model(text, Some(&Scripted("I cannot")))
        .await;
    assert!(error.is_err());

    let mut report = ConversionReport::new(LegalFormat::Catala, LegalFormat::Legalis);
    report.add_warning("conditions were lost");
    let recovered = LossyConversionRecovery::new()
        .recover_with_model(
            &[statute("a")],
            &report,
            text,
            Some(&Scripted(r#"["if age is at least 18"]"#)),
        )
        .await?;
    assert_eq!(recovered[0].preconditions, vec![adult()]);
    Ok(())
}

#[test]
fn aggressive_recovery_reads_the_wording() -> TestResult {
    let text = "A person may vote if age is at least 18.";
    let mut report = ConversionReport::new(LegalFormat::Catala, LegalFormat::Legalis);
    report.add_warning("conditions were lost");
    let original = Statute::new("a", "a", Effect::new(EffectType::Grant, text));
    let conservative =
        LossyConversionRecovery::new().recover(std::slice::from_ref(&original), &report, text)?;
    assert!(conservative[0].preconditions.is_empty());
    let aggressive = LossyConversionRecovery::aggressive().recover(&[original], &report, text)?;
    assert_eq!(aggressive[0].preconditions, vec![adult()]);
    Ok(())
}

#[test]
fn move_entry_functions_are_kept_and_private_ones_named() -> TestResult {
    let source = "module 0x1::coin {\n    fun hidden() {\n        assert!(x > 0, 1);\n    }\n    entry fun mint(a: &signer) {\n        assert!(a != 0, 2);\n    }\n    public(friend) fun burn() {}\n}";
    let (statutes, report) = LegalConverter::new().import(source, LegalFormat::Move)?;
    let ids: Vec<&str> = statutes.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["0x1_coin_mint", "0x1_coin_burn"]);
    let lost = report.unsupported_features.join("\n");
    assert!(lost.contains("private function: hidden"), "{lost}");
    assert!(
        lost.contains("guard outside an imported function"),
        "{lost}"
    );
    assert!(format!("{:?}", statutes[0].preconditions).contains("a != 0"));
    assert!(!format!("{:?}", statutes[0].preconditions).contains("x > 0"));
    Ok(())
}

#[test]
fn same_named_functions_keep_their_own_access_and_guards() -> TestResult {
    let source = "access(all) contract C {\n  // fun take\n  access(all) fun takeAll() {}\n  resource A {\n    access(self) fun take() {}\n  }\n  resource B {\n    access(all) fun take() {\n      assert(n > 1)\n    }\n  }\n}";
    let (statutes, _) = LegalConverter::new().import(source, LegalFormat::Cadence)?;
    let takes: Vec<&Statute> = statutes
        .iter()
        .filter(|s| {
            s.effect
                .parameters
                .get("function")
                .is_some_and(|f| f == "take")
        })
        .collect();
    assert_eq!(takes.len(), 2);
    assert_ne!(takes[0].id, takes[1].id);
    assert!(format!("{:?}", takes[0].preconditions).contains("access(self)"));
    assert!(!format!("{:?}", takes[0].preconditions).contains("n > 1"));
    assert!(format!("{:?}", takes[1].preconditions).contains("n > 1"));
    Ok(())
}

#[test]
fn a_docstring_does_not_shift_vyper_decorators() -> TestResult {
    let source = "# @version 0.3.0\n@external\ndef a():\n    \"\"\"\ndef not_one()\n    \"\"\"\n    pass\n\n@internal\ndef b():\n    assert x > 0\n";
    let (statutes, _) = LegalConverter::new().import(source, LegalFormat::Vyper)?;
    assert_eq!(statutes.len(), 2);
    assert!(format!("{:?}", statutes[0].preconditions).contains("@external"));
    assert!(format!("{:?}", statutes[1].preconditions).contains("@internal"));
    assert!(format!("{:?}", statutes[1].preconditions).contains("x > 0"));
    Ok(())
}

#[test]
fn solidity_names_the_statements_it_does_not_read() -> TestResult {
    let source = "contract C { function f() public { if (x) revert(); } }";
    let (_, report) = LegalConverter::new().import(source, LegalFormat::Solidity)?;
    assert!(
        report.warnings.iter().any(|w| w.contains("revert")),
        "{report:?}"
    );
    Ok(())
}

#[test]
fn a_gateway_choice_without_an_expression_is_a_condition() -> TestResult {
    let source = r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL">
<bpmn:process id="p"><bpmn:startEvent id="s"/><bpmn:exclusiveGateway id="g" name="Adult?"/>
<bpmn:task id="a"/><bpmn:task id="b"/>
<bpmn:subProcess id="e" triggeredByEvent="true"><bpmn:task id="c"/></bpmn:subProcess>
<bpmn:sequenceFlow id="f0" sourceRef="s" targetRef="g"/>
<bpmn:sequenceFlow id="f1" name="Yes" sourceRef="g" targetRef="a"/>
<bpmn:sequenceFlow id="f2" name="No" sourceRef="g" targetRef="b"/>
</bpmn:process></bpmn:definitions>"#;
    let found = AIFormatDetector::new().detect(source)?;
    assert_eq!(found.format, LegalFormat::Bpmn);
    let (statutes, report) = LegalConverter::new().import(source, LegalFormat::Bpmn)?;
    assert_eq!(statutes.len(), 3);
    for (statute, word) in statutes.iter().zip(["'Yes'", "'No'", "triggered"]) {
        assert!(
            format!("{:?}", statute.preconditions).contains(word),
            "{statute:?}"
        );
    }
    assert!(!report.unsupported_features.is_empty());
    assert!(report.warnings.iter().any(|w| w.contains("modality")));
    Ok(())
}

#[test]
fn prefixed_xml_is_detected() {
    for (source, format) in [
        ("<a:akomaNtoso xmlns:a=\"urn:x\"/>", LegalFormat::AkomaNtoso),
        ("<r:RegML xmlns:r=\"urn:x\"/>", LegalFormat::RegML),
        ("<f:FORMEX xmlns:f=\"urn:x\"/>", LegalFormat::Formex),
        (
            "<i:xbrl xmlns:i=\"http://www.xbrl.org/2003/instance\"/>",
            LegalFormat::Xbrl,
        ),
    ] {
        let found = AIFormatDetector::new().detect(source);
        assert!(
            found.as_ref().is_ok_and(|f| f.format == format),
            "{source} {found:?}"
        );
    }
}

const UNITLESS: &str = r#"<xbrli:xbrl xmlns:xbrli="http://www.xbrl.org/2003/instance" xmlns:link="http://www.xbrl.org/2003/linkbase" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:d="urn:d">
<link:schemaRef xlink:type="simple" xlink:href="d.xsd"/>
<xbrli:context id="c"><xbrli:entity><xbrli:identifier scheme="urn:s">E</xbrli:identifier></xbrli:entity><xbrli:period><xbrli:instant>2024-01-01</xbrli:instant></xbrli:period></xbrli:context>
<d:FiscalYear contextRef="c">2024</d:FiscalYear>
<link:footnoteLink/>
</xbrli:xbrl>"#;

#[test]
fn xbrl_unitless_values_round_trip_and_losses_are_named() -> TestResult {
    let mut converter = LegalConverter::new();
    let (statutes, report) = converter.import(UNITLESS, LegalFormat::Xbrl)?;
    assert!(
        report
            .unsupported_features
            .join(" ")
            .contains("footnoteLink")
    );
    let (output, _) = converter.export(&statutes, LegalFormat::Xbrl)?;
    let (back, _) = converter.import(&output, LegalFormat::Xbrl)?;
    assert_eq!(back[0].effect.parameters["value"], "2024");
    let without = UNITLESS.replace(
        "<link:schemaRef xlink:type=\"simple\" xlink:href=\"d.xsd\"/>",
        "",
    );
    assert!(converter.import(&without, LegalFormat::Xbrl).is_err());
    Ok(())
}

#[test]
fn recovery_restores_one_of_two_lost_conditions() -> TestResult {
    let source = "RULE adult WHEN age >= 18 AND income < 5000 THEN Person MAY vote";
    let mut converter = LegalConverter::new();
    let (mut statutes, _) = converter.import(source, LegalFormat::L4)?;
    let complete = statutes[0].preconditions.clone();
    let mut two = complete.clone();
    if let [Condition::And(a, b)] = two.as_slice() {
        two = vec![(**a).clone(), (**b).clone()];
        statutes[0].preconditions = vec![two[0].clone()];
    }
    let mut report = ConversionReport::new(LegalFormat::L4, LegalFormat::Legalis);
    report.add_warning("a condition was lost");
    let recovered = LossyConversionRecovery::new().recover(&statutes, &report, source)?;
    assert_eq!(recovered[0].preconditions, complete);
    Ok(())
}

#[test]
fn an_sbvr_statement_with_if_in_it_round_trips() -> TestResult {
    let mut converter = LegalConverter::new();
    for conditions in [Vec::new(), vec![adult()]] {
        let mut statute = Statute::new(
            "a",
            "a",
            Effect::new(EffectType::Grant, "ask if the shop is open"),
        );
        statute.preconditions = conditions;
        let (text, _) = converter.export(std::slice::from_ref(&statute), LegalFormat::Sbvr)?;
        let (back, _) = converter.import(&text, LegalFormat::Sbvr)?;
        assert_eq!(
            back[0].effect.description, statute.effect.description,
            "{text}"
        );
        assert_eq!(back[0].preconditions, statute.preconditions, "{text}");
    }
    Ok(())
}

#[test]
fn deep_probabilistic_conditions_survive_ulf() -> TestResult {
    use crate::universal_format::UniversalLegalDocument;
    let mut condition = adult();
    for n in 0..90 {
        condition = if n % 2 == 0 {
            Condition::Probabilistic {
                condition: Box::new(condition),
                probability: 0.5,
                threshold: 0.5,
            }
        } else {
            Condition::Composite {
                conditions: vec![(1.0, Box::new(condition))],
                threshold: 0.5,
            }
        };
    }
    let original = statute("deep").with_precondition(condition);
    let text = UniversalLegalDocument::from_statute(&original, LegalFormat::Legalis).to_json()?;
    let back = UniversalLegalDocument::from_json(&text)?.to_statute()?;
    assert_eq!(back.preconditions, original.preconditions);
    Ok(())
}

#[test]
fn a_document_written_by_0_1_6_is_read() -> TestResult {
    use crate::universal_format::UniversalLegalDocument;
    // Written by legalis-interop 0.1.6 from crates.io.
    let text = include_str!("fixtures/ulf-0.1.6.json");
    let statute = UniversalLegalDocument::from_json(text)?.to_statute()?;
    assert_eq!(statute.id, "old-1");
    assert_eq!(
        statute.preconditions,
        vec![
            Condition::age(ComparisonOp::LessThan, 30),
            Condition::custom("is a resident"),
        ]
    );
    assert_eq!(statute.effect.effect_type, EffectType::MonetaryTransfer);
    assert_eq!(statute.effect.parameters["amount"], "100");
    assert_eq!(statute.jurisdiction.as_deref(), Some("JP"));
    assert_eq!(
        statute.temporal_validity.effective_date,
        chrono::NaiveDate::from_ymd_opt(2030, 1, 2)
    );
    Ok(())
}

fn auth016_statute() -> Statute {
    let mut statute = statute("a");
    for (name, value) in [
        ("transaction_id", "T1"),
        ("entity_lei", "5493001KJTIIGC8Y1R12"),
        ("submitting_lei", "5493001KJTIIGC8Y1R12"),
        ("investment_firm", "true"),
        ("buyer_id", "5493001KJTIIGC8Y1R12"),
        ("seller_id", "INTC"),
        ("transmission", "false"),
        ("trading_datetime", "2024-03-01T10:00:00+01:00"),
        ("trading_capacity", "DEAL"),
        ("quantity", "100"),
        ("price", "-12.5"),
        ("price_currency", "EUR"),
        ("venue", "XLON"),
        ("instrument_id", "GB0002374006"),
        ("executing_person", "algorithm:ALGO1"),
        ("securities_financing", "false"),
    ] {
        statute
            .effect
            .parameters
            .insert(name.to_string(), value.to_string());
    }
    statute
}

#[test]
fn an_auth_016_report_is_written_from_stated_values_only() -> TestResult {
    let exporter = crate::mifid2::MiFID2Exporter::new();
    let statute = auth016_statute();
    let mut cancel = statute.clone();
    cancel
        .effect
        .parameters
        .insert("report_status".to_string(), "cancel".to_string());
    let (output, _) = exporter.export_auth016(&[statute.clone(), cancel])?;
    for part in [
        "xmlns=\"urn:iso:std:iso:20022:tech:xsd:DRAFT15auth.016.001.01\"",
        "<TradDt>2024-03-01T09:00:00Z</TradDt>",
        "<Amt Ccy=\"EUR\">12.5</Amt><Sgn>false</Sgn>",
        "<Sellr><AcctOwnr><Id><Intl>INTC</Intl></Id></AcctOwnr></Sellr>",
        "<Tx><Cxl><TxId>T1</TxId>",
    ] {
        assert!(output.contains(part), "{part}\n{output}");
    }
    // Kept for validation against the XSD of ESMA, which is not vendored.
    if let Some(directory) = option_env!("LEGALIS_AUTH016_OUT") {
        std::fs::write(directory, &output)?;
    }
    for name in statute.effect.parameters.keys() {
        let mut lacking = statute.clone();
        lacking.effect.parameters.remove(name);
        let error = exporter.export_auth016(&[lacking]);
        assert!(
            error.is_err_and(|e| e.missing_field_name().is_some()),
            "{name}"
        );
    }
    Ok(())
}

#[cfg(feature = "llm")]
#[tokio::test]
async fn a_legalis_llm_provider_serves_as_the_model() -> TestResult {
    let provider = legalis_llm::MockProvider::new().with_response("Which of these formats", "L4");
    let model = crate::ai_converter::ProviderModel(provider);
    let found = AIFormatDetector::new()
        .detect_with_model(
            "RULE adult WHEN age >= 18 THEN Person MAY vote",
            Some(&model),
        )
        .await?;
    assert_eq!(found.format, LegalFormat::L4);
    Ok(())
}
