//! The reasoning procedure of [`HybridReasoner`].
//!
//! The question answered is whether a statute applies to the entity
//! described by an [`AttributeBasedContext`].
//!
//! * The **symbolic** side is [`crate::applicability::assess`]: it decides
//!   `true` (the statute applies), `false`, or nothing (facts missing). A
//!   statute with a `discretion_logic` is never decided symbolically when
//!   its conditions hold: what remains is discretion.
//! * The **neural** side asks a [`NeuralBackend`] whether the premise (the
//!   statute in words followed by the facts, see [`premise_text`]) entails
//!   the hypothesis `"<title> applies to this entity."`: `Entails` votes
//!   true, `Contradicts` votes false, `Neutral` abstains.
//!
//! How the two are combined is the [`ReasoningStrategy`]. Nothing is
//! invented: a strategy that needs the neural side and has no backend
//! returns [`HybridError::NeuralRequired`], and a question neither side
//! decides returns [`HybridError::Undecided`].

use super::{HybridError, HybridReasoner, HybridResult, ReasoningStrategy};
use crate::applicability::{Applicability, assess};
use crate::explanation::NaturalLanguageExplainer;
use crate::neural_entailment::{EntailmentLabel, EntailmentPrediction, NeuralBackend};
use crate::{AttributeBasedContext, LegalResult, Statute};
use uuid::Uuid;

