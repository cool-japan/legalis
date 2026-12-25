//! Tests of the executed ML verification. Reference values were computed
//! independently (by hand or with numpy) and are quoted next to each test.

use super::explain::{Neighbourhood, explanation_quality, fidelity_over, spearman, stability_over};
use super::network::{Activation, DenseNetwork};
use super::spectral::spectral_norm_upper_bound;
use super::*;
use legalis_core::{ComparisonOp, Condition, Effect, EffectType};
use proptest::prelude::*;

fn dense(
    input_dim: usize,
    output_dim: usize,
    weights: Vec<f64>,
    biases: Vec<f64>,
    activation: Option<&str>,
) -> NeuralNetworkLayer {
    NeuralNetworkLayer {
        layer_type: "Dense".to_string(),
        input_dim,
        output_dim,
        activation: activation.map(str::to_string),
        weights,
        biases,
    }
}

fn model(
    layers: Vec<NeuralNetworkLayer>,
    features: &[&str],
    classes: &[&str],
) -> NeuralNetworkModel {
    NeuralNetworkModel {
        id: "m".to_string(),
        name: "m".to_string(),
        layers,
        input_features: features.iter().map(|s| s.to_string()).collect(),
        output_classes: classes.iter().map(|s| s.to_string()).collect(),
        metadata: HashMap::new(),
    }
}

fn config(epsilon: f64) -> MLVerificationConfig {
    MLVerificationConfig {
        robustness_epsilon: epsilon,
        ..MLVerificationConfig::default()
    }
}

/// z0 = x, z1 = 0.5: class "high" for x > 0.5, "low" below.
fn boundary_model() -> NeuralNetworkModel {
    model(
        vec![dense(1, 2, vec![1.0, 0.0], vec![0.0, 0.5], None)],
        &["score"],
        &["high", "low"],
    )
}

#[test]
fn spectral_bounds_match_independent_values() {
    // All-ones 4x4: singular values 4, 0, 0, 0.
    let ones = spectral_norm_upper_bound(&[1.0; 16], 4, 4).unwrap_or(f64::NAN);
    assert!((4.0..4.0 + 1e-9).contains(&ones), "{ones}");
    // Identity 4x4: 1 (the Frobenius norm and the 0.1.6 formula give 2).
    let mut identity = vec![0.0; 16];
    for i in 0..4 {
        identity[i * 4 + i] = 1.0;
    }
    let id = spectral_norm_upper_bound(&identity, 4, 4).unwrap_or(f64::NAN);
    assert!((1.0..1.0 + 1e-9).contains(&id), "{id}");
    // numpy.linalg.norm([[1,2],[3,4]], 2) = 5.464985704219043.
    let two = spectral_norm_upper_bound(&[1.0, 2.0, 3.0, 4.0], 2, 2).unwrap_or(f64::NAN);
    assert!(
        (5.464985704219043..5.464985704219043 + 1e-9).contains(&two),
        "{two}"
    );
    // numpy: 2.8328355648326364 for this 6x3 matrix.
    let a = [
        0.5, -1.2, 0.3, 2.0, 0.1, -0.7, 0.0, 0.9, 1.1, -0.4, 0.6, 0.8, 1.5, -0.3, 0.2, 0.7, 0.7,
        -0.9,
    ];
    let six = spectral_norm_upper_bound(&a, 6, 3).unwrap_or(f64::NAN);
    assert!(
        (2.8328355648326364..2.8328355648326364 + 1e-9).contains(&six),
        "{six}"
    );
    assert_eq!(spectral_norm_upper_bound(&[1.0, 2.0], 2, 2), None);
}

#[test]
fn lipschitz_bound_is_the_product_of_layer_bounds() -> Result<(), VerifierError> {
    let mut identity = vec![0.0; 16];
    for i in 0..4 {
        identity[i * 4 + i] = 1.0;
    }
    let m = model(
        vec![dense(4, 4, identity, vec![0.0; 4], Some("relu"))],
        &["a", "b", "c", "d"],
        &["w", "x", "y", "z"],
    );
    let verifier = NeuralNetworkVerifier::new(MLVerificationConfig::default());
    let bound = verifier.lipschitz_upper_bound(&m)?;
    assert!((1.0..1.0 + 1e-9).contains(&bound), "{bound}");

    // 2 * 3 (diagonal layers) * 1/4 (sigmoid).
    let m = model(
        vec![
            dense(
                2,
                2,
                vec![2.0, 0.0, 0.0, 1.0],
                vec![0.0; 2],
                Some("sigmoid"),
            ),
            dense(2, 2, vec![3.0, 0.0, 0.0, -1.0], vec![0.0; 2], None),
        ],
        &["a", "b"],
        &["x", "y"],
    );
    let bound = verifier.lipschitz_upper_bound(&m)?;
    assert!((1.5..1.5 + 1e-9).contains(&bound), "{bound}");
    Ok(())
}

