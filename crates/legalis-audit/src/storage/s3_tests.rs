use super::*;
use crate::{Actor, AuditTrail, DecisionContext, DecisionResult, EventType};
use std::collections::HashMap as StdHashMap;

fn create_test_record(statute_id: &str) -> AuditRecord {
    AuditRecord::new(
        EventType::AutomaticDecision,
        Actor::System {
            component: "test".to_string(),
        },
        statute_id.to_string(),
        Uuid::new_v4(),
        DecisionContext::default(),
        DecisionResult::Deterministic {
            effect_applied: "test".to_string(),
            parameters: StdHashMap::new(),
        },
        None,
    )
}

#[test]
fn test_s3_config_creation() {
    let config = S3Config::minio(
        "http://localhost:9000".to_string(),
        "test-bucket".to_string(),
        "minioadmin".to_string(),
        "minioadmin".to_string(),
    );
    assert_eq!(config.bucket, "test-bucket");
    assert_eq!(config.endpoint, "http://localhost:9000");
    assert!(!format!("{config:?}").contains("minioadmin\", region"));
    assert!(format!("{config:?}").contains("REDACTED"));
}

#[test]
fn test_s3_config_aws() {
    let config = S3Config::aws(
        "my-bucket".to_string(),
        "access".to_string(),
        "secret".to_string(),
        "us-west-2".to_string(),
    );
    assert_eq!(config.bucket, "my-bucket");
    assert_eq!(config.region, "us-west-2");
    assert!(config.endpoint.contains("us-west-2"));
}

#[test]
fn record_keys_are_positions() {
    let mut config = S3Config::minio("e".into(), "b".into(), "a".into(), "s".into());
    config.prefix = "audit/".into();
    assert_eq!(
        config.record_key(7),
        "audit/records/00000000000000000007.json"
    );
}

#[test]
fn missing_configuration_is_not_configured() {
    let config = S3Config::minio(
        "http://127.0.0.1:9".into(),
        "bucket".into(),
        "AKID".into(),
        String::new(),
    );
    let err = S3Storage::new(config).expect_err("no secret");
    assert!(err.is_not_configured(), "{err}");
    assert!(matches!(err, AuditError::StorageError(_)));
    let err = S3Storage::new(S3Config::minio(
        String::new(),
        String::new(),
        String::new(),
        String::new(),
    ))
    .expect_err("nothing");
    assert!(err.to_string().contains("endpoint, bucket"), "{err}");
}

#[cfg(feature = "blob-s3")]
mod net {
    use super::*;
    use legalis_net::blob::{BlobClient, BlobConfig, S3Settings};
    use legalis_net::http::RetryPolicy;
    use legalis_net::test_util::blob::{MockS3, S3Fault};

    const REGION: &str = "eu-west-1";
    const BUCKET: &str = "audit";

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn config(s3: &MockS3) -> S3Config {
        S3Config::new(
            s3.endpoint(),
            BUCKET.into(),
            "AKID".into(),
            "s3cr3t".into(),
            REGION.into(),
            "trail-1/".into(),
        )
    }

    fn options(s3: &MockS3) -> S3StorageOptions {
        S3StorageOptions::new()
            .http_options(s3.client_options())
            .retry_policy(RetryPolicy::no_retries())
    }

    fn open(s3: &MockS3) -> AuditResult<S3Storage> {
        S3Storage::open_with(config(s3), options(s3))
    }

    /// Writes raw bytes into the mock store (another party with access).
    fn raw_put(s3: &MockS3, key: &str, body: &[u8]) -> TestResult {
        let settings =
            S3Settings::new(&s3.endpoint(), REGION, BUCKET, "AKID", "s3cr3t").path_style(true);
        let client = BlobClient::builder(BlobConfig::s3(settings))
            .http_options(s3.client_options())
            .build()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(client.put(key, body.to_vec()))?;
        Ok(())
    }

