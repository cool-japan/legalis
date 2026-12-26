//! Fitting the classifier of a [`DiffMLModel`].
//!
//! Two logistic regressions over the features of
//! [`DiffMLModel::extract_features`]: whether a change is breaking, and
//! whether it is at least major. They are fitted by mini-batch gradient
//! descent on standardized features and stored in `feature_weights` in terms
//! of the raw features, under the prefixes `@breaking:` and `@major:`
//! (`@intercept` for the constant term). The entries under the plain feature
//! names are the means of the features over the training data, as
//! [`DiffMLModel::train`] writes them.

use super::{ModelConfig, TrainingHistory};
use crate::learning::Evaluation;
use crate::ml::{ChangeCategory, ChangeClassification, DiffMLModel, LabeledDiff};
use crate::service_error::{ServiceError, ServiceResult};
use legalis_core::clock::Clock;
use legalis_core::sim_rng::SimRng;
use std::collections::{BTreeSet, HashMap};

const BREAKING: &str = "@breaking:";
const MAJOR: &str = "@major:";
const INTERCEPT: &str = "@intercept";
/// Largest number of epochs that is run.
const MAX_EPOCHS: usize = 1_000_000;
/// Pull of the weights towards zero when there is no base model.
const L2: f64 = 1e-4;

/// Which of the two questions a head answers.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Head {
    Breaking,
    Major,
}

impl Head {
    const ALL: [Self; 2] = [Self::Breaking, Self::Major];

    fn prefix(self) -> &'static str {
        match self {
            Self::Breaking => BREAKING,
            Self::Major => MAJOR,
        }
    }

    pub(super) fn label(self, example: &LabeledDiff) -> bool {
        match self {
            Self::Breaking => example.is_breaking,
            Self::Major => example.is_breaking || example.is_major,
        }
    }
}

/// The head that the reported measures are about: the breaking one when the
/// data has at least `needed` examples of both of its classes, else the major
/// one.
pub(super) fn primary(data: &[LabeledDiff], needed: usize) -> ServiceResult<Head> {
    Head::ALL
        .into_iter()
        .find(|head| {
            let positive = data.iter().filter(|e| head.label(e)).count();
            positive >= needed && data.len() - positive >= needed
        })
        .ok_or_else(|| {
            ServiceError::invalid(format!(
                "training needs at least {needed} breaking (or major) and {needed} other examples"
            ))
        })
}

/// Splits positions at random into the ones to keep and the ones to hold
/// back, taking the share of each class (rounded, at least one, leaving at
/// least one).
pub(super) fn split_positions(
    labels: &[bool],
    share: f64,
    rng: &mut SimRng,
) -> ServiceResult<(Vec<usize>, Vec<usize>)> {
    let (mut kept, mut held) = (Vec::new(), Vec::new());
    for class in [true, false] {
        let mut members: Vec<usize> = (0..labels.len()).filter(|&i| labels[i] == class).collect();
        if members.len() < 2 {
            return Err(ServiceError::invalid(
                "a split needs at least two examples of each class",
            ));
        }
        rng.shuffle(&mut members);
        let wanted = (members.len() as f64 * share).round() as usize;
        let count = wanted.clamp(1, members.len() - 1);
        held.extend_from_slice(&members[..count]);
        kept.extend_from_slice(&members[count..]);
    }
    kept.sort_unstable();
    held.sort_unstable();
    Ok((kept, held))
}

fn sigmoid(score: f64) -> f64 {
    1.0 / (1.0 + (-score).exp())
}

/// `-ln P(class)` for a score, without overflow.
fn log_loss(score: f64, class: bool) -> f64 {
    let margin = if class { score } else { -score };
    (-margin.abs()).exp().ln_1p() + (-margin).max(0.0)
}

/// Weights and constant term in standardized space.
#[derive(Clone)]
struct Weights {
    w: Vec<f64>,
    b: f64,
}

impl Weights {
    fn score(&self, x: &[f64]) -> f64 {
        self.b + self.w.iter().zip(x).map(|(w, x)| w * x).sum::<f64>()
    }
}

/// What a fit needs besides the data.
pub(super) struct Settings<'a> {
    pub(super) config: &'a ModelConfig,
    pub(super) seed: u64,
    /// Start from and be pulled towards this model, with this strength.
    pub(super) base: Option<(&'a DiffMLModel, f64)>,
}

