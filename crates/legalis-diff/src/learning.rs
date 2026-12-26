//! Training and measuring binary classifiers.
//!
//! What [`crate::ml`] and [`crate::ml_advanced`] need to report numbers that
//! were computed: a logistic regression that is fitted to examples, a split
//! that holds some of them back, and the usual measures on those. All of it is
//! a function of its inputs and the seed.
//!
//! ```
//! use legalis_diff::learning::{Example, LogisticRegression, TrainingOptions, evaluate, split};
//!
//! let examples: Vec<Example> = (0..100)
//!     .map(|i| Example::new(vec![f64::from(i), 1.0], i >= 60))
//!     .collect();
//! let (training, test) = split(&examples, 0.25, 7)?;
//! let (model, _) = LogisticRegression::fit(&training, &TrainingOptions::default())?;
//! let measured = evaluate(&model, &test)?;
//! assert!(measured.accuracy() > 0.9);
//! assert_eq!(measured.examples(), test.len());
//! # Ok::<(), legalis_diff::service_error::ServiceError>(())
//! ```

use crate::service_error::{ServiceError, ServiceResult};
use legalis_core::sim_rng::SimRng;
use serde::{Deserialize, Serialize};

/// Features and the class they belong to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Example {
    /// The features; the same number in every example, all finite.
    pub features: Vec<f64>,
    /// The class.
    pub positive: bool,
}

impl Example {
    /// An example.
    #[must_use]
    pub fn new(features: Vec<f64>, positive: bool) -> Self {
        Self { features, positive }
    }
}

/// How [`LogisticRegression::fit`] works.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TrainingOptions {
    /// Passes over the examples.
    pub epochs: usize,
    /// Step size of the gradient descent, on standardized features.
    pub learning_rate: f64,
    /// Strength of the pull of the weights towards zero.
    pub l2: f64,
    /// Decides the order of the examples in each pass.
    pub seed: u64,
}

impl Default for TrainingOptions {
    fn default() -> Self {
        Self {
            epochs: 200,
            learning_rate: 0.1,
            l2: 1e-4,
            seed: 0,
        }
    }
}

/// A logistic regression over standardized features.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogisticRegression {
    weights: Vec<f64>,
    bias: f64,
    means: Vec<f64>,
    scales: Vec<f64>,
}

impl LogisticRegression {
    /// Fits a model by stochastic gradient descent and returns it with the
    /// mean log loss over the examples after each pass.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] without examples of both classes, for
    /// features that are not finite or differ in number, for options outside
    /// their range, and when the descent diverges.
    pub fn fit(examples: &[Example], options: &TrainingOptions) -> ServiceResult<(Self, Vec<f64>)> {
        let width = check(examples)?;
        let positives = examples.iter().filter(|e| e.positive).count();
        if positives == 0 || positives == examples.len() {
            return Err(ServiceError::invalid(
                "training needs examples of both classes",
            ));
        }
        if options.epochs == 0
            || !(options.learning_rate.is_finite() && options.learning_rate > 0.0)
            || !(options.l2.is_finite() && options.l2 >= 0.0)
        {
            return Err(ServiceError::invalid("training options out of range"));
        }
        let count = examples.len() as f64;
        let mut means = vec![0.0; width];
        let mut scales = vec![0.0; width];
        for example in examples {
            for (mean, x) in means.iter_mut().zip(&example.features) {
                *mean += x / count;
            }
        }
        for example in examples {
            for ((scale, mean), x) in scales.iter_mut().zip(&means).zip(&example.features) {
                *scale += (x - mean).powi(2) / count;
            }
        }
        for (column, (mean, scale)) in means.iter_mut().zip(&mut scales).enumerate() {
            let first = examples[0].features[column];
            if examples.iter().all(|e| e.features[column] == first) {
                // A constant feature says nothing. Taken apart from the rest
                // because rounding would leave it a tiny variance.
                (*mean, *scale) = (first, 1.0);
            } else {
                *scale = scale.sqrt().max(f64::MIN_POSITIVE);
            }
        }
        let mut model = Self {
            weights: vec![0.0; width],
            bias: 0.0,
            means,
            scales,
        };
        let mut rng = SimRng::seed_from_u64(options.seed);
        let mut order: Vec<&Example> = examples.iter().collect();
        let mut losses = Vec::with_capacity(options.epochs);
        for epoch in 0..options.epochs {
            rng.shuffle(&mut order);
            let step = options.learning_rate / (1.0 + epoch as f64 * 0.01);
            for example in &order {
                let x = model.standardize(&example.features);
                let error = sigmoid(model.score(&x)) - f64::from(u8::from(example.positive));
                for (weight, x) in model.weights.iter_mut().zip(&x) {
                    *weight -= step * (error * x + options.l2 * *weight);
                }
                model.bias -= step * error;
            }
            let loss = examples.iter().map(|e| model.loss(e)).sum::<f64>() / count;
            if !loss.is_finite() {
                return Err(ServiceError::invalid(
                    "training diverged; use a smaller learning rate",
                ));
            }
            losses.push(loss);
        }
        Ok((model, losses))
    }