    fn start() -> Result<MockS3, Box<dyn std::error::Error>> {
        Ok(MockS3::start(REGION, BUCKET, "AKID", "s3cr3t")?)
    }

    #[test]
    fn reopen_recovers_records_and_chain() -> TestResult {
        let s3 = start()?;
        let mut trail = AuditTrail::with_storage(Box::new(open(&s3)?));
        let mut ids = Vec::new();
        for i in 0..3 {
            ids.push(trail.record(create_test_record(&format!("statute-{i}")))?);
        }
        assert!(trail.verify_integrity()?);
        drop(trail);

        // The objects are really in the store, one per position.
        let first = s3
            .object("trail-1/records/00000000000000000000.json")
            .ok_or("no object")?;
        let value: serde_json::Value = serde_json::from_slice(&first)?;
        assert_eq!(value["format"], "legalis-audit-s3-record");
        assert_eq!(value["seq"], 0);
        assert_eq!(value["record"]["id"], ids[0].to_string());
        assert!(s3.verified_signatures() > 0);

        let reopened = open(&s3)?;
        assert_eq!(reopened.count()?, 3);
        let all = reopened.get_all()?;
        assert_eq!(all.iter().map(|r| r.id).collect::<Vec<_>>(), ids);
        assert_eq!(reopened.get_last_hash()?, Some(all[2].record_hash.clone()));
        assert_eq!(reopened.get(ids[1])?.statute_id, "statute-1");
        assert_eq!(reopened.get_by_statute("statute-2")?.len(), 1);
        assert_eq!(reopened.get_by_subject(all[0].subject_id)?.len(), 1);
        assert!(reopened.storage_faults()?.is_empty());
        assert!(matches!(
            reopened.get(Uuid::new_v4()),
            Err(AuditError::RecordNotFound(_))
        ));

        let mut trail = AuditTrail::with_storage(Box::new(reopened));
        trail.record(create_test_record("statute-3"))?;
        assert!(trail.verify_integrity()?);
        assert_eq!(trail.try_count()?, 4);
        Ok(())
    }

    #[test]
    fn unreachable_store_is_an_error() {
        let config = S3Config::minio(
            "http://127.0.0.1:1".into(),
            "bucket".into(),
            "AKID".into(),
            "secret".into(),
        );
        let options = S3StorageOptions::new()
            .http_options(legalis_net::HttpClientOptions::new().no_proxy())
            .retry_policy(RetryPolicy::no_retries());
        assert!(S3Storage::open_with(config, options).is_err());
    }

    #[test]
    fn wrong_credentials_are_refused() -> TestResult {
        let s3 = start()?;
        let mut config = config(&s3);
        config.secret_key = "wrong".into();
        assert!(S3Storage::open_with(config, options(&s3)).is_err());
        Ok(())
    }

    #[test]
    fn two_writers_never_take_the_same_position() -> TestResult {
        let s3 = start()?;
        let mut a = open(&s3)?;
        let mut b = open(&s3)?;
        let ra = a.append_linked(create_test_record("from-a"))?;
        // B has not seen A's record: its first put finds position 0 taken,
        // it re-reads the store and links to A's record.
        let rb = b.append_linked(create_test_record("from-b"))?;
        assert_eq!(rb.previous_hash.as_deref(), Some(ra.record_hash.as_str()));
        assert!(
            s3.object("trail-1/records/00000000000000000001.json")
                .is_some()
        );

        // A raw store() of a record linked to a stale head is refused.
        let mut stale = create_test_record("stale");
        stale.try_relink(Some(ra.record_hash.clone()))?;
        assert!(a.store(stale).is_err());

        let trail = AuditTrail::with_storage(Box::new(open(&s3)?));
        assert!(trail.verify_integrity()?);
        assert_eq!(trail.try_count()?, 2);
        Ok(())
    }

