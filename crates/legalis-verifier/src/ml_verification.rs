//! Machine Learning Verification for Legalis-Verifier
//!
//! Checks of feed-forward neural networks used in legal decision-making.
//! A [`NeuralNetworkModel`] is executed for real: it is validated and run by
//! [`network::DenseNetwork`] (dense and activation layers; the format is
//! documented there), and every number reported here comes from that
//! execution:
//!
//! - **Network verification** ([`NeuralNetworkVerifier`]): a certified upper
//!   bound on the Lipschitz constant ([`spectral`]); local robustness at
//!   given inputs only through interval bound propagation
//!   ([`NeuralNetworkVerifier::verify_network_at`]).
//! - **Adversarial robustness** ([`AdversarialRobustnessChecker`]): FGSM and
//!   PGD attacks with analytic gradients ([`attack`]); a model counts as
//!   robust only when no attack succeeds and every input is certified.
//! - **Fairness** ([`FairnessVerifier`]): demographic parity of given
//!   predictions; with true labels also equal opportunity, equalized odds
//!   and calibration ([`fairness`]).
//! - **Explainability** ([`ExplainabilityVerifier`]): gradient x input
//!   attributions and their measured fidelity, consistency and stability
//!   ([`explain`]).
//! - **Statute fit** ([`MLVerifier::verify_ml_assisted_statute`]): the
//!   statute's attributes must be model inputs and protected attributes
//!   must not be ([`statute_inputs`]).
//! - **Drift detection** ([`DriftDetector`]): covariate shift (a Gaussian
//!   approximation per feature) and prior shift between two samples; with
//!   the model's predictions also label drift and concept drift
//!   ([`drift`]).

pub mod attack;
pub mod drift;
pub mod explain;
pub mod fairness;
pub mod network;
pub mod spectral;
pub mod statute_inputs;
#[cfg(test)]
mod tests_real;

use crate::Statute;
use crate::error::VerifierError;
use legalis_core::sim_rng::SimRng;
use network::DenseNetwork;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt::Write as _;

/// The Lipschitz bound above which [`NeuralNetworkVerifier::verify_network`]
/// reports an issue. An advisory threshold of this crate, not a standard:
/// a bound this large means small input changes may move the outputs a lot.
pub const LIPSCHITZ_ADVISORY_LIMIT: f64 = 10.0;

/// The weight magnitude above which a layer is reported as possibly
/// unstable (advisory threshold of this crate).
pub const LARGE_WEIGHT_ADVISORY_LIMIT: f64 = 10.0;

/// The largest number of inputs attacked by
/// [`AdversarialRobustnessChecker::check_robustness`] (the first ones).
pub const MAX_ROBUSTNESS_INPUTS: usize = 256;

/// The default seed of the perturbations of [`ExplainabilityVerifier`].
pub const DEFAULT_EXPLANATION_SEED: u64 = 0x1e9a_115e_ed00_0001;

/// Represents a neural network layer for verification purposes
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NeuralNetworkLayer {
    /// Layer type (Dense, Conv, ReLU, etc.)
    pub layer_type: String,
    /// Input dimension
    pub input_dim: usize,
    /// Output dimension
    pub output_dim: usize,
    /// Activation function
    pub activation: Option<String>,
    /// Layer weights (flattened)
    pub weights: Vec<f64>,
    /// Layer biases
    pub biases: Vec<f64>,
}

/// Represents a neural network model used in legal decision-making
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NeuralNetworkModel {
    /// Model identifier
    pub id: String,
    /// Model name/description
    pub name: String,
    /// Network layers
    pub layers: Vec<NeuralNetworkLayer>,
    /// Input feature names
    pub input_features: Vec<String>,
    /// Output class names
    pub output_classes: Vec<String>,
    /// Model metadata
    pub metadata: HashMap<String, String>,
}

/// Neural network verification result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NeuralNetworkVerificationResult {
    /// Whether the network passed verification
    pub passed: bool,
    /// Network properties verified
    pub properties: Vec<NetworkProperty>,
    /// Issues found during verification
    pub issues: Vec<String>,
    /// Verification statistics
    pub statistics: NetworkStatistics,
}

/// Properties that can be verified about a neural network
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum NetworkProperty {
    /// Network is Lipschitz continuous with given constant
    LipschitzContinuous { constant: f64 },
    /// Network output is bounded
    OutputBounded { min: f64, max: f64 },
    /// Network is monotonic in certain inputs
    Monotonic { features: Vec<String> },
    /// Network satisfies local robustness
    LocallyRobust { epsilon: f64 },
}

