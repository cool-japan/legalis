//! The Kinesis client against the mock.
#![cfg(all(feature = "kinesis", feature = "test-util"))]

use std::time::Duration;

use legalis_net::NetError;
use legalis_net::http::RetryPolicy;
use legalis_net::kinesis::{KinesisClient, KinesisError, KinesisRecord, MAX_RECORD_BYTES};
use legalis_net::sigv4::Credentials;
use legalis_net::test_util::kinesis::MockKinesis;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const REGION: &str = "eu-central-1";
const KEY: &str = "AKIDLEGALISTEST";
const SECRET: &str = "kinesis-secret-key";

fn retries() -> RetryPolicy {
    RetryPolicy::new()
        .max_attempts(4)
        .initial_backoff(Duration::from_millis(5))
        .max_backoff(Duration::from_millis(20))
}

fn client(mock: &MockKinesis) -> Result<KinesisClient, NetError> {
    KinesisClient::builder(REGION, Credentials::new(KEY, SECRET))
        .endpoint(mock.endpoint())
        .allow_plain_http(true)
        .http_client(mock.http_client()?)
        .retry_policy(retries())
        .build()
}

fn kinesis(error: &NetError) -> Option<&KinesisError> {
    error.as_kinesis()
}

#[tokio::test(flavor = "multi_thread")]
async fn put_record_is_signed_and_stored() -> TestResult {
    let mock = MockKinesis::start(REGION, KEY, SECRET)?;
    mock.create_stream("s", 4);
    let client = client(&mock)?;
    let out = client
        .put_record("s", &KinesisRecord::new("pk", b"\x00binary\xff".to_vec()))
        .await?;
    assert!(out.shard_id().starts_with("shardId-"));
    let stored = mock.records("s");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].data(), b"\x00binary\xff");
    assert_eq!(stored[0].partition_key(), "pk");
    assert_eq!(stored[0].sequence_number(), out.sequence_number());
    assert_eq!(mock.calls(), vec!["Kinesis_20131202.PutRecord".to_string()]);
    // An explicit hash key routes the record.
    let top = KinesisRecord::new("pk", b"x".to_vec()).explicit_hash_key(u128::MAX.to_string());
    assert_eq!(
        client.put_record("s", &top).await?.shard_id(),
        "shardId-000000000003"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_credentials_are_refused() -> TestResult {
    let mock = MockKinesis::start(REGION, KEY, SECRET)?;
    mock.create_stream("s", 1);
    let wrong = KinesisClient::builder(REGION, Credentials::new(KEY, "not-the-secret"))
        .endpoint(mock.endpoint())
        .allow_plain_http(true)
        .http_client(mock.http_client()?)
        .build()?;
    let err = wrong
        .put_record("s", &KinesisRecord::new("pk", b"x".to_vec()))
        .await
        .err()
        .ok_or("a bad signature was accepted")?;
    assert_eq!(
        kinesis(&err).and_then(KinesisError::code),
        Some("InvalidSignatureException")
    );
    assert!(!format!("{err:?}{err}").contains("not-the-secret"));
    let region = KinesisClient::builder("us-west-2", Credentials::new(KEY, SECRET))
        .endpoint(mock.endpoint())
        .allow_plain_http(true)
        .http_client(mock.http_client()?)
        .build()?;
    let err = region
        .put_record("s", &KinesisRecord::new("pk", b"x".to_vec()))
        .await
        .err()
        .ok_or("a wrong region was accepted")?;
    assert!(matches!(
        kinesis(&err),
        Some(KinesisError::Service { status: 403, .. })
    ));
    let err = client(&mock)?
        .put_record("missing", &KinesisRecord::new("pk", b"x".to_vec()))
        .await
        .err()
        .ok_or("an unknown stream was accepted")?;
    assert_eq!(
        kinesis(&err).and_then(KinesisError::code),
        Some("ResourceNotFoundException")
    );
    assert!(mock.records("s").is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_failures_are_retried_and_reported() -> TestResult {
    let records: Vec<KinesisRecord> = (0..6)
        .map(|i| KinesisRecord::new(format!("k{i}"), format!("v{i}").into_bytes()))
        .collect();
    let fresh = MockKinesis::start(REGION, KEY, SECRET)?;
    fresh.create_stream("s", 2);
    let client = client(&fresh)?;
    // Records 0 and 2 are throttled / fail internally (and are retried),
    // record 1 is refused for good.
    fresh.fail_records(&[
        "ProvisionedThroughputExceededException",
        "KMSAccessDeniedException",
        "InternalFailure",
    ]);
    let out = client.put_records("s", &records).await?;
    assert_eq!(out.failed_count(), 1);
    assert!(!out.is_complete());
    assert_eq!(out.retried_records(), 2);
    match &out.results()[1] {
        Err(KinesisError::RecordFailed { code, .. }) => {
            assert_eq!(code, "KMSAccessDeniedException")
        }
        other => return Err(format!("record 1: {other:?}").into()),
    }
    // Everything else was written exactly once, in some order.
    let mut stored: Vec<Vec<u8>> = fresh
        .records("s")
        .into_iter()
        .map(|r| r.data().to_vec())
        .collect();
    stored.sort();
    let mut expected: Vec<Vec<u8>> = (0..6)
        .filter(|i| *i != 1)
        .map(|i| format!("v{i}").into_bytes())
        .collect();
    expected.sort();
    assert_eq!(stored, expected);
    assert_eq!(fresh.calls().len(), 2);

    // Throttling that outlasts the retry policy is reported per record.
    fresh.fail_records(&["ProvisionedThroughputExceededException"; 4]);
    let out = client.put_records("s", &records[..1]).await?;
    match &out.results()[0] {
        Err(KinesisError::RecordFailed { code, .. }) => {
            assert_eq!(code, "ProvisionedThroughputExceededException");
        }
        other => return Err(format!("{other:?}").into()),
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn throttled_requests_are_retried_ambiguous_ones_are_not() -> TestResult {
    let mock = MockKinesis::start(REGION, KEY, SECRET)?;
    mock.create_stream("s", 1);
    let client = client(&mock)?;
    let record = KinesisRecord::new("pk", b"v".to_vec());
    mock.fail_requests(400, "ProvisionedThroughputExceededException", 2);
    client.put_record("s", &record).await?;
    assert_eq!(mock.records("s").len(), 1);

    mock.fail_requests(500, "InternalFailure", 1);
    let err = client
        .put_record("s", &record)
        .await
        .err()
        .ok_or("a 500 was retried")?;
    assert!(
        matches!(kinesis(&err), Some(KinesisError::OutcomeUnknown { .. })),
        "{err:?}"
    );

    mock.drop_after_store(1);
    let err = client
        .put_records("s", std::slice::from_ref(&record))
        .await
        .err()
        .ok_or("a lost answer was reported as success")?;
    assert!(
        matches!(kinesis(&err), Some(KinesisError::OutcomeUnknown { .. })),
        "{err:?}"
    );
    assert_eq!(mock.records("s").len(), 2, "stored but unanswered");

    // With duplicates allowed, the lost answer is retried.
    let lenient = KinesisClient::builder(REGION, Credentials::new(KEY, SECRET))
        .endpoint(mock.endpoint())
        .allow_plain_http(true)
        .http_client(mock.http_client()?)
        .retry_policy(retries())
        .retry_ambiguous(true)
        .build()?;
    mock.drop_after_store(1);
    lenient.put_record("s", &record).await?;
    assert_eq!(mock.records("s").len(), 4, "the retry wrote a duplicate");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn limits_are_checked_before_sending() -> TestResult {
    let mock = MockKinesis::start(REGION, KEY, SECRET)?;
    mock.create_stream("s", 1);
    let client = client(&mock)?;
    let cases = [
        KinesisRecord::new("", b"x".to_vec()),
        KinesisRecord::new("k".repeat(257), b"x".to_vec()),
        KinesisRecord::new("k", vec![0_u8; MAX_RECORD_BYTES]),
        KinesisRecord::new("k", b"x".to_vec()).explicit_hash_key("12a"),
        KinesisRecord::new("k", b"x".to_vec())
            .explicit_hash_key("340282366920938463463374607431768211456"),
    ];
    for record in &cases {
        let err = client
            .put_record("s", record)
            .await
            .err()
            .ok_or("an invalid record was sent")?;
        assert!(
            matches!(kinesis(&err), Some(KinesisError::InvalidRequest { .. })),
            "{record:?}"
        );
    }
    let err = client
        .put_records("bad stream name", &[KinesisRecord::new("k", b"x".to_vec())])
        .await
        .err()
        .ok_or("a bad stream name was sent")?;
    assert!(matches!(
        kinesis(&err),
        Some(KinesisError::InvalidRequest { .. })
    ));
    assert!(mock.calls().is_empty());
    // More than 500 records are split into several requests.
    let many: Vec<KinesisRecord> = (0..1203)
        .map(|i| KinesisRecord::new(format!("k{i}"), vec![1_u8; 10]))
        .collect();
    let out = client.put_records("s", &many).await?;
    assert!(out.is_complete());
    assert_eq!(mock.calls().len(), 3);
    assert_eq!(mock.records("s").len(), 1203);
    // A lower request limit splits by size too.
    let small = KinesisClient::builder(REGION, Credentials::new(KEY, SECRET))
        .endpoint(mock.endpoint())
        .allow_plain_http(true)
        .http_client(mock.http_client()?)
        .max_request_bytes(1000)
        .build()?;
    let sized: Vec<KinesisRecord> = (0..10)
        .map(|i| KinesisRecord::new(format!("k{i}"), vec![2_u8; 300]))
        .collect();
    small.put_records("s", &sized).await?;
    assert_eq!(mock.calls().len(), 3 + 4);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn plain_http_needs_an_opt_in() -> TestResult {
    let err = KinesisClient::builder(REGION, Credentials::new(KEY, SECRET))
        .endpoint("http://127.0.0.1:1")
        .build()
        .err()
        .ok_or("plain http was accepted")?;
    assert!(matches!(
        kinesis(&err),
        Some(KinesisError::InvalidRequest { .. })
    ));
    let err = KinesisClient::builder(REGION, Credentials::new("", ""))
        .build()
        .err()
        .ok_or("empty credentials were accepted")?;
    assert!(matches!(err, NetError::NotConfigured { .. }), "{err:?}");
    Ok(())
}

/// A whole-request failure of a later `PutRecords` request does not hide
/// the records that earlier requests wrote: they keep their outcome, the
/// failed request's records carry its error, and the rest are not sent.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_later_request_keeps_the_earlier_outcomes() -> TestResult {
    let mock = MockKinesis::start(REGION, KEY, SECRET)?;
    mock.create_stream("s", 2);
    let client = client(&mock)?;
    // 1,200 records: requests of 500, 500 and 200. The second is refused.
    let records: Vec<KinesisRecord> = (0..1200)
        .map(|i| KinesisRecord::new(format!("pk{i}"), vec![b'x'; 8]))
        .collect();
    mock.fail_requests_after(1, 400, "AccessDeniedException", 1);
    let out = client.put_records("s", &records).await?;
    let results = out.results();
    assert_eq!(results.len(), 1200);
    assert!(results[..500].iter().all(Result::is_ok));
    assert!(results[500..1000].iter().all(|r| matches!(
        r,
        Err(KinesisError::Service { code, .. }) if code == "AccessDeniedException"
    )));
    assert!(
        results[1000..]
            .iter()
            .all(|r| matches!(r, Err(KinesisError::NotSent { .. })))
    );
    assert_eq!(out.failed_count(), 700);
    assert_eq!(mock.records("s").len(), 500);

    // When nothing was written, the error is returned as before.
    mock.fail_requests(400, "AccessDeniedException", 1);
    let err = client
        .put_records("s", &records[..10])
        .await
        .err()
        .ok_or("accepted")?;
    assert!(
        matches!(kinesis(&err), Some(KinesisError::Service { .. })),
        "{err:?}"
    );
    Ok(())
}
