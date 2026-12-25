//! Regression tests for the findings of the wave 3b-1 reviewers. Each one
//! failed on the code it was written against.

use crate::distributed_verification::{
    CROSS_STATUTE_KEY, DistributedConfig, DistributedCoordinator,
};
use crate::streaming_verification::{IncrementalConflictDetector, StreamEvent, StreamingVerifier};
use crate::{
    ConflictType, IncrementalState, InteractionType, StatuteVerifier, VerificationError,
    VerificationResult, analyze_statute_interactions, conflict_detection_report,
    detect_statute_conflicts, export_dashboard_html, generate_html_report,
    generate_metrics_dashboard,
};
use chrono::NaiveDate;
use legalis_core::{
    ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException, TemporalValidity,
};

fn st(id: &str, effect: EffectType, what: &str) -> Statute {
    Statute::new(id, id, Effect::new(effect, what))
}

fn refers(id: &str, target: &str) -> Statute {
    st(id, EffectType::Grant, id).with_precondition(Condition::Custom {
        description: format!("statute:{target}"),
    })
}

fn plain() -> StatuteVerifier {
    StatuteVerifier::with_principles(vec![])
}

fn age(operator: ComparisonOp, value: u32) -> Condition {
    Condition::age(operator, value)
}

fn contradiction(r: &VerificationResult) -> bool {
    r.errors
        .iter()
        .any(|e| matches!(e, VerificationError::LogicalContradiction { .. }))
}

// --- verify_incremental ---------------------------------------------------

#[test]
fn incremental_keeps_the_contradiction_of_an_unchanged_set() {
    let set = [
        st("A", EffectType::Grant, "licence"),
        st("B", EffectType::Revoke, "licence"),
    ];
    let mut state = IncrementalState::new();
    for call in 0..3 {
        let r = plain().verify_incremental(&set, &mut state);
        assert!(!r.passed && contradiction(&r), "call {call}: {r:?}");
    }
}

#[test]
fn incremental_keeps_the_cycle_of_an_unchanged_set() {
    let set = [refers("A", "B"), refers("B", "A")];
    let mut state = IncrementalState::new();
    for call in 0..3 {
        let r = plain().verify_incremental(&set, &mut state);
        assert!(!r.passed, "call {call}: {r:?}");
    }
}

#[test]
fn incremental_compares_statutes_that_were_verified_apart() {
    let a = st("A", EffectType::Grant, "licence");
    let b = st("B", EffectType::Revoke, "licence");
    let mut state = IncrementalState::new();
    let v = plain();
    assert!(
        v.verify_incremental(std::slice::from_ref(&a), &mut state)
            .passed
    );
    assert!(
        v.verify_incremental(std::slice::from_ref(&b), &mut state)
            .passed
    );
    let both = v.verify_incremental(&[a.clone(), b], &mut state);
    assert!(contradiction(&both), "{both:?}");
    // The contradiction goes away with the statute that caused it.
    assert!(v.verify_incremental(&[a], &mut state).passed);
}

/// A 0.1.6 state stored `statute_hashes` (a hash of id, title and number of
/// preconditions). Nothing in it says what was verified.
#[test]
fn a_state_written_by_0_1_6_counts_every_statute_as_changed() {
    let json = r#"{"statute_hashes":{"A":12345},
        "previous_results":{"A":{"passed":true,"errors":[],"warnings":[],"suggestions":[]}}}"#;
    let state: IncrementalState = serde_json::from_str(json).expect("the 0.1.6 state loads");
    assert!(state.has_changed(&st("A", EffectType::Grant, "x")));
    assert!(state.get_previous_result("A").is_some_and(|r| r.passed));
}

// --- streaming ------------------------------------------------------------

fn stream_modify(before: Statute, after: Statute) -> crate::streaming_verification::StreamOutcome {
    let mut v = StreamingVerifier::new();
    v.apply(StreamEvent::add(before));
    v.apply(StreamEvent::modify(after))
}

#[test]
fn streaming_sees_a_modified_exception() {
    let c = age(ComparisonOp::GreaterOrEqual, 18);
    let before = st("A", EffectType::Grant, "x").with_precondition(c.clone());
    let mut dead = before.clone();
    dead.exceptions
        .push(StatuteException::new("e", "always", c));
    assert!(!StatuteVerifier::new().verify(&[dead.clone()]).passed);
    let out = stream_modify(before, dead);
    assert!(out.corpus_changed);
    assert!(!out.is_clean(), "{:?}", out.statute_result);
}