/// Statistics about network verification
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkStatistics {
    /// Total number of parameters
    pub total_parameters: usize,
    /// Number of layers
    pub num_layers: usize,
    /// Maximum layer width
    pub max_layer_width: usize,
    /// Network depth
    pub depth: usize,
}

/// Adversarial robustness verification result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdversarialRobustnessResult {
    /// Whether the model is robust
    pub is_robust: bool,
    /// Adversarial examples found
    pub adversarial_examples: Vec<AdversarialExample>,
    /// Robustness metrics
    pub metrics: RobustnessMetrics,
}

/// An adversarial example that fools the model
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdversarialExample {
    /// Original input
    pub original_input: Vec<f64>,
    /// Adversarial input
    pub adversarial_input: Vec<f64>,
    /// Original prediction
    pub original_prediction: String,
    /// Adversarial prediction
    pub adversarial_prediction: String,
    /// Perturbation magnitude
    pub perturbation_magnitude: f64,
}

/// Metrics for adversarial robustness
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RobustnessMetrics {
    /// Minimum perturbation to change decision
    pub min_perturbation: f64,
    /// Average perturbation across attacks
    pub avg_perturbation: f64,
    /// Success rate of adversarial attacks
    pub attack_success_rate: f64,
}

/// Fairness verification result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FairnessVerificationResult {
    /// Whether the model is fair
    pub is_fair: bool,
    /// Fairness metrics computed
    pub metrics: Vec<FairnessMetric>,
    /// Violations detected
    pub violations: Vec<FairnessViolation>,
    /// Protected attributes analyzed
    pub protected_attributes: Vec<String>,
}

/// Types of fairness metrics
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum FairnessMetric {
    /// Demographic parity: P(Y=1|A=0) ≈ P(Y=1|A=1)
    DemographicParity {
        attribute: String,
        group1_rate: f64,
        group2_rate: f64,
        difference: f64,
    },
    /// Equal opportunity: P(Y=1|A=0,Y*=1) ≈ P(Y=1|A=1,Y*=1)
    EqualOpportunity {
        attribute: String,
        group1_tpr: f64,
        group2_tpr: f64,
        difference: f64,
    },
    /// Equalized odds: Both TPR and FPR are equal across groups
    EqualizedOdds {
        attribute: String,
        tpr_difference: f64,
        fpr_difference: f64,
    },
    /// Calibration: P(Y*=1|Y=y,A=a) is constant across groups
    Calibration {
        attribute: String,
        group1_calibration: f64,
        group2_calibration: f64,
        difference: f64,
    },
}

/// A fairness violation detected
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FairnessViolation {
    /// Type of fairness violated
    pub fairness_type: String,
    /// Protected attribute involved
    pub attribute: String,
    /// Severity (0.0 - 1.0)
    pub severity: f64,
    /// Description of the violation
    pub description: String,
}

/// Explainability verification result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExplainabilityVerificationResult {
    /// Whether explanations are adequate
    pub is_explainable: bool,
    /// Feature importance scores
    pub feature_importance: HashMap<String, f64>,
    /// Explanation quality metrics
    pub quality_metrics: ExplainabilityMetrics,
    /// Sample explanations
    pub sample_explanations: Vec<Explanation>,
}

/// Metrics for explanation quality
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExplainabilityMetrics {
    /// Fidelity: how well explanations match model behavior
    pub fidelity: f64,
    /// Consistency: how consistent explanations are
    pub consistency: f64,
    /// Stability: how stable explanations are to input changes
    pub stability: f64,
    /// Comprehensibility score (0.0 - 1.0)
    pub comprehensibility: f64,
}

/// An explanation for a model decision
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Explanation {
    /// Input instance being explained
    pub input: Vec<f64>,
    /// Model prediction
    pub prediction: String,
    /// Feature contributions to prediction
    pub feature_contributions: HashMap<String, f64>,
    /// Explanation text
    pub explanation_text: String,
}

/// Drift detection result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriftDetectionResult {
    /// Whether significant drift was detected
    pub drift_detected: bool,
    /// Type of drift detected
    pub drift_type: Vec<DriftType>,
    /// The largest measure found (see [`drift`]); a divergence can exceed 1
    /// and be infinite. NaN when the samples could not be compared.
    pub drift_magnitude: f64,
    /// Recommended action
    pub recommendation: String,
}

