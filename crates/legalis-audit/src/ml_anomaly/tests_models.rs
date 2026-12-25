//! Tests of the three models against independently computed values.
//!
//! The LOF and one-class SVM values come from scikit-learn 1.8.0
//! (`LocalOutlierFactor(n_neighbors=3, novelty=True)` and
//! `OneClassSVM(kernel="rbf", gamma=.., nu=.., tol=1e-12, shrinking=False)`,
//! which wraps LIBSVM); the Isolation Forest expectations from an exact
//! recursion over the split intervals (the path length expected under
//! uniform thresholds, not a sample). The script that printed them is kept
//! with the work notes of this change, not in the repository.

use super::iforest::{IsolationForest, IsolationForestParams, average_path_length};
use super::lof::LocalOutlierFactor;
use super::ocsvm::{Gamma, OneClassSvm, OneClassSvmParams};
use super::*;
use crate::{Actor, DecisionContext, DecisionResult, EventType};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn train_set() -> Vec<Vec<f64>> {
    [
        [0.0, 0.0],
        [0.5, 0.2],
        [1.0, 0.1],
        [0.3, 0.9],
        [1.2, 1.1],
        [0.8, 0.6],
        [0.1, 0.4],
        [1.5, 0.3],
        [0.6, 1.4],
        [0.9, 0.95],
        [0.2, 1.2],
        [1.3, 0.7],
    ]
    .iter()
    .map(|p| p.to_vec())
    .collect()
}

fn queries() -> Vec<Vec<f64>> {
    [[0.7, 0.5], [3.0, 3.0], [-1.0, 0.2], [0.4, 0.6], [1.0, 2.0]]
        .iter()
        .map(|p| p.to_vec())
        .collect()
}

fn close(actual: f64, expected: f64, tolerance: f64) -> bool {
    (actual - expected).abs() <= tolerance
}

#[test]
fn one_class_svm_matches_libsvm() -> TestResult {
    let params = OneClassSvmParams::default()
        .with_nu(0.3)
        .with_gamma(Gamma::Value(0.5))
        .with_tolerance(1e-12);
    let svm = OneClassSvm::fit(&train_set(), params)?;
    let expected = [
        0.327_958_349_124_907_84,
        -2.142_328_720_833_546_6,
        -1.264_656_278_723_813_1,
        0.294_100_133_834_401_15,
        -0.804_270_201_572_125_5,
    ];
    for (q, e) in queries().iter().zip(expected) {
        let d = svm.decision_function(q)?;
        assert!(close(d, e, 1e-6), "{d} vs {e}");
    }
    assert!(close(svm.rho(), 2.172_554_850_942_628, 1e-6));
    assert!(close(svm.coefficients().iter().sum::<f64>(), 3.6, 1e-9));
    assert_eq!(svm.support_vectors().len(), 6);

    // gamma = "scale" with nu = 0.5.
    let params = OneClassSvmParams::default()
        .with_nu(0.5)
        .with_tolerance(1e-12);
    let svm = OneClassSvm::fit(&train_set(), params)?;
    assert!(close(svm.gamma(), 2.376_286_639_575_899, 1e-12));
    let expected = [
        -0.003_381_718_004_307_421_3,
        -1.609_061_282_389_573,
        -1.496_148_109_234_191_7,
        -0.008_069_342_491_977_771,
        -1.254_091_413_241_580_8,
    ];
    for (q, e) in queries().iter().zip(expected) {
        let d = svm.decision_function(q)?;
        assert!(close(d, e, 1e-6), "{d} vs {e}");
    }
    Ok(())
}

#[test]
fn one_class_svm_refuses_bad_parameters() {
    let data = train_set();
    for nu in [0.0, -0.1, 1.5, f64::NAN] {
        assert!(OneClassSvm::fit(&data, OneClassSvmParams::default().with_nu(nu)).is_err());
    }
    let bad_gamma = OneClassSvmParams::default().with_gamma(Gamma::Value(0.0));
    assert!(OneClassSvm::fit(&data, bad_gamma).is_err());
    assert!(OneClassSvm::fit(&[], OneClassSvmParams::default()).is_err());
    let ragged = vec![vec![0.0, 1.0], vec![1.0]];
    assert!(OneClassSvm::fit(&ragged, OneClassSvmParams::default()).is_err());
}

