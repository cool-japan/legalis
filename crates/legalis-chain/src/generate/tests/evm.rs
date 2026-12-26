//! What the tests of EVM results in `tests/fixtures` share.

use serde_json::Value;

use super::contracts::samples;
use crate::evm::{hex_literal, keccak};

/// Checks that the results of a fixture were made with the sources that are
/// generated now: Solidity and Vyper cannot be compiled in a test.
pub(crate) fn assert_sources(results: &Value, count: usize) {
    let samples = samples();
    let digests = results["sources"].as_object().unwrap();
    assert_eq!(digests.len(), count);
    for (name, digest) in digests {
        let file = format!("{name}.txt");
        let (_, source) = samples.iter().find(|(f, _)| *f == file).unwrap();
        assert_eq!(
            digest.as_str().unwrap(),
            hex_literal(&keccak(source.as_bytes())),
            "{file} changed: run the contract again and renew the results"
        );
    }
}

/// Checks a fixture that tells which tests of a file for Foundry passed: it
/// was made with the present test and sources, and nothing was left out.
pub(crate) fn assert_passed(results: &str, test: &str, sources: usize) {
    let results: Value = serde_json::from_str(results).unwrap();
    assert_sources(&results, sources);
    assert_eq!(
        results["test"],
        hex_literal(&keccak(test.as_bytes())),
        "the test changed: run it again and renew the results"
    );
    let mut wanted: Vec<&str> = test
        .match_indices("function test_")
        .map(|(at, _)| {
            let rest = &test[at + "function ".len()..];
            &rest[..rest.find('(').unwrap()]
        })
        .collect();
    wanted.sort_unstable();
    assert!(!wanted.is_empty());
    assert_eq!(results["passed"], serde_json::json!(wanted));
}
