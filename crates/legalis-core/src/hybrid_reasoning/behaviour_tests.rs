use super::reason::{facts_text, hypothesis_text, premise_text};
use super::*;
use crate::neural_entailment::{EntailmentLabel, EntailmentPrediction, NeuralBackend, NeuralError};
use crate::{AttributeBasedContext, ComparisonOp, Condition, Effect, LegalResult, Statute};
use std::collections::HashMap;
use std::sync::Mutex;

struct Mock {
    entails: f64,
    contradicts: f64,
    neutral: f64,
    seen: Mutex<Vec<(String, String)>>,
    ready: bool,
}

impl Mock {
    fn new(entails: f64, contradicts: f64, neutral: f64) -> Self {
        Self {
            entails,
            contradicts,
            neutral,
            seen: Mutex::new(Vec::new()),
            ready: true,
        }
    }
    fn calls(&self) -> usize {
        self.seen.lock().map(|s| s.len()).unwrap_or(0)
    }
}

impl NeuralBackend for Mock {
    fn predict_entailment(
        &self,
        premise: &str,
        hypothesis: &str,
    ) -> Result<EntailmentPrediction, NeuralError> {
        if let Ok(mut seen) = self.seen.lock() {
            seen.push((premise.to_string(), hypothesis.to_string()));
        }
        let mut probabilities = HashMap::new();
        probabilities.insert(EntailmentLabel::Entails, self.entails);
        probabilities.insert(EntailmentLabel::Contradicts, self.contradicts);
        probabilities.insert(EntailmentLabel::Neutral, self.neutral);
        let (label, confidence) = [
            (EntailmentLabel::Entails, self.entails),
            (EntailmentLabel::Contradicts, self.contradicts),
            (EntailmentLabel::Neutral, self.neutral),
        ]
        .into_iter()
        .fold((EntailmentLabel::Entails, f64::MIN), |best, c| {
            if c.1 > best.1 { c } else { best }
        });
        Ok(EntailmentPrediction {
            label,
            confidence,
            probabilities,
        })
    }
    fn batch_predict(
        &self,
        _: &[(String, String)],
    ) -> Result<Vec<EntailmentPrediction>, NeuralError> {
        Err(NeuralError::InferenceError("unused".into()))
    }
    fn embed_text(&self, _: &str) -> Result<Vec<f32>, NeuralError> {
        Err(NeuralError::EmbeddingError("unused".into()))
    }
    fn backend_name(&self) -> &str {
        "mock"
    }
    fn is_ready(&self) -> bool {
        self.ready
    }
}

fn adult_statute() -> Statute {
    Statute::new("vote", "Voting Rights", Effect::grant("vote"))
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
}

fn ctx(pairs: &[(&str, &str)]) -> AttributeBasedContext {
    AttributeBasedContext::new(
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect(),
    )
}

#[test]
fn symbolic_first_does_not_consult_the_model_when_logic_decides() {
    let mock = Mock::new(0.0, 1.0, 0.0);
    let mut r = HybridReasoner::new().with_strategy(ReasoningStrategy::SymbolicFirst);
    let out = r
        .reason(&adult_statute(), &ctx(&[("age", "30")]), Some(&mock))
        .unwrap();
    assert!(out.value);
    assert_eq!(out.confidence, 1.0);
    assert_eq!(out.neural_confidence, None);
    assert!(matches!(
        out.symbolic_result,
        Some(LegalResult::Deterministic(true))
    ));
    assert_eq!(mock.calls(), 0);
    // Without any backend it still answers.
    let out = r
        .reason(&adult_statute(), &ctx(&[("age", "10")]), None)
        .unwrap();
    assert!(!out.value);
    assert_eq!(r.stats().symbolic_count, 2);
}

#[test]
fn symbolic_first_falls_back_to_the_model_for_missing_facts() {
    let mock = Mock::new(0.9, 0.05, 0.05);
    let mut r = HybridReasoner::new().with_strategy(ReasoningStrategy::SymbolicFirst);
    let facts = ctx(&[("citizen", "yes")]);
    let out = r.reason(&adult_statute(), &facts, Some(&mock)).unwrap();
    assert!(out.value);
    assert_eq!(out.confidence, 0.9);
    assert_eq!(out.neural_confidence, Some(0.9));
    assert!(out.symbolic_result.is_none());
    assert_eq!(r.stats().neural_count, 1);
    // No backend: a typed error, not a guess.
    assert!(matches!(
        r.reason(&adult_statute(), &facts, None),
        Err(HybridError::NeuralRequired { .. })
    ));
    let mut unready = Mock::new(1.0, 0.0, 0.0);
    unready.ready = false;
    assert!(matches!(
        r.reason(&adult_statute(), &facts, Some(&unready)),
        Err(HybridError::NeuralRequired { .. })
    ));
    // A neutral model decides nothing.
    let neutral = Mock::new(0.1, 0.1, 0.8);
    assert!(matches!(
        r.reason(&adult_statute(), &facts, Some(&neutral)),
        Err(HybridError::Undecided { .. })
    ));
    assert_eq!(r.stats().neural_count, 1);
}

#[test]
fn the_model_sees_the_statute_and_the_facts() {
    let mock = Mock::new(0.9, 0.05, 0.05);
    let statute = adult_statute();
    let facts = ctx(&[("citizen", "yes"), ("a", "1")]);
    let mut r = HybridReasoner::new().with_strategy(ReasoningStrategy::NeuralFirst);
    r.reason(&statute, &facts, Some(&mock)).unwrap();
    let seen = mock.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0, premise_text(&statute, &facts));
    assert!(seen[0].0.contains("Voting Rights"));
    assert!(seen[0].0.ends_with("Facts: a is 1; citizen is yes"));
    assert_eq!(seen[0].1, "Voting Rights applies to this entity.");
    assert_eq!(hypothesis_text(&statute), seen[0].1);
    assert_eq!(facts_text(&facts), "a is 1; citizen is yes");
}

