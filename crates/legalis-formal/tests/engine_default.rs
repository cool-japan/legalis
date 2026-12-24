//! The obligation engine in every build: what it says when an engine is
//! missing, and the parts that need no engine.

mod engine_common;

use engine_common::*;
use legalis_formal::engine::{EngineError, Engines, Feature, ProveOptions, prove};

#[test]
fn no_engine_is_a_typed_error_naming_the_features() {
    let error = prove(
        &civil_code(),
        &ProveOptions::new().with_engines(Engines::none()),
    )
    .unwrap_err();
    let EngineError::NoEngine { missing } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(missing, &[Feature::Smt, Feature::Lean]);
    let text = error.to_string();
    assert!(text.contains("smt") && text.contains("lean"), "{text}");
}

/// The empty list is reported first, whatever the engines and features
/// (gatekeeper finding: with the feature `lean` alone the engine check
/// came first and answered `NothingToCertify`).
#[test]
fn an_empty_list_of_statutes_is_an_error_not_an_empty_report() {
    for options in [
        ProveOptions::new(),
        ProveOptions::new().with_engines(Engines::none()),
        ProveOptions::new().with_engines(Engines::available()),
    ] {
        let error = prove(&[], &options).unwrap_err();
        assert!(matches!(error, EngineError::NoStatutes), "{error:?}");
    }
}

#[cfg(not(any(feature = "smt", feature = "lean")))]
#[test]
fn without_features_the_default_options_name_both_features() {
    assert_eq!(Engines::available(), Engines::none());
    let error = prove(&civil_code(), &ProveOptions::new()).unwrap_err();
    assert!(matches!(error, EngineError::NoEngine { .. }), "{error:?}");
    // Asking for an engine that is not built names its feature.
    let error = prove(
        &civil_code(),
        &ProveOptions::new().with_engines(Engines::none().with_solver(true)),
    )
    .unwrap_err();
    assert!(
        matches!(
            &error,
            EngineError::MissingFeature {
                feature: Feature::Smt
            }
        ),
        "{error:?}"
    );
    let error = prove(
        &civil_code(),
        &ProveOptions::new().with_engines(Engines::none().with_kernel(true)),
    )
    .unwrap_err();
    assert!(
        matches!(
            &error,
            EngineError::MissingFeature {
                feature: Feature::Lean
            }
        ),
        "{error:?}"
    );
}

#[cfg(all(feature = "smt", feature = "lean"))]
#[test]
fn with_both_features_both_engines_are_available() {
    let engines = Engines::available();
    assert!(engines.solver() && engines.kernel());
}
