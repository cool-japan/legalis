//! Probes for the slice-03 items, written against the 0.1.6 API: each one
//! states what the code claims to do and fails where it pretends.

use crate::StatuteEntry;
use crate::ai_features::*;
use crate::distributed::*;
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};

fn entry(id: &str, title: &str, effect: &str) -> StatuteEntry {
    StatuteEntry::new(
        Statute::new(id, title, Effect::new(EffectType::Grant, effect)),
        "US",
    )
}

#[test]
fn probe_append_entries_sends_the_entry_at_next_index() {
    let mut node =
        DistributedRegistry::new("n1".into(), vec!["n1".into(), "n2".into()], "dc".into());
    node.raft_state.become_candidate();
    node.raft_state.become_leader(&["n2".to_string()]);
    node.raft_state
        .append_log_entry(ReplicationCommand::DeleteStatute {
            statute_id: "s".into(),
        });
    // next_index for n2 is 1 (log was empty at election), so entry 1 must go.
    let request = node.create_append_entries("n2");
    let Some(request) = request else {
        panic!("leader must produce a request")
    };
    assert_eq!(
        request.entries.len(),
        1,
        "entry 1 dropped by skip(next_index)"
    );
}

#[test]
fn probe_become_leader_needs_a_majority() {
    let mut node = DistributedRegistry::new(
        "n1".into(),
        vec!["n1".into(), "n2".into(), "n3".into()],
        "dc".into(),
    );
    node.start_election();
    #[allow(deprecated)]
    node.become_leader();
    assert!(!node.is_leader(), "one vote of three is not a majority");
}

#[test]
fn probe_default_summary_is_drawn_from_the_statute() {
    let statute = entry("T1", "Income Tax Act", "Grants a deduction for dependants");
    let mut engine = SummarizationEngine::new(AiConfig::default());
    let summary = engine
        .summarize(&statute, SummaryLength::Brief)
        .expect("summary");
    assert!(
        !summary.summary.contains("Brief summary of statute"),
        "template text: {}",
        summary.summary
    );
    assert!(
        (summary.confidence - 0.95).abs() > f32::EPSILON,
        "fixed confidence"
    );
}

#[test]
fn probe_remote_summaries_without_keys_are_errors() {
    let statute = entry("T1", "Income Tax Act", "Grants a deduction");
    for provider in [
        AiProvider::OpenAI {
            api_key: String::new(),
            model: "m".into(),
        },
        AiProvider::Anthropic {
            api_key: String::new(),
            model: "m".into(),
        },
        AiProvider::Cohere {
            api_key: String::new(),
            model: "m".into(),
        },
        AiProvider::Local {
            model_path: "/nonexistent/legalis/model.gguf".into(),
        },
    ] {
        let mut engine = SummarizationEngine::new(AiConfig {
            provider: provider.clone(),
            ..AiConfig::default()
        });
        let result = engine.summarize(&statute, SummaryLength::Brief);
        assert!(result.is_err(), "{provider:?}: canned summary {result:?}");
    }
}

#[test]
fn probe_tags_are_not_keyword_guesses() {
    let statute = entry("T1", "Income Tax Reform Act", "Grants a deduction");
    let classifier = TagClassifier::new(AiConfig::default());
    let tags = classifier.suggest_tags(&statute);
    // Nothing was trained: there is no basis for "taxation".
    assert!(
        !tags.is_ok_and(|tags| tags.iter().any(|t| t.tag == "taxation")),
        "keyword guess presented as classification"
    );
}

#[test]
fn probe_expansion_without_data_expands_nothing() {
    let expander = QueryExpander::new(AiConfig::default());
    let expanded = expander.expand("tax").expect("expand");
    assert!(
        expanded.expanded_terms.is_empty() && expanded.related_concepts.is_empty(),
        "hardcoded expansions: {expanded:?}"
    );
}

#[test]
fn probe_duplicates_compare_the_body() {
    let condition = Condition::Income {
        operator: ComparisonOp::LessThan,
        value: 30_000,
    };
    let mut a = entry("A", "Child Benefit Act", "Pays a monthly child benefit");
    a.statute.preconditions.push(condition.clone());
    let mut b = entry("B", "Family Support Law", "Pays a monthly child benefit");
    b.statute.preconditions.push(condition);
    let detector = DuplicateDetector::new(AiConfig::default());
    let found = detector.compare_statutes(&a, &b).expect("compare");
    assert!(found.is_some(), "same body under another title missed");

    // Same id, different content: not an exact duplicate.
    let c = entry("A", "Child Benefit Act", "Abolishes the child benefit");
    let found = detector.compare_statutes(&a, &c).expect("compare");
    assert!(
        found.is_none_or(|m| m.duplicate_type != DuplicateType::Exact),
        "equal ids reported as identical content"
    );
}

#[test]
fn probe_crdt_merge_converges_on_equal_timestamps() {
    let mut a = CrdtStatuteEntry::new("s".into());
    a.apply_operation(CrdtOperation::UpdateField {
        field: "title".into(),
        value: "A".into(),
        timestamp: 5,
    });
    let mut b = CrdtStatuteEntry::new("s".into());
    b.apply_operation(CrdtOperation::UpdateField {
        field: "title".into(),
        value: "B".into(),
        timestamp: 5,
    });
    let mut ab = a.clone();
    ab.merge(&b);
    let mut ba = b.clone();
    ba.merge(&a);
    assert_eq!(ab.fields, ba.fields, "replicas diverge on a timestamp tie");
}