#[test]
fn streaming_sees_a_modified_parameter_and_validity() {
    let before = st("A", EffectType::Grant, "x");
    let mut parameter = before.clone();
    parameter.effect = parameter.effect.with_parameter("amount", "100");
    assert!(stream_modify(before.clone(), parameter).corpus_changed);
    let expiry = NaiveDate::from_ymd_opt(2030, 1, 1).expect("date");
    let validity = before
        .clone()
        .with_temporal_validity(TemporalValidity::new().with_expiry_date(expiry));
    assert!(stream_modify(before.clone(), validity).corpus_changed);
    assert!(!stream_modify(before.clone(), before).corpus_changed);
}

#[test]
fn streamed_contradiction_is_not_clean() {
    let a = st("A", EffectType::Obligation, "file report");
    let b = st("B", EffectType::Prohibition, "file report");
    let mut v = StreamingVerifier::new();
    assert!(v.apply(StreamEvent::add(a.clone())).is_clean());
    assert!(!v.apply(StreamEvent::add(b.clone())).is_clean());
    assert!(!v.verify_full().passed);
    // An unchanged revision of A is not clean either: B is still there.
    let again = v.apply(StreamEvent::modify(a.clone()));
    assert!(!again.corpus_changed);
    assert!(!again.is_clean(), "{:?}", again.statute_result);
    // Without B it is.
    v.apply(StreamEvent::remove(b));
    assert!(v.apply(StreamEvent::modify(a)).is_clean());
    assert!(v.verify_full().passed);
}

#[test]
fn streamed_cycle_is_not_clean() {
    let mut v = StreamingVerifier::new();
    v.apply(StreamEvent::add(refers("A", "B")));
    let out = v.apply(StreamEvent::add(refers("B", "A")));
    assert!(!v.verify_full().passed);
    assert!(!out.is_clean(), "{:?}", out.statute_result);
    // A statute outside the cycle is not blamed for it.
    let c = v.apply(StreamEvent::add(st("C", EffectType::Grant, "tea")));
    assert!(c.is_clean(), "{:?}", c.statute_result);
}

#[test]
fn removing_a_statute_keeps_the_conflicts_of_longer_ids() {
    let mut d = IncrementalConflictDetector::new();
    d.seed(&[
        st("S1", EffectType::Grant, "tea"),
        st("S10", EffectType::Grant, "licence"),
        st("S20", EffectType::Revoke, "licence"),
    ]);
    assert_eq!(d.conflicts().len(), 1, "{:?}", d.conflicts());
    d.remove("S1");
    assert_eq!(d.conflicts().len(), 1, "S10 was matched by S1");
    d.remove("S10");
    assert!(d.conflicts().is_empty());
}

// --- conflicts ------------------------------------------------------------

fn effect_conflicts(set: &[Statute]) -> Vec<crate::StatuteConflict> {
    detect_statute_conflicts(set)
        .into_iter()
        .filter(|c| c.conflict_type == ConflictType::EffectConflict)
        .collect()
}

#[test]
fn effect_conflicts_need_the_same_subject() {
    let set = [
        st("A", EffectType::Grant, "licence"),
        st("B", EffectType::Revoke, "passport"),
    ];
    assert!(effect_conflicts(&set).is_empty());
}

#[test]
fn effect_conflicts_need_a_common_case() {
    let set = [
        st("A", EffectType::Grant, "licence")
            .with_precondition(age(ComparisonOp::GreaterOrEqual, 18)),
        st("B", EffectType::Revoke, "licence").with_precondition(age(ComparisonOp::LessThan, 18)),
    ];
    assert!(effect_conflicts(&set).is_empty());
}

#[test]
fn an_obligation_against_a_prohibition_is_a_conflict() {
    let set = [
        st("A", EffectType::Obligation, "file report"),
        st("B", EffectType::Prohibition, "file report"),
    ];
    let found = effect_conflicts(&set);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].statute_ids, ["A", "B"]);
    assert_eq!(found[0].severity, crate::Severity::Critical);
}

fn undecidable_pair() -> [Statute; 2] {
    let threshold = |value| Condition::Threshold {
        attributes: vec![("x".to_string(), 0.57)],
        operator: ComparisonOp::Equal,
        value,
    };
    [
        st("A", EffectType::Grant, "licence").with_precondition(threshold(57.0)),
        st("B", EffectType::Revoke, "licence").with_precondition(threshold(58.0)),
    ]
}

