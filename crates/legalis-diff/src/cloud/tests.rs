use super::object::Codec;
use super::*;
use crate::{Change, ChangeTarget, ChangeType, ImpactAssessment};
use legalis_core::clock::FixedClock;
use legalis_crypto::aead::{AeadAlgorithm, KeyId, SymmetricKey};
use legalis_net::test_util::blob::{MockAzureBlob, MockGcs, MockS3, S3Fault};
use proptest::prelude::*;

const ACCOUNT_KEY: &str = "c2VjcmV0LWtleS1vZi10aGUtbW9jay1hY2NvdW50";

fn change(title: &str) -> StatuteDiff {
    StatuteDiff {
        statute_id: "law".to_string(),
        version_info: None,
        changes: vec![Change {
            change_type: ChangeType::Modified,
            target: ChangeTarget::Title,
            description: "Title changed".to_string(),
            old_value: Some("Old ".repeat(200)),
            new_value: Some(title.to_string()),
        }],
        impact: ImpactAssessment::default(),
    }
}

fn title(diff: &StatuteDiff) -> &str {
    diff.changes[0].new_value.as_deref().unwrap()
}

fn json_len(diff: &StatuteDiff) -> usize {
    serde_json::to_vec(diff).unwrap().len()
}

fn keys(id: &str, byte: u8) -> KeyRing {
    let mut ring = KeyRing::new();
    ring.insert_primary(
        KeyId::new(id).unwrap(),
        SymmetricKey::from_bytes(AeadAlgorithm::XChaCha20Poly1305, [byte; 32]),
    )
    .unwrap();
    ring
}

fn s3() -> MockS3 {
    MockS3::start("eu-west-1", "diffs", "AKID", "secret").unwrap()
}

fn s3_config(server: &MockS3) -> CloudStorageConfig {
    CloudStorageConfig {
        backend: CloudBackend::S3 {
            bucket: "diffs".to_string(),
            region: "eu-west-1".to_string(),
            access_key: "AKID".to_string(),
            secret_key: "secret".to_string(),
            endpoint: Some(server.endpoint()),
        },
        compression: true,
        encryption: true,
        cache_ttl: 3600,
    }
}

fn on(server: &MockS3, config: CloudStorageConfig) -> CloudStorage {
    CloudStorage::new(config)
        .with_http_options(server.client_options())
        .with_retry_policy(RetryPolicy::no_retries())
}

fn plain(server: &MockS3) -> CloudStorageConfig {
    CloudStorageConfig {
        compression: false,
        encryption: false,
        ..s3_config(server)
    }
}

/// Stores, reads with a second client, lists and deletes.
fn round_trip(mut first: CloudStorage, mut second: CloudStorage) {
    first.store("laws/1", &change("One")).unwrap();
    first.store("laws/2", &change("Two")).unwrap();
    first.store("other", &change("Three")).unwrap();
    let read = second.retrieve("laws/2").unwrap().unwrap();
    assert_eq!(title(&read), "Two");
    assert_eq!(second.list(Some("laws/")).unwrap(), ["laws/1", "laws/2"]);
    assert_eq!(second.list(None).unwrap().len(), 3);
    first.delete("laws/1").unwrap();
    first.delete("laws/1").unwrap();
    assert!(first.retrieve("laws/1").unwrap().is_none());
    assert!(second.retrieve("laws/1").unwrap().is_none());
    assert_eq!(second.list(Some("laws/")).unwrap(), ["laws/2"]);
}

#[test]
fn s3_keeps_what_was_stored() {
    let server = s3();
    server.set_page_size(1);
    let storage = || on(&server, s3_config(&server)).with_keys(keys("k1", 1));
    round_trip(storage(), storage());
    assert_eq!(server.verified_signatures(), server.requests().len());
}

#[test]
fn azure_keeps_what_was_stored() {
    let server = MockAzureBlob::start("acct", ACCOUNT_KEY, "diffs").unwrap();
    server.set_page_size(1);
    let storage = || {
        CloudStorage::new(CloudStorageConfig {
            backend: CloudBackend::Azure {
                account_name: "acct".to_string(),
                container: "diffs".to_string(),
                account_key: ACCOUNT_KEY.to_string(),
                endpoint: Some(server.endpoint()),
            },
            ..CloudStorageConfig::default()
        })
        .with_http_options(server.client_options())
        .with_keys(keys("k1", 1))
    };
    round_trip(storage(), storage());
    assert!(server.blob("laws/2").is_some());
}

#[test]
fn google_keeps_what_was_stored() {
    let server = MockGcs::start("diffs").unwrap();
    server.set_page_size(1);
    let storage = || {
        CloudStorage::new(CloudStorageConfig {
            backend: CloudBackend::GCS {
                bucket: "diffs".to_string(),
                project_id: "mock-project".to_string(),
                credentials_json: server.service_account_json(),
            },
            ..CloudStorageConfig::default()
        })
        .with_endpoint(server.endpoint())
        .with_http_options(server.client_options())
        .with_keys(keys("k1", 1))
    };
    round_trip(storage(), storage());
    assert!(server.object("laws/2").is_some());
}

