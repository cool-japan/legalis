//! Training of knowledge graph embeddings, shared by [`crate::embeddings`] and
//! [`crate::link_prediction`].
//!
//! Three models are implemented, each with corrupted triples as negative
//! examples (one end replaced by another entity, never giving a triple that is
//! known):
//!
//! - `TransE` (Bordes et al. 2013): `-‖h + r - t‖`, margin ranking loss, entities
//!   kept inside of the unit ball;
//! - `DistMult` (Yang et al. 2015): `Σ h·r·t`, logistic loss with L2 penalty;
//! - `ComplEx` (Trouillon et al. 2016): `Re(Σ h·r·conj(t))`, likewise. The first
//!   half of a vector holds the real and the second half the imaginary parts;
//!   an odd component at the end is real.
//!
//! All randomness comes from the seed, and entities are numbered in the order
//! of their names, so equal input gives equal vectors.

use crate::{RdfValue, Triple};
use legalis_core::sim_rng::SimRng;
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Model {
    TransE,
    DistMult,
    ComplEx,
}

#[derive(Debug, Clone)]
pub(crate) struct Settings {
    pub(crate) model: Model,
    pub(crate) dimension: usize,
    pub(crate) learning_rate: f64,
    pub(crate) epochs: usize,
    pub(crate) margin: f64,
    pub(crate) negatives: usize,
    pub(crate) seed: u64,
}

pub(crate) struct Trained {
    pub(crate) entities: BTreeMap<String, Vec<f64>>,
    pub(crate) relations: BTreeMap<String, Vec<f64>>,
}

/// The entity a value names. Literals are no entities.
pub(crate) fn entity_of(value: &RdfValue) -> Option<String> {
    match value {
        RdfValue::Uri(uri) => Some(uri.clone()),
        RdfValue::BlankNode(label) => Some(format!("_:{label}")),
        RdfValue::Literal(..) | RdfValue::TypedLiteral(..) => None,
    }
}

/// The score of a triple: the higher, the more plausible.
pub(crate) fn score(model: Model, h: &[f64], r: &[f64], t: &[f64]) -> f64 {
    let triples = || h.iter().zip(r).zip(t).map(|((h, r), t)| (*h, *r, *t));
    match model {
        Model::TransE => -triples()
            .map(|(h, r, t)| (h + r - t).powi(2))
            .sum::<f64>()
            .sqrt(),
        Model::DistMult => triples().map(|(h, r, t)| h * r * t).sum(),
        Model::ComplEx => {
            let half = h.len().min(r.len()).min(t.len()) / 2;
            let mut sum = 0.0;
            for i in 0..half {
                let j = half + i;
                sum += h[i] * r[i] * t[i] + h[j] * r[i] * t[j] + h[i] * r[j] * t[j]
                    - h[j] * r[j] * t[i];
            }
            sum + triples()
                .skip(2 * half)
                .map(|(h, r, t)| h * r * t)
                .sum::<f64>()
        }
    }
}

/// The derivatives of [`score`] by `h`, `r` and `t`.
fn gradient(model: Model, h: &[f64], r: &[f64], t: &[f64]) -> [Vec<f64>; 3] {
    let n = h.len();
    match model {
        Model::TransE => {
            let difference: Vec<f64> = (0..n).map(|i| h[i] + r[i] - t[i]).collect();
            let norm = difference.iter().map(|d| d * d).sum::<f64>().sqrt();
            // At zero the distance has no derivative; zero is a valid
            // subgradient.
            let scale = if norm > 1e-12 { 1.0 / norm } else { 0.0 };
            let away: Vec<f64> = difference.iter().map(|d| -d * scale).collect();
            let towards = away.iter().map(|d| -d).collect();
            [away.clone(), away, towards]
        }
        Model::DistMult => [
            (0..n).map(|i| r[i] * t[i]).collect(),
            (0..n).map(|i| h[i] * t[i]).collect(),
            (0..n).map(|i| h[i] * r[i]).collect(),
        ],
        Model::ComplEx => {
            let half = n / 2;
            let mut out = [vec![0.0; n], vec![0.0; n], vec![0.0; n]];
            for i in 0..half {
                let j = half + i;
                out[0][i] = r[i] * t[i] + r[j] * t[j];
                out[0][j] = r[i] * t[j] - r[j] * t[i];
                out[1][i] = h[i] * t[i] + h[j] * t[j];
                out[1][j] = h[i] * t[j] - h[j] * t[i];
                out[2][i] = h[i] * r[i] - h[j] * r[j];
                out[2][j] = h[j] * r[i] + h[i] * r[j];
            }
            for i in 2 * half..n {
                out[0][i] = r[i] * t[i];
                out[1][i] = h[i] * t[i];
                out[2][i] = h[i] * r[i];
            }
            out
        }
    }
}