#[test]
fn verify_network_claims_no_robustness_without_inputs() {
    let verifier = NeuralNetworkVerifier::new(MLVerificationConfig::default());
    let result = verifier.verify_network(&boundary_model());
    assert!(result.passed);
    assert!(
        !result
            .properties
            .iter()
            .any(|p| matches!(p, NetworkProperty::LocallyRobust { .. }))
    );
    // A model that cannot be executed fails.
    let mut broken = boundary_model();
    broken.layers[0].weights.pop();
    let result = verifier.verify_network(&broken);
    assert!(!result.passed);
    assert!(result.issues[0].contains("cannot be executed"));
    // Unknown layer kinds and activations are refused.
    let mut conv = boundary_model();
    conv.layers[0].layer_type = "Conv2D".to_string();
    assert!(
        DenseNetwork::from_model(&conv)
            .err()
            .is_some_and(|e| e.is_unsupported())
    );
    let mut gelu = boundary_model();
    gelu.layers[0].activation = Some("gelu".to_string());
    assert!(DenseNetwork::from_model(&gelu).is_err());
}

#[test]
fn local_robustness_needs_a_certificate_at_the_inputs() -> Result<(), VerifierError> {
    let m = boundary_model();
    // At x = 0.6: outputs (0.6, 0.5). Within 0.05 the box is
    // z0 in [0.55, 0.65] > 0.5: certified. Within 0.2 it is not.
    let net = DenseNetwork::from_model(&m)?;
    assert!(net.certify_linf(&[0.6], 0.05)?);
    assert!(!net.certify_linf(&[0.6], 0.2)?);
    let robust = NeuralNetworkVerifier::new(config(0.05)).verify_network_at(&m, &[vec![0.6]])?;
    assert!(
        robust
            .properties
            .iter()
            .any(|p| matches!(p, NetworkProperty::LocallyRobust { epsilon } if *epsilon == 0.05))
    );
    let fragile = NeuralNetworkVerifier::new(config(0.2)).verify_network_at(&m, &[vec![0.6]])?;
    assert!(!fragile.passed);
    Ok(())
}

#[test]
fn constant_model_has_no_adversarial_example() -> Result<(), VerifierError> {
    // Zero weights: the output is the bias (0.3, 0.7) for every input.
    let m = model(
        vec![dense(3, 2, vec![0.0; 6], vec![0.3, 0.7], Some("softmax"))],
        &["a", "b", "c"],
        &["deny", "approve"],
    );
    let checker = AdversarialRobustnessChecker::new(config(0.5));
    let result = checker.try_check_robustness(&m, &[vec![0.1, 0.2, 0.3], vec![5.0, -5.0, 1.0]])?;
    assert!(result.adversarial_examples.is_empty());
    assert_eq!(result.metrics.attack_success_rate, 0.0);
    assert!(result.is_robust);
    Ok(())
}

#[test]
fn attack_finds_the_hand_computed_example() -> Result<(), VerifierError> {
    // x = 0.6, eps = 0.2: the margin gradient is d(0.5 - x)/dx = -1, so the
    // FGSM step gives x' = 0.4, where z0 = 0.4 < 0.5: class "low".
    let checker = AdversarialRobustnessChecker::new(config(0.2));
    let result = checker.try_check_robustness(&boundary_model(), &[vec![0.6]])?;
    assert!(!result.is_robust);
    assert_eq!(result.adversarial_examples.len(), 1);
    let ex = &result.adversarial_examples[0];
    assert_eq!(ex.adversarial_input.len(), 1);
    assert!((ex.adversarial_input[0] - 0.4).abs() < 1e-12);
    assert_eq!(ex.original_prediction, "high");
    assert_eq!(ex.adversarial_prediction, "low");
    assert!((ex.perturbation_magnitude - 0.2).abs() < 1e-12);
    // Far from the boundary nothing is found and the input is certified.
    let result = checker.try_check_robustness(&boundary_model(), &[vec![2.0]])?;
    assert!(result.is_robust);
    assert_eq!(result.metrics.min_perturbation, f64::INFINITY);
    // No inputs: an error, and NaN metrics from the legacy entry point.
    assert!(
        checker
            .try_check_robustness(&boundary_model(), &[])
            .is_err()
    );
    let legacy = checker.check_robustness(&boundary_model(), &[]);
    assert!(!legacy.is_robust && legacy.metrics.attack_success_rate.is_nan());
    Ok(())
}