/// Types of drift that can be detected
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DriftType {
    /// Covariate shift: P(X) changes
    CovariateShift { kl_divergence: f64 },
    /// Prior probability shift: P(Y) changes
    PriorShift { kl_divergence: f64 },
    /// Concept drift: P(Y|X) changes
    ConceptDrift { accuracy_drop: f64 },
    /// Label drift: Distribution of labels changes
    LabelDrift { distribution_change: f64 },
}

/// Configuration for ML verification
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MLVerificationConfig {
    /// Adversarial robustness epsilon
    pub robustness_epsilon: f64,
    /// Fairness threshold (max acceptable difference)
    pub fairness_threshold: f64,
    /// Minimum fidelity for explanations
    pub min_explanation_fidelity: f64,
    /// Drift detection threshold
    pub drift_threshold: f64,
    /// Protected attributes to check for fairness
    pub protected_attributes: Vec<String>,
}

impl Default for MLVerificationConfig {
    fn default() -> Self {
        Self {
            robustness_epsilon: 0.1,
            fairness_threshold: 0.1,
            min_explanation_fidelity: 0.8,
            drift_threshold: 0.05,
            protected_attributes: vec![
                "race".to_string(),
                "gender".to_string(),
                "age_group".to_string(),
            ],
        }
    }
}

/// Neural network verifier
pub struct NeuralNetworkVerifier {
    config: MLVerificationConfig,
}

impl NeuralNetworkVerifier {
    /// Create a new neural network verifier
    pub fn new(config: MLVerificationConfig) -> Self {
        Self { config }
    }

    /// Verify properties of a neural network.
    ///
    /// The model is validated first ([`DenseNetwork::from_model`]); a model
    /// that cannot be executed fails with the reason as its only issue.
    /// Otherwise the result carries
    /// [`NetworkProperty::LipschitzContinuous`] with a certified upper bound
    /// ([`spectral::lipschitz_upper_bound`]), and issues for weights above
    /// [`LARGE_WEIGHT_ADVISORY_LIMIT`] and for a bound of at least
    /// [`LIPSCHITZ_ADVISORY_LIMIT`]. Local robustness is not claimed here:
    /// it needs inputs, see [`NeuralNetworkVerifier::verify_network_at`].
    pub fn verify_network(&self, model: &NeuralNetworkModel) -> NeuralNetworkVerificationResult {
        let mut properties = Vec::new();
        let mut issues = Vec::new();

        let total_parameters: usize = model
            .layers
            .iter()
            .map(|l| l.weights.len() + l.biases.len())
            .sum();
        let max_layer_width = model.layers.iter().map(|l| l.output_dim).max().unwrap_or(0);
        let statistics = NetworkStatistics {
            total_parameters,
            num_layers: model.layers.len(),
            max_layer_width,
            depth: model.layers.len(),
        };

        let network = match DenseNetwork::from_model(model) {
            Ok(network) => network,
            Err(err) => {
                issues.push(format!("model cannot be executed: {err}"));
                return NeuralNetworkVerificationResult {
                    passed: false,
                    properties,
                    issues,
                    statistics,
                };
            }
        };

        for (i, layer) in model.layers.iter().enumerate() {
            let max_weight = layer.weights.iter().map(|w| w.abs()).fold(0.0, f64::max);
            if max_weight > LARGE_WEIGHT_ADVISORY_LIMIT {
                issues.push(format!(
                    "Layer {} has very large weights (max: {:.2}), may indicate instability",
                    i, max_weight
                ));
            }
        }

        let lipschitz_constant = spectral::lipschitz_upper_bound(&network);
        properties.push(NetworkProperty::LipschitzContinuous {
            constant: lipschitz_constant,
        });
        if lipschitz_constant >= LIPSCHITZ_ADVISORY_LIMIT {
            issues.push(format!(
                "Lipschitz bound {:.2} is at least {LIPSCHITZ_ADVISORY_LIMIT}: small input changes may change the output a lot",
                lipschitz_constant
            ));
        }

        NeuralNetworkVerificationResult {
            passed: issues.is_empty(),
            properties,
            issues,
            statistics,
        }
    }

