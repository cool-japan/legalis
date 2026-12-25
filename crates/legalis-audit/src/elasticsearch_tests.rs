use super::*;
use crate::{Actor, DecisionContext, DecisionResult, EventType};
use std::collections::HashMap;
use uuid::Uuid;

fn create_test_record() -> AuditRecord {
    AuditRecord::new(
        EventType::AutomaticDecision,
        Actor::System {
            component: "test-engine".to_string(),
        },
        "statute-123".to_string(),
        Uuid::new_v4(),
        DecisionContext::default(),
        DecisionResult::Deterministic {
            effect_applied: "approved".to_string(),
            parameters: HashMap::new(),
        },
        None,
    )
}

#[test]
fn test_elasticsearch_document_conversion() {
    let record = create_test_record();
    let doc = ElasticsearchDocument::from(&record);

    assert_eq!(doc.id, record.id.to_string());
    assert_eq!(doc.timestamp, record.timestamp);
    assert_eq!(doc.statute_id, record.statute_id);
    assert_eq!(doc.subject_id, record.subject_id.to_string());
}

#[test]
fn test_export_single_record() {
    let exporter = ElasticsearchExporter::with_index("audit-log");
    let record = create_test_record();

    let bulk = exporter.export_record(&record).unwrap();
    assert!(bulk.contains("\"index\""));
    assert!(bulk.contains("audit-log"));
    assert!(bulk.contains(&record.id.to_string()));
}

#[test]
fn test_export_bulk() {
    let exporter = ElasticsearchExporter::with_index("audit-log");
    let records = vec![create_test_record(), create_test_record()];

    let bulk = exporter.export_bulk(&records).unwrap();
    let lines: Vec<&str> = bulk.lines().collect();
    // Each record produces 2 lines (action + document)
    assert_eq!(lines.len(), 4);
}

#[test]
fn test_export_ndjson() {
    let exporter = ElasticsearchExporter::with_index("audit-log");
    let records = vec![create_test_record(), create_test_record()];

    let ndjson = exporter.export_ndjson(&records).unwrap();
    let lines: Vec<&str> = ndjson.lines().collect();
    assert_eq!(lines.len(), 2);
}

#[test]
fn test_time_based_indices() {
    let config = ElasticsearchConfig::new("audit-log")
        .with_prefix("audit")
        .with_time_based_indices();
    let exporter = ElasticsearchExporter::new(config);
    let record = create_test_record();

    let bulk = exporter.export_record(&record).unwrap();
    assert!(bulk.contains("audit-"));
    assert!(bulk.contains(&record.timestamp.format("%Y.%m").to_string()));
}

#[test]
fn test_index_template() {
    let exporter = ElasticsearchExporter::with_index("audit-log");
    let template = exporter.create_index_template();

    assert!(template.get("index_patterns").is_some());
    assert!(template.get("mappings").is_some());
    assert!(template.get("settings").is_some());
}

#[test]
fn test_query_builder() {
    let query = ElasticsearchQuery::new()
        .statute_id("statute-123")
        .event_type("AutomaticDecision")
        .size(50)
        .from(10)
        .build();

    assert!(query.get("query").is_some());
    assert_eq!(query["size"], 50);
    assert_eq!(query["from"], 10);
}

#[test]
fn test_query_time_range() {
    let start = Utc::now();
    let end = start + chrono::Duration::hours(1);

    let query = ElasticsearchQuery::new().time_range(start, end).build();

    assert!(query["query"]["bool"]["filter"].is_array());
}

#[test]
fn try_from_record_matches_from() {
    let record = create_test_record();
    let doc = ElasticsearchDocument::try_from_record(&record).expect("doc");
    let legacy = ElasticsearchDocument::from(&record);
    assert_eq!(
        serde_json::to_value(&doc).expect("json"),
        serde_json::to_value(&legacy).expect("json")
    );
}