#[test]
fn gradients_match_central_differences() -> Result<(), VerifierError> {
    let m = model(
        vec![
            dense(
                3,
                4,
                vec![
                    0.5, -1.0, 0.3, 0.2, 0.8, -0.6, -0.4, 0.1, 0.9, 1.2, -0.3, 0.4,
                ],
                vec![0.1, -0.2, 0.05, 0.0],
                Some("tanh"),
            ),
            dense(
                4,
                3,
                vec![
                    0.3, -0.5, 0.8, 0.1, -0.7, 0.2, 0.4, 0.6, 0.5, 0.5, -0.2, -0.9,
                ],
                vec![0.0, 0.1, -0.1],
                Some("sigmoid"),
            ),
            NeuralNetworkLayer {
                layer_type: "Softmax".to_string(),
                input_dim: 3,
                output_dim: 3,
                activation: None,
                weights: vec![],
                biases: vec![],
            },
        ],
        &["a", "b", "c"],
        &["x", "y", "z"],
    );
    let net = DenseNetwork::from_model(&m)?;
    let x = [0.3, -0.7, 1.1];
    let w = [0.2, -1.0, 0.5];
    let grad = net.gradient(&x, &w)?;
    let f = |p: &[f64]| -> Result<f64, VerifierError> {
        Ok(net.forward(p)?.iter().zip(&w).map(|(a, b)| a * b).sum())
    };
    let h = 1e-6;
    for i in 0..3 {
        let mut up = x;
        let mut down = x;
        up[i] += h;
        down[i] -= h;
        let numeric = (f(&up)? - f(&down)?) / (2.0 * h);
        assert!(
            (numeric - grad[i]).abs() < 1e-8,
            "{i}: {numeric} vs {}",
            grad[i]
        );
    }
    Ok(())
}

#[test]
fn fidelity_is_r_squared_of_the_linear_explanation() -> Result<(), VerifierError> {
    // f(x) = relu(x) at x = 0.1 with deltas -0.3, -0.1, 0.1, 0.3:
    // actual 0, 0, 0.2, 0.4; explanation -0.2, 0, 0.2, 0.4;
    // R^2 = 1 - 0.04 / 0.11 = 0.6363636363636364 (numpy).
    let m = model(
        vec![dense(1, 1, vec![1.0], vec![0.0], Some("relu"))],
        &["x"],
        &["yes"],
    );
    let net = DenseNetwork::from_model(&m)?;
    let cases = [Neighbourhood {
        point: vec![0.1],
        deltas: vec![vec![-0.3], vec![-0.1], vec![0.1], vec![0.3]],
    }];
    let r2 = fidelity_over(&net, &cases)?;
    assert!((r2 - 0.6363636363636364).abs() < 1e-12, "{r2}");
    Ok(())
}

#[test]
fn linear_models_are_explained_exactly() -> Result<(), VerifierError> {
    let m = model(
        vec![dense(
            3,
            2,
            vec![1.0, -2.0, 0.0, 0.5, 0.5, 0.0],
            vec![0.0, 0.0],
            None,
        )],
        &["income", "debt", "unused"],
        &["deny", "approve"],
    );
    let verifier = ExplainabilityVerifier::new(config(0.1)).with_seed(7);
    let inputs = vec![vec![3.0, 1.0, 9.0], vec![0.2, 0.4, -1.0]];
    let result = verifier.try_verify_explainability(&m, &inputs)?;
    // Exact up to rounding of the forward pass.
    assert!(1.0 - result.quality_metrics.fidelity < 1e-12);
    assert!(1.0 - result.quality_metrics.consistency < 1e-12);
    assert!(result.is_explainable);
    // Input (3, 1, 9): outputs deny = 3 - 2 = 1, approve = 2. Predicted
    // "approve"; attributions 0.5*3 = 1.5, 0.5*1 = 0.5, 0*9 = 0.
    let first = &result.sample_explanations[0];
    assert_eq!(first.prediction, "approve");
    assert_eq!(first.feature_contributions.get("income"), Some(&1.5));
    assert_eq!(first.feature_contributions.get("debt"), Some(&0.5));
    assert_eq!(first.feature_contributions.get("unused"), Some(&0.0));
    assert!(
        first
            .explanation_text
            .starts_with("Top contributing features: income")
    );
    assert_eq!(result.feature_importance.get("unused"), Some(&0.0));
    Ok(())
}

