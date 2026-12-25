//! Regression probes for the integrations, proofs and storages that
//! reported success without doing the work in 0.1.6. Every test here was run
//! against the 0.1.6 code first and failed there.

use crate::chain::tests::sample;
use crate::distributed::sync::{SyncConfig, SyncManager, SyncMessage};
use crate::distributed::{DistributedRecord, NodeId, VectorClock};
use crate::integrity::{MerkleTree, ProofElement};
use crate::storage::AuditStorage;
use crate::storage::append_only::AppendOnlyStorage;
use crate::storage::memory::MemoryStorage;
use crate::storage::tiered::TieredStorage;
use crate::{AuditRecord, AuditTrail};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn chained(n: usize) -> Result<Vec<AuditRecord>, Box<dyn std::error::Error>> {
    let mut trail = AuditTrail::new();
    for i in 0..n {
        trail.record(sample(i))?;
    }
    Ok(trail.storage.get_all()?)
}

#[test]
fn sync_does_not_acknowledge_a_tampered_record() -> TestResult {
    let mut records = chained(1)?;
    records[0].statute_id = "forged".into();
    let mut manager = SyncManager::new(
        NodeId::new("me"),
        SyncConfig::default(),
        Arc::new(MemoryStorage::new()),
    );
    let answer = manager.process_sync_response(SyncMessage::SyncResponse {
        from_node: NodeId::new("peer"),
        records: vec![DistributedRecord::new(
            records.remove(0),
            NodeId::new("peer"),
            VectorClock::new(),
        )],
        vector_clock: VectorClock::new(),
        has_more: false,
    });
    if let Ok(SyncMessage::SyncAck { record_ids, .. }) = answer {
        assert!(record_ids.is_empty(), "a tampered record was acknowledged");
    }
    Ok(())
}

#[test]
fn a_forged_merkle_path_is_rejected() -> TestResult {
    let records = chained(5)?;
    let tree = MerkleTree::from_records(&records);
    let mut proof = tree.generate_proof(records[1].id).ok_or("proof")?;
    assert!(tree.verify_proof(&proof));
    proof.path = vec![ProofElement {
        hash: "00".into(),
        is_left: false,
    }];
    assert!(!tree.verify_proof(&proof));
    let mut proof = tree.generate_proof(records[1].id).ok_or("proof")?;
    proof.record_id = records[2].id;
    assert!(!tree.verify_proof(&proof));
    Ok(())
}

#[test]
fn a_trail_rejects_a_forged_proof() -> TestResult {
    let mut trail = AuditTrail::new();
    for i in 0..5 {
        trail.record(sample(i))?;
    }
    let ids: Vec<_> = trail.storage.get_all()?.iter().map(|r| r.id).collect();
    let good = trail.generate_merkle_proof(ids[1])?.ok_or("proof")?;
    assert!(trail.verify_merkle_proof(&good)?);
    let mut path = good.clone();
    path.path.pop();
    let mut relabelled = good.clone();
    relabelled.record_id = ids[2];
    // Only the right root, which is all that 0.1.6 looked at.
    let mut invented = good;
    invented.record_id = uuid::Uuid::from_u128(1);
    for forged in [path, relabelled, invented] {
        assert!(!trail.verify_merkle_proof(&forged)?);
    }
    Ok(())
}

#[test]
fn merkle_nodes_are_not_a_64_bit_checksum() -> TestResult {
    let records = chained(2)?;
    let root = MerkleTree::from_records(&records)
        .root_hash()
        .ok_or("root")?;
    assert!(root.len() >= 64, "root {root} is not a 256-bit digest");
    Ok(())
}

#[test]
fn an_edited_append_only_log_is_refused() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("audit.aol");
    {
        let mut trail = AuditTrail::with_append_only(&path)?;
        for i in 0..3 {
            trail.record(sample(i))?;
        }
    }
    let first = AppendOnlyStorage::new(&path)?.get_all()?[0].clone();
    let text = std::fs::read_to_string(&path)?;
    let edited = text.replacen(
        &first.subject_id.to_string(),
        &uuid::Uuid::nil().to_string(),
        1,
    );
    assert_ne!(edited, text);
    std::fs::write(&path, edited)?;
    assert!(AppendOnlyStorage::new(&path).is_err());
    Ok(())
}

#[test]
fn a_reopened_log_does_not_overwrite_rotated_segments() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("audit.aol");
    let mut total = 0;
    for round in 0..3 {
        let mut trail = AuditTrail::with_append_only_rotation(&path, 700)?;
        for i in 0..4 {
            trail.record(sample(round * 10 + i))?;
            total += 1;
        }
    }
    let mut lines = 0;
    for entry in std::fs::read_dir(dir.path())? {
        lines += std::fs::read_to_string(entry?.path())?.lines().count();
    }
    assert_eq!(lines, total);
    assert_eq!(AuditTrail::with_append_only(&path)?.try_count()?, total);
    Ok(())
}

#[test]
fn tiered_storage_keeps_the_chain_order() -> TestResult {
    let mut trail = AuditTrail::with_storage(Box::new(TieredStorage::with_default_policy()));
    for i in 0..100 {
        trail.record(sample(i))?;
    }
    assert!(trail.verify_integrity()?);
    Ok(())
}

#[test]
fn invalid_traceparents_are_rejected() {
    use crate::telemetry::TraceContext;
    for bad in [
        "00-abc-def-00",
        "00-00000000000000000000000000000000-00f067aa0ba902b7-01",
        "00-0af7651916cd43dd8448eb211c80319c-0000000000000000-01",
        "00-0AF7651916CD43DD8448EB211C80319C-00f067aa0ba902b7-01",
        "00-0af7651916cd43dd8448eb211c80319c-00f067aa0ba902b7-1",
        "00-0af7651916cd43dd8448eb211c80319c-00f067aa0ba902b7-+1",
        "ff-0af7651916cd43dd8448eb211c80319c-00f067aa0ba902b7-01",
    ] {
        assert!(TraceContext::from_traceparent(bad).is_none(), "{bad}");
    }
}