/// The facts of `context` as text: `key is value` for every attribute, in
/// key order, separated by `"; "`.
#[must_use]
pub fn facts_text(context: &AttributeBasedContext) -> String {
    let mut pairs: Vec<(&String, &String)> = context.attributes.iter().collect();
    pairs.sort();
    pairs
        .iter()
        .map(|(k, v)| format!("{k} is {v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// The premise sent to the neural side: the statute explained in words
/// ([`NaturalLanguageExplainer::explain_statute`]) and the facts.
#[must_use]
pub fn premise_text(statute: &Statute, context: &AttributeBasedContext) -> String {
    format!(
        "{}\nFacts: {}",
        NaturalLanguageExplainer::new()
            .explain_statute(statute)
            .text,
        facts_text(context)
    )
}

/// The hypothesis sent to the neural side.
#[must_use]
pub fn hypothesis_text(statute: &Statute) -> String {
    format!("{} applies to this entity.", statute.title)
}

/// A decision of one side: the value, or `None` when it abstains.
fn symbolic_vote(
    statute: &Statute,
    context: &AttributeBasedContext,
) -> (Option<bool>, Applicability) {
    let verdict = assess(statute, context);
    let vote = match &verdict {
        Applicability::Applies if statute.discretion_logic.is_none() => Some(true),
        Applicability::Applies => None,
        Applicability::DoesNotApply(_) => Some(false),
        Applicability::Undetermined(_) => None,
    };
    (vote, verdict)
}

fn neural_vote(prediction: &EntailmentPrediction) -> Option<bool> {
    match prediction.label {
        EntailmentLabel::Entails => Some(true),
        EntailmentLabel::Contradicts => Some(false),
        EntailmentLabel::Neutral => None,
    }
}

fn symbolic_result(
    statute: &Statute,
    verdict: &Applicability,
    vote: Option<bool>,
    premise: &str,
) -> Option<LegalResult<bool>> {
    if let Some(value) = vote {
        return Some(LegalResult::Deterministic(value));
    }
    match (verdict, &statute.discretion_logic) {
        (Applicability::Applies, Some(issue)) => {
            let digest = legalis_crypto::hash::sha256(premise.as_bytes());
            let mut bytes = [0u8; 16];
            bytes.copy_from_slice(&digest.as_bytes()[..16]);
            Some(LegalResult::JudicialDiscretion {
                issue: issue.clone(),
                context_id: Uuid::from_bytes(bytes),
                narrative_hint: None,
            })
        }
        _ => None,
    }
}

impl HybridReasoner {
    fn predict(
        statute: &Statute,
        premise: &str,
        neural: Option<&dyn NeuralBackend>,
        why: &str,
    ) -> Result<EntailmentPrediction, HybridError> {
        let backend = neural.ok_or_else(|| HybridError::NeuralRequired {
            reason: why.to_string(),
        })?;
        if !backend.is_ready() {
            return Err(HybridError::NeuralRequired {
                reason: format!("{why} (backend {} is not ready)", backend.backend_name()),
            });
        }
        Ok(backend.predict_entailment(premise, &hypothesis_text(statute))?)
    }

    /// Decides whether `statute` applies in `context` under the configured
    /// strategy (see the [module documentation](self) for what each side
    /// votes).
    ///
    /// * `SymbolicFirst`: the symbolic answer when it decides (confidence
    ///   1.0, the neural side is not consulted); otherwise the neural answer
    ///   (confidence = its probability).
    /// * `NeuralFirst`: the neural answer; when the symbolic side decides
    ///   the other way, the symbolic answer wins (confidence 1.0) and a
    ///   disagreement is counted; when the neural side abstains the symbolic
    ///   answer is used.
    /// * `Ensemble`: both vote; the symbolic vote is `+1` / `-1` (absent
    ///   when it abstains) and the neural vote is `P(entails) - P(contradicts)`;
    ///   the result is the weighted mean of the votes cast (weights from
    ///   [`HybridReasoner::try_with_weights`]); its sign is the value and
    ///   its magnitude the confidence. A mean of exactly 0 is undecided.
    /// * `Adaptive`: a statute without `discretion_logic` is decided
    ///   symbolically, falling back to the neural side when facts are
    ///   missing; for a statute with `discretion_logic` the symbolic side
    ///   settles only that the conditions fail (`false`), otherwise the
    ///   neural side answers the discretionary part.
    ///
    /// Statistics are updated only for answers that are returned.
    ///
    /// # Errors
    ///
    /// [`HybridError::NeuralRequired`] when the strategy needs the neural
    /// side and `neural` is `None` or not ready,
    /// [`HybridError::Neural`] when the backend fails, and
    /// [`HybridError::Undecided`] when neither side decides.
    pub fn reason(
        &mut self,
        statute: &Statute,
        context: &AttributeBasedContext,
        neural: Option<&dyn NeuralBackend>,
    ) -> Result<HybridResult<bool>, HybridError> {
        let premise = premise_text(statute, context);
        let (sym, verdict) = symbolic_vote(statute, context);
        let sym_result = symbolic_result(statute, &verdict, sym, &premise);
        let strategy = self.strategy;
        let make = |value: bool, confidence: f64, neural_confidence: Option<f64>| HybridResult {
            value,
            confidence,
            strategy_used: strategy,
            symbolic_result: sym_result.clone(),
            neural_confidence,
        };
        let undecided = |why: &str| HybridError::Undecided {
            reason: format!("{why} for statute {:?}", statute.id),
        };

        match strategy {
            ReasoningStrategy::SymbolicFirst => {
                if let Some(value) = sym {
                    self.stats.symbolic_count += 1;
                    return Ok(make(value, 1.0, None));
                }
                let prediction = Self::predict(
                    statute,
                    &premise,
                    neural,
                    "the symbolic side cannot decide this statute",
                )?;
                let value = neural_vote(&prediction).ok_or_else(|| {
                    undecided("neither side decides (the neural side is neutral)")
                })?;
                self.stats.neural_count += 1;
                Ok(make(
                    value,
                    prediction.confidence,
                    Some(prediction.confidence),
                ))
            }
            ReasoningStrategy::NeuralFirst => {
                let prediction = Self::predict(
                    statute,
                    &premise,
                    neural,
                    "the strategy asks the neural side first",
                )?;
                let confidence = prediction.confidence;
                match (neural_vote(&prediction), sym) {
                    (Some(n), Some(s)) if n == s => {
                        self.stats.neural_count += 1;
                        self.stats.agreements += 1;
                        Ok(make(n, confidence, Some(confidence)))
                    }
                    (Some(_), Some(s)) => {
                        self.stats.symbolic_count += 1;
                        self.stats.disagreements += 1;
                        Ok(make(s, 1.0, Some(confidence)))
                    }
                    (Some(n), None) => {
                        self.stats.neural_count += 1;
                        Ok(make(n, confidence, Some(confidence)))
                    }
                    (None, Some(s)) => {
                        self.stats.symbolic_count += 1;
                        Ok(make(s, 1.0, Some(confidence)))
                    }
                    (None, None) => Err(undecided("neither side decides")),
                }
            }
            ReasoningStrategy::Ensemble => {
                let prediction =
                    Self::predict(statute, &premise, neural, "the ensemble needs both sides")?;
                let n_score = prediction.probability(&EntailmentLabel::Entails)
                    - prediction.probability(&EntailmentLabel::Contradicts);
                let mut weight = self.neural_weight;
                let mut total = self.neural_weight * n_score;
                if let Some(s) = sym {
                    weight += self.symbolic_weight;
                    total += self.symbolic_weight * if s { 1.0 } else { -1.0 };
                }
                if weight <= 0.0 {
                    return Err(undecided("the weights of the sides that voted are zero"));
                }
                let score = total / weight;
                if score == 0.0 {
                    return Err(undecided("the weighted vote is a tie"));
                }
                if let (Some(s), Some(n)) = (sym, neural_vote(&prediction)) {
                    if s == n {
                        self.stats.agreements += 1;
                    } else {
                        self.stats.disagreements += 1;
                    }
                }
                self.stats.ensemble_count += 1;
                Ok(make(
                    score > 0.0,
                    score.abs().min(1.0),
                    Some(prediction.confidence),
                ))
            }
            ReasoningStrategy::Adaptive => {
                let discretionary = statute.discretion_logic.is_some();
                if let Some(value) = sym {
                    self.stats.symbolic_count += 1;
                    return Ok(make(value, 1.0, None));
                }
                let why = if discretionary {
                    "the statute has a discretionary part"
                } else {
                    "the symbolic side cannot decide this statute"
                };
                let prediction = Self::predict(statute, &premise, neural, why)?;
                let value = neural_vote(&prediction).ok_or_else(|| {
                    undecided("neither side decides (the neural side is neutral)")
                })?;
                self.stats.neural_count += 1;
                Ok(make(
                    value,
                    prediction.confidence,
                    Some(prediction.confidence),
                ))
            }
        }
    }
}