    #[test]
    fn foreign_corrupt_and_missing_objects_are_faults() -> TestResult {
        let s3 = start()?;
        let mut storage = open(&s3)?;
        storage.append_linked(create_test_record("s"))?;
        raw_put(&s3, "trail-1/records/notes.txt", b"hello")?;
        raw_put(
            &s3,
            "trail-1/records/00000000000000000003.json",
            b"{not json",
        )?;

        let mut reopened = open(&s3)?;
        let faults = reopened.storage_faults()?;
        assert_eq!(faults.len(), 3, "{faults:?}");
        assert!(faults.iter().any(|f| f.location.ends_with("notes.txt")));
        assert!(faults.iter().any(|f| f.reason.contains("missing")));
        assert!(reopened.append_linked(create_test_record("x")).is_err());
        let trail = AuditTrail::with_storage(Box::new(reopened));
        assert!(trail.verify_integrity().is_err());
        Ok(())
    }

    #[test]
    fn edited_object_fails_trail_verification() -> TestResult {
        let s3 = start()?;
        let mut storage = open(&s3)?;
        let record = storage.append_linked(create_test_record("original"))?;
        let mut edited = record.clone();
        edited.statute_id = "edited".into();
        let body = serde_json::to_vec(&serde_json::json!({
            "format": "legalis-audit-s3-record",
            "version": 1,
            "seq": 0,
            "record": edited,
        }))?;
        raw_put(&s3, "trail-1/records/00000000000000000000.json", &body)?;
        let trail = AuditTrail::with_storage(Box::new(open(&s3)?));
        assert!(matches!(
            trail.verify_integrity(),
            Err(AuditError::TamperDetected(_))
        ));
        // An object whose seq field disagrees with its key is a fault.
        let moved = serde_json::to_vec(&serde_json::json!({
            "format": "legalis-audit-s3-record",
            "version": 1,
            "seq": 5,
            "record": record,
        }))?;
        raw_put(&s3, "trail-1/records/00000000000000000000.json", &moved)?;
        assert_eq!(open(&s3)?.storage_faults()?.len(), 1);
        Ok(())
    }

    #[test]
    fn unknown_outcome_is_reported_and_resolved_by_reading() -> TestResult {
        let s3 = start()?;
        let mut storage = open(&s3)?;
        storage.append_linked(create_test_record("first"))?;
        s3.set_fault(S3Fault::Status(502));
        let err = storage
            .append_linked(create_test_record("second"))
            .expect_err("502");
        assert!(err.is_outcome_unknown(), "{err}");
        s3.clear_fault();
        // The next read re-reads the store: the record did not arrive.
        assert_eq!(storage.count()?, 1);
        storage.append_linked(create_test_record("third"))?;
        assert_eq!(open(&s3)?.count()?, 2);

        // A refusal (4xx) is a plain error, not an unknown outcome.
        s3.set_fault(S3Fault::Status(400));
        let err = storage
            .append_linked(create_test_record("fourth"))
            .expect_err("400");
        assert!(!err.is_outcome_unknown(), "{err}");
        s3.clear_fault();
        Ok(())
    }

    #[test]
    fn head_cannot_be_set_to_another_value() -> TestResult {
        let s3 = start()?;
        let mut storage = open(&s3)?;
        assert_eq!(storage.get_last_hash()?, None);
        storage.set_last_hash(None)?;
        let record = storage.append_linked(create_test_record("s"))?;
        storage.set_last_hash(Some(record.record_hash.clone()))?;
        assert!(storage.set_last_hash(Some("sha256:00".into())).is_err());
        assert!(storage.set_last_hash(None).is_err());
        // The same record cannot be stored twice.
        assert!(storage.store(record).is_err());
        Ok(())
    }

    #[test]
    fn refresh_sees_other_writers() -> TestResult {
        let s3 = start()?;
        let mut a = open(&s3)?;
        let b = open(&s3)?;
        a.append_linked(create_test_record("s"))?;
        assert_eq!(b.count()?, 0);
        b.refresh()?;
        assert_eq!(b.count()?, 1);
        Ok(())
    }
}