#[test]
fn index_names_follow_elasticsearch_rules() {
    for good in ["audit-log", "audit.2026.12", "a", "logs_1"] {
        assert!(validate_index_name(good, false).is_ok(), "{good}");
    }
    for bad in [
        "", "Audit", "a/b", "../x", ".", "..", "-x", "_x", "+x", "a b", "a,b", "a#b", "a:b", "a?b",
        "a%2f", "a*",
    ] {
        assert!(validate_index_name(bad, false).is_err(), "{bad}");
    }
    assert!(validate_index_name("audit-*", true).is_ok());
    assert!(validate_index_name(&"a".repeat(256), false).is_err());
}

#[test]
fn index_pattern_covers_time_based_indices() {
    let config = ElasticsearchConfig::new("audit-log")
        .with_prefix("audit")
        .with_time_based_indices();
    assert_eq!(config.index_pattern(), "audit-*");
    assert_eq!(
        ElasticsearchConfig::new("audit-log").index_pattern(),
        "audit-log*"
    );
    let exporter = ElasticsearchExporter::new(config);
    let template = exporter.create_composable_index_template();
    assert_eq!(template["index_patterns"][0], "audit-*");
    assert_eq!(
        template["template"]["mappings"]["properties"]["record_hash"]["type"],
        "keyword"
    );
    assert_eq!(
        exporter.create_index_template()["index_patterns"][0],
        "audit-*"
    );
}

#[cfg(feature = "net")]
mod net {
    use super::*;
    use legalis_net::http::RetryPolicy;
    use legalis_net::test_util::{MockHttpServer, MockResponse, RecordedRequest};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn client(server: &MockHttpServer) -> AuditResult<ElasticsearchClient> {
        Ok(
            ElasticsearchClient::new(&server.base_url(), ElasticsearchConfig::new("audit-log"))?
                .with_http_options(server.client_options())
                .with_retry_policy(RetryPolicy::no_retries())
                .with_auth(ElasticsearchAuth::ApiKey("ZW5jb2RlZA==".into())),
        )
    }

    /// A bulk answer that refuses the documents whose statute id is "bad".
    fn bulk_answer(request: &RecordedRequest) -> MockResponse {
        let text = request.body_text();
        let lines: Vec<&str> = text.lines().collect();
        let mut items = Vec::new();
        let mut errors = false;
        for pair in lines.chunks(2) {
            let action: serde_json::Value = serde_json::from_str(pair[0]).unwrap_or_default();
            let doc: serde_json::Value =
                serde_json::from_str(pair.get(1).copied().unwrap_or("{}")).unwrap_or_default();
            let id = action["index"]["_id"].clone();
            let index = action["index"]["_index"].clone();
            if doc["statute_id"] == "bad" {
                errors = true;
                items.push(serde_json::json!({"index": {
                    "_index": index, "_id": id, "status": 400,
                    "error": {"type": "mapper_parsing_exception", "reason": "failed to parse"}
                }}));
            } else if doc["statute_id"] == "busy" {
                errors = true;
                items.push(serde_json::json!({"index": {
                    "_index": index, "_id": id, "status": 429,
                    "error": {"type": "es_rejected_execution_exception", "reason": "queue full"}
                }}));
            } else {
                items.push(serde_json::json!({"index": {
                    "_index": index, "_id": id, "status": 201, "result": "created"
                }}));
            }
        }
        MockResponse::json(
            200,
            &serde_json::json!({"took": 3, "errors": errors, "items": items}),
        )
    }

    fn record(statute: &str) -> AuditRecord {
        let mut r = create_test_record();
        r.statute_id = statute.into();
        r
    }