#[test]
fn local_outlier_factor_matches_scikit_learn() -> TestResult {
    let lof = LocalOutlierFactor::fit(&train_set(), 3)?;
    let novelty = [
        0.966_409_341_997_959_4,
        4.740_326_727_735_662,
        1.830_849_080_042_941,
        0.922_607_191_415_703_1,
        1.603_884_370_533_776_9,
    ];
    for (q, e) in queries().iter().zip(novelty) {
        let f = lof.score(q)?;
        assert!(close(f, e, 1e-9), "{f} vs {e}");
    }
    let reference = [
        1.118_300_454_920_757_4,
        0.906_004_811_048_55,
        1.125_220_219_919_888_2,
        0.962_945_123_068_125_5,
        0.961_183_174_729_644_2,
        0.885_175_352_081_886_6,
        1.129_740_429_365_095_2,
        1.037_495_258_840_436_7,
        1.043_453_770_025_210_2,
        0.992_410_016_222_990_4,
        1.074_615_662_959_218_7,
        1.131_887_638_476_874_1,
    ];
    for (f, e) in lof.reference_factors().iter().zip(reference) {
        assert!(close(*f, e, 1e-9), "{f} vs {e}");
    }
    assert!(LocalOutlierFactor::fit(&train_set(), 0).is_err());
    assert!(LocalOutlierFactor::fit(&[vec![1.0]], 1).is_err());
    assert_eq!(LocalOutlierFactor::fit(&train_set(), 50)?.k(), 11);
    Ok(())
}

#[test]
fn average_path_length_matches_the_paper() {
    let expected = [
        (0, 0.0),
        (1, 0.0),
        (2, 1.0),
        (3, 1.207_392_357_589_623),
        (5, 2.327_020_052_042_847),
        (10, 3.748_880_484_475_505),
        (256, 10.244_770_920_119_917),
    ];
    for (n, e) in expected {
        assert!(close(average_path_length(n), e, 1e-12), "c({n})");
    }
}

#[test]
fn isolation_forest_path_lengths_converge_to_the_exact_expectation() -> TestResult {
    // One-dimensional data, ψ = n = 5, height limit 3: every tree sees all
    // points, so the only randomness is in the splits and the mean over
    // many trees approaches the exact expectation.
    let data: Vec<Vec<f64>> = [0.0, 1.0, 2.0, 4.0, 8.0].iter().map(|v| vec![*v]).collect();
    let params = IsolationForestParams::default()
        .with_trees(20_000)
        .with_sample_size(5);
    let forest = IsolationForest::fit(&data, params, &mut SimRng::seed_from_u64(11))?;
    assert_eq!(forest.height_limit(), 3);
    let exact = [
        (0.0, 2.5),
        (2.0, 3.166_666_666_666_666_5),
        (8.0, 1.601_190_476_190_476_3),
        (3.0, 2.875),
        (-5.0, 2.5),
        (20.0, 1.601_190_476_190_476_3),
    ];
    for (q, e) in exact {
        let h = forest.mean_path_length(&[q])?;
        assert!(close(h, e, 0.03), "E[h({q})] = {h}, exact {e}");
    }
    // s(8) = 2^(-1.6012 / c(5)) = 0.6207.
    assert!(close(forest.score(&[8.0])?, 0.620_676_642_795_747_5, 0.01));
    Ok(())
}

#[test]
fn isolation_forest_is_reproducible_and_separates_outliers() -> TestResult {
    let mut data = Vec::new();
    let mut rng = SimRng::seed_from_u64(3);
    for _ in 0..300 {
        data.push(vec![
            rng.gen_normal(0.0, 1.0).ok_or("normal")?,
            rng.gen_normal(0.0, 1.0).ok_or("normal")?,
        ]);
    }
    let params = IsolationForestParams::default();
    let a = IsolationForest::fit(&data, params, &mut SimRng::seed_from_u64(5))?;
    let b = IsolationForest::fit(&data, params, &mut SimRng::seed_from_u64(5))?;
    let c = IsolationForest::fit(&data, params, &mut SimRng::seed_from_u64(6))?;
    assert_eq!(a, b);
    assert_ne!(a, c);
    for outlier in [[8.0, 8.0], [-7.0, 0.0], [0.0, 9.0]] {
        let s = a.score(&outlier)?;
        assert!(s > 0.6, "outlier {outlier:?} scored {s}");
    }
    let s = a.score(&[0.0, 0.0])?;
    assert!(s < 0.5, "centre scored {s}");
    assert!(
        IsolationForest::fit(&data, params.with_trees(0), &mut SimRng::seed_from_u64(1)).is_err()
    );
    assert!(a.score(&[1.0]).is_err());
    assert!(a.score(&[f64::NAN, 0.0]).is_err());
    Ok(())
}