    /// The estimated probability of the positive class.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for another number of features than the
    /// model was fitted to, or features that are not finite.
    pub fn probability(&self, features: &[f64]) -> ServiceResult<f64> {
        if features.len() != self.weights.len() || features.iter().any(|x| !x.is_finite()) {
            return Err(ServiceError::invalid(format!(
                "the model needs {} finite features",
                self.weights.len()
            )));
        }
        Ok(sigmoid(self.score(&self.standardize(features))))
    }

    /// The weights of the standardized features: how much one standard
    /// deviation of each feature moves the log odds.
    #[must_use]
    pub fn weights(&self) -> &[f64] {
        &self.weights
    }

    fn standardize(&self, features: &[f64]) -> Vec<f64> {
        features
            .iter()
            .zip(self.means.iter().zip(&self.scales))
            .map(|(x, (mean, scale))| (x - mean) / scale)
            .collect()
    }

    fn score(&self, standardized: &[f64]) -> f64 {
        self.bias
            + self
                .weights
                .iter()
                .zip(standardized)
                .map(|(weight, x)| weight * x)
                .sum::<f64>()
    }

    fn loss(&self, example: &Example) -> f64 {
        let score = self.score(&self.standardize(&example.features));
        // ln(1 + e^-s) for the positive class, ln(1 + e^s) for the other one,
        // without overflow.
        let margin = if example.positive { score } else { -score };
        (-margin.abs()).exp().ln_1p() + (-margin).max(0.0)
    }
}

fn sigmoid(score: f64) -> f64 {
    1.0 / (1.0 + (-score).exp())
}

/// Checks examples and returns the number of features.
fn check(examples: &[Example]) -> ServiceResult<usize> {
    let width = examples
        .first()
        .map(|example| example.features.len())
        .ok_or_else(|| ServiceError::invalid("there are no examples"))?;
    if examples
        .iter()
        .any(|e| e.features.len() != width || e.features.iter().any(|x| !x.is_finite()))
    {
        return Err(ServiceError::invalid(
            "the examples need the same number of finite features",
        ));
    }
    Ok(width)
}

/// Splits examples at random into a part to train on and a part to measure
/// on. The second has the share `held_back` of each class, rounded, but at
/// least one example of each, and leaves at least one of each in the first.
///
/// # Errors
///
/// [`ServiceError::InvalidInput`] when a class has fewer than two examples or
/// the share is not between 0 and 1.
pub fn split(
    examples: &[Example],
    held_back: f64,
    seed: u64,
) -> ServiceResult<(Vec<Example>, Vec<Example>)> {
    if !(held_back > 0.0 && held_back < 1.0) {
        return Err(ServiceError::invalid(
            "the share to hold back is not between 0 and 1",
        ));
    }
    let mut rng = SimRng::seed_from_u64(seed);
    let (mut training, mut test) = (Vec::new(), Vec::new());
    for class in [true, false] {
        let mut members: Vec<&Example> = examples.iter().filter(|e| e.positive == class).collect();
        if members.len() < 2 {
            return Err(ServiceError::invalid(
                "a split needs at least two examples of each class",
            ));
        }
        rng.shuffle(&mut members);
        let wanted = (members.len() as f64 * held_back).round() as usize;
        let count = wanted.clamp(1, members.len() - 1);
        test.extend(members[..count].iter().map(|e| (*e).clone()));
        training.extend(members[count..].iter().map(|e| (*e).clone()));
    }
    Ok((training, test))
}

