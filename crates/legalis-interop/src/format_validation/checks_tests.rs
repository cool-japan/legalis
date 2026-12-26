use super::*;
use crate::LegalConverter;
use legalis_core::{ComparisonOp, Condition, Effect, EffectType};
use proptest::prelude::*;
use std::sync::LazyLock;

fn statute(id: &str, conditions: Vec<Condition>) -> Statute {
    let mut statute = Statute::new(id, id, Effect::new(EffectType::Grant, "aid"));
    statute.preconditions = conditions;
    statute
}

fn codes(issues: &[ValidationIssue]) -> Vec<&str> {
    issues.iter().map(|i| i.code.as_str()).collect()
}

fn of(source: &str, format: LegalFormat) -> ValidationReport {
    FormatValidator::new().validate(source, format)
}

/// Two statutes in every format this crate writes.
static DOCUMENTS: LazyLock<Vec<(LegalFormat, String)>> = LazyLock::new(|| {
    let mut converter = LegalConverter::new();
    let statutes = [
        statute(
            "adult",
            vec![Condition::age(ComparisonOp::GreaterOrEqual, 18)],
        ),
        statute(
            "poor",
            vec![Condition::income(ComparisonOp::LessThan, 5000)],
        ),
    ];
    let formats = converter.supported_exports();
    let export = |format| {
        let statutes = statutes
            .clone()
            .map(|s| crate::probe::for_format(&s, format));
        Some((format, converter.export(&statutes, format).ok()?.0))
    };
    formats.into_iter().filter_map(export).collect()
});

/// What the crate writes is valid, so the tables of names are right.
#[test]
fn every_format_this_crate_writes_is_valid() {
    assert!(DOCUMENTS.len() >= 48, "{}", DOCUMENTS.len());
    for (format, text) in DOCUMENTS.iter() {
        let report = of(text, *format);
        assert!(report.is_valid(), "{}\n{text}", report.format());
        let known = |code: &str| report.issues.iter().any(|i| i.code == code);
        assert!(!known("XML004") && !known("FMT001"), "{}", report.format());
    }
}

/// The document of one format is none of another one.
#[test]
fn the_document_of_another_format_is_refused() {
    let xml = |format: &LegalFormat| {
        matches!(
            format,
            LegalFormat::AkomaNtoso | LegalFormat::LKIF | LegalFormat::RuleML | LegalFormat::Formex
        )
    };
    for (_, text) in DOCUMENTS.iter().filter(|(f, _)| !xml(f)) {
        for format in [
            LegalFormat::AkomaNtoso,
            LegalFormat::LKIF,
            LegalFormat::RuleML,
        ] {
            if text.contains("<legalDoc") {
                continue;
            }
            assert!(!of(text, format).is_valid(), "{format:?}: {text}");
        }
    }
}

#[test]
fn the_place_of_an_error_is_named() {
    let report = of("<lkif>\n  <a><b></a>\n</lkif>", LegalFormat::LKIF);
    let issue = &report.issues[0];
    assert_eq!(issue.code, "XML002");
    let place = issue.location.as_deref().unwrap_or_default();
    if cfg!(feature = "schema") {
        assert!(place.starts_with("line 2"), "{issue:?}");
    }
    let report = of("{\n\"a\": }", LegalFormat::Basel3);
    assert_eq!(
        report.issues[0].location.as_deref(),
        Some("line 2, column 6")
    );
    let report = of("[]", LegalFormat::Basel3);
    assert_eq!(report.issues[0].code, "JSON002");
}

#[cfg(feature = "schema")]
#[test]
fn another_namespace_is_a_warning() {
    let source = |ns: &str| format!("<lkif{ns}><theory><rule id=\"r\"/></theory></lkif>");
    let foreign = of(&source(" xmlns=\"urn:x\""), LegalFormat::LKIF);
    assert!(codes(&foreign.issues).contains(&"XML004"));
    let own = " xmlns=\"http://www.estrellaproject.org/lkif\"";
    assert!(!codes(&of(&source(own), LegalFormat::LKIF).issues).contains(&"XML004"));
}