#[test]
fn an_undecided_pair_is_reported_apart() {
    let set = undecidable_pair();
    let found = effect_conflicts(&set);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].description.starts_with("undecided: "), "{found:?}");
    assert_eq!(found[0].severity, crate::Severity::Warning);
    assert!(conflict_detection_report(&set).contains("undecided: "));
}

#[test]
fn interactions_use_the_same_decision() {
    let kinds = |set: &[Statute]| -> Vec<_> {
        analyze_statute_interactions(set)
            .into_iter()
            .filter(|i| i.interaction_type == InteractionType::Contradiction)
            .collect()
    };
    assert!(
        kinds(&[
            st("A", EffectType::Grant, "licence"),
            st("B", EffectType::Revoke, "passport")
        ])
        .is_empty()
    );
    let real = kinds(&[
        st("A", EffectType::Obligation, "file report"),
        st("B", EffectType::Prohibition, "file report"),
    ]);
    assert_eq!(real.len(), 1);
    assert_eq!(real[0].severity, crate::Severity::Critical);
    let undecided = kinds(&undecidable_pair());
    assert_eq!(undecided.len(), 1);
    assert!(undecided[0].description.starts_with("undecided: "));
    assert_eq!(undecided[0].severity, crate::Severity::Warning);
}

// --- distributed ----------------------------------------------------------

#[test]
fn a_statute_named_like_the_cross_key_keeps_its_own_result() {
    let dead = st(CROSS_STATUTE_KEY, EffectType::Grant, "z").with_precondition(Condition::And(
        Box::new(age(ComparisonOp::GreaterOrEqual, 30)),
        Box::new(age(ComparisonOp::LessThan, 20)),
    ));
    let set = [
        dead,
        st("A", EffectType::Obligation, "x"),
        st("B", EffectType::Prohibition, "x"),
    ];
    let mut c = DistributedCoordinator::new(DistributedConfig::default());
    let r = c.verify_distributed(&set);
    assert_eq!(r.results.len(), 4, "{:?}", r.results.keys());
    assert!(contradiction(&r.results[CROSS_STATUTE_KEY]));
    let own = &r.results["#cross-statute#1"];
    assert!(
        own.errors
            .iter()
            .any(|e| matches!(e, VerificationError::DeadStatute { .. })),
        "{own:?}"
    );
}

// --- html -----------------------------------------------------------------

#[test]
fn html_titles_are_escaped() {
    let title = "<script>alert(1)</script>";
    let report = generate_html_report(&VerificationResult::pass(), title);
    assert!(!report.contains("<script>alert(1)"));
    assert_eq!(report.matches("&lt;script&gt;alert(1)").count(), 2);
    let dashboard = export_dashboard_html(&generate_metrics_dashboard(&[], None), title);
    assert!(!dashboard.contains("<script>alert(1)"));
}

// --- machine-learning checks ----------------------------------------------

use crate::ml_verification::spectral::{lipschitz_upper_bound, spectral_norm_upper_bound};
use crate::ml_verification::{
    DriftDetectionResult, DriftDetector, DriftType, MLVerificationConfig, NeuralNetworkLayer,
    NeuralNetworkModel, network::DenseNetwork,
};

#[test]
fn spectral_bound_holds_for_tiny_weights() {
    for w in [1e-170, 3e-162, 1e-300, f64::MIN_POSITIVE, 5e-324, -1e-200] {
        let bound = spectral_norm_upper_bound(&[w], 1, 1).expect("finite");
        assert!(bound >= w.abs(), "{w:e}: {bound:e}");
        if w.abs() > 1e-300 {
            assert!(bound <= w.abs() * (1.0 + 1e-9), "{w:e}: {bound:e} is loose");
        }
    }
    assert_eq!(spectral_norm_upper_bound(&[0.0, 0.0], 1, 2), Some(0.0));
}

#[test]
fn spectral_bound_holds_for_tiny_and_huge_matrices() {
    // The spectral norm of [[1, 2], [3, 4]] is 5.464985704219043.
    for scale in [1e-160, 1e-200, 1e-290, 1.0, 1e160, 1e300] {
        let w = [scale, 2.0 * scale, 3.0 * scale, 4.0 * scale];
        let bound = spectral_norm_upper_bound(&w, 2, 2).expect("finite");
        let exact = 5.464_985_704_219_04 * scale;
        assert!(bound >= exact, "{scale:e}: {bound:e} < {exact:e}");
        assert!(bound <= exact * (1.0 + 1e-9), "{scale:e}: {bound:e}");
    }
}

