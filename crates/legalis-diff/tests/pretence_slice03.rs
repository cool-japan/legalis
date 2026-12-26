//! What `quantum`, `integration` and `export` pretended in 0.1.6, seen through
//! the entry points that existed then. Every test here failed on that code.
#![allow(deprecated)]

use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
use legalis_diff::export::{
    PdfConfig, generate_latex_redline, generate_pdf_content, generate_word_track_changes,
};
use legalis_diff::integration::{
    CiCdTrigger, DiffApi, Platform, PullRequestIntegration, TriggerCondition,
};
use legalis_diff::quantum::{
    QuantumBatchSimilarity, QuantumFingerprint, QuantumSimilarityConfig, quantum_random_sample,
    quantum_similarity,
};
use legalis_diff::{StatuteDiff, diff};
use std::collections::BTreeSet;

fn statute(id: &str, title: &str) -> Statute {
    Statute::new(id, title, Effect::new(EffectType::Grant, "Benefit"))
}

const LONG: &str = "Act on the promotion of the housing of senior citizens and of families \
                    with small children in municipalities with a shortage of dwellings";

fn change() -> StatuteDiff {
    let old = statute("law", "Old");
    let mut new =
        statute("law", "New").with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
    new.jurisdiction = Some("JP".to_string());
    diff(&old, &new).unwrap()
}

#[test]
fn a_custom_condition_is_evaluated() {
    let diff = change();
    assert_eq!(diff.changes.len(), 3);
    let fires = |expression: &str| {
        CiCdTrigger::new("t", TriggerCondition::Custom(expression.to_string()))
            .should_trigger(&diff)
    };
    assert!(fires("diff.change_count > 2"));
    assert!(!fires("diff.change_count > 3"));
}

#[test]
fn a_fingerprint_tells_near_from_far() {
    let print = |statute: &Statute| QuantumFingerprint::new(statute, 256);
    let law = statute("law", LONG);
    let near = statute("law", &LONG.replace("small", "young"));
    let far = Statute::new(
        "x-9",
        "Fishing quota",
        Effect::new(EffectType::Prohibition, "No nets"),
    )
    .with_precondition(Condition::income(ComparisonOp::LessThan, 7));
    assert_eq!(print(&law).fidelity(&print(&law)), 1.0);
    assert!(print(&law).fidelity(&print(&near)) > 0.7);
    assert!(print(&law).fidelity(&print(&far)) < 0.3);
}

#[test]
fn only_equal_statutes_have_similarity_one() {
    let config = QuantumSimilarityConfig::default();
    let law = statute("law", LONG);
    assert_eq!(quantum_similarity(&law, &law.clone(), &config), 1.0);
    for i in 0..50 {
        let other = statute("law", &format!("{LONG} {i}"));
        let similarity = quantum_similarity(&law, &other, &config);
        assert!((0.8..1.0).contains(&similarity), "{i}: {similarity}");
    }
}

#[test]
fn a_sample_has_the_size_that_was_asked_for() {
    let law = statute("民法", "私権は、公共の福祉に適合しなければならない。");
    let samples = quantum_random_sample(&law, 200);
    assert_eq!(samples.len(), 200);
    assert!(samples.iter().any(|sample| sample.contains('福')));
}

#[test]
fn an_edited_statute_is_compared_again() {
    let mut batch = QuantumBatchSimilarity::new(QuantumSimilarityConfig::default());
    let a = statute("a", LONG);
    let before = batch.similarity_matrix(&[a.clone(), statute("b", LONG)]);
    let after = batch.similarity_matrix(&[a, statute("b", "Fishing quota")]);
    assert!(after[0][1] < before[0][1], "{before:?} {after:?}");
}

#[test]
fn tracked_changes_have_an_id_a_date_and_an_escaped_author() {
    let xml = generate_word_track_changes(&change(), "A \"B\" <c> & d");
    let mut ids = BTreeSet::new();
    let mut revisions = 0;
    let mut reader = quick_xml::Reader::from_str(&xml);
    loop {
        match reader.read_event().unwrap() {
            quick_xml::events::Event::Eof => break,
            quick_xml::events::Event::Start(tag) | quick_xml::events::Event::Empty(tag)
                if matches!(tag.name().as_ref(), b"w:ins" | b"w:del") =>
            {
                revisions += 1;
                let attribute = |name: &str| {
                    let raw = tag.try_get_attribute(name).unwrap().expect(name).value;
                    String::from_utf8(raw.into_owned()).unwrap()
                };
                ids.insert(attribute("w:id"));
                assert_eq!(attribute("w:author"), "A &quot;B&quot; &lt;c&gt; &amp; d");
                chrono::DateTime::parse_from_rfc3339(&attribute("w:date")).unwrap();
            }
            _ => {}
        }
    }
    assert!(revisions >= 3);
    assert_eq!(ids.len(), revisions);
}

#[test]
fn text_of_a_statute_is_text_in_every_format() {
    let hostile = diff(
        &statute("a_b", "Old"),
        &statute("a_b", "<script>x</script> \\ @everyone `"),
    )
    .unwrap();
    let html = generate_pdf_content(&hostile, &PdfConfig::default());
    assert!(!html.contains("<script>"), "{html}");

    let latex = generate_latex_redline(&hostile);
    assert!(latex.contains("a\\_b") && latex.contains("\\textbackslash{}"));

    let pull = PullRequestIntegration::new(1, "o/r", Platform::GitHub, "main", "f");
    let comment = pull.generate_comment(&hostile);
    // Inside a code span nothing is markup, and nobody is notified.
    let line = comment.lines().find(|l| l.contains("@everyone")).unwrap();
    assert!(line.contains("`` ") && line.ends_with(" ``"), "{line}");
}

#[test]
fn debug_output_shows_no_api_key() {
    let api = DiffApi::new("https://api.example").with_api_key("hunter2");
    assert!(!format!("{api:?}").contains("hunter2"));
}