#[test]
fn neural_first_is_overruled_by_a_decided_symbolic_side() {
    let mut r = HybridReasoner::new().with_strategy(ReasoningStrategy::NeuralFirst);
    let model_says_yes = Mock::new(0.9, 0.05, 0.05);
    // Agreement keeps the neural confidence.
    let out = r
        .reason(
            &adult_statute(),
            &ctx(&[("age", "30")]),
            Some(&model_says_yes),
        )
        .unwrap();
    assert!(out.value);
    assert_eq!(out.confidence, 0.9);
    // Disagreement: the rule wins.
    let out = r
        .reason(
            &adult_statute(),
            &ctx(&[("age", "10")]),
            Some(&model_says_yes),
        )
        .unwrap();
    assert!(!out.value);
    assert_eq!(out.confidence, 1.0);
    assert_eq!(out.neural_confidence, Some(0.9));
    assert_eq!((r.stats().agreements, r.stats().disagreements), (1, 1));
    assert!((r.stats().agreement_rate() - 0.5).abs() < 1e-12);
    // A neutral model defers to the rule.
    let neutral = Mock::new(0.1, 0.1, 0.8);
    assert!(
        r.reason(&adult_statute(), &ctx(&[("age", "30")]), Some(&neutral))
            .unwrap()
            .value
    );
    // Without a backend the strategy cannot run.
    assert!(matches!(
        r.reason(&adult_statute(), &ctx(&[("age", "30")]), None),
        Err(HybridError::NeuralRequired { .. })
    ));
}

#[test]
fn ensemble_is_the_weighted_vote() {
    let facts = ctx(&[("age", "30")]); // symbolic: +1
    let mock = Mock::new(0.2, 0.7, 0.1); // neural: 0.2 - 0.7 = -0.5
    let mut even = HybridReasoner::new();
    let out = even.reason(&adult_statute(), &facts, Some(&mock)).unwrap();
    // (0.5 * 1 + 0.5 * -0.5) / 1 = 0.25
    assert!(out.value);
    assert!((out.confidence - 0.25).abs() < 1e-12);
    assert_eq!(even.stats().ensemble_count, 1);
    assert_eq!(even.stats().disagreements, 1);

    let mut model_heavy = HybridReasoner::new().try_with_weights(0.25, 0.75).unwrap();
    let out = model_heavy
        .reason(&adult_statute(), &facts, Some(&mock))
        .unwrap();
    // 0.25 * 1 + 0.75 * -0.5 = -0.125
    assert!(!out.value);
    assert!((out.confidence - 0.125).abs() < 1e-12);

    // Symbolic abstains: only the neural vote counts.
    let out = even
        .reason(&adult_statute(), &ctx(&[]), Some(&mock))
        .unwrap();
    assert!(!out.value);
    assert!((out.confidence - 0.5).abs() < 1e-12);

    // A tie is undecided.
    let against = Mock::new(0.0, 1.0, 0.0);
    assert!(matches!(
        even.reason(&adult_statute(), &facts, Some(&against)),
        Err(HybridError::Undecided { .. })
    ));
    assert!(matches!(
        even.reason(&adult_statute(), &facts, None),
        Err(HybridError::NeuralRequired { .. })
    ));
}

#[test]
fn adaptive_leaves_discretion_to_the_model() {
    let mut statute = adult_statute();
    statute.discretion_logic = Some("just cause".to_string());
    let mut r = HybridReasoner::new().with_strategy(ReasoningStrategy::Adaptive);
    let mock = Mock::new(0.8, 0.1, 0.1);
    // Conditions fail: settled symbolically, the model is not asked.
    let out = r
        .reason(&statute, &ctx(&[("age", "10")]), Some(&mock))
        .unwrap();
    assert!(!out.value);
    assert_eq!(mock.calls(), 0);
    // Conditions hold: discretion remains and the model answers.
    let out = r
        .reason(&statute, &ctx(&[("age", "30")]), Some(&mock))
        .unwrap();
    assert!(out.value);
    assert_eq!(out.confidence, 0.8);
    assert!(matches!(
        out.symbolic_result,
        Some(LegalResult::JudicialDiscretion { ref issue, .. }) if issue == "just cause"
    ));
    assert!(matches!(
        r.reason(&statute, &ctx(&[("age", "30")]), None),
        Err(HybridError::NeuralRequired { .. })
    ));
    // A plain statute is decided symbolically.
    let out = r
        .reason(&adult_statute(), &ctx(&[("age", "30")]), None)
        .unwrap();
    assert!(out.value);
    assert_eq!(out.strategy_used, ReasoningStrategy::Adaptive);
}

#[test]
fn weights_are_validated() {
    for (s, n) in [
        (0.5, 0.6),
        (-0.5, 1.5),
        (f64::NAN, 0.5),
        (1.0, f64::INFINITY),
    ] {
        assert!(matches!(
            HybridReasoner::new().try_with_weights(s, n),
            Err(HybridError::InvalidWeights { .. })
        ));
    }
    assert!(HybridReasoner::new().try_with_weights(1.0, 0.0).is_ok());
    #[allow(deprecated)]
    let kept = HybridReasoner::new().with_weights(0.9, 0.9);
    assert_eq!(kept.symbolic_weight, 0.5);
}