fn one_by_one_layers(weights: &[f64]) -> DenseNetwork {
    let model = NeuralNetworkModel {
        id: "m".to_string(),
        name: "m".to_string(),
        layers: weights
            .iter()
            .map(|w| NeuralNetworkLayer {
                layer_type: "Dense".to_string(),
                input_dim: 1,
                output_dim: 1,
                activation: None,
                weights: vec![*w],
                biases: vec![0.0],
            })
            .collect(),
        input_features: vec!["x".to_string()],
        output_classes: vec!["y".to_string()],
        metadata: Default::default(),
    };
    DenseNetwork::from_model(&model).expect("valid")
}

#[test]
fn lipschitz_bound_neither_underflows_nor_becomes_nan() {
    let tiny = lipschitz_upper_bound(&one_by_one_layers(&[1e-200, 1e-200]));
    assert!(tiny > 0.0, "the constant is 1e-400, not 0");
    let zero = lipschitz_upper_bound(&one_by_one_layers(&[1e300, 1e300, 0.0]));
    assert_eq!(zero, 0.0);
    let huge = lipschitz_upper_bound(&one_by_one_layers(&[1e300, 1e300]));
    assert_eq!(huge, f64::INFINITY);
    let mixed = lipschitz_upper_bound(&one_by_one_layers(&[1e300, 1e300, 1e-300]));
    assert!(mixed >= 1e300, "{mixed:e}");
    let order = lipschitz_upper_bound(&one_by_one_layers(&[1e-200, 1e-200, 1e300, 1e300]));
    assert!(order >= 1e200, "{order:e}");
}

fn drift(
    reference: &[Vec<f64>],
    current: &[Vec<f64>],
    reference_labels: &[bool],
    current_labels: &[bool],
) -> DriftDetectionResult {
    DriftDetector::new(MLVerificationConfig::default()).detect_drift(
        reference,
        current,
        reference_labels,
        current_labels,
    )
}

#[test]
fn drift_of_a_constant_feature_is_seen() {
    let labels = [true, false];
    for (from, to) in [(0.0, 100.0), (1.0, 1000.0), (0.1, 0.2)] {
        let r = drift(&vec![vec![from]; 50], &vec![vec![to]; 50], &labels, &labels);
        assert!(r.drift_detected, "{from} -> {to}: {r:?}");
        assert!(!r.recommendation.contains("remains valid"));
        assert!(matches!(
            r.drift_type[0],
            DriftType::CovariateShift { kl_divergence } if kl_divergence == f64::INFINITY
        ));
    }
    // The same constant, in samples of different sizes, is no drift.
    let r = drift(&vec![vec![0.1]; 3], &vec![vec![0.1]; 7], &labels, &labels);
    assert!(!r.drift_detected, "{r:?}");
}

#[test]
fn drift_of_a_one_sided_label_rate_is_seen() {
    let data = [vec![1.0], vec![2.0]];
    let (all, none, half) = ([true, true], [false, false], [true, false]);
    for (a, b) in [(all, none), (none, all), (none, half), (half, none)] {
        let r = drift(&data, &data, &a, &b);
        assert!(r.drift_detected, "{a:?} -> {b:?}: {r:?}");
    }
    assert!(!drift(&data, &data, &all, &all).drift_detected);
}

#[test]
fn drift_of_unusable_data_is_never_a_valid_model() {
    let ok = vec![vec![1.0, 2.0], vec![2.0, 3.0]];
    let ragged = vec![vec![1.0, 2.0], vec![1.0]];
    let narrow = vec![vec![1.0], vec![2.0]];
    let nan = vec![vec![1.0, f64::NAN], vec![1.0, 1.0]];
    let l = [true, false];
    for r in [
        drift(&ragged, &ok, &l, &l),
        drift(&ok, &ragged, &l, &l),
        drift(&ok, &narrow, &l, &l),
        drift(&nan, &ok, &l, &l),
        drift(&[], &ok, &l, &l),
        drift(&ok, &[], &l, &l),
        drift(&ok, &ok, &[], &l),
        drift(&ok, &ok, &l, &[]),
    ] {
        assert!(r.drift_detected, "{r:?}");
        assert!(r.recommendation.starts_with("not checked: "), "{r:?}");
    }
}

// --- certification --------------------------------------------------------

use crate::certification_framework::{
    CertificationConfig, CertificationFramework, GDPRPrinciple, ISO27001Control, SOC2Criteria,
};

fn certifier() -> CertificationFramework {
    CertificationFramework::new(CertificationConfig::default())
}