/// What a classifier got right and wrong on examples.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evaluation {
    /// Positive examples classified as positive.
    pub true_positives: usize,
    /// Negative examples classified as positive.
    pub false_positives: usize,
    /// Negative examples classified as negative.
    pub true_negatives: usize,
    /// Positive examples classified as negative.
    pub false_negatives: usize,
    /// The probability that a positive example gets a higher score than a
    /// negative one (area under the ROC curve; ties count half). `None`
    /// without examples of both classes.
    pub roc_auc: Option<f64>,
}

impl Evaluation {
    /// Counts from pairs of (estimated probability, actual class). An example
    /// is classified as positive from a probability of 0.5.
    #[must_use]
    pub fn from_scores(scored: &[(f64, bool)]) -> Self {
        let count = |predicted: bool, actual: bool| {
            scored
                .iter()
                .filter(|(p, class)| (*p >= 0.5) == predicted && *class == actual)
                .count()
        };
        Self {
            true_positives: count(true, true),
            false_positives: count(true, false),
            true_negatives: count(false, false),
            false_negatives: count(false, true),
            roc_auc: roc_auc(scored),
        }
    }

    /// The number of examples.
    #[must_use]
    pub fn examples(&self) -> usize {
        self.true_positives + self.false_positives + self.true_negatives + self.false_negatives
    }

    /// The share classified correctly; 0 without examples.
    #[must_use]
    pub fn accuracy(&self) -> f64 {
        ratio(self.true_positives + self.true_negatives, self.examples())
    }

    /// The share of positives among those classified as positive; 0 when there
    /// are none.
    #[must_use]
    pub fn precision(&self) -> f64 {
        ratio(
            self.true_positives,
            self.true_positives + self.false_positives,
        )
    }

    /// The share of the positives that were found; 0 when there are none.
    #[must_use]
    pub fn recall(&self) -> f64 {
        ratio(
            self.true_positives,
            self.true_positives + self.false_negatives,
        )
    }

    /// The harmonic mean of precision and recall; 0 when both are.
    #[must_use]
    pub fn f1(&self) -> f64 {
        ratio(
            2 * self.true_positives,
            2 * self.true_positives + self.false_positives + self.false_negatives,
        )
    }
}

fn ratio(part: usize, whole: usize) -> f64 {
    if whole == 0 {
        0.0
    } else {
        part as f64 / whole as f64
    }
}

/// Mann-Whitney statistic by average ranks.
fn roc_auc(scored: &[(f64, bool)]) -> Option<f64> {
    let positives = scored.iter().filter(|(_, class)| *class).count();
    let negatives = scored.len() - positives;
    if positives == 0 || negatives == 0 {
        return None;
    }
    let mut sorted = scored.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (mut rank_sum, mut below) = (0.0, 0usize);
    for ties in sorted.chunk_by(|a, b| a.0 == b.0) {
        let rank = below as f64 + (ties.len() as f64 + 1.0) / 2.0;
        rank_sum += rank * ties.iter().filter(|(_, class)| *class).count() as f64;
        below += ties.len();
    }
    let (p, n) = (positives as f64, negatives as f64);
    Some((rank_sum - p * (p + 1.0) / 2.0) / (p * n))
}