/// A record on Monday 2026-03-02 at `hour` (plus `day` days) with
/// `attributes` context attributes and `conditions` evaluated conditions.
fn shaped(
    day: u32,
    hour: u32,
    is_override: bool,
    attributes: usize,
    conditions: usize,
) -> AuditRecord {
    let result = DecisionResult::Deterministic {
        effect_applied: "approved".into(),
        parameters: HashMap::new(),
    };
    let result = if is_override {
        DecisionResult::Overridden {
            original_result: Box::new(result.clone()),
            new_result: Box::new(result),
            justification: "test".into(),
        }
    } else {
        result
    };
    let mut context = DecisionContext::default();
    for i in 0..attributes {
        context.attributes.insert(format!("a{i}"), "v".into());
    }
    for i in 0..conditions {
        context
            .evaluated_conditions
            .push(crate::EvaluatedCondition {
                description: format!("c{i}"),
                result: true,
                input_value: None,
                threshold: None,
            });
    }
    let mut r = AuditRecord::new(
        EventType::AutomaticDecision,
        Actor::System {
            component: "test".into(),
        },
        "statute".into(),
        Uuid::nil(),
        context,
        result,
        None,
    );
    r.timestamp = chrono::NaiveDate::from_ymd_opt(2026, 3, 2 + day)
        .and_then(|d| d.and_hms_opt(hour, 0, 0))
        .map(|t| t.and_utc())
        .unwrap_or_default();
    r
}

fn record(hour: u32, is_override: bool) -> AuditRecord {
    shaped(0, hour, is_override, 0, 0)
}

/// Office-hours decisions on weekdays with 2-5 attributes and 1-4
/// conditions, drawn with a fixed seed.
fn varied_training() -> Vec<AuditRecord> {
    let mut rng = SimRng::seed_from_u64(21);
    (0..300)
        .map(|_| {
            let day = rng.gen_range_u64(0, 5).unwrap_or(0) as u32;
            let hour = rng.gen_range_u64(9, 17).unwrap_or(9) as u32;
            let attributes = rng.gen_range_u64(2, 6).unwrap_or(2) as usize;
            let conditions = rng.gen_range_u64(1, 5).unwrap_or(1) as usize;
            shaped(day, hour, false, attributes, conditions)
        })
        .collect()
}

fn detector(iforest: bool, svm: bool, lof: bool, seed: u64) -> TestResult<MLAnomalyDetector> {
    let config = MLAnomalyConfig {
        enable_isolation_forest: iforest,
        enable_one_class_svm: svm,
        enable_lof: lof,
        ..Default::default()
    };
    let mut d = MLAnomalyDetector::with_options(config, MLModelOptions::default().with_seed(seed));
    d.train(&varied_training())?;
    Ok(d)
}

#[test]
fn every_detector_flags_the_outlier_and_spares_the_inliers() -> TestResult {
    // Records from the middle of the training distribution. (Records at
    // its edges, such as 10:00 with the fewest attributes and conditions,
    // can score slightly above 0.5 in the forest and be flagged with a low
    // score at the default sensitivity.)
    let inliers = vec![
        shaped(1, 12, false, 3, 2),
        shaped(2, 13, false, 4, 3),
        shaped(2, 12, false, 3, 3),
        shaped(1, 13, false, 4, 2),
    ];
    // A night-time weekend override with an unusually large context.
    let outlier = shaped(6, 3, true, 15, 9);
    for (name, d) in [
        ("Isolation Forest", detector(true, false, false, 1)?),
        ("Local Outlier Factor", detector(false, false, true, 1)?),
        ("One-Class SVM", detector(false, true, false, 1)?),
    ] {
        let mut all = inliers.clone();
        all.push(outlier.clone());
        let found = d.detect(&all)?;
        assert!(
            found.iter().all(|a| a.record_id == outlier.id),
            "{name} flagged an inlier: {found:?}"
        );
        let hit = found
            .iter()
            .find(|a| a.algorithm == name)
            .ok_or_else(|| format!("{name} missed the outlier: {found:?}"))?;
        assert!(hit.anomaly_score > 0.0);
    }
    Ok(())
}