#[test]
fn an_empty_set_of_statutes_is_not_certified() {
    let c = certifier();
    assert!(!c.verify_iso27001(&[]).is_compliant);
    assert!(!c.verify_soc2_type2(&[]).is_compliant);
    assert!(!c.verify_gdpr(&[]).is_compliant);
    assert!(c.verify_iso27001(&[]).satisfied_controls.is_empty());
    assert_eq!(c.verify_gdpr(&[]).compliance_score, 0.0);
}

#[test]
fn controls_nothing_was_checked_for_are_not_satisfied() {
    let s = st("tea", EffectType::Grant, "Drink tea").with_jurisdiction("JP");
    let iso = certifier().verify_iso27001(std::slice::from_ref(&s));
    assert!(!iso.is_compliant);
    assert_eq!(iso.satisfied_controls, [ISO27001Control::Compliance]);
    let hr = &iso.violations[&ISO27001Control::HumanResourceSecurity];
    assert!(hr[0].description.starts_with("not checked: "), "{hr:?}");
    assert!(
        certifier()
            .verify_soc2_type2(std::slice::from_ref(&s))
            .satisfied_criteria
            .is_empty()
    );
}

#[test]
fn control_words_in_ids_and_type_names_are_no_evidence() {
    // "log" in the id, "protect" in the title, "role" inside "parole" and
    // "auth" inside "author": each satisfied a control before.
    let s = st(
        "catalog-delete-consent",
        EffectType::Obligation,
        "Handle personal data",
    )
    .with_precondition(Condition::HasAttribute {
        key: "parole_author".to_string(),
    });
    let gdpr = certifier().verify_gdpr(std::slice::from_ref(&s));
    assert!(gdpr.satisfied_principles.is_empty(), "{gdpr:?}");
    assert!(gdpr.violations.contains_key(&GDPRPrinciple::Accuracy));
    let access = st("a", EffectType::Grant, "Access to records").with_precondition(
        Condition::HasAttribute {
            key: "parole_author".to_string(),
        },
    );
    let iso = certifier().verify_iso27001(&[access]);
    assert!(
        !iso.satisfied_controls
            .contains(&ISO27001Control::AccessControl)
    );
    // Any precondition at all counted as a security control.
    let security = st("s", EffectType::Obligation, "Keep security")
        .with_precondition(age(ComparisonOp::GreaterOrEqual, 18));
    let soc = certifier().verify_soc2_type2(&[security]);
    assert!(!soc.satisfied_criteria.contains(&SOC2Criteria::Security));
    for v in soc.violations.values().flatten() {
        assert!(!v.recommendation.contains("{}"), "{v:?}");
    }
}

#[test]
fn a_forbidden_cipher_is_not_a_specified_standard() {
    let s = st(
        "c",
        EffectType::Obligation,
        "Encryption: AES-256 is forbidden",
    );
    let iso = certifier().verify_iso27001(&[s]);
    assert!(
        !iso.satisfied_controls
            .contains(&ISO27001Control::Cryptography)
    );
}

#[test]
fn no_soc2_evaluation_period_is_invented() {
    assert_eq!(certifier().verify_soc2_type2(&[]).evaluation_period_days, 0);
}

// --- cross-domain ---------------------------------------------------------

use crate::cross_domain_verification::{
    ConflictType as CrossConflict, CrossDomainConfig, CrossDomainVerifier,
};

fn cross() -> CrossDomainVerifier {
    CrossDomainVerifier::new(CrossDomainConfig::default())
}

fn titled(id: &str, title: &str, j: &str, effect: EffectType, what: &str) -> Statute {
    Statute::new(id, title, Effect::new(effect, what)).with_jurisdiction(j)
}

#[test]
fn coherence_is_decided_on_effects_not_on_titles() {
    // Same title, another subject: no conflict.
    let r = cross().verify_cross_jurisdictional_coherence(&[
        titled("us", "Road Act", "US", EffectType::Grant, "Driving licence"),
        titled("jp", "Road Act", "JP", EffectType::Revoke, "Parking permit"),
    ]);
    assert!(r.conflicts.is_empty(), "{:?}", r.conflicts);
    // Another title, the same subject: a conflict with a witness.
    let r = cross().verify_cross_jurisdictional_coherence(&[
        titled("us", "Road Act", "US", EffectType::Grant, "Driving licence"),
        titled(
            "jp",
            "Traffic Law",
            "JP",
            EffectType::Revoke,
            "driving licence",
        ),
    ]);
    assert_eq!(r.conflicts.len(), 1);
    assert_eq!(
        r.conflicts[0].conflict_type,
        CrossConflict::DirectContradiction
    );
    // The same, for people who are never the same.
    let r = cross().verify_cross_jurisdictional_coherence(&[
        titled("us", "Road Act", "US", EffectType::Grant, "Driving licence")
            .with_precondition(age(ComparisonOp::GreaterOrEqual, 18)),
        titled(
            "jp",
            "Road Act",
            "JP",
            EffectType::Revoke,
            "Driving licence",
        )
        .with_precondition(age(ComparisonOp::LessThan, 18)),
    ]);
    assert!(r.conflicts.is_empty(), "{:?}", r.conflicts);
}