    #[test]
    fn bulk_reports_partial_item_errors() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server.on("POST", "/_bulk").respond_with(bulk_answer);
        let records = vec![
            record("ok-1"),
            record("bad"),
            record("ok-2"),
            record("busy"),
        ];
        let report = client(&server)?.bulk_index(&records)?;
        assert_eq!(report.indexed, vec![records[0].id, records[2].id]);
        assert_eq!(report.failed.len(), 2);
        assert!(!report.is_complete());
        let failure = &report.failed[0];
        assert_eq!(failure.record_id, records[1].id);
        assert_eq!(failure.status, 400);
        assert_eq!(failure.error_type, "mapper_parsing_exception");
        assert_eq!(failure.reason, "failed to parse");
        assert_eq!(failure.index, "audit-log");
        assert_eq!(report.failed[1].status, 429);

        let request = &server.requests()[0];
        assert_eq!(request.header("authorization"), Some("ApiKey ZW5jb2RlZA=="));
        assert_eq!(request.header("content-type"), Some("application/x-ndjson"));
        let body = request.body_text();
        assert!(body.ends_with('\n'));
        assert_eq!(body.lines().count(), 8);
        Ok(())
    }

    #[test]
    fn bulk_requests_are_split_by_count_and_size() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server.on("POST", "/_bulk").respond_with(bulk_answer);
        let records: Vec<AuditRecord> = (0..5).map(|i| record(&format!("s-{i}"))).collect();
        let report = client(&server)?
            .with_bulk_limits(2, usize::MAX)
            .bulk_index(&records)?;
        assert_eq!(report.indexed.len(), 5);
        assert_eq!(report.requests, 3);
        let one = client(&server)?
            .exporter()
            .export_record(&records[0])?
            .len();
        let report = client(&server)?
            .with_bulk_limits(1000, one + 10)
            .bulk_index(&records)?;
        assert_eq!(report.requests, 5);
        // A single document above the limit is refused before sending.
        let before = server.request_count();
        let err = client(&server)?
            .with_bulk_limits(1000, 10)
            .bulk_index(&records)
            .expect_err("too large");
        assert!(err.to_string().contains("nothing was sent"), "{err}");
        assert_eq!(server.request_count(), before);
        Ok(())
    }

    #[test]
    fn malformed_bulk_answers_are_errors() -> TestResult {
        for answer in [
            serde_json::json!({"errors": false, "items": []}),
            serde_json::json!({"errors": false, "items": [{"delete": {"status": 200}}]}),
            serde_json::json!({"errors": false, "items": [{"index": {"_id": "other", "status": 201}}]}),
            serde_json::json!({"errors": false, "items": [{"index": {"_id": 5}}]}),
        ] {
            let server = MockHttpServer::start_tls()?;
            server
                .on("POST", "/_bulk")
                .respond(MockResponse::json(200, &answer));
            assert!(
                client(&server)?.bulk_index(&[record("x")]).is_err(),
                "{answer}"
            );
        }
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/_bulk")
            .respond(MockResponse::text(200, "not json"));
        assert!(client(&server)?.bulk_index(&[record("x")]).is_err());
        Ok(())
    }

    #[test]
    fn refused_requests_are_errors_and_partial_progress_is_named() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/_bulk")
            .respond(MockResponse::text(401, "{\"error\":\"unauthorized\"}"));
        let err = client(&server)?
            .bulk_index(&[record("x")])
            .expect_err("401");
        assert!(err.to_string().contains("401"), "{err}");

        let server = MockHttpServer::start_tls()?;
        let ok = |n: usize| {
            let items: Vec<serde_json::Value> = (0..n)
                .map(|_| serde_json::json!({"index": {"status": 201}}))
                .collect();
            MockResponse::json(200, &serde_json::json!({"errors": false, "items": items}))
        };
        server
            .on("POST", "/_bulk")
            .respond_sequence([ok(1), MockResponse::text(400, "bad")]);
        let err = client(&server)?
            .with_bulk_limits(1, usize::MAX)
            .bulk_index(&[record("a"), record("b")])
            .expect_err("second refused");
        assert!(err.to_string().contains("1 records were indexed"), "{err}");
        Ok(())
    }

    #[test]
    fn index_template_is_put_in_composable_form() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("PUT", "/_index_template/legalis-audit")
            .respond(MockResponse::json(
                200,
                &serde_json::json!({"acknowledged": true}),
            ));
        client(&server)?.put_index_template("legalis-audit")?;
        let body: serde_json::Value = server.requests()[0].json()?;
        assert_eq!(body["index_patterns"][0], "audit-log*");
        assert!(body["template"]["mappings"].is_object());

        assert!(client(&server)?.put_index_template("../_cluster").is_err());
        assert!(client(&server)?.put_index_template("Upper").is_err());
        assert_eq!(server.request_count(), 1);

        let server = MockHttpServer::start_tls()?;
        server
            .on("PUT", "/_index_template/t")
            .respond(MockResponse::json(
                200,
                &serde_json::json!({"acknowledged": false}),
            ));
        assert!(client(&server)?.put_index_template("t").is_err());
        Ok(())
    }

    #[test]
    fn search_returns_documents() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        let records = [record("s-1"), record("s-2")];
        let hits: Vec<serde_json::Value> = records
            .iter()
            .map(|r| {
                serde_json::json!({
                    "_index": "audit-log", "_id": r.id,
                    "_source": ElasticsearchDocument::from(r)
                })
            })
            .collect();
        server.on("POST", "/audit-log*/_search").respond(MockResponse::json(
            200,
            &serde_json::json!({"hits": {"total": {"value": 12, "relation": "eq"}, "hits": hits}}),
        ));
        let query = ElasticsearchQuery::new().statute_id("s-1").size(2);
        let results = client(&server)?.search(&query)?;
        assert_eq!(results.total, 12);
        assert!(!results.total_is_lower_bound);
        assert_eq!(results.documents.len(), 2);
        assert_eq!(results.documents[1].id, records[1].id.to_string());
        let sent: serde_json::Value = server.requests()[0].json()?;
        assert_eq!(sent, query.build());

        let too_deep = ElasticsearchQuery::new().from(9_990).size(20);
        assert!(client(&server)?.search(&too_deep).is_err());
        assert_eq!(server.request_count(), 1);

        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/audit-log*/_search")
            .respond(MockResponse::json(
                200,
                &serde_json::json!({"hits": {"hits": [{"_source": {"id": 1}}]}}),
            ));
        assert!(client(&server)?.search(&ElasticsearchQuery::new()).is_err());
        Ok(())
    }

    #[test]
    fn endpoints_and_credentials_are_checked() -> TestResult {
        assert!(
            ElasticsearchClient::new("", ElasticsearchConfig::default())
                .expect_err("empty")
                .is_not_configured()
        );
        assert!(
            ElasticsearchClient::new("http://127.0.0.1:9200", ElasticsearchConfig::default())
                .is_err()
        );
        let plain = ElasticsearchClient::new_allowing_plain_http(
            "http://127.0.0.1:9200",
            ElasticsearchConfig::default(),
        )?;
        assert!(plain.allows_plain_http());
        assert!(
            ElasticsearchClient::new("https://es.example", ElasticsearchConfig::new("Bad/Name"))
                .is_err()
        );

        let server = MockHttpServer::start_tls()?;
        server.on("POST", "/_bulk").respond_with(bulk_answer);
        let basic = client(&server)?.with_auth(ElasticsearchAuth::Basic {
            username: "elastic".into(),
            password: "pw".into(),
        });
        assert!(!format!("{basic:?}").contains("pw\""));
        basic.bulk_index(&[record("x")])?;
        assert_eq!(
            server.requests()[0].header("authorization"),
            Some("Basic ZWxhc3RpYzpwdw==")
        );
        let err = client(&server)?
            .with_auth(ElasticsearchAuth::Bearer(" ".into()))
            .bulk_index(&[record("x")])
            .expect_err("empty token");
        assert!(err.is_not_configured(), "{err}");
        let debug = format!("{:?}", ElasticsearchAuth::ApiKey("secret-key".into()));
        assert!(!debug.contains("secret-key"));
        Ok(())
    }
}