fn check_config(config: &ModelConfig) -> ServiceResult<()> {
    if config.epochs == 0
        || config.epochs > MAX_EPOCHS
        || config.batch_size == 0
        || !(config.learning_rate.is_finite() && config.learning_rate > 0.0)
        || !(0.0..1.0).contains(&config.validation_split)
    {
        return Err(ServiceError::invalid(
            "epochs, batch size, learning rate or validation split out of range",
        ));
    }
    Ok(())
}

fn features(model: &DiffMLModel, data: &[LabeledDiff]) -> (Vec<String>, Vec<Vec<f64>>) {
    let maps: Vec<HashMap<String, f64>> = data
        .iter()
        .map(|e| model.extract_features(&e.diff))
        .collect();
    let names: BTreeSet<&String> = maps.iter().flat_map(HashMap::keys).collect();
    let rows = maps
        .iter()
        .map(|map| {
            names
                .iter()
                .map(|name| map.get(*name).copied().unwrap_or(0.0))
                .collect()
        })
        .collect();
    (names.into_iter().cloned().collect(), rows)
}

/// The raw coefficients that `base` has for a head; zeros for an untrained
/// model.
fn base_coefficients(
    base: &DiffMLModel,
    head: Head,
    names: &[String],
) -> ServiceResult<(Vec<f64>, f64)> {
    if !base.feature_weights.is_empty() && !is_fitted(base) {
        return Err(ServiceError::invalid(
            "the base model has no fitted coefficients to start from",
        ));
    }
    let get = |name: &str| {
        base.feature_weights
            .get(&format!("{}{name}", head.prefix()))
            .copied()
            .unwrap_or(0.0)
    };
    let weights: Vec<f64> = names.iter().map(|n| get(n)).collect();
    let intercept = get(INTERCEPT);
    if !intercept.is_finite() || weights.iter().any(|w| !w.is_finite()) {
        return Err(ServiceError::invalid(
            "the base model has weights that are not finite",
        ));
    }
    Ok((weights, intercept))
}

/// Whether the model carries coefficients of this module.
fn is_fitted(model: &DiffMLModel) -> bool {
    Head::ALL.iter().any(|head| {
        model
            .feature_weights
            .contains_key(&format!("{}{INTERCEPT}", head.prefix()))
    })
}