#[test]
fn the_flags_decide_what_lies_in_the_bucket() {
    let server = s3();
    let diff = change("Visible title");
    let shows = |bytes: &[u8]| bytes.windows(13).any(|part| part == b"Visible title");

    on(&server, plain(&server)).store("plain", &diff).unwrap();
    let stored = server.object("plain").unwrap();
    assert!(stored.starts_with(b"LGDO\x01\x00{"));
    assert_eq!(stored.len(), 6 + json_len(&diff));
    assert!(shows(&stored));

    let compressed = CloudStorageConfig {
        compression: true,
        ..plain(&server)
    };
    on(&server, compressed).store("small", &diff).unwrap();
    let stored = server.object("small").unwrap();
    // The magic number of a Zstandard frame (RFC 8878, 3.1.1).
    assert!(stored.starts_with(b"LGDO\x01\x01\x28\xb5\x2f\xfd"));
    assert!(stored.len() < json_len(&diff) / 2);

    let sealed = CloudStorageConfig {
        compression: false,
        ..s3_config(&server)
    };
    on(&server, sealed)
        .with_keys(keys("k1", 1))
        .store("sealed", &diff)
        .unwrap();
    let stored = server.object("sealed").unwrap();
    assert!(stored.starts_with(b"LGDO\x01\x02"));
    assert!(!shows(&stored));

    // Any reader understands every form it is allowed to accept.
    let mut reader = on(&server, plain(&server)).with_keys(keys("k1", 1));
    for key in ["plain", "small", "sealed"] {
        assert_eq!(
            title(&reader.retrieve(key).unwrap().unwrap()),
            "Visible title"
        );
    }
}

#[test]
fn encryption_without_a_key_sends_nothing() {
    let server = s3();
    let mut storage = on(&server, s3_config(&server));
    let error = storage.store("key", &change("New")).unwrap_err();
    assert!(error.is_not_configured(), "{error}");
    let error = batch_upload_each(&mut storage, &[("a".to_string(), change("A"))]).unwrap_err();
    assert!(error.is_not_configured(), "{error}");
    let mut empty = on(&server, s3_config(&server)).with_keys(KeyRing::new());
    assert!(empty.store("key", &change("New")).is_err());
    assert!(server.requests().is_empty());
}

#[test]
fn missing_credentials_are_reported_by_every_operation() {
    let mut storage = CloudStorage::new(CloudStorageConfig::default()).with_keys(keys("k1", 1));
    let diffs = [("a".to_string(), change("A"))];
    let errors = [
        storage.store("a", &diffs[0].1).unwrap_err(),
        storage.retrieve("a").unwrap_err(),
        storage.delete("a").unwrap_err(),
        storage.list(None).unwrap_err(),
        batch_upload(&mut storage, &diffs).unwrap_err(),
        batch_download(&mut storage, &["a".to_string()]).unwrap_err(),
    ];
    for error in errors {
        assert!(error.is_not_configured(), "{error}");
    }
    assert_eq!(storage.cache_stats().entries, 0);
}

#[test]
fn objects_that_cannot_be_trusted_are_refused() {
    let server = s3();
    let mut writer = on(&server, s3_config(&server)).with_keys(keys("k1", 1));
    writer.store("a", &change("A")).unwrap();
    let sealed = server.object("a").unwrap();
    on(&server, plain(&server))
        .store("p", &change("P"))
        .unwrap();
    let unsealed = server.object("p").unwrap();

    let ring = keys("k1", 1);
    let other = keys("k1", 2);
    let codec = |keys| Codec {
        compress: true,
        encrypt: true,
        keys,
    };
    assert!(codec(Some(&ring)).decode("a", &sealed).is_ok());
    let moved = codec(Some(&ring)).decode("b", &sealed).unwrap_err();
    assert!(matches!(moved, crate::DiffError::AuthenticationFailed(_)));
    assert!(codec(Some(&other)).decode("a", &sealed).is_err());
    assert!(
        codec(None)
            .decode("a", &sealed)
            .unwrap_err()
            .is_not_configured()
    );
    for at in 0..sealed.len() {
        let mut altered = sealed.clone();
        altered[at] ^= 1;
        assert!(
            codec(Some(&ring)).decode("a", &altered).is_err(),
            "byte {at}"
        );
    }
    // Not encrypted, although the reader expects encryption.
    let error = writer.retrieve("p").unwrap_err();
    assert!(matches!(error, crate::DiffError::AuthenticationFailed(_)));
    assert!(codec(Some(&ring)).decode("p", &unsealed).is_err());
    assert!(codec(Some(&ring)).decode("p", b"{}").is_err());
}