    /// [`NeuralNetworkVerifier::verify_network`] plus local robustness at
    /// `inputs`: [`NetworkProperty::LocallyRobust`] with the configured
    /// `robustness_epsilon` is added only when interval bound propagation
    /// certifies every input ([`DenseNetwork::certify_linf`]); each input
    /// that is not certified is an issue.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] / [`VerifierError::Unsupported`] for
    /// a model that cannot be executed or an input it cannot take, and for
    /// no inputs.
    pub fn verify_network_at(
        &self,
        model: &NeuralNetworkModel,
        inputs: &[Vec<f64>],
    ) -> Result<NeuralNetworkVerificationResult, VerifierError> {
        let network = DenseNetwork::from_model(model)?;
        if inputs.is_empty() {
            return Err(VerifierError::invalid_input(
                "local robustness needs at least one input",
            ));
        }
        let mut result = self.verify_network(model);
        let epsilon = self.config.robustness_epsilon;
        let mut all = true;
        for (i, x) in inputs.iter().enumerate() {
            if !network.certify_linf(x, epsilon)? {
                all = false;
                result.issues.push(format!(
                    "input {i}: robustness within L-infinity radius {epsilon} not certified"
                ));
            }
        }
        if all {
            result
                .properties
                .push(NetworkProperty::LocallyRobust { epsilon });
        }
        result.passed = result.issues.is_empty();
        Ok(result)
    }

    /// A certified upper bound on the Lipschitz constant of `model`
    /// (Euclidean norms; see [`spectral`]).
    ///
    /// # Errors
    ///
    /// As for [`DenseNetwork::from_model`].
    pub fn lipschitz_upper_bound(&self, model: &NeuralNetworkModel) -> Result<f64, VerifierError> {
        Ok(spectral::lipschitz_upper_bound(&DenseNetwork::from_model(
            model,
        )?))
    }
}

/// Adversarial robustness checker
pub struct AdversarialRobustnessChecker {
    config: MLVerificationConfig,
}

impl AdversarialRobustnessChecker {
    /// Create a new adversarial robustness checker
    pub fn new(config: MLVerificationConfig) -> Self {
        Self { config }
    }

    /// Check adversarial robustness of a model.
    ///
    /// The result of [`AdversarialRobustnessChecker::try_check_robustness`];
    /// when the model or an input cannot be evaluated (or there are no
    /// inputs) the model is not robust, no example is listed and the metrics
    /// are NaN (nothing was measured).
    pub fn check_robustness(
        &self,
        model: &NeuralNetworkModel,
        test_inputs: &[Vec<f64>],
    ) -> AdversarialRobustnessResult {
        self.try_check_robustness(model, test_inputs)
            .unwrap_or(AdversarialRobustnessResult {
                is_robust: false,
                adversarial_examples: Vec::new(),
                metrics: RobustnessMetrics {
                    min_perturbation: f64::NAN,
                    avg_perturbation: f64::NAN,
                    attack_success_rate: f64::NAN,
                },
            })
    }

    /// Attacks the first [`MAX_ROBUSTNESS_INPUTS`] inputs within the
    /// configured L∞ radius `robustness_epsilon` ([`attack::find_adversarial`])
    /// and certifies those the attack does not break
    /// ([`DenseNetwork::certify_linf`]).
    ///
    /// * `adversarial_examples`: inputs whose predicted class really changes;
    /// * `attack_success_rate`: their share of the inputs attacked;
    /// * `min_perturbation` / `avg_perturbation`: L∞ distances of the
    ///   examples found (an upper bound of the smallest change that flips the
    ///   decision); `min_perturbation` is infinite when none was found;
    /// * `is_robust`: no example was found **and** every input is
    ///   certified - a failed attack alone proves nothing.
    ///
    /// # Errors
    ///
    /// As for [`DenseNetwork::from_model`] and [`DenseNetwork::forward`];
    /// [`VerifierError::InvalidInput`] for no inputs or an invalid epsilon.
    pub fn try_check_robustness(
        &self,
        model: &NeuralNetworkModel,
        test_inputs: &[Vec<f64>],
    ) -> Result<AdversarialRobustnessResult, VerifierError> {
        let network = DenseNetwork::from_model(model)?;
        if test_inputs.is_empty() {
            return Err(VerifierError::invalid_input(
                "robustness needs at least one input",
            ));
        }
        let epsilon = self.config.robustness_epsilon;
        let used = &test_inputs[..test_inputs.len().min(MAX_ROBUSTNESS_INPUTS)];
        let mut adversarial_examples = Vec::new();
        let mut perturbations = Vec::new();
        let mut all_certified = true;
        for input in used {
            match self.generate_adversarial_example(&network, input)? {
                Some(example) => {
                    perturbations.push(example.perturbation_magnitude);
                    adversarial_examples.push(example);
                }
                None => {
                    if !network.certify_linf(input, epsilon)? {
                        all_certified = false;
                    }
                }
            }
        }
        let attack_success_rate = adversarial_examples.len() as f64 / used.len() as f64;
        let min_perturbation = perturbations.iter().copied().fold(f64::INFINITY, f64::min);
        let avg_perturbation = if perturbations.is_empty() {
            0.0
        } else {
            perturbations.iter().sum::<f64>() / perturbations.len() as f64
        };
        Ok(AdversarialRobustnessResult {
            is_robust: adversarial_examples.is_empty() && all_certified,
            adversarial_examples,
            metrics: RobustnessMetrics {
                min_perturbation,
                avg_perturbation,
                attack_success_rate,
            },
        })
    }