#[cfg(feature = "schema")]
#[test]
fn a_registered_schema_is_enforced() {
    let schema = |schema_type, content: &str| Schema {
        schema_type,
        content: content.to_string(),
        version: "1".to_string(),
    };
    let act = |year: &str| {
        format!(
            "<akomaNtoso xmlns=\"http://docs.oasis-open.org/legaldocml/ns/akn/3.0\">\
             <act year=\"{year}\"/></akomaNtoso>"
        )
    };
    let without = of(&act("x"), LegalFormat::AkomaNtoso);
    assert!(codes(&without.issues).contains(&"SCH003"));

    let mut validator = FormatValidator::new();
    validator.register_schema(
        LegalFormat::AkomaNtoso,
        schema(
            SchemaType::Xsd,
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                targetNamespace="http://docs.oasis-open.org/legaldocml/ns/akn/3.0"
                elementFormDefault="qualified">
              <xs:include schemaLocation="types.xsd"/>
              <xs:element name="akomaNtoso"><xs:complexType><xs:sequence>
                <xs:element name="act"><xs:complexType>
                  <xs:attribute name="year" type="xs:gYear"/></xs:complexType></xs:element>
              </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
        ),
    );
    // A schema that cannot be used does not make a document valid.
    let report = validator.validate(&act("2026"), LegalFormat::AkomaNtoso);
    assert!(codes(&report.issues).contains(&"SCH002") && !report.is_valid());
    validator.add_schema_document(
        "types.xsd",
        "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"/>",
    );
    let issues = |year| {
        validator
            .validate(&act(year), LegalFormat::AkomaNtoso)
            .issues
    };
    let good = issues("2026");
    assert!(
        !codes(&good).iter().any(|c| c.starts_with("SCH")),
        "{good:?}"
    );
    let bad = issues("soon");
    assert!(codes(&bad).contains(&"SCH001"), "{bad:?}");

    validator.register_schema(
        LegalFormat::CommonForm,
        schema(
            SchemaType::JsonSchema,
            r#"{"type": "object", "properties": {"content": {"minItems": 1}}}"#,
        ),
    );
    let report = validator.validate(r#"{"content": []}"#, LegalFormat::CommonForm);
    assert!(
        codes(&report.issues).contains(&"SCH001"),
        "{}",
        report.format()
    );
}

#[test]
fn what_was_not_checked_is_said() {
    let report = of("STATUTE x {}", LegalFormat::Legalis);
    assert_eq!(codes(&report.issues), ["FMT003"]);
    assert!(report.has_warnings());
    // A condition in words is not refuted by the checker.
    let custom = statute("c", vec![Condition::custom("the judge agrees")]);
    let issues = SemanticValidator::new().validate_statutes(&[custom]);
    assert!(
        issues
            .iter()
            .all(|i| i.severity != ValidationSeverity::Error)
    );
}

#[test]
fn statutes_are_examined() {
    let check = |statute: Statute| SemanticValidator::new().validate_statutes(&[statute]);
    let codes_of = |s: Statute| {
        let codes: Vec<String> = check(s).into_iter().map(|i| i.code).collect();
        codes
    };
    assert_eq!(codes_of(statute("ok", vec![])), [] as [&str; 0]);
    assert_eq!(codes_of(statute("", vec![])), ["SEM001", "SEM002"]);
    let mut long = statute("s", vec![]);
    long.title = "é".repeat(200);
    assert!(codes_of(long.clone()).is_empty());
    long.title.push('é');
    assert_eq!(codes_of(long), ["SEM003"]);

    let over = |age| Condition::age(ComparisonOp::GreaterOrEqual, age);
    let under = |age| Condition::age(ComparisonOp::LessThan, age);
    assert_eq!(
        codes_of(statute("s", vec![over(65), under(18)])),
        ["SEM007"]
    );
    assert!(codes_of(statute("s", vec![over(18), under(65)])).is_empty());
    // An exception for everybody.
    let mut excepted = statute("s", vec![over(18)]);
    excepted.exceptions = vec![legalis_core::StatuteException::new("e", "adults", over(16))];
    assert_eq!(codes_of(excepted), ["SEM007"]);
    // The law ends before it begins.
    let mut ended = statute("s", vec![]);
    let day = |y| chrono::NaiveDate::from_ymd_opt(y, 1, 1);
    ended.temporal_validity.effective_date = day(2026);
    ended.temporal_validity.expiry_date = day(2025);
    assert_eq!(codes_of(ended), ["SEM006", "SEM007"]);
    // Deeper than any evaluator goes.
    let mut deep = over(18);
    for _ in 0..5000 {
        deep = Condition::Not(Box::new(deep));
    }
    assert_eq!(codes_of(statute("s", vec![deep.clone()])), ["SEM006"]);
    let mut excepted = statute("s", vec![]);
    excepted.exceptions = vec![legalis_core::StatuteException::new("e", "e", deep)];
    assert_eq!(codes_of(excepted), ["SEM006"]);
    let twice = Condition::Not(Box::new(Condition::Not(Box::new(over(18)))));
    assert_eq!(codes_of(statute("s", vec![twice])), ["SEM011"]);
}

#[test]
fn an_issue_is_reported_once() {
    let source = "RULE \"aid\" WHEN AGE >= 65 AND AGE < 18 THEN Person MAY claim aid\n";
    let read = LegalConverter::new().import(source, LegalFormat::L4);
    let (statutes, _) = read.expect("a rule");
    let validator = FormatValidator::new();
    let count =
        |report: &ValidationReport| report.issues.iter().filter(|i| i.code == "SEM007").count();
    let report = validator.validate_with_statutes(source, LegalFormat::L4, &statutes);
    assert_eq!(count(&report), 1, "{}", report.format());
    // Another statute with the same defect is another issue.
    let mut other = statutes.clone();
    other[0].id = "other".to_string();
    let report = validator.validate_with_statutes(source, LegalFormat::L4, &other);
    assert_eq!(count(&report), 2);
}

#[test]
fn versions_are_compared_by_what_they_say() {
    let over = |age| Condition::age(ComparisonOp::GreaterOrEqual, age);
    let flag = Condition::has_attribute("resident");
    let before = [statute("a", vec![over(18), flag.clone()])];
    let compare = |after: Statute| {
        let issues = ConsistencyChecker::new(before.to_vec()).check_consistency(&[after]);
        let codes: Vec<String> = issues.into_iter().map(|i| i.code).collect();
        codes
    };
    assert!(compare(statute("a", vec![flag.clone(), over(18)])).is_empty());
    assert_eq!(compare(statute("a", vec![over(18)])), ["CONS004"]);
    assert_eq!(
        compare(statute("a", vec![over(21), flag.clone()])),
        ["CONS004"]
    );
    let mut renamed = statute("a", vec![over(18), flag]);
    renamed.title = "Another".to_string();
    assert_eq!(compare(renamed), ["CONS005"]);
}

#[test]
fn a_deep_document_is_an_error_and_no_overflow() {
    let deep = format!("{}{}", "<lkif>".repeat(100_000), "</lkif>".repeat(100_000));
    assert!(!of(&deep, LegalFormat::LKIF).is_valid());
    let deep = "[".repeat(100_000);
    assert!(!of(&deep, LegalFormat::FinReg).is_valid());
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 1000,
        failure_persistence: None,
        rng_seed: proptest::test_runner::RngSeed::Fixed(13),
        ..ProptestConfig::default()
    })]

    /// Changed documents never panic, and a changed tag is found.
    #[test]
    fn changed_documents(
        pick in any::<prop::sample::Index>(),
        at in any::<prop::sample::Index>(),
        length in 0usize..10,
        piece in prop_oneof![
            Just(String::new()),
            Just("&x;".to_string()),
            Just("<!DOCTYPE a [<!ENTITY b \"&b;\">]>".to_string()),
            "\\PC{0,5}",
        ],
    ) {
        let (format, source) = pick.get(&DOCUMENTS);
        let mut text: Vec<char> = source.chars().collect();
        let at = at.index(text.len() + 1);
        let end = (at + length).min(text.len());
        text.splice(at..end, piece.chars());
        let text: String = text.into_iter().collect();
        let _ = of(&text, *format);
        if let structure::Syntax::Xml(_) = structure::syntax_of(source, *format) {
            // The last tag is cut.
            let cut = source.trim_end().trim_end_matches('>');
            prop_assert!(!of(cut, *format).is_valid());
        }
    }
}