/// Fits a model to the data. A part of it (`validation_split`) is held back
/// to measure each epoch and to stop early.
pub(super) fn fit(
    version: &str,
    data: &[LabeledDiff],
    settings: &Settings<'_>,
    clock: &dyn Clock,
) -> ServiceResult<(DiffMLModel, Vec<TrainingHistory>)> {
    let config = settings.config;
    check_config(config)?;
    let validate = config.validation_split > 0.0;
    let main = primary(data, if validate { 2 } else { 1 })?;
    let mut model = DiffMLModel::new(version);
    let (names, rows) = features(&model, data);
    let mut rng = SimRng::seed_from_u64(settings.seed);
    let labels: Vec<bool> = data.iter().map(|e| main.label(e)).collect();
    let (training, held) = if validate {
        split_positions(&labels, config.validation_split, &mut rng)?
    } else {
        ((0..data.len()).collect(), Vec::new())
    };

    // Standardization from the training part only.
    let count = training.len() as f64;
    let mut means = vec![0.0; names.len()];
    let mut scales = vec![1.0; names.len()];
    for column in 0..names.len() {
        let first = rows[training[0]][column];
        if training.iter().all(|&i| rows[i][column] == first) {
            means[column] = first;
            continue;
        }
        let mean = training.iter().map(|&i| rows[i][column]).sum::<f64>() / count;
        let variance = training
            .iter()
            .map(|&i| (rows[i][column] - mean).powi(2))
            .sum::<f64>()
            / count;
        means[column] = mean;
        scales[column] = variance.sqrt().max(f64::MIN_POSITIVE);
    }
    let standardized: Vec<Vec<f64>> = rows
        .iter()
        .map(|row| {
            row.iter()
                .zip(means.iter().zip(&scales))
                .map(|(x, (m, s))| (x - m) / s)
                .collect()
        })
        .collect();

    // The heads with both classes among the training data.
    let heads: Vec<Head> = Head::ALL
        .into_iter()
        .filter(|head| {
            let positive = training.iter().filter(|&&i| head.label(&data[i])).count();
            positive > 0 && positive < training.len()
        })
        .collect();
    let (rate, l2) = match settings.base {
        // Fine-tuning takes smaller steps.
        Some((_, strength)) => (config.learning_rate * 0.1, strength),
        None => (config.learning_rate, L2),
    };
    if !(l2.is_finite() && l2 >= 0.0) {
        return Err(ServiceError::invalid(
            "the strength of the prior is out of range",
        ));
    }
    let mut anchors = Vec::with_capacity(heads.len());
    for &head in &heads {
        let (raw, intercept) = match settings.base {
            Some((base, _)) => base_coefficients(base, head, &names)?,
            None => (vec![0.0; names.len()], 0.0),
        };
        anchors.push(Weights {
            b: intercept + raw.iter().zip(&means).map(|(w, m)| w * m).sum::<f64>(),
            w: raw.iter().zip(&scales).map(|(w, s)| w * s).collect(),
        });
    }
    let mut weights = anchors.clone();
    let main_at = heads
        .iter()
        .position(|&h| h == main)
        .ok_or_else(|| ServiceError::invalid("the training part has only one class"))?;

    let measured = |weights: &Weights, positions: &[usize]| -> (f64, f64) {
        if positions.is_empty() {
            return (f64::NAN, f64::NAN);
        }
        let (mut loss, mut right) = (0.0, 0usize);
        for &i in positions {
            let score = weights.score(&standardized[i]);
            let class = main.label(&data[i]);
            loss += log_loss(score, class);
            right += usize::from((sigmoid(score) >= 0.5) == class);
        }
        let n = positions.len() as f64;
        (loss / n, right as f64 / n)
    };

    let mut history = Vec::new();
    let mut order = training.clone();
    let mut best: Option<(f64, Vec<Weights>, f64)> = None;
    let mut stale = 0;
    for epoch in 0..config.epochs {
        rng.shuffle(&mut order);
        for batch in order.chunks(config.batch_size) {
            for (at, &head) in heads.iter().enumerate() {
                let mut gradient = vec![0.0; names.len()];
                let mut constant = 0.0;
                for &i in batch {
                    let error = sigmoid(weights[at].score(&standardized[i]))
                        - f64::from(u8::from(head.label(&data[i])));
                    for (g, x) in gradient.iter_mut().zip(&standardized[i]) {
                        *g += error * x;
                    }
                    constant += error;
                }
                let size = batch.len() as f64;
                let anchor = &anchors[at];
                for ((w, g), a) in weights[at].w.iter_mut().zip(&gradient).zip(&anchor.w) {
                    *w -= rate * (g / size + l2 * (*w - a));
                }
                weights[at].b -= rate * (constant / size);
            }
        }
        let (train_loss, train_accuracy) = measured(&weights[main_at], &training);
        let (val_loss, val_accuracy) = measured(&weights[main_at], &held);
        if !train_loss.is_finite() {
            return Err(ServiceError::invalid(
                "training diverged; use a smaller learning rate",
            ));
        }
        history.push(TrainingHistory {
            epoch,
            train_loss,
            val_loss,
            train_accuracy,
            val_accuracy,
            timestamp: clock.now().to_rfc3339(),
        });
        if validate {
            if best.as_ref().is_none_or(|(loss, ..)| val_loss < *loss) {
                best = Some((val_loss, weights.clone(), val_accuracy));
                stale = 0;
            } else {
                stale += 1;
                if config.early_stopping_patience > 0 && stale >= config.early_stopping_patience {
                    break;
                }
            }
        }
    }
    let accuracy = match best {
        Some((_, kept, accuracy)) => {
            weights = kept;
            accuracy
        }
        None => history.last().map_or(0.0, |h| h.train_accuracy),
    };

    for (column, name) in names.iter().enumerate() {
        let mean = rows.iter().map(|row| row[column]).sum::<f64>() / rows.len() as f64;
        model.feature_weights.insert(name.clone(), mean);
    }
    for (&head, fitted) in heads.iter().zip(&weights) {
        let mut intercept = fitted.b;
        for (column, name) in names.iter().enumerate() {
            let raw = fitted.w[column] / scales[column];
            intercept -= raw * means[column];
            model
                .feature_weights
                .insert(format!("{}{name}", head.prefix()), raw);
        }
        model
            .feature_weights
            .insert(format!("{}{INTERCEPT}", head.prefix()), intercept);
    }
    model.thresholds.breaking_change = 0.5;
    model.thresholds.major_change = 0.5;
    model.metadata.training_samples = training.len();
    model.metadata.accuracy = accuracy;
    model.metadata.trained_at = clock.now().to_rfc3339();
    Ok((model, history))
}