    /// An adversarial example for `input` found by FGSM / PGD, if any.
    fn generate_adversarial_example(
        &self,
        network: &DenseNetwork,
        input: &[f64],
    ) -> Result<Option<AdversarialExample>, VerifierError> {
        let found = attack::find_adversarial(
            network,
            input,
            self.config.robustness_epsilon,
            attack::DEFAULT_ATTACK_STEPS,
        )?;
        Ok(found.map(|outcome| AdversarialExample {
            original_input: input.to_vec(),
            original_prediction: class_name(network, outcome.original_class),
            adversarial_prediction: class_name(network, outcome.adversarial_class),
            perturbation_magnitude: outcome.linf_distance,
            adversarial_input: outcome.input,
        }))
    }
}

fn class_name(network: &DenseNetwork, class: usize) -> String {
    network
        .classes()
        .get(class)
        .cloned()
        .unwrap_or_else(|| format!("class {class}"))
}

/// Fairness verifier for ML models (see [`fairness`])
pub struct FairnessVerifier {
    config: MLVerificationConfig,
}

impl FairnessVerifier {
    /// Create a new fairness verifier
    pub fn new(config: MLVerificationConfig) -> Self {
        Self { config }
    }
}

/// Explainability verifier: gradient x input attributions of the model and
/// their measured quality (see [`explain`]).
pub struct ExplainabilityVerifier {
    config: MLVerificationConfig,
    seed: u64,
}

impl ExplainabilityVerifier {
    /// Create a new explainability verifier (perturbations seeded with
    /// [`DEFAULT_EXPLANATION_SEED`]).
    pub fn new(config: MLVerificationConfig) -> Self {
        Self {
            config,
            seed: DEFAULT_EXPLANATION_SEED,
        }
    }

    /// The same verifier with the perturbations seeded by `seed`.
    #[must_use]
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// Verify explainability of a model.
    ///
    /// The result of [`ExplainabilityVerifier::try_verify_explainability`];
    /// when the model or an input cannot be evaluated (or there are no
    /// inputs) the model is not explainable, the maps are empty and the
    /// metrics are NaN (nothing was measured).
    pub fn verify_explainability(
        &self,
        model: &NeuralNetworkModel,
        test_inputs: &[Vec<f64>],
    ) -> ExplainabilityVerificationResult {
        self.try_verify_explainability(model, test_inputs)
            .unwrap_or(ExplainabilityVerificationResult {
                is_explainable: false,
                feature_importance: HashMap::new(),
                quality_metrics: ExplainabilityMetrics {
                    fidelity: f64::NAN,
                    consistency: f64::NAN,
                    stability: f64::NAN,
                    comprehensibility: f64::NAN,
                },
                sample_explanations: Vec::new(),
            })
    }

    /// Explains the model on `test_inputs` and measures the explanations:
    ///
    /// * `feature_importance`: the mean absolute gradient x input
    ///   attribution of each feature over the inputs, divided by the largest
    ///   (all 0 when every attribution is 0);
    /// * `sample_explanations`: the first five inputs with the predicted
    ///   class and their attributions by feature name;
    /// * `fidelity`, `consistency`, `stability`: measured as documented in
    ///   [`explain`], with perturbations of radius `robustness_epsilon`
    ///   drawn from the verifier's seed;
    /// * `comprehensibility`: an advisory score of this crate from the
    ///   number of features with normalised importance above 0.1 (1.0 for at
    ///   most 5, 0.8 for at most 10, 0.6 above);
    /// * `is_explainable`: fidelity of at least `min_explanation_fidelity`
    ///   and comprehensibility of at least 0.6.
    ///
    /// # Errors
    ///
    /// As for [`DenseNetwork::from_model`] and [`DenseNetwork::forward`];
    /// [`VerifierError::InvalidInput`] for no inputs.
    pub fn try_verify_explainability(
        &self,
        model: &NeuralNetworkModel,
        test_inputs: &[Vec<f64>],
    ) -> Result<ExplainabilityVerificationResult, VerifierError> {
        let network = DenseNetwork::from_model(model)?;
        if test_inputs.is_empty() {
            return Err(VerifierError::invalid_input(
                "explanations need at least one input",
            ));
        }
        let used = &test_inputs[..test_inputs.len().min(explain::MAX_EXPLAINED_INPUTS)];
        let feature_importance = self.compute_feature_importance(&network, used)?;
        let sample_explanations = used
            .iter()
            .take(5)
            .map(|input| self.generate_explanation(&network, input))
            .collect::<Result<Vec<_>, _>>()?;

        let mut rng = SimRng::seed_from_u64(self.seed);
        let quality =
            explain::explanation_quality(&network, used, self.config.robustness_epsilon, &mut rng)?;
        let comprehensibility = self.compute_comprehensibility(&feature_importance);
        let quality_metrics = ExplainabilityMetrics {
            fidelity: quality.fidelity,
            consistency: quality.consistency,
            stability: quality.stability,
            comprehensibility,
        };
        let is_explainable =
            quality.fidelity >= self.config.min_explanation_fidelity && comprehensibility >= 0.6;
        Ok(ExplainabilityVerificationResult {
            is_explainable,
            feature_importance,
            quality_metrics,
            sample_explanations,
        })
    }