/// Defects of importers that the checks found: an agreement was for somebody
/// who is every party at once, and several templates were not read back.
#[test]
fn what_importers_read_can_apply() {
    let (_, stipula) = DOCUMENTS
        .iter()
        .find(|(f, _)| *f == LegalFormat::Stipula)
        .expect("stipula");
    assert!(stipula.contains("(PartyA, PartyB)"));
    let read = |text: &str, format| {
        LegalConverter::new()
            .import(text, format)
            .expect("import")
            .0
    };
    let agreements = read(stipula, LegalFormat::Stipula);
    let mut context = legalis_core::AttributeBasedContext::new(HashMap::new());
    context
        .attributes
        .insert("party".to_string(), "PartyB".to_string());
    context
        .attributes
        .insert("age".to_string(), "30".to_string());
    assert_eq!(
        agreements[0].preconditions[0]
            .evaluate_simple(&context)
            .ok(),
        Some(true)
    );
    let (_, clauses) = DOCUMENTS
        .iter()
        .find(|(f, _)| *f == LegalFormat::ClauseIo)
        .expect("clause.io");
    assert_eq!(read(clauses, LegalFormat::ClauseIo).len(), 2);
}

/// The number of parties is the choice of the document.
#[test]
fn an_agreement_of_very_many_parties_can_be_evaluated() {
    let parties: Vec<String> = (0..100_000).map(|i| format!("P{i}")).collect();
    let source = format!("agreement A({}) {{\n}}", parties.join(", "));
    let (statutes, _) = LegalConverter::new()
        .import(&source, LegalFormat::Stipula)
        .expect("agreement");
    let condition = &statutes[0].preconditions[0];
    assert!(condition.check_nesting().is_ok());
    let evaluate = |party: &str| {
        let party = HashMap::from([("party".to_string(), party.to_string())]);
        condition
            .evaluate_simple(&legalis_core::AttributeBasedContext::new(party))
            .ok()
    };
    assert_eq!(evaluate("P99999"), Some(true));
    assert_eq!(evaluate("Q"), Some(false));
}

/// Entities that multiply: ten to the tenth copies, and one in itself.
#[test]
fn entities_do_not_multiply() {
    let mut declared = "<!ENTITY e0 \"lol\">".to_string();
    for i in 1..=10 {
        let copies = format!("&e{};", i - 1).repeat(10);
        declared.push_str(&format!("<!ENTITY e{i} \"{copies}\">"));
    }
    let bomb = format!("<!DOCTYPE lkif [{declared}]><lkif>&e10;</lkif>");
    let attribute = format!("<!DOCTYPE lkif [{declared}]><lkif a=\"&e10;\"/>");
    let circle = "<!DOCTYPE lkif [<!ENTITY a \"&a;\">]><lkif>&a;</lkif>".to_string();
    for source in [bomb, attribute, circle] {
        let issues = SchemaValidator::new(LegalFormat::LKIF).validate(&source, LegalFormat::LKIF);
        assert_eq!(codes(&issues), ["XML002"]);
        assert!(
            issues[0].message.len() < 1000,
            "{}",
            issues[0].message.len()
        );
        assert!(!of(&source, LegalFormat::LKIF).is_valid());
    }
}