/// Share of each class that [`train`] holds back to measure the accuracy.
const HELD_OUT: f64 = 0.2;

/// Fits the classifier of `model` to the data with the default settings of
/// [`DiffMLModel::train`] and records what was measured.
///
/// With at least two examples of each class, a fifth of each (rounded, at
/// least one) is held back, the fit uses the rest and the accuracy is the one
/// on the held back part. With fewer the fit uses everything and the accuracy
/// is NaN: nothing is left to measure it on.
pub(crate) fn train(
    model: &mut DiffMLModel,
    data: &[LabeledDiff],
    clock: &dyn Clock,
) -> ServiceResult<()> {
    let measurable = primary(data, 2).ok();
    let head = match measurable {
        Some(head) => head,
        None => primary(data, 1)?,
    };
    let (kept, held) = if measurable.is_some() {
        let labels: Vec<bool> = data.iter().map(|e| head.label(e)).collect();
        split_positions(&labels, HELD_OUT, &mut SimRng::seed_from_u64(0))?
    } else {
        ((0..data.len()).collect(), Vec::new())
    };
    let training: Vec<LabeledDiff> = kept.iter().map(|&i| data[i].clone()).collect();
    let config = ModelConfig {
        learning_rate: 0.1,
        epochs: 200,
        batch_size: 16,
        validation_split: 0.0,
        ..ModelConfig::default()
    };
    let settings = Settings {
        config: &config,
        seed: 0,
        base: None,
    };
    let (fitted, _) = fit(&model.version, &training, &settings, clock)?;
    let accuracy = if held.is_empty() {
        f64::NAN
    } else {
        evaluate(&fitted, head, held.iter().map(|&i| &data[i])).accuracy()
    };
    model.feature_weights = fitted.feature_weights;
    model.thresholds.breaking_change = fitted.thresholds.breaking_change;
    model.thresholds.major_change = fitted.thresholds.major_change;
    model.metadata = fitted.metadata;
    model.metadata.accuracy = accuracy;
    Ok(())
}

/// The estimated probability of a head; `None` when the model has none.
fn probability(model: &DiffMLModel, head: Head, features: &HashMap<String, f64>) -> Option<f64> {
    let weight = |name: &str| {
        model
            .feature_weights
            .get(&format!("{}{name}", head.prefix()))
            .copied()
    };
    let mut score = weight(INTERCEPT)?;
    // In the order of the names, so that the sum is the same every time.
    let ordered: std::collections::BTreeMap<_, _> = features.iter().collect();
    for (name, value) in ordered {
        score += value * weight(name).unwrap_or(0.0);
    }
    Some(sigmoid(score))
}

/// The classification of a fitted model; `None` for a model without
/// coefficients of this module.
pub(crate) fn classify(
    model: &DiffMLModel,
    features: HashMap<String, f64>,
) -> Result<ChangeClassification, HashMap<String, f64>> {
    let breaking = probability(model, Head::Breaking, &features);
    let major = probability(model, Head::Major, &features);
    if breaking.is_none() && major.is_none() {
        return Err(features);
    }
    let (b, m) = (breaking.unwrap_or(0.0), major.unwrap_or(0.0));
    let (category, confidence) = if breaking.is_some() && b >= model.thresholds.breaking_change {
        (ChangeCategory::Breaking, b)
    } else if major.is_some() && m >= model.thresholds.major_change {
        (ChangeCategory::Major, m)
    } else {
        (ChangeCategory::Minor, 1.0 - b.max(m))
    };
    Ok(ChangeClassification {
        category,
        confidence,
        features,
    })
}

/// What the head got right on the examples, judged by [`DiffMLModel::classify`].
pub(super) fn evaluate<'a>(
    model: &DiffMLModel,
    head: Head,
    examples: impl IntoIterator<Item = &'a LabeledDiff>,
) -> Evaluation {
    let scored: Vec<(f64, bool)> = examples
        .into_iter()
        .filter_map(|example| {
            let features = model.extract_features(&example.diff);
            probability(model, head, &features).map(|p| (p, head.label(example)))
        })
        .collect();
    Evaluation::from_scores(&scored)
}