    /// Mean absolute gradient x input attribution per feature, normalised
    /// by the largest.
    fn compute_feature_importance(
        &self,
        network: &DenseNetwork,
        test_inputs: &[Vec<f64>],
    ) -> Result<HashMap<String, f64>, VerifierError> {
        let mut totals = vec![0.0; network.input_dim()];
        for input in test_inputs {
            let (_, attribution) = explain::gradient_times_input(network, input)?;
            for (t, a) in totals.iter_mut().zip(&attribution) {
                *t += a.abs();
            }
        }
        let max = totals.iter().copied().fold(0.0, f64::max);
        Ok(network
            .features()
            .iter()
            .zip(&totals)
            .map(|(name, t)| (name.clone(), if max > 0.0 { t / max } else { 0.0 }))
            .collect())
    }

    /// The explanation of one prediction: the predicted class and the
    /// gradient x input attribution of each feature.
    fn generate_explanation(
        &self,
        network: &DenseNetwork,
        input: &[f64],
    ) -> Result<Explanation, VerifierError> {
        let (class, attribution) = explain::gradient_times_input(network, input)?;
        let feature_contributions: HashMap<String, f64> = network
            .features()
            .iter()
            .cloned()
            .zip(attribution.iter().copied())
            .collect();

        // Largest absolute contribution first; ties in feature order.
        let mut order: Vec<usize> = (0..attribution.len()).collect();
        order.sort_by(|a, b| attribution[*b].abs().total_cmp(&attribution[*a].abs()));
        let mut explanation_text = String::from("Top contributing features:");
        for (n, i) in order.iter().take(3).enumerate() {
            let sep = if n == 0 { " " } else { ", " };
            let _ = write!(
                explanation_text,
                "{sep}{} ({:.4})",
                network.features()[*i],
                attribution[*i]
            );
        }
        Ok(Explanation {
            input: input.to_vec(),
            prediction: class_name(network, class),
            feature_contributions,
            explanation_text,
        })
    }

    /// Advisory comprehensibility score (see
    /// [`ExplainabilityVerifier::try_verify_explainability`]).
    fn compute_comprehensibility(&self, feature_importance: &HashMap<String, f64>) -> f64 {
        let num_important = feature_importance.values().filter(|&&v| v > 0.1).count();
        if num_important <= 5 {
            1.0
        } else if num_important <= 10 {
            0.8
        } else {
            0.6
        }
    }
}

/// Drift detector for learned policies (see [`drift`])
pub struct DriftDetector {
    config: MLVerificationConfig,
}

impl DriftDetector {
    /// Create a new drift detector
    pub fn new(config: MLVerificationConfig) -> Self {
        Self { config }
    }
}

/// Unified ML verification coordinator: network, robustness, explainability
/// and statute fit. Fairness ([`FairnessVerifier`]) and drift
/// ([`DriftDetector`]) need predictions and labels and are run on their own.
pub struct MLVerifier {
    config: MLVerificationConfig,
    network_verifier: NeuralNetworkVerifier,
    robustness_checker: AdversarialRobustnessChecker,
    explainability_verifier: ExplainabilityVerifier,
}

/// [`MLVerificationReport`] together with the statute check behind its
/// `overall_passed`.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct MlStatuteVerification {
    /// The report.
    pub report: MLVerificationReport,
    /// How the model's inputs fit the statute.
    pub statute_check: statute_inputs::StatuteModelCheck,
}

