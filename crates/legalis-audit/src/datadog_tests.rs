use super::*;
use crate::{Actor, DecisionContext, DecisionResult, EventType};
use chrono::TimeZone;
use std::collections::HashMap;
use uuid::Uuid;

fn create_test_record() -> AuditRecord {
    AuditRecord::new(
        EventType::AutomaticDecision,
        Actor::System {
            component: "test".to_string(),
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

fn at() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 24, 10, 0, 0)
        .single()
        .expect("time")
}

#[test]
fn test_datadog_config_default() {
    let config = DatadogConfig::default();
    assert_eq!(config.service, "legalis-audit");
    assert_eq!(config.environment, "production");
    assert!(!config.hostname.is_empty());
    assert_eq!(
        config.metrics_endpoint().as_deref(),
        Some("https://api.datadoghq.com")
    );
}

#[test]
fn metrics_endpoint_follows_the_site() {
    let mut config = DatadogConfig::new("k".into());
    config.api_endpoint = "https://http-intake.logs.datadoghq.eu/".into();
    assert_eq!(
        config.metrics_endpoint().as_deref(),
        Some("https://api.datadoghq.eu")
    );
    config.api_endpoint = "https://http-intake.logs.us3.datadoghq.com".into();
    assert_eq!(
        config.metrics_endpoint().as_deref(),
        Some("https://api.us3.datadoghq.com")
    );
    config.api_endpoint = "https://proxy.example/intake".into();
    assert_eq!(config.metrics_endpoint(), None);
}

#[test]
fn debug_does_not_show_the_api_key() {
    let config = DatadogConfig::new("secret-api-key-123".into());
    assert!(!format!("{config:?}").contains("secret-api-key-123"));
    let exporter = DatadogExporter::new(config);
    assert!(!format!("{exporter:?}").contains("secret-api-key-123"));
}

#[test]
fn test_datadog_config_builder() {
    let config = DatadogConfig::new("api_key_123".to_string())
        .with_service("custom-service".to_string())
        .with_environment("staging".to_string())
        .add_tag("team:legal".to_string());

    assert_eq!(config.service, "custom-service");
    assert_eq!(config.environment, "staging");
    assert!(config.tags.contains(&"team:legal".to_string()));
}

#[test]
fn test_export_single_log() {
    let exporter = DatadogExporter::new(DatadogConfig::new("api_key_123".to_string()));
    let record = create_test_record();
    let json = exporter.export_log(&record).unwrap();
    assert!(json.contains("\"service\":\"legalis-audit\""));
    assert!(json.contains("\"statute-123\""));
}

#[test]
fn test_export_multiple_logs() {
    let exporter = DatadogExporter::new(DatadogConfig::new("api_key_123".to_string()));
    let records: Vec<AuditRecord> = (0..3).map(|_| create_test_record()).collect();
    let logs = exporter.export_logs(&records).unwrap();
    assert_eq!(logs.len(), 3);
    for log in logs {
        assert!(log.contains("\"service\":\"legalis-audit\""));
    }
}

#[test]
fn test_datadog_log_structure() {
    let config = DatadogConfig::new("api_key_123".to_string())
        .with_environment("test".to_string())
        .with_tags(Vec::new());
    let exporter = DatadogExporter::new(config);
    let record = create_test_record();
    let log = exporter.to_datadog_log(&record).unwrap();
    assert_eq!(log.dd_source, "legalis");
    assert_eq!(log.dd_tags, "env:test");
    assert_eq!(log.service, "legalis-audit");
    assert_eq!(log.status, "info");
    assert!(log.attributes.contains_key("audit_id"));
}

#[test]
fn test_create_count_metric() {
    let exporter = DatadogExporter::new(DatadogConfig::new("api_key_123".to_string()));
    let metric = exporter.create_count_metric(
        "legalis.audit.events",
        10.0,
        at(),
        vec!["event_type:automatic".to_string()],
    );
    assert_eq!(metric.name(), "legalis.audit.events");
    assert_eq!(metric.metric_type(), "count");
    assert_eq!(metric.points(), &[(at().timestamp(), 10.0)]);
    assert!(metric.tags().contains(&"event_type:automatic".to_string()));
}

#[test]
fn test_create_gauge_metric() {
    let exporter = DatadogExporter::new(DatadogConfig::new("api_key_123".to_string()));
    let metric = exporter.create_gauge_metric("legalis.audit.trail_size", 1000.0, at(), vec![]);
    assert_eq!(metric.metric_type(), "gauge");
    assert_eq!(metric.points()[0].1, 1000.0);
}

#[test]
fn test_export_metrics_batch() {
    let exporter = DatadogExporter::new(DatadogConfig::new("api_key_123".to_string()));
    let metrics = vec![
        exporter.create_count_metric("metric1", 1.0, at(), vec![]),
        exporter.create_count_metric("metric2", 2.0, at(), vec![]),
    ];
    let json = exporter.export_metrics(&metrics).unwrap();
    assert!(json.contains("\"series\""));
    assert!(json.contains("\"metric1\""));
    let one = exporter.export_metric(&metrics[0]).unwrap();
    assert!(one.contains("\"type\":\"count\""));
}

#[test]
fn test_datadog_log_json_format() {
    let exporter = DatadogExporter::new(DatadogConfig::default());
    let record = create_test_record();
    let json = exporter.export_log(&record).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    for key in [
        "ddsource",
        "ddtags",
        "hostname",
        "message",
        "service",
        "status",
        "timestamp",
        "audit_id",
    ] {
        assert!(parsed.get(key).is_some(), "{key}");
    }
}

#[cfg(feature = "net")]
mod net {
    use super::*;
    use legalis_net::test_util::{MockHttpServer, MockResponse};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn exporter(server: &MockHttpServer, key: &str) -> DatadogExporter {
        let mut config = DatadogConfig::new(key.into()).with_hostname("host-1".into());
        config.api_endpoint = server.base_url();
        DatadogExporter::new(config)
            .with_http_options(server.client_options())
            .with_metrics_endpoint(server.base_url())
    }

    #[test]
    fn logs_are_posted_gzipped_with_the_api_key() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/api/v2/logs")
            .respond(MockResponse::json(202, &serde_json::json!({})));
        let records: Vec<AuditRecord> = (0..3).map(|_| create_test_record()).collect();
        let delivery = exporter(&server, "dd-key-1").send_logs(&records)?;
        assert_eq!(
            delivery,
            DatadogDelivery {
                entries: 3,
                requests: 1
            }
        );
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        let request = &requests[0];
        assert!(request.is_tls());
        assert_eq!(request.header("dd-api-key"), Some("dd-key-1"));
        assert_eq!(request.header("content-encoding"), Some("gzip"));
        assert_eq!(request.header("content-type"), Some("application/json"));
        let body = oxiarc_deflate::gzip_decompress(request.body())?;
        let logs: Vec<serde_json::Value> = serde_json::from_slice(&body)?;
        assert_eq!(logs.len(), 3);
        assert_eq!(logs[1]["audit_id"], records[1].id.to_string());
        assert_eq!(logs[0]["hostname"], "host-1");
        assert_eq!(logs[2]["record_hash"], records[2].record_hash);
        Ok(())
    }

    #[test]
    fn large_sends_are_split_into_batches() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/api/v2/logs")
            .respond(MockResponse::json(202, &serde_json::json!({})));
        let records: Vec<AuditRecord> = (0..(MAX_LOGS_PER_BATCH + 5))
            .map(|_| create_test_record())
            .collect();
        let delivery = exporter(&server, "k").send_logs(&records)?;
        assert_eq!(delivery.entries, records.len());
        assert_eq!(delivery.requests, 2);
        let second = oxiarc_deflate::gzip_decompress(server.requests()[1].body())?;
        let logs: Vec<serde_json::Value> = serde_json::from_slice(&second)?;
        assert_eq!(logs.len(), 5);
        Ok(())
    }

    #[test]
    fn refusals_and_unknown_outcomes_are_never_success() -> TestResult {
        let records = vec![create_test_record()];
        for (status, unknown) in [
            (403, false),
            (429, false),
            (413, false),
            (500, true),
            (504, true),
        ] {
            let server = MockHttpServer::start_tls()?;
            server
                .on("POST", "/api/v2/logs")
                .respond(MockResponse::text(status, "{\"errors\":[\"x\"]}"));
            let err = exporter(&server, "k")
                .send_logs(&records)
                .expect_err("not accepted");
            assert_eq!(err.is_outcome_unknown(), unknown, "{status}: {err}");
            assert_eq!(server.request_count(), 1, "no automatic retry");
        }
        // A connection reset after the request was sent.
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/api/v2/logs")
            .respond(MockResponse::reset());
        let err = exporter(&server, "k")
            .send_logs(&records)
            .expect_err("reset");
        assert!(err.is_outcome_unknown(), "{err}");
        Ok(())
    }

    #[test]
    fn partial_delivery_is_reported() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server.on("POST", "/api/v2/logs").respond_sequence([
            MockResponse::json(202, &serde_json::json!({})),
            MockResponse::text(400, "bad"),
        ]);
        let records: Vec<AuditRecord> = (0..(MAX_LOGS_PER_BATCH + 1))
            .map(|_| create_test_record())
            .collect();
        let err = exporter(&server, "k")
            .send_logs(&records)
            .expect_err("second batch refused");
        assert!(
            err.to_string()
                .contains("1000 entries in 1 earlier requests"),
            "{err}"
        );
        Ok(())
    }

    #[test]
    fn missing_key_or_endpoint_is_not_configured() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        let records = vec![create_test_record()];
        let err = exporter(&server, "  ")
            .send_logs(&records)
            .expect_err("no key");
        assert!(err.is_not_configured(), "{err}");
        let mut config = DatadogConfig::new("k".into());
        config.api_endpoint = "https://proxy.example/intake".into();
        let metric =
            DatadogExporter::new(config.clone()).create_gauge_metric("m", 1.0, at(), vec![]);
        let err = DatadogExporter::new(config)
            .send_metrics(&[metric])
            .expect_err("no metrics endpoint");
        assert!(err.is_not_configured(), "{err}");
        // Plain http is refused.
        let mut config = DatadogConfig::new("k".into());
        config.api_endpoint = "http://127.0.0.1:9".into();
        assert!(DatadogExporter::new(config).send_logs(&records).is_err());
        assert_eq!(server.request_count(), 0);
        Ok(())
    }

    #[test]
    fn oversized_entry_is_refused_before_sending() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        let mut record = create_test_record();
        record.statute_id = "x".repeat(MAX_LOG_BYTES);
        record.try_relink(None)?;
        let err = exporter(&server, "k")
            .send_logs(&[create_test_record(), record])
            .expect_err("too large");
        assert!(err.to_string().contains("nothing was sent"), "{err}");
        assert_eq!(server.request_count(), 0);
        Ok(())
    }

    #[test]
    fn metrics_are_posted_as_series() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/api/v1/series")
            .respond(MockResponse::json(
                202,
                &serde_json::json!({"status": "ok"}),
            ));
        let exporter = exporter(&server, "k2");
        let metrics = vec![
            exporter.create_count_metric("legalis.audit.events", 4.0, at(), vec!["a:b".into()]),
            exporter.create_gauge_metric("legalis.audit.size", 10.5, at(), vec![]),
        ];
        let delivery = exporter.send_metrics(&metrics)?;
        assert_eq!(delivery.entries, 2);
        let request = &server.requests()[0];
        assert_eq!(request.header("dd-api-key"), Some("k2"));
        let body: serde_json::Value = request.json()?;
        assert_eq!(body["series"][0]["metric"], "legalis.audit.events");
        assert_eq!(body["series"][0]["type"], "count");
        assert_eq!(
            body["series"][0]["points"],
            serde_json::json!([[at().timestamp(), 4.0]])
        );
        assert_eq!(body["series"][1]["host"], "host-1");

        let nan = exporter.create_gauge_metric("bad", f64::NAN, at(), vec![]);
        assert!(exporter.send_metrics(&[nan]).is_err());
        assert_eq!(server.request_count(), 1);
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn sending_works_inside_a_runtime() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/api/v2/logs")
            .respond(MockResponse::json(202, &serde_json::json!({})));
        let exporter = exporter(&server, "k");
        let records = vec![create_test_record()];
        assert_eq!(exporter.send_logs(&records)?.entries, 1);
        assert_eq!(exporter.send_logs_async(&records).await?.entries, 1);
        Ok(())
    }
}