#[test]
fn nonlinear_models_measure_below_one() -> Result<(), VerifierError> {
    let m = model(
        vec![
            dense(
                2,
                3,
                vec![3.0, -2.0, -1.5, 2.5, 1.0, 1.0],
                vec![0.1, -0.2, 0.0],
                Some("tanh"),
            ),
            dense(
                3,
                2,
                vec![2.0, -1.0, 0.5, -1.5, 2.0, 1.0],
                vec![0.0, 0.0],
                Some("softmax"),
            ),
        ],
        &["a", "b"],
        &["x", "y"],
    );
    let result = ExplainabilityVerifier::new(config(0.5))
        .try_verify_explainability(&m, &[vec![0.1, 0.05], vec![-0.2, 0.3]])?;
    let q = &result.quality_metrics;
    assert!(q.fidelity < 1.0 && q.fidelity >= 0.0);
    assert!((-1.0..=1.0).contains(&q.stability));
    // Same seed, same numbers; another seed, other perturbations.
    let again = ExplainabilityVerifier::new(config(0.5))
        .try_verify_explainability(&m, &[vec![0.1, 0.05], vec![-0.2, 0.3]])?;
    assert_eq!(again.quality_metrics.fidelity, q.fidelity);
    Ok(())
}

#[test]
fn stability_is_the_rank_agreement_under_perturbation() -> Result<(), VerifierError> {
    // f(x) = x0 + x1 + x2: attributions are the inputs themselves. At
    // (1, 2, 3) the delta (0, 1, -1) gives (1, 3, 2): rho = 0.5; the zero
    // delta gives rho = 1. Mean 0.75.
    let m = model(
        vec![dense(3, 1, vec![1.0, 1.0, 1.0], vec![0.0], None)],
        &["a", "b", "c"],
        &["score"],
    );
    let net = DenseNetwork::from_model(&m)?;
    let cases = [Neighbourhood {
        point: vec![1.0, 2.0, 3.0],
        deltas: vec![vec![0.0, 1.0, -1.0], vec![0.0, 0.0, 0.0]],
    }];
    let stability = stability_over(&net, &cases)?;
    assert!((stability - 0.75).abs() < 1e-12, "{stability}");
    // Radius 0: every perturbation is zero, every measure is exact.
    let mut rng = SimRng::seed_from_u64(1);
    let quality = explanation_quality(&net, &[vec![1.0, 2.0, 3.0]], 0.0, &mut rng)?;
    assert_eq!(quality.stability, 1.0);
    assert_eq!(quality.fidelity, 1.0);
    Ok(())
}

#[test]
fn spearman_matches_hand_values() {
    // Ranks (1,2,3) and (3,2,1): rho = -1. (1,2,3) and (1,3,2): 0.5.
    let close = |v: Option<f64>, want: f64| v.is_some_and(|x| (x - want).abs() < 1e-12);
    assert!(close(spearman(&[1.0, 2.0, 3.0], &[3.0, 2.0, 1.0]), -1.0));
    assert!(close(spearman(&[1.0, 2.0, 3.0], &[1.0, 3.0, 2.0]), 0.5));
    // Ties share their mean rank: (1, 2.5, 2.5) against (1, 2, 3):
    // rho = 1.5 / sqrt(1.5 * 2) = 0.8660254037844387.
    assert!(close(
        spearman(&[0.0, 5.0, 5.0], &[1.0, 2.0, 3.0]),
        0.8660254037844387
    ));
    assert_eq!(spearman(&[1.0, 1.0], &[2.0, 2.0]), Some(1.0));
    assert_eq!(spearman(&[1.0, 1.0], &[1.0, 2.0]), Some(0.0));
    assert_eq!(spearman(&[1.0], &[1.0, 2.0]), None);
}

fn statute() -> Statute {
    Statute::new("loan", "Loan", Effect::new(EffectType::Grant, "loan"))
        .with_precondition(Condition::Income {
            operator: ComparisonOp::GreaterOrEqual,
            value: 1000,
        })
        .with_precondition(Condition::AttributeEquals {
            key: "Debt".to_string(),
            value: "low".to_string(),
        })
}

/// Linear, far from its boundary at the test points, both inputs used.
fn fitting_model() -> NeuralNetworkModel {
    model(
        vec![dense(2, 2, vec![1.0, 0.0, 0.0, 1.0], vec![0.0, 0.0], None)],
        &["income", "debt"],
        &["deny", "approve"],
    )
}