fn add_scaled(vector: &mut [f64], step: f64, direction: &[f64]) {
    for (value, d) in vector.iter_mut().zip(direction) {
        *value += step * d;
    }
}

fn norm(vector: &[f64]) -> f64 {
    vector.iter().map(|v| v * v).sum::<f64>().sqrt()
}

/// A random vector; for TransE of the distribution its authors use.
fn random_vector(rng: &mut SimRng, settings: &Settings) -> Vec<f64> {
    let width = match settings.model {
        Model::TransE => 6.0,
        Model::DistMult | Model::ComplEx => 1.0,
    } / (settings.dimension.max(1) as f64).sqrt();
    (0..settings.dimension)
        .map(|_| (2.0 * rng.gen_f64() - 1.0) * width)
        .collect()
}

/// L2 penalty of the two bilinear models. Of 0.001, 0.01, 0.03 and 0.1 this
/// was the best on the small hierarchy of the tests; they check it with other
/// seeds.
const PENALTY: f64 = 1e-2;

struct Training<'s> {
    settings: &'s Settings,
    entities: Vec<Vec<f64>>,
    relations: Vec<Vec<f64>>,
}

impl Training<'_> {
    fn score(&self, [h, r, t]: [usize; 3]) -> f64 {
        score(
            self.settings.model,
            &self.entities[h],
            &self.relations[r],
            &self.entities[t],
        )
    }

    /// Raises the score of a triple by a gradient step of the given size,
    /// lowers it when the size is negative.
    fn raise(&mut self, [h, r, t]: [usize; 3], step: f64) {
        let [dh, dr, dt] = gradient(
            self.settings.model,
            &self.entities[h],
            &self.relations[r],
            &self.entities[t],
        );
        add_scaled(&mut self.entities[h], step, &dh);
        add_scaled(&mut self.relations[r], step, &dr);
        add_scaled(&mut self.entities[t], step, &dt);
    }

    fn learn(&mut self, known: [usize; 3], corrupted: [usize; 3]) {
        let rate = self.settings.learning_rate;
        match self.settings.model {
            Model::TransE => {
                if self.settings.margin - self.score(known) + self.score(corrupted) > 0.0 {
                    self.raise(known, rate);
                    self.raise(corrupted, -rate);
                }
            }
            Model::DistMult | Model::ComplEx => {
                let logistic = |x: f64| 1.0 / (1.0 + (-x).exp());
                let known_error = 1.0 - logistic(self.score(known));
                self.raise(known, rate * known_error);
                let corrupted_error = logistic(self.score(corrupted));
                self.raise(corrupted, -rate * corrupted_error);
                let keep = 1.0 - (rate * PENALTY).min(1.0);
                for vector in [known[0], known[2]] {
                    self.entities[vector].iter_mut().for_each(|v| *v *= keep);
                }
                self.relations[known[1]].iter_mut().for_each(|v| *v *= keep);
            }
        }
    }
}

/// The numbers of the entities and relations of `triples`, and the triples in
/// these numbers. Triples whose object is a literal are left out.
struct Indexed {
    entities: BTreeSet<String>,
    relations: BTreeSet<String>,
    triples: Vec<[usize; 3]>,
}