/// Measures a model on examples, which should not be those it was fitted to.
///
/// # Errors
///
/// [`ServiceError::InvalidInput`] without examples, or when their features do
/// not fit the model.
pub fn evaluate(model: &LogisticRegression, examples: &[Example]) -> ServiceResult<Evaluation> {
    check(examples)?;
    let scored = examples
        .iter()
        .map(|e| Ok((model.probability(&e.features)?, e.positive)))
        .collect::<ServiceResult<Vec<_>>>()?;
    Ok(Evaluation::from_scores(&scored))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two noisy clusters; the third feature is constant.
    fn clusters(count: usize, seed: u64) -> Vec<Example> {
        let mut rng = SimRng::seed_from_u64(seed);
        (0..count)
            .map(|i| {
                let positive = i % 3 == 0;
                let centre = if positive { 2.0 } else { 0.0 };
                let x = rng.gen_normal(centre, 1.0).expect("finite");
                let y = rng.gen_normal(-100.0 * centre, 100.0).expect("finite");
                Example::new(vec![x, y, 4.0], positive)
            })
            .collect()
    }

    #[test]
    fn a_model_learns_what_is_there_and_nothing_else() {
        let examples = clusters(600, 1);
        let (training, test) = split(&examples, 0.25, 2).expect("split");
        assert_eq!((training.len(), test.len()), (450, 150));
        let options = TrainingOptions::default();
        let (model, losses) = LogisticRegression::fit(&training, &options).expect("fitted");
        assert!(losses[losses.len() - 1] < std::f64::consts::LN_2 / 2.0);
        assert!(model.weights()[0] > 0.0 && model.weights()[1] < 0.0);
        assert_eq!(model.weights()[2], 0.0);
        let measured = evaluate(&model, &test).expect("measured");
        assert!(measured.accuracy() > 0.85, "{measured:?}");
        assert!(measured.roc_auc.is_some_and(|auc| auc > 0.93));
        assert_eq!(
            LogisticRegression::fit(&training, &options)
                .expect("fitted")
                .0,
            model
        );

        // Labels that have nothing to do with the features.
        let mut rng = SimRng::seed_from_u64(3);
        let noise: Vec<Example> = clusters(1200, 4)
            .into_iter()
            .map(|e| Example::new(e.features, rng.gen_f64() < 0.5))
            .collect();
        let (training, test) = split(&noise, 0.5, 5).expect("split");
        let (model, _) = LogisticRegression::fit(&training, &options).expect("fitted");
        let auc = evaluate(&model, &test).expect("measured").roc_auc;
        assert!(auc.is_some_and(|auc| (auc - 0.5).abs() < 0.08), "{auc:?}");
    }

    #[test]
    fn the_measures_are_the_textbook_ones() {
        let measured = Evaluation::from_scores(&[
            (0.9, true),
            (0.8, false),
            (0.6, true),
            (0.6, false),
            (0.4, true),
            (0.1, false),
        ]);
        assert_eq!(measured.accuracy(), 0.5);
        assert_eq!(measured.precision(), 0.5);
        assert!((measured.recall() - 2.0 / 3.0).abs() < 1e-12);
        assert!((measured.f1() - 4.0 / 7.0).abs() < 1e-12);
        // Of nine pairs, 3 + 1.5 + 1 are in order.
        assert!((measured.roc_auc.unwrap_or(0.0) - 5.5 / 9.0).abs() < 1e-12);
        assert_eq!(Evaluation::from_scores(&[(0.9, true)]).roc_auc, None);
        assert_eq!(Evaluation::from_scores(&[]).accuracy(), 0.0);
    }

    #[test]
    fn unusable_input_is_refused() {
        let good = clusters(9, 1);
        let options = TrainingOptions::default();
        let one_class: Vec<_> = good.iter().filter(|e| e.positive).cloned().collect();
        let mut uneven = good.clone();
        uneven[0].features.pop();
        let mut infinite = good.clone();
        infinite[0].features[0] = f64::INFINITY;
        for bad in [vec![], one_class, uneven, infinite] {
            assert!(LogisticRegression::fit(&bad, &options).is_err());
        }
        let wild = TrainingOptions {
            learning_rate: f64::NAN,
            ..options.clone()
        };
        assert!(LogisticRegression::fit(&good, &wild).is_err());
        assert!(split(&good, 1.0, 0).is_err());
        assert!(split(&good[..3], 0.5, 0).is_err());
        let (model, _) = LogisticRegression::fit(&good, &options).expect("fitted");
        assert!(model.probability(&[1.0]).is_err());
    }
}