#[test]
fn overall_result_is_the_conjunction_of_real_checks() {
    let verifier = MLVerifier::new(config(0.1));
    let data = vec![vec![5.0, 1.0], vec![1.0, 4.0]];
    let report = verifier.verify_ml_assisted_statute(&statute(), &fitting_model(), &data);
    assert!(report.network_verification.passed);
    assert!(report.robustness_verification.is_robust);
    assert!(report.explainability_verification.is_explainable);
    assert!(report.overall_passed);

    // Not robust: a test point next to the boundary.
    let near = vec![vec![1.05, 1.0]];
    let report = verifier.verify_ml_assisted_statute(&statute(), &fitting_model(), &near);
    assert!(!report.robustness_verification.is_robust);
    assert!(!report.overall_passed);

    // Missing input and protected input.
    let mut renamed = fitting_model();
    renamed.input_features = vec!["income".to_string(), "gender".to_string()];
    let detailed = verifier.verify_ml_assisted_statute_detailed(&statute(), &renamed, &data);
    assert_eq!(
        detailed.statute_check.missing_inputs,
        vec!["Debt".to_string()]
    );
    assert_eq!(
        detailed.statute_check.protected_inputs,
        vec!["gender".to_string()]
    );
    assert!(!detailed.report.overall_passed);
}

#[test]
fn activation_names_parse() {
    assert_eq!(Activation::parse(None).ok(), Some(Activation::Linear));
    assert_eq!(Activation::parse(Some("ReLU")).ok(), Some(Activation::Relu));
    assert!(Activation::parse(Some("swish")).is_err());
}

fn layer_strategy() -> impl Strategy<Value = NeuralNetworkLayer> {
    (
        prop_oneof![
            Just("Dense".to_string()),
            Just("ReLU".to_string()),
            Just("Softmax".to_string()),
            Just("conv".to_string()),
            ".{0,6}"
        ],
        0usize..5,
        0usize..5,
        proptest::option::of(prop_oneof![
            Just("relu".to_string()),
            Just("tanh".to_string()),
            Just("x".to_string())
        ]),
        proptest::collection::vec(
            prop_oneof![-3.0f64..3.0, Just(f64::NAN), Just(f64::INFINITY)],
            0..30,
        ),
        proptest::collection::vec(-3.0f64..3.0, 0..6),
    )
        .prop_map(
            |(layer_type, input_dim, output_dim, activation, weights, biases)| NeuralNetworkLayer {
                layer_type,
                input_dim,
                output_dim,
                activation,
                weights,
                biases,
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Mutations of a valid model and its inputs never panic: they are
    /// refused or evaluated.
    #[test]
    fn mutated_models_never_panic(
        layers in proptest::collection::vec(layer_strategy(), 0..4),
        features in 0usize..5,
        classes in 0usize..5,
        input in proptest::collection::vec(-2.0f64..2.0, 0..5),
    ) {
        let names: Vec<String> = (0..features).map(|i| format!("f{i}")).collect();
        let class_names: Vec<String> = (0..classes).map(|i| format!("c{i}")).collect();
        let m = NeuralNetworkModel {
            id: String::new(),
            name: String::new(),
            layers,
            input_features: names,
            output_classes: class_names,
            metadata: HashMap::new(),
        };
        let verifier = MLVerifier::new(config(0.1));
        let _ = verifier.verify_ml_assisted_statute(&statute(), &m, std::slice::from_ref(&input));
        if let Ok(net) = DenseNetwork::from_model(&m) {
            let _ = net.forward(&input);
            let _ = net.certify_linf(&input, 0.1);
        }
    }

    /// Interval bounds contain the outputs of points inside the box.
    #[test]
    fn interval_bounds_contain_sampled_outputs(
        weights in proptest::collection::vec(-2.0f64..2.0, 6),
        weights2 in proptest::collection::vec(-2.0f64..2.0, 6),
        x in proptest::collection::vec(-1.0f64..1.0, 2),
        t in proptest::collection::vec(-1.0f64..1.0, 2),
        eps in 0.0f64..0.5,
    ) {
        let m = model(
            vec![
                dense(2, 3, weights, vec![0.1, -0.1, 0.0], Some("tanh")),
                dense(3, 2, weights2, vec![0.0, 0.2], Some("softmax")),
            ],
            &["a", "b"],
            &["y", "n"],
        );
        let net = DenseNetwork::from_model(&m).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let lower: Vec<f64> = x.iter().map(|v| v - eps).collect();
        let upper: Vec<f64> = x.iter().map(|v| v + eps).collect();
        let (lo, hi) = net.output_bounds(&lower, &upper).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let inside: Vec<f64> = x.iter().zip(&t).map(|(v, s)| v + s * eps).collect();
        let out = net.forward(&inside).map_err(|e| TestCaseError::fail(e.to_string()))?;
        for i in 0..2 {
            prop_assert!(lo[i] <= out[i] && out[i] <= hi[i]);
        }
    }
}