impl MLVerifier {
    /// Create a new ML verifier
    pub fn new(config: MLVerificationConfig) -> Self {
        Self {
            network_verifier: NeuralNetworkVerifier::new(config.clone()),
            robustness_checker: AdversarialRobustnessChecker::new(config.clone()),
            explainability_verifier: ExplainabilityVerifier::new(config.clone()),
            config,
        }
    }

    /// The same verifier with the explanation perturbations seeded by
    /// `seed`.
    #[must_use]
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.explainability_verifier = self.explainability_verifier.with_seed(seed);
        self
    }

    /// Perform comprehensive ML verification.
    ///
    /// `overall_passed` is true only when the network verification passed,
    /// the model is robust and explainable on `test_data`, and the model
    /// fits the statute (see
    /// [`MLVerifier::verify_ml_assisted_statute_detailed`]).
    pub fn verify_ml_assisted_statute(
        &self,
        statute: &Statute,
        model: &NeuralNetworkModel,
        test_data: &[Vec<f64>],
    ) -> MLVerificationReport {
        self.verify_ml_assisted_statute_detailed(statute, model, test_data)
            .report
    }

    /// [`MLVerifier::verify_ml_assisted_statute`] with the statute check:
    /// every attribute the statute reads must be a model input, and no
    /// configured protected attribute may be one
    /// ([`statute_inputs::check_model_against_statute`]).
    pub fn verify_ml_assisted_statute_detailed(
        &self,
        statute: &Statute,
        model: &NeuralNetworkModel,
        test_data: &[Vec<f64>],
    ) -> MlStatuteVerification {
        let network_result = self.network_verifier.verify_network(model);
        let robustness_result = self.robustness_checker.check_robustness(model, test_data);
        let explainability_result = self
            .explainability_verifier
            .verify_explainability(model, test_data);
        let statute_check = statute_inputs::check_model_against_statute(
            statute,
            model,
            &self.config.protected_attributes,
        );
        let overall_passed = network_result.passed
            && robustness_result.is_robust
            && explainability_result.is_explainable
            && statute_check.passed();
        MlStatuteVerification {
            report: MLVerificationReport {
                network_verification: network_result,
                robustness_verification: robustness_result,
                explainability_verification: explainability_result,
                overall_passed,
            },
            statute_check,
        }
    }
}

