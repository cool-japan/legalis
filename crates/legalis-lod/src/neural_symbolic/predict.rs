//! Ranking the links a graph lacks with trained embeddings.

use crate::kge::{self, Model, Settings, entity_of};
use crate::{LodError, LodResult, RdfValue, Triple};
use std::collections::{BTreeMap, BTreeSet};

/// Most candidates that are scored.
const MAX_CANDIDATES: usize = 1_000_000;
/// Most predictions returned.
const MAX_PREDICTIONS: usize = 1_000;
/// Most objects predicted for one subject and relation, so that a relation
/// with many plausible links does not crowd out the others.
const PER_SUBJECT: usize = 3;

fn settings(seed: u64) -> Settings {
    Settings {
        model: Model::TransE,
        dimension: 32,
        learning_rate: 0.05,
        epochs: 200,
        margin: 1.0,
        negatives: 4,
        seed,
    }
}

/// Fits `p = 1 / (1 + exp(-(a s + b)))` to scores of true (1) and wrong (0)
/// examples by Newton's method on the logistic loss, with the targets
/// smoothed as J. Platt (1999) proposes, so that separable scores do not give
/// an infinite slope.
fn platt(known: &[f64], wrong: &[f64]) -> (f64, f64) {
    let high = (known.len() as f64 + 1.0) / (known.len() as f64 + 2.0);
    let low = 1.0 / (wrong.len() as f64 + 2.0);
    let examples = || {
        known
            .iter()
            .map(|s| (*s, high))
            .chain(wrong.iter().map(|s| (*s, low)))
    };
    let (mut a, mut b) = (1.0, 0.0);
    for _ in 0..100 {
        let (mut ga, mut gb, mut haa, mut hab, mut hbb) = (0.0, 0.0, 1e-9, 0.0, 1e-9);
        for (s, target) in examples() {
            let p = 1.0 / (1.0 + (-(a * s + b)).exp());
            let weight = (p * (1.0 - p)).max(1e-12);
            ga += (p - target) * s;
            gb += p - target;
            haa += weight * s * s;
            hab += weight * s;
            hbb += weight;
        }
        let determinant = haa * hbb - hab * hab;
        if determinant.abs() < 1e-18 {
            break;
        }
        let step_a = (hbb * ga - hab * gb) / determinant;
        let step_b = (haa * gb - hab * ga) / determinant;
        // Short steps keep Newton's method from overshooting.
        a -= step_a.clamp(-1.0, 1.0);
        b -= step_b.clamp(-1.0, 1.0);
        if step_a.abs() + step_b.abs() < 1e-10 {
            break;
        }
    }
    (a, b)
}

/// The most confident links that are not in the graph.
pub(super) fn links(triples: &[Triple], seed: u64) -> LodResult<Vec<(Triple, f64)>> {
    let known: BTreeSet<(&str, &str, String)> = triples
        .iter()
        .filter_map(|t| {
            Some((
                t.subject.as_str(),
                t.predicate.as_str(),
                entity_of(&t.object)?,
            ))
        })
        .collect();
    let mut predicates_of: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut ends: BTreeMap<&str, (BTreeSet<&str>, BTreeSet<&str>)> = BTreeMap::new();
    for (s, p, o) in &known {
        predicates_of.entry(s).or_default().insert(p);
        let (subjects, objects) = ends.entry(p).or_default();
        subjects.insert(s);
        objects.insert(o);
    }

    // For every relation, the subjects of its kind.
    let mut relations = Vec::new();
    let mut candidates = 0usize;
    for (p, (subjects, objects)) in &ends {
        let kinds: BTreeSet<&str> = subjects
            .iter()
            .filter_map(|s| predicates_of.get(s))
            .flatten()
            .copied()
            .collect();
        let similar: Vec<&str> = predicates_of
            .iter()
            .filter(|(_, own)| !own.is_disjoint(&kinds))
            .map(|(s, _)| *s)
            .collect();
        candidates = candidates.saturating_add(similar.len().saturating_mul(objects.len()));
        if candidates > MAX_CANDIDATES {
            return Err(LodError::unsupported(format!(
                "scoring more than {MAX_CANDIDATES} candidate links"
            )));
        }
        relations.push((*p, similar, objects));
    }
    if known.is_empty() {
        return Ok(Vec::new());
    }

    let trained = kge::train(triples, &settings(seed));
    let score = |s: &str, p: &str, o: &str| {
        Some(kge::score(
            Model::TransE,
            trained.entities.get(s)?,
            trained.relations.get(p)?,
            trained.entities.get(o)?,
        ))
    };
    let mut positive = Vec::new();
    let mut negative = Vec::new();
    let entities: Vec<&String> = trained.entities.keys().collect();
    for (number, (s, p, o)) in known.iter().enumerate() {
        positive.extend(score(s, p, o));
        // One wrong object for each true triple, a different one each time.
        let wrong = (0..entities.len())
            .map(|step| entities[(number * 7 + step) % entities.len()])
            .find(|other| !known.contains(&(*s, *p, (*other).clone())));
        if let Some(wrong) = wrong {
            negative.extend(score(s, p, wrong));
        }
    }
    let (a, b) = platt(&positive, &negative);
    if !a.is_finite() || !b.is_finite() || positive.iter().any(|s| !s.is_finite()) {
        return Err(LodError::SerializationError(
            "the training gave no finite scores".to_string(),
        ));
    }

    // Without wrong examples, or when true triples do not score higher than
    // wrong ones, a score says nothing about a link.
    if negative.is_empty() || a <= 0.0 {
        return Ok(Vec::new());
    }

    let mut found = Vec::new();
    for (p, subjects, objects) in relations {
        for s in subjects {
            let mut of_subject = Vec::new();
            for o in objects {
                if s == *o || known.contains(&(s, p, (*o).to_string())) {
                    continue;
                }
                let Some(raw) = score(s, p, o) else { continue };
                let confidence = 1.0 / (1.0 + (-(a * raw + b)).exp());
                if confidence > 0.5 {
                    let object = match o.strip_prefix("_:") {
                        Some(label) => RdfValue::BlankNode(label.to_string()),
                        None => RdfValue::Uri((*o).to_string()),
                    };
                    let triple = Triple {
                        subject: s.to_string(),
                        predicate: p.to_string(),
                        object,
                    };
                    of_subject.push((triple, confidence));
                }
            }
            of_subject.sort_by(|a, b| b.1.total_cmp(&a.1));
            found.extend(of_subject.into_iter().take(PER_SUBJECT));
        }
    }
    found.sort_by(|a, b| b.1.total_cmp(&a.1));
    found.truncate(MAX_PREDICTIONS);
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fit_separates_and_stays_finite() {
        let (a, b) = platt(&[-0.1, -0.2, -0.3], &[-2.0, -1.5, -1.8]);
        let p = |s: f64| 1.0 / (1.0 + (-(a * s + b)).exp());
        assert!(a.is_finite() && a > 0.0, "{a}");
        assert!(p(-0.2) > 0.7 && p(-1.8) < 0.3, "{} {}", p(-0.2), p(-1.8));
    }
}