#[test]
fn a_decompression_bomb_is_refused() {
    let mut object = b"LGDO\x01\x01".to_vec();
    let zeros = vec![b' '; MAX_DIFF_BYTES + 1];
    object.extend(oxiarc_zstd::compress_with_level(&zeros, 1).unwrap());
    assert!(object.len() < 1 << 20);
    let codec = Codec {
        compress: false,
        encrypt: false,
        keys: None,
    };
    let error = codec.decode("k", &object).unwrap_err().to_string();
    assert!(!error.contains("EOF"), "read to the end: {error}");
}

#[test]
fn a_copy_is_used_only_while_it_is_fresh() {
    let server = s3();
    let clock = Arc::new(FixedClock::from_unix_seconds(1_800_000_000).unwrap());
    let config = CloudStorageConfig {
        cache_ttl: 60,
        ..plain(&server)
    };
    let mut storage = on(&server, config).with_clock(clock.clone());
    storage.store("key", &change("First")).unwrap();
    // Someone else replaces the object.
    on(&server, plain(&server))
        .store("key", &change("Second"))
        .unwrap();
    let sent = server.requests().len();

    clock.advance(chrono::Duration::seconds(59));
    assert_eq!(title(&storage.retrieve("key").unwrap().unwrap()), "First");
    assert_eq!(server.requests().len(), sent, "answered from the copy");
    clock.advance(chrono::Duration::seconds(1));
    assert_eq!(title(&storage.retrieve("key").unwrap().unwrap()), "Second");
    assert_eq!(server.requests().len(), sent + 1);
    clock.advance(chrono::Duration::seconds(-10));
    storage.retrieve("key").unwrap();
    assert_eq!(server.requests().len(), sent + 2, "the clock went back");
}

#[test]
fn a_failed_write_leaves_no_copy_behind() {
    let server = s3();
    let mut storage = on(&server, plain(&server));
    storage.store("key", &change("First")).unwrap();
    server.set_fault(S3Fault::Status(503));
    assert!(storage.store("key", &change("Second")).is_err());
    assert_eq!(storage.cache_stats().entries, 0);
    // A store that fails is not a store without the object.
    assert!(storage.retrieve("key").is_err());
    server.clear_fault();
    assert_eq!(title(&storage.retrieve("key").unwrap().unwrap()), "First");
}

#[test]
fn cache_statistics_count_bytes() {
    let server = s3();
    let mut storage = on(&server, s3_config(&server)).with_keys(keys("k1", 1));
    let (one, two) = (change("One"), change("A longer title"));
    storage.store("one", &one).unwrap();
    storage.store("two", &two).unwrap();
    let stats = storage.cache_stats();
    assert_eq!(stats.entries, 2);
    assert_eq!(stats.size_bytes, json_len(&one) + json_len(&two));
    storage.clear_cache();
    assert_eq!(storage.cache_stats().size_bytes, 0);
    assert!(storage.retrieve("two").unwrap().is_some());
    assert_eq!(storage.cache_stats().size_bytes, json_len(&two));
}

#[test]
fn batches_report_what_happened() {
    let server = s3();
    let mut storage = on(&server, plain(&server));
    let diffs = [
        ("a".to_string(), change("A")),
        (String::new(), change("no key")),
        ("c".to_string(), change("C")),
    ];
    assert!(batch_upload(&mut storage, &diffs).is_err());
    assert!(server.object("a").is_some());
    assert!(server.object("c").is_none(), "stopped at the failure");

    let each = batch_upload_each(&mut storage, &diffs).unwrap();
    let done: Vec<bool> = each.iter().map(|(_, result)| result.is_ok()).collect();
    assert_eq!(done, [true, false, true]);

    let wanted = ["c", "missing", "a"].map(String::from);
    let mut reader = on(&server, plain(&server));
    let read = batch_download(&mut reader, &wanted).unwrap();
    let titles: Vec<&str> = read.iter().map(|(_, diff)| title(diff)).collect();
    assert_eq!(titles, ["C", "A"]);
    assert_eq!(batch_upload(&mut storage, &diffs[2..]).unwrap(), ["c"]);
}

#[test]
fn operations_work_inside_a_runtime() {
    let server = s3();
    let mut storage = on(&server, plain(&server));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        storage.store("sync", &change("A")).unwrap();
        storage.store_async("async", &change("B")).await.unwrap();
        assert_eq!(storage.list_async(None).await.unwrap(), ["async", "sync"]);
        storage.delete_async("sync").await.unwrap();
        assert!(storage.retrieve_async("sync").await.unwrap().is_none());
    });
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn no_object_makes_the_reader_panic(
        flags in 0u8..4,
        edits in proptest::collection::vec((any::<proptest::sample::Index>(), any::<u8>()), 0..4),
        cut in any::<proptest::sample::Index>(),
    ) {
        let ring = keys("k1", 1);
        let codec = Codec {
            compress: flags & 1 != 0,
            encrypt: flags & 2 != 0,
            keys: Some(&ring),
        };
        let (mut object, _) = codec.encode("k", &change("New")).unwrap();
        for (at, byte) in edits {
            let at = at.index(object.len());
            object[at] = byte;
        }
        object.truncate(cut.index(object.len() + 1));
        let _ = codec.decode("k", &object);
    }
}