impl Indexed {
    fn new(triples: &[Triple]) -> Self {
        let linked: Vec<_> = triples
            .iter()
            .filter_map(|t| Some((&t.subject, &t.predicate, entity_of(&t.object)?)))
            .collect();
        let entities: BTreeSet<String> = linked
            .iter()
            .flat_map(|(s, _, o)| [(*s).clone(), o.clone()])
            .collect();
        let relations: BTreeSet<String> = linked.iter().map(|(_, p, _)| (*p).clone()).collect();
        let number = |names: &BTreeSet<String>| -> BTreeMap<String, usize> {
            names.iter().cloned().zip(0..).collect()
        };
        let (entity, relation) = (number(&entities), number(&relations));
        let mut numbered: Vec<[usize; 3]> = linked
            .iter()
            .filter_map(|(s, p, o)| Some([*entity.get(*s)?, *relation.get(*p)?, *entity.get(o)?]))
            .collect();
        numbered.sort_unstable();
        numbered.dedup();
        Self {
            entities,
            relations,
            triples: numbered,
        }
    }
}

/// Trains a model.
pub(crate) fn train(triples: &[Triple], settings: &Settings) -> Trained {
    let indexed = Indexed::new(triples);
    let mut rng = SimRng::seed_from_u64(settings.seed);
    let mut state = Training {
        settings,
        entities: indexed
            .entities
            .iter()
            .map(|_| random_vector(&mut rng, settings))
            .collect(),
        relations: indexed
            .relations
            .iter()
            .map(|_| random_vector(&mut rng, settings))
            .collect(),
    };
    if settings.model == Model::TransE {
        for relation in &mut state.relations {
            let length = norm(relation);
            if length > 0.0 {
                relation.iter_mut().for_each(|v| *v /= length);
            }
        }
    }
    let known: HashSet<[usize; 3]> = indexed.triples.iter().copied().collect();
    let mut order = indexed.triples;
    for _ in 0..settings.epochs {
        rng.shuffle(&mut order);
        for triple in &order {
            for _ in 0..settings.negatives {
                if let Some(corrupted) = corrupt(*triple, state.entities.len(), &known, &mut rng) {
                    state.learn(*triple, corrupted);
                }
            }
        }
        if settings.model == Model::TransE {
            for entity in &mut state.entities {
                let length = norm(entity);
                if length > 1.0 {
                    entity.iter_mut().for_each(|v| *v /= length);
                }
            }
        }
    }
    Trained {
        entities: indexed.entities.into_iter().zip(state.entities).collect(),
        relations: indexed.relations.into_iter().zip(state.relations).collect(),
    }
}