#[test]
fn an_undecided_cross_jurisdictional_pair_is_an_ambiguity() {
    let [a, b] = undecidable_pair();
    let r = cross().verify_cross_jurisdictional_coherence(&[
        a.with_jurisdiction("US"),
        b.with_jurisdiction("JP"),
    ]);
    assert_eq!(r.conflicts.len(), 1, "{:?}", r.conflicts);
    assert_eq!(
        r.conflicts[0].conflict_type,
        CrossConflict::JurisdictionalAmbiguity
    );
    assert!(r.conflicts[0].description.starts_with("undecided: "));
}

#[test]
fn harmonization_gaps_compare_subjects() {
    let r = cross().verify_cross_jurisdictional_coherence(&[
        titled(
            "us",
            "The Road Act",
            "US",
            EffectType::Grant,
            "Driving licence",
        ),
        titled(
            "jp",
            "Traffic Law",
            "JP",
            EffectType::Grant,
            "driving licence",
        ),
    ]);
    assert!(
        r.harmonization_gaps.is_empty(),
        "{:?}",
        r.harmonization_gaps
    );
    let r = cross().verify_cross_jurisdictional_coherence(&[
        titled(
            "us",
            "The Road Act",
            "US",
            EffectType::Grant,
            "Driving licence",
        ),
        titled("jp", "The Tax Act", "JP", EffectType::Obligation, "Pay tax"),
    ]);
    assert_eq!(r.harmonization_gaps.len(), 2, "{:?}", r.harmonization_gaps);
}

#[test]
fn international_conflicts_need_a_conflict_and_an_international_body() {
    let un = titled("un", "Pact", "UN", EffectType::Grant, "Asylum");
    let tax = titled("jp", "Law", "JP", EffectType::Revoke, "Tax relief");
    assert!(
        cross()
            .check_international_law_conflicts(&[un.clone(), tax])
            .is_empty()
    );
    let uk = titled("uk", "Law", "UNITED KINGDOM", EffectType::Grant, "Asylum");
    let jp = titled("jp", "Law", "JP", EffectType::Revoke, "Asylum");
    assert!(
        cross()
            .check_international_law_conflicts(&[uk, jp.clone()])
            .is_empty(),
        "the United Kingdom is not the UN"
    );
    let found = cross().check_international_law_conflicts(&[un, jp]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].conflict_type, CrossConflict::TreatyViolation);
}

// --- statute optimizer ----------------------------------------------------

use crate::self_healing::{OptimizationType, SelfHealingConfig, StatuteOptimizer};

#[test]
fn a_long_title_is_not_complexity() {
    let title = "word ".repeat(80);
    let s = Statute::new("L", title, Effect::new(EffectType::Grant, "tea"));
    let config = SelfHealingConfig {
        complexity_threshold: 0.1,
        ..Default::default()
    };
    let proposals = StatuteOptimizer::new(config).optimize(&[s]);
    assert!(proposals.is_empty(), "{proposals:?}");
}

#[test]
fn a_simplification_reports_the_measured_reduction() {
    let c = |v| age(ComparisonOp::GreaterOrEqual, v);
    // (>= 18 and >= 16) and >= 14: five nodes, one of them says it all.
    let s = st("S", EffectType::Grant, "tea").with_precondition(Condition::And(
        Box::new(Condition::And(Box::new(c(18)), Box::new(c(16)))),
        Box::new(c(14)),
    ));
    let config = SelfHealingConfig {
        complexity_threshold: 0.1,
        ..Default::default()
    };
    let proposals = StatuteOptimizer::new(config).optimize(&[s]);
    let p = proposals
        .iter()
        .find(|p| p.optimization_type == OptimizationType::ComplexityReduction)
        .expect("a simplification");
    assert_eq!(p.complexity_reduction, 80.0);
}
