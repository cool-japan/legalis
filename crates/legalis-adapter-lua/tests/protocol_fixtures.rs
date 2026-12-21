//! The JSON contract, pinned against the fixture files and the README.

use legalis_adapter_lua::protocol::{
    self, ErrorKind, PROTOCOL_VERSION, Request, Response, ScriptSource,
};
use std::path::PathBuf;

fn fixture(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn json(text: &str) -> serde_json::Value {
    serde_json::from_str(text).unwrap_or_else(|e| panic!("json: {e}"))
}

#[test]
fn request_fixture_round_trips() {
    let text = fixture("request.json");
    let request = protocol::parse_request(&text).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(request.protocol_version, PROTOCOL_VERSION);
    assert_eq!(request.script_name, "summary");
    assert!(matches!(request.script, ScriptSource::Source(_)));
    let back = serde_json::to_value(&request).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(back, json(&text));
}

#[test]
fn response_fixture_round_trips() {
    let text = fixture("response.json");
    let response = protocol::parse_response(&text).unwrap_or_else(|e| panic!("{e}"));
    let back = serde_json::to_value(&response).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(back, json(&text));
}

#[test]
fn running_the_request_fixture_yields_the_response_fixture() {
    let request =
        protocol::parse_request(&fixture("request.json")).unwrap_or_else(|e| panic!("{e}"));
    let mut actual = legalis_adapter_lua::run(&request);
    let expected: Response =
        protocol::parse_response(&fixture("response.json")).unwrap_or_else(|e| panic!("{e}"));
    actual.duration_ms = expected.duration_ms;
    assert_eq!(actual, expected);
}

#[test]
fn readme_embeds_the_fixtures_verbatim() {
    let readme_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("README.md");
    let readme =
        std::fs::read_to_string(&readme_path).unwrap_or_else(|e| panic!("read README: {e}"));
    for name in ["request.json", "response.json"] {
        let text = fixture(name);
        assert!(
            readme.contains(text.trim_end()),
            "README does not contain tests/fixtures/{name} verbatim"
        );
    }
}

#[test]
fn unknown_protocol_versions_are_rejected_clearly() {
    for version in ["2", "0", "\"1\"", "1.5", "null"] {
        let text = format!("{{\"protocol_version\": {version}, \"brand_new_shape\": true}}");
        let error = protocol::parse_request(&text).err();
        let error = error.unwrap_or_else(|| panic!("version {version} accepted"));
        assert_eq!(
            error.kind,
            ErrorKind::UnsupportedProtocolVersion,
            "{version}: {error}"
        );
        assert!(error.message.contains("version 1"), "{}", error.message);
    }
    let error = protocol::parse_request("{\"script\": {\"source\": \"\"}}").err();
    assert_eq!(error.map(|e| e.kind), Some(ErrorKind::InvalidRequest));
}

#[test]
fn malformed_requests_are_invalid() {
    for text in [
        "not json",
        "[]",
        "{\"protocol_version\": 1}",
        "{\"protocol_version\": 1, \"script\": {\"source\": \"\"}, \"permissons\": {}}",
        "{\"protocol_version\": 1, \"script\": {\"source\": \"\"}, \"permissions\": {\"filesytem\": {}}}",
    ] {
        let error = protocol::parse_request(text).err();
        assert_eq!(
            error.map(|e| e.kind),
            Some(ErrorKind::InvalidRequest),
            "{text}"
        );
    }
}

#[test]
fn minimal_request_uses_defaults() {
    let request = protocol::parse_request(
        "{\"protocol_version\": 1, \"script\": {\"source\": \"return 1\"}}",
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(request, Request::from_source("return 1"));
}

#[test]
fn error_response_shape_is_stable() {
    let response = Response::failure(
        protocol::ErrorInfo::new(ErrorKind::MemoryLimit, "memory limit of 1 bytes exceeded"),
        7,
    );
    let value = serde_json::to_value(&response).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        value,
        serde_json::json!({
            "protocol_version": 1,
            "success": false,
            "output": "",
            "output_truncated": false,
            "value": null,
            "error": { "kind": "memory_limit", "message": "memory limit of 1 bytes exceeded" },
            "duration_ms": 7
        })
    );
}

#[test]
fn exit_codes_are_distinct_per_class() {
    use protocol::exit_code::*;
    assert_eq!(ErrorKind::Runtime.exit_code(), SCRIPT_ERROR);
    assert_eq!(ErrorKind::Timeout.exit_code(), LIMIT_EXCEEDED);
    assert_eq!(
        ErrorKind::UnsupportedProtocolVersion.exit_code(),
        PROTOCOL_ERROR
    );
    let codes = [
        SUCCESS,
        SCRIPT_ERROR,
        USAGE,
        LIMIT_EXCEEDED,
        PROTOCOL_ERROR,
        INTERNAL,
    ];
    let unique: std::collections::BTreeSet<_> = codes.iter().collect();
    assert_eq!(unique.len(), codes.len());
}