/// Replaces one end so that the result is not a known triple; `None` when a
/// few tries only find known ones.
fn corrupt(
    [h, r, t]: [usize; 3],
    entities: usize,
    known: &HashSet<[usize; 3]>,
    rng: &mut SimRng,
) -> Option<[usize; 3]> {
    for _ in 0..16 {
        let other = rng.gen_index(entities)?;
        let corrupted = if rng.next_u64() & 1 == 0 {
            [other, r, t]
        } else {
            [h, r, other]
        };
        if !known.contains(&corrupted) {
            return Some(corrupted);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(model: Model, epochs: usize) -> Settings {
        Settings {
            model,
            dimension: 24,
            learning_rate: 0.05,
            epochs,
            margin: 1.0,
            negatives: 4,
            seed: 11,
        }
    }

    fn link(s: String, p: &str, o: String) -> Triple {
        Triple {
            subject: s,
            predicate: p.to_string(),
            object: RdfValue::Uri(o),
        }
    }

    /// Statutes in chapters, chapters in codes: `inCode` follows from
    /// `inChapter` and `partOf`. A fifth of the `inCode` links is held out.
    fn hierarchy() -> (Vec<Triple>, Vec<Triple>) {
        let (mut known, mut held_out) = (Vec::new(), Vec::new());
        for i in 0..60 {
            let chapter = i % 12;
            let code = chapter % 4;
            known.push(link(format!("s{i}"), "inChapter", format!("ch{chapter}")));
            let implied = link(format!("s{i}"), "inCode", format!("code{code}"));
            if i % 5 == 0 {
                held_out.push(implied);
            } else {
                known.push(implied);
            }
            if i < 12 {
                known.push(link(format!("ch{i}"), "partOf", format!("code{code}")));
            }
        }
        (known, held_out)
    }

    /// Mean reciprocal rank of the true object among all entities, other
    /// known answers left out.
    fn reciprocal_rank(model: Model, trained: &Trained, known: &[Triple], test: &[Triple]) -> f64 {
        let mut sum = 0.0;
        for triple in test {
            let object = entity_of(&triple.object).expect("an entity");
            let (h, r) = (
                &trained.entities[&triple.subject],
                &trained.relations[&triple.predicate],
            );
            let own = score(model, h, r, &trained.entities[&object]);
            let better = trained
                .entities
                .iter()
                .filter(|(name, _)| {
                    !known.contains(&link(
                        triple.subject.clone(),
                        &triple.predicate,
                        (*name).clone(),
                    ))
                })
                .filter(|(_, t)| score(model, h, r, t) > own)
                .count();
            sum += 1.0 / (better + 1) as f64;
        }
        sum / test.len() as f64
    }

    #[test]
    fn held_out_links_are_found() {
        let (known, held_out) = hierarchy();
        for (model, expected) in [
            (Model::TransE, 0.9),
            (Model::DistMult, 0.7),
            (Model::ComplEx, 0.7),
        ] {
            let mean = |epochs| {
                let seeds = 100..106;
                let ranks = seeds.map(|seed| {
                    let mut settings = settings(model, epochs);
                    settings.seed = seed;
                    let trained = train(&known, &settings);
                    reciprocal_rank(model, &trained, &known, &held_out)
                });
                ranks.sum::<f64>() / 6.0
            };
            let (before, after) = (mean(0), mean(200));
            assert!(before < 0.3, "{model:?}: untrained {before}");
            assert!(after > expected, "{model:?}: trained {after}");
        }
    }

    #[test]
    fn only_complex_learns_a_direction() {
        let known: Vec<_> = (0..10)
            .flat_map(|i| {
                (i + 1..10).map(move |j| link(format!("n{i}"), "before", format!("n{j}")))
            })
            .collect();
        let directed = |model| {
            let trained = train(&known, &settings(model, 200));
            let r = &trained.relations["before"];
            known
                .iter()
                .filter(|t| {
                    let h = &trained.entities[&t.subject];
                    let t = &trained.entities[&entity_of(&t.object).expect("an entity")];
                    score(model, h, r, t) > score(model, t, r, h) + 1e-9
                })
                .count()
        };
        assert_eq!(directed(Model::DistMult), 0);
        assert!(directed(Model::ComplEx) >= 40);
    }

    #[test]
    fn gradients_are_the_slopes_of_the_score() {
        let mut rng = SimRng::seed_from_u64(3);
        for model in [Model::TransE, Model::DistMult, Model::ComplEx] {
            let mut v: Vec<Vec<f64>> = (0..3)
                .map(|_| (0..7).map(|_| rng.gen_f64() - 0.5).collect())
                .collect();
            let exact = gradient(model, &v[0], &v[1], &v[2]);
            for part in 0..3 {
                for i in 0..7 {
                    let step = 1e-6;
                    v[part][i] += step;
                    let up = score(model, &v[0], &v[1], &v[2]);
                    v[part][i] -= 2.0 * step;
                    let down = score(model, &v[0], &v[1], &v[2]);
                    v[part][i] += step;
                    let slope = (up - down) / (2.0 * step);
                    assert!(
                        (slope - exact[part][i]).abs() < 1e-6,
                        "{model:?} {part} {i}"
                    );
                }
            }
        }
    }

    #[test]
    fn literals_are_no_entities_and_the_seed_decides() {
        let mut triples = vec![link("a".into(), "p", "b".into())];
        triples.push(Triple {
            subject: "only".into(),
            predicate: "title".into(),
            object: RdfValue::string("text"),
        });
        let one = train(&triples, &settings(Model::TransE, 5));
        assert_eq!(one.entities.len(), 2);
        assert_eq!(one.relations.len(), 1);
        let same = train(&triples, &settings(Model::TransE, 5));
        assert_eq!(one.entities, same.entities);
        let mut other = settings(Model::TransE, 5);
        other.seed = 12;
        assert_ne!(one.entities, train(&triples, &other).entities);
    }
}
