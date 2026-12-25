use super::*;
use legalis_core::{
    ComparisonOp, Condition, Effect, EffectType, StatuteException, TemporalValidity,
};
use proptest::prelude::*;

fn full_entry() -> StatuteEntry {
    let condition = Condition::income(ComparisonOp::LessThan, 50_000)
        .and(Condition::age(ComparisonOp::GreaterOrEqual, 18));
    let mut statute = Statute::new(
        "tax/2025 §1",
        "Relief <for> \"low\" incomes & more",
        Effect::new(EffectType::Grant, "a credit").with_parameter("amount", "1000"),
    )
    .with_precondition(condition);
    statute.exceptions = vec![StatuteException::new(
        "ex1",
        "not for minors",
        Condition::age(ComparisonOp::LessThan, 18),
    )];
    statute.discretion_logic = Some("officer may\r\nwaive\u{1}".into());
    statute.temporal_validity = TemporalValidity::new();
    statute.temporal_validity.effective_date = chrono::NaiveDate::from_ymd_opt(2025, 4, 1);
    let mut entry = StatuteEntry::new(statute, "JP");
    entry.tags = vec!["tax".into()];
    entry.references = vec!["other".into()];
    entry.status = StatuteStatus::Active;
    entry.metadata.insert("language".into(), "jpn".into());
    entry.metadata.insert("note".into(), "\u{FFFF}".into());
    entry
}

#[test]
fn the_document_reads_as_law_and_restores_the_entry() {
    let entry = full_entry();
    let xml = write(&entry).expect("write");
    assert!(xml.contains(AKN_NAMESPACE));
    assert!(xml.contains("<FRBRlanguage language=\"jpn\"/>"));
    assert!(xml.contains("/akn/jp/act/tax%2F2025%20%C2%A71"));
    assert!(xml.contains("<heading>Conditions</heading>"));
    assert!(!xml.contains("Statute {"));

    let back = read(&xml, "JP").expect("read");
    assert_eq!(back.statute.id, entry.statute.id);
    assert_eq!(back.statute.title, entry.statute.title);
    assert_eq!(back.statute.preconditions, entry.statute.preconditions);
    assert_eq!(back.statute.exceptions.len(), 1);
    assert_eq!(
        back.statute.effect.parameters,
        entry.statute.effect.parameters
    );
    assert_eq!(
        back.statute.discretion_logic,
        entry.statute.discretion_logic
    );
    assert_eq!(back.tags, entry.tags);
    assert_eq!(back.references, entry.references);
    assert_eq!(back.status, entry.status);
    assert_eq!(back.metadata, entry.metadata);
}

#[test]
fn text_edited_without_the_carried_entry_is_refused() {
    let xml = write(&full_entry()).expect("write");
    for (from, to) in [
        ("<p>Grant: a credit</p>", "<p>Grant: a debt</p>"),
        ("<docTitle>Relief", "<docTitle>Burden"),
        (
            "<heading>Exceptions</heading>",
            "<heading>Extensions</heading>",
        ),
        (
            "<FRBRuri value=\"/akn/jp/act/tax",
            "<FRBRuri value=\"/akn/jp/act/other",
        ),
    ] {
        assert!(xml.contains(from), "{from}");
        let err = read(&xml.replacen(from, to, 1), "JP").expect_err(to);
        assert!(err.contains("differs"), "{err}");
    }
}

#[test]
fn a_document_of_another_producer_is_text() {
    let xml = format!(
        "<akomaNtoso xmlns=\"{AKN_NAMESPACE}\"><act><meta><identification><FRBRWork>\
         <FRBRuri value=\"/akn/uk/act/2010/15\"/><FRBRcountry value=\"gb\"/></FRBRWork></identification></meta>\
         <preface><p><docTitle>Equality Act</docTitle></p></preface>\
         <body><section><content><p>No person shall discriminate.</p></content></section></body></act></akomaNtoso>"
    );
    let entry = read(&xml, "UK").expect("read");
    assert_eq!(entry.statute.effect.effect_type, EffectType::Custom);
    assert_eq!(
        entry.statute.effect.description,
        "No person shall discriminate."
    );
    assert!(entry.statute.preconditions.is_empty());
    assert_eq!(
        entry.statute.discretion_logic.as_deref(),
        Some(crate::government_import::NOT_FORMALISED)
    );
}

#[test]
fn broken_documents_are_errors() {
    assert!(read("<akomaNtoso/>", "US").is_err());
    assert!(read("<!DOCTYPE a [<!ENTITY x \"y\">]><akomaNtoso/>", "US").is_err());
    let xml = write(&full_entry()).expect("write");
    assert!(
        read(
            &xml.replace("&quot;format&quot;:1", "&quot;format&quot;:9"),
            "US"
        )
        .is_err()
    );
    let mut entry = full_entry();
    entry.jurisdiction.clear();
    assert!(write(&entry).is_err());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn mutated_documents_never_panic(at in any::<prop::sample::Index>(), cut in 0usize..40, insert in "\\PC{0,8}") {
        let xml = write(&full_entry()).expect("write");
        let mut start = at.index(xml.len());
        while !xml.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = (start + cut).min(xml.len());
        while !xml.is_char_boundary(end) {
            end += 1;
        }
        let mutated = format!("{}{insert}{}", &xml[..start], &xml[end..]);
        let _ = read(&mutated, "US");
    }
}