/// Comprehensive ML verification report
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MLVerificationReport {
    /// Network verification results
    pub network_verification: NeuralNetworkVerificationResult,
    /// Robustness verification results
    pub robustness_verification: AdversarialRobustnessResult,
    /// Explainability verification results
    pub explainability_verification: ExplainabilityVerificationResult,
    /// Overall pass/fail
    pub overall_passed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_model() -> NeuralNetworkModel {
        NeuralNetworkModel {
            id: "test-model-1".to_string(),
            name: "Test Legal Decision Model".to_string(),
            layers: vec![
                NeuralNetworkLayer {
                    layer_type: "Dense".to_string(),
                    input_dim: 10,
                    output_dim: 5,
                    activation: Some("relu".to_string()),
                    weights: vec![0.5; 50],
                    biases: vec![0.1; 5],
                },
                NeuralNetworkLayer {
                    layer_type: "Dense".to_string(),
                    input_dim: 5,
                    output_dim: 2,
                    activation: Some("softmax".to_string()),
                    weights: vec![0.3; 10],
                    biases: vec![0.0; 2],
                },
            ],
            input_features: vec![
                "age".to_string(),
                "income".to_string(),
                "credit_score".to_string(),
                "employment_years".to_string(),
                "debt_ratio".to_string(),
                "has_collateral".to_string(),
                "num_dependents".to_string(),
                "education_level".to_string(),
                "loan_amount".to_string(),
                "loan_term".to_string(),
            ],
            output_classes: vec!["deny".to_string(), "approve".to_string()],
            metadata: HashMap::new(),
        }
    }

    #[test]
    fn test_neural_network_verification() {
        let config = MLVerificationConfig::default();
        let verifier = NeuralNetworkVerifier::new(config);
        let model = create_test_model();

        let result = verifier.verify_network(&model);

        assert!(result.passed);
        assert_eq!(result.statistics.num_layers, 2);
        assert_eq!(result.statistics.total_parameters, 67); // 50 weights + 5 biases + 10 weights + 2 biases
        assert!(!result.properties.is_empty());
    }

    #[test]
    fn test_adversarial_robustness() {
        let config = MLVerificationConfig::default();
        let checker = AdversarialRobustnessChecker::new(config);
        let model = create_test_model();
        let test_inputs = vec![vec![0.5; 10], vec![0.7; 10], vec![0.3; 10]];

        let result = checker.check_robustness(&model, &test_inputs);

        assert!(result.metrics.attack_success_rate <= 1.0);
        assert!(result.metrics.min_perturbation >= 0.0);
    }

    #[test]
    fn test_fairness_verification() {
        let config = MLVerificationConfig::default();
        let verifier = FairnessVerifier::new(config);

        let predictions = vec![
            (vec![0.5], true),
            (vec![0.6], true),
            (vec![0.4], false),
            (vec![0.7], true),
            (vec![0.3], false),
            (vec![0.8], true),
        ];

        let protected = vec![(
            "gender".to_string(),
            vec![false, false, false, true, true, true],
        )];

        let result = verifier.verify_fairness(&predictions, &protected);

        assert!(!result.metrics.is_empty());
        assert_eq!(result.protected_attributes.len(), 1);
    }

    #[test]
    fn test_explainability_verification() {
        let config = MLVerificationConfig::default();
        let verifier = ExplainabilityVerifier::new(config);
        let model = create_test_model();
        let test_inputs = vec![vec![0.5; 10], vec![0.7; 10]];

        let result = verifier.verify_explainability(&model, &test_inputs);

        assert!(!result.feature_importance.is_empty());
        assert!(result.quality_metrics.fidelity >= 0.0);
        assert!(result.quality_metrics.fidelity <= 1.0);
        assert!(!result.sample_explanations.is_empty());
    }

    #[test]
    fn test_drift_detection() {
        let config = MLVerificationConfig::default();
        let detector = DriftDetector::new(config);

        let reference_data = vec![vec![0.5, 0.5], vec![0.6, 0.6], vec![0.4, 0.4]];
        let current_data = vec![vec![0.8, 0.8], vec![0.9, 0.9], vec![0.7, 0.7]];
        let reference_labels = vec![true, true, false];
        let current_labels = vec![true, false, true];

        let result = detector.detect_drift(
            &reference_data,
            &current_data,
            &reference_labels,
            &current_labels,
        );

        assert!(result.drift_magnitude >= 0.0);
        assert!(!result.recommendation.is_empty());
    }

    #[test]
    fn test_ml_verifier_integration() {
        let config = MLVerificationConfig::default();
        let verifier = MLVerifier::new(config);
        let _model = create_test_model();

        assert!(verifier.config.robustness_epsilon > 0.0);
        assert!(verifier.config.fairness_threshold > 0.0);
    }

    #[test]
    fn test_fairness_metric_demographic_parity() {
        let metric = FairnessMetric::DemographicParity {
            attribute: "gender".to_string(),
            group1_rate: 0.7,
            group2_rate: 0.65,
            difference: 0.05,
        };

        match metric {
            FairnessMetric::DemographicParity { difference, .. } => {
                assert!(difference < 0.1);
            }
            _ => panic!("Wrong metric type"),
        }
    }

    #[test]
    fn test_drift_type_covariate_shift() {
        let drift = DriftType::CovariateShift {
            kl_divergence: 0.15,
        };

        match drift {
            DriftType::CovariateShift { kl_divergence } => {
                assert!(kl_divergence > 0.0);
            }
            _ => panic!("Wrong drift type"),
        }
    }

    #[test]
    fn test_explanation_generation() {
        let explanation = Explanation {
            input: vec![0.5, 0.6],
            prediction: "approve".to_string(),
            feature_contributions: {
                let mut map = HashMap::new();
                map.insert("feature1".to_string(), 0.3);
                map.insert("feature2".to_string(), 0.7);
                map
            },
            explanation_text: "Feature2 had the highest contribution".to_string(),
        };

        assert_eq!(explanation.prediction, "approve");
        assert_eq!(explanation.feature_contributions.len(), 2);
    }

    #[test]
    fn test_config_defaults() {
        let config = MLVerificationConfig::default();

        assert_eq!(config.robustness_epsilon, 0.1);
        assert_eq!(config.fairness_threshold, 0.1);
        assert_eq!(config.min_explanation_fidelity, 0.8);
        assert!(config.protected_attributes.contains(&"race".to_string()));
    }

    #[test]
    fn test_network_statistics() {
        let stats = NetworkStatistics {
            total_parameters: 1000,
            num_layers: 3,
            max_layer_width: 128,
            depth: 3,
        };

        assert_eq!(stats.total_parameters, 1000);
        assert_eq!(stats.depth, stats.num_layers);
    }
}
