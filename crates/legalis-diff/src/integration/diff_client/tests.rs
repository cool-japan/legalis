use super::*;
use crate::api::{BatchMetadata, BatchOptions, ResponseMetadata};
use crate::{Severity, diff};
use legalis_core::{Effect, EffectType, Statute};
use legalis_net::test_util::{MockHttpServer, MockResponse};
use serde_json::{Value, json};

fn request(id: &str) -> DiffRequest {
    DiffRequest {
        statute_id: id.into(),
        old_version: "v1".into(),
        new_version: "v2".into(),
        options: Default::default(),
    }
}

fn response(id: &str) -> DiffResponse {
    let old = Statute::new(id, "Old", Effect::new(EffectType::Grant, "Benefit"));
    let mut new = old.clone();
    new.title = "New".into();
    DiffResponse {
        diff: diff(&old, &new).unwrap(),
        nlp_summary: None,
        recommendations: None,
        visualizations: None,
        metadata: ResponseMetadata::default(),
    }
}

fn client(server: &MockHttpServer) -> DiffApiClient {
    let api = DiffApi::new(server.url("/v1/")).with_api_key("key-1");
    DiffApiClient::new(api)
        .unwrap()
        .with_http_options(server.client_options())
        .with_retry_policy(RetryPolicy::new().initial_backoff(std::time::Duration::from_millis(1)))
}

#[test]
fn a_diff_is_fetched() {
    let server = MockHttpServer::start().unwrap();
    server.on("POST", "/v1/diff/compare").respond_sequence([
        // Nothing is changed by the operation, so it is repeated.
        MockResponse::new(503),
        MockResponse::json(200, &response("law")),
    ]);
    let answer = client(&server).compare(&request("law")).unwrap();
    assert_eq!(answer.diff.changes[0].new_value.as_deref(), Some("New"));
    let sent = server.requests();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1].header("authorization"), Some("Bearer key-1"));
    let body: Value = sent[1].json().unwrap();
    assert_eq!(body["statute_id"], "law");
    assert_eq!(body["old_version"], "v1");
}

#[test]
fn an_answer_to_another_question_is_refused() {
    let server = MockHttpServer::start().unwrap();
    server
        .on("POST", "/v1/diff/compare")
        .respond(MockResponse::json(200, &response("other")));
    let err = client(&server).compare(&request("law")).unwrap_err();
    assert!(matches!(err, ServiceError::Integrity(_)), "{err}");
}

#[test]
fn failures_are_told_apart() {
    let result = |answer: MockResponse| {
        let server = MockHttpServer::start().unwrap();
        server.on("POST", "/v1/diff/compare").respond(answer);
        client(&server).compare(&request("law")).unwrap_err()
    };
    let body = api::DiffError::new("unknown_version", "there is no v2");
    let err = result(MockResponse::json(404, &body));
    assert!(matches!(err, ServiceError::InvalidInput(_)), "{err}");
    assert!(err.to_string().contains("there is no v2"));
    let err = result(MockResponse::json(401, &body));
    assert!(matches!(err, ServiceError::Refused(_)), "{err}");
    for answer in [
        MockResponse::new(500),
        MockResponse::text(200, "{}"),
        MockResponse::new(302).header("location", "/v1/diff/other"),
    ] {
        assert!(matches!(result(answer), ServiceError::Network(_)));
    }
    let nowhere = DiffApiClient::new(DiffApi::new(" "));
    assert!(matches!(nowhere, Err(ServiceError::NotConfigured { .. })));
}

#[test]
fn a_batch_accounts_for_every_request() {
    let failed = |id: &str| api::DiffError::new("unknown", "no such law").with_statute_id(id);
    let ask = |done: &[&str], errors: Vec<api::DiffError>, fail_fast: bool, claimed: usize| {
        let server = MockHttpServer::start().unwrap();
        let answer = BatchDiffResponse {
            metadata: BatchMetadata {
                total_requested: 3,
                successful: claimed,
                failed: errors.len(),
                total_time_ms: 1,
            },
            results: done.iter().map(|id| response(id)).collect(),
            errors,
        };
        server
            .on("POST", "/v1/diff/batch")
            .respond(MockResponse::json(200, &answer));
        client(&server).batch(&BatchDiffRequest {
            diffs: ["a", "a", "b"].map(request).to_vec(),
            options: BatchOptions {
                fail_fast,
                ..Default::default()
            },
        })
    };
    let answer = ask(&["a", "a"], vec![failed("b")], false, 2).unwrap();
    assert_eq!((answer.results.len(), answer.errors.len()), (2, 1));
    assert!(ask(&["a"], vec![failed("a")], true, 1).is_ok());
    for (done, errors, fail_fast, claimed) in [
        (vec!["a", "a"], vec![], false, 2),
        (vec!["a", "a"], vec![], true, 2),
        (vec!["a"], vec![failed("a")], false, 1),
        (vec!["a", "b", "b"], vec![], false, 3),
        (vec!["a", "a", "c"], vec![], false, 3),
        (vec!["a", "a", "b"], vec![failed("b")], false, 3),
        (vec!["a", "a", "b"], vec![], false, 2),
    ] {
        let err = ask(&done, errors, fail_fast, claimed).unwrap_err();
        assert!(matches!(err, ServiceError::Integrity(_)), "{done:?} {err}");
    }
}

#[test]
fn an_impact_is_fetched() {
    let ask = |id: &str, score: f64| {
        let server = MockHttpServer::start().unwrap();
        server
            .on("POST", "/v1/diff/impact")
            .respond(MockResponse::json(
                200,
                &json!({
                    "statute_id": id, "severity": "Major",
                    "impact_score": score, "affected_areas": ["eligibility"],
                }),
            ));
        client(&server).impact(&ImpactAnalysisRequest {
            statute_id: "law".into(),
            versions: vec!["v1".into(), "v2".into()],
            options: Default::default(),
        })
    };
    let answer = ask("law", 70.5).unwrap();
    assert_eq!(
        (answer.severity, answer.impact_score),
        (Severity::Major, 70.5)
    );
    assert!(matches!(ask("x", 1.0), Err(ServiceError::Integrity(_))));
    assert!(matches!(ask("law", 101.0), Err(ServiceError::Integrity(_))));
}