#[test]
fn records_are_reported_once_with_the_agreement() -> TestResult {
    let d = detector(true, true, true, 2)?;
    let outlier = shaped(6, 3, true, 15, 9);
    let inlier = shaped(1, 12, false, 3, 2);
    let found = d.detect(&[inlier.clone(), outlier.clone(), outlier.clone()])?;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].record_id, outlier.id);
    // z-score, Isolation Forest, LOF and SVM all flag it: 4 of 4.
    assert!(close(found[0].confidence, 1.0, 1e-12), "{:?}", found[0]);
    let names: Vec<&str> = found[0]
        .factors
        .iter()
        .map(|f| f.feature.as_str())
        .collect();
    for feature in ["isolation_score", "local_outlier_factor", "svm_decision"] {
        assert_eq!(
            names.iter().filter(|n| **n == feature).count(),
            1,
            "{names:?}"
        );
    }

    let scores = d.scores(&[inlier, outlier])?;
    assert!(scores[0].isolation_score.ok_or("iforest")? < 0.5);
    assert!(scores[1].isolation_score.ok_or("iforest")? > 0.6);
    assert!(scores[1].local_outlier_factor.ok_or("lof")? > 1.5);
    assert!(scores[1].svm_decision.ok_or("svm")? < 0.0);
    assert!(scores[0].svm_decision.ok_or("svm")? >= 0.0);
    Ok(())
}

#[test]
fn a_feature_constant_in_training_is_invisible_to_the_forest() -> TestResult {
    // Isolation trees split only on features that vary in the training
    // data: an override (never seen in training) at office hours is not an
    // isolation outlier, while LOF, which measures distance, flags it.
    let iforest = detector(true, false, false, 4)?;
    let lof = detector(false, false, true, 4)?;
    let probe = [shaped(1, 12, true, 3, 2), shaped(1, 12, false, 3, 2)];
    let s = iforest.scores(&probe)?;
    assert_eq!(s[0].isolation_score, s[1].isolation_score);
    let f = lof.scores(&probe)?;
    let with = f[0].local_outlier_factor.ok_or("lof")?;
    let without = f[1].local_outlier_factor.ok_or("lof")?;
    assert!(with > 1.0 && with > without, "{with} vs {without}");
    Ok(())
}

#[test]
fn training_is_deterministic_for_a_seed() -> TestResult<()> {
    let probe = [record(3, true), record(12, false), record(22, false)];
    let a = detector(true, false, true, 9)?.scores(&probe)?;
    let b = detector(true, false, true, 9)?.scores(&probe)?;
    assert_eq!(a, b);
    let untrained = MLAnomalyDetector::new();
    assert!(untrained.scores(&probe).is_err());
    assert!(untrained.detect(&probe).is_err());
    Ok(())
}

#[test]
fn the_reference_set_is_capped() -> TestResult<()> {
    let config = MLAnomalyConfig {
        enable_isolation_forest: false,
        enable_one_class_svm: true,
        enable_lof: true,
        min_training_samples: 10,
        ..Default::default()
    };
    let options = MLModelOptions::default().with_max_reference_points(40);
    let mut d = MLAnomalyDetector::with_options(config, options);
    let training: Vec<AuditRecord> = (0..400).map(|i| record(9 + (i % 8), false)).collect();
    d.train(&training)?;
    let models = d.trained_models()?;
    let svm = models.ocsvm.as_ref().ok_or("svm")?;
    // Σα = ν · l over the 40 reference points.
    assert!(close(svm.coefficients().iter().sum::<f64>(), 4.0, 1e-9));
    Ok(())
}