#[test]
fn pseudonyms_do_not_collide_like_a_checksum() {
    use crate::retention::{DataMinimization, MinimizationStrategy};
    let m = DataMinimization::new(MinimizationStrategy::Pseudonymize)
        .with_attribute_fields(vec!["name".into()]);
    let pseudonym = |value: &str| {
        let mut record = sample(1);
        record
            .context
            .attributes
            .insert("name".into(), value.into());
        m.apply(&mut record);
        record.context.attributes["name"].clone()
    };
    // The unkeyed 31-polynomial of "Aa", computed without any secret.
    assert_ne!(
        pseudonym("Aa"),
        format!("PSEUDO_{:016x}", u64::from(b'A') * 31 + u64::from(b'a'))
    );
}

#[test]
fn secrets_do_not_appear_in_debug_output() {
    let secret = "s3cret-value-0123456789".to_string();
    let texts = [
        format!(
            "{:?}",
            crate::splunk::SplunkConfig::new("u".into(), secret.clone())
        ),
        format!(
            "{:?}",
            crate::jira::JiraConfig::new("u".into(), "n".into(), secret.clone(), "P".into())
        ),
        format!(
            "{:?}",
            crate::servicenow::ServiceNowConfig::new("u".into(), "n".into(), secret.clone())
        ),
        format!(
            "{:?}",
            crate::newrelic::NewRelicConfig::new("1".into(), secret.clone(), secret.clone())
        ),
        format!(
            "{:?}",
            crate::webhook::WebhookConfig::new("https://x.example/h".into())
                .with_secret(secret.clone())
        ),
        format!(
            "{:?}",
            crate::notifications::NotificationDestination::Teams {
                webhook_url: format!("https://x.example/{secret}")
            }
        ),
        format!(
            "{:?}",
            crate::realtime_alert::AlertChannel::Slack(format!("https://x.example/{secret}"))
        ),
    ];
    for text in texts {
        assert!(!text.contains(&secret), "{text}");
    }
}

#[test]
fn jira_v3_descriptions_are_documents() -> TestResult {
    use crate::jira::{IssuePriority, JiraConfig, JiraExporter};
    let exporter = JiraExporter::new(JiraConfig::new(
        "https://x.example".into(),
        "n".into(),
        "t".into(),
        "P".into(),
    ));
    let issue: serde_json::Value =
        serde_json::from_str(&exporter.export_issue(&sample(1), IssuePriority::Low)?)?;
    assert_eq!(issue["fields"]["description"]["type"], "doc");
    assert!(issue["fields"].get("audit_id").is_none());
    Ok(())
}

#[test]
fn new_relic_events_have_no_nested_values() -> TestResult {
    use crate::newrelic::{NewRelicConfig, NewRelicExporter};
    let exporter = NewRelicExporter::new(NewRelicConfig::default());
    let event: serde_json::Value = serde_json::from_str(&exporter.export_event(&sample(1))?)?;
    for (key, value) in event.as_object().ok_or("object")? {
        assert!(value.is_string() || value.is_number(), "{key}: {value}");
    }
    Ok(())
}

#[cfg(feature = "net")]
mod net {
    use super::*;
    use legalis_net::test_util::syslog::MockSyslogCollector;
    use legalis_net::test_util::{MockHttpServer, MockResponse};
    use std::time::Duration;

    const WAIT: Duration = Duration::from_secs(5);

    #[test]
    fn syslog_sender_sends_a_datagram() -> TestResult {
        use crate::siem::{SiemConfig, SyslogSender};
        let collector = MockSyslogCollector::udp()?;
        let sender = SyslogSender::new(
            format!("127.0.0.1:{}", collector.port()),
            SiemConfig::default(),
        );
        sender.send(&sample(1))?;
        assert_eq!(collector.wait_for(1, WAIT)?.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn webhook_notifier_sends_a_request() -> TestResult {
        use crate::webhook::{WebhookConfig, WebhookNotifier};
        let server = MockHttpServer::start()?;
        server.on("POST", "/hook").respond(MockResponse::ok());
        let notifier = WebhookNotifier::with_http_options(
            vec![
                WebhookConfig::new(server.url("/hook")).with_secret("0123456789abcdef0123".into()),
            ],
            server.client_options(),
        );
        notifier.notify(sample(1)).await?;
        let requests =
            tokio::task::spawn_blocking(move || server.wait_for_requests(1, WAIT)).await??;
        assert!(requests[0].header("legalis-signature").is_some());
        Ok(())
    }

    #[test]
    fn a_refused_notification_is_not_a_success() -> TestResult {
        use crate::notifications::*;
        let server = MockHttpServer::start()?;
        server
            .on("POST", "/hook")
            .respond(MockResponse::text(403, "invalid_token"));
        let notification =
            AnomalyNotification::new("t".into(), "d".into(), Severity::High, "x".into());
        for destination in [
            NotificationDestination::Slack {
                webhook_url: server.url("/hook"),
                channel: None,
                username: None,
                icon_emoji: None,
            },
            NotificationDestination::Teams {
                webhook_url: server.url("/hook"),
            },
        ] {
            let sent = NotificationSender::new()
                .with_http_options(server.client_options())
                .send(&notification, &NotificationConfig::new(destination));
            assert!(!sent.is_ok_and(|r| r.success));
        }
        assert_eq!(server.request_count(), 2);
        Ok(())
    }
}
