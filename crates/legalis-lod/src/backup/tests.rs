//! Tests of the backups.

use super::*;
use crate::RdfValue;
use chrono::TimeZone;
use legalis_core::clock::FixedClock;
use proptest::prelude::*;
use std::path::Path;

fn triple(n: usize) -> Triple {
    Triple {
        subject: format!("urn:s{n}"),
        predicate: "rdfs:label".to_string(),
        object: match n % 4 {
            0 => RdfValue::string("line\nbreak \"x\""),
            1 => RdfValue::lang_string("Gesetz", "de"),
            2 => RdfValue::integer(n as i64),
            _ => RdfValue::BlankNode(format!("b{n}")),
        },
    }
}

fn graph(numbers: &[usize]) -> Vec<Triple> {
    numbers.iter().copied().map(triple).collect()
}

fn config(directory: &Path) -> BackupConfig {
    BackupConfig {
        storage_location: directory.display().to_string(),
        ..BackupConfig::default()
    }
}

fn clock() -> Arc<FixedClock> {
    let start = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
    Arc::new(FixedClock::new(start))
}

fn manager(directory: &Path) -> BackupManager {
    BackupManager::local(config(directory))
        .unwrap()
        .with_clock(clock())
}

fn files(directory: &Path, end: &str) -> Vec<std::path::PathBuf> {
    let mut files: Vec<_> = std::fs::read_dir(directory.join("g"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.display().to_string().ends_with(end))
        .collect();
    files.sort();
    files
}

#[test]
fn a_restored_graph_is_the_one_that_was_backed_up() {
    let directory = tempfile::tempdir().unwrap();
    let backups = manager(directory.path());
    let states = [
        graph(&[1, 2, 3, 3]),
        graph(&[1, 3, 3, 4]),
        graph(&[]),
        graph(&[9, 1]),
    ];
    let mut created = Vec::new();
    for (n, state) in states.iter().enumerate() {
        created.push(run_local(backups.create("g", &format!("b{n}"), state)).unwrap());
    }
    for (n, state) in states.iter().enumerate() {
        let made = &created[n];
        let restored =
            run_local(backups.restore("g", &format!("b{n}"), Some(&made.manifest_sha256)));
        assert_eq!(&restored.unwrap(), state);
        assert_eq!(made.backup.incremental, n > 0);
        assert_eq!(made.backup.triple_count, state.len());
        assert!(made.damage.is_none());
        // The size and digest are those of the file.
        let data = std::fs::read(directory.path().join(&made.manifest.data_file)).unwrap();
        assert_eq!(data.len() as u64, made.manifest.stored_bytes);
        assert_eq!(sha256(&data).to_hex(), made.manifest.stored_sha256);
        assert_eq!(made.backup.size_mb, 1);
        assert!(Path::new(&made.backup.storage_path).is_file());
    }
    // A name is given once.
    assert!(run_local(backups.create("g", "b0", &states[0])).is_err());
    let list = run_local(backups.list("g")).unwrap();
    assert_eq!(list.backups.len(), 4);
}

#[test]
fn damage_and_forgery_are_noticed() {
    let directory = tempfile::tempdir().unwrap();
    let backups = manager(directory.path());
    let first = run_local(backups.create("g", "a", &graph(&[1, 2]))).unwrap();
    run_local(backups.create("g", "b", &graph(&[1, 2, 3]))).unwrap();
    // One bit of the data that both need.
    let path = directory.path().join(&first.manifest.data_file);
    let good = std::fs::read(&path).unwrap();
    let mut bad = good.clone();
    bad[good.len() / 2] ^= 1;
    std::fs::write(&path, &bad).unwrap();
    assert!(run_local(backups.restore("g", "a", None)).is_err());
    assert!(run_local(backups.restore("g", "b", None)).is_err());
    // The next backup does not build on it, and says so.
    let next = run_local(backups.create("g", "c", &graph(&[5]))).unwrap();
    assert!(next.damage.is_some() && next.manifest.base.is_none());
    assert_eq!(
        run_local(backups.restore("g", "c", None)).unwrap(),
        graph(&[5])
    );
    std::fs::write(&path, &good).unwrap();
    assert!(run_local(backups.restore("g", "b", None)).is_ok());

    // Another complete backup in the place of the first.
    let elsewhere = tempfile::tempdir().unwrap();
    let forged = run_local(manager(elsewhere.path()).create("g", "a", &graph(&[7]))).unwrap();
    for (from, to) in [
        (elsewhere.path().join("g/a.json"), "g/a.json"),
        (
            elsewhere.path().join(&forged.manifest.data_file),
            forged.manifest.data_file.as_str(),
        ),
    ] {
        std::fs::copy(from, directory.path().join(to)).unwrap();
    }
    assert!(run_local(backups.restore("g", "a", None)).is_ok());
    assert!(run_local(backups.restore("g", "a", Some(&first.manifest_sha256))).is_err());
    assert!(run_local(backups.restore("g", "b", None)).is_err());
}

#[test]
fn old_backups_go_unless_a_younger_one_needs_them() {
    let directory = tempfile::tempdir().unwrap();
    let time = clock();
    let day = chrono::Duration::days;
    let incremental = manager(directory.path()).with_clock(time.clone());
    let full = BackupManager::local(BackupConfig {
        incremental: false,
        ..config(directory.path())
    })
    .unwrap()
    .with_clock(time.clone());
    run_local(full.create("g", "a", &graph(&[1]))).unwrap();
    run_local(full.create("g", "b", &graph(&[1, 2]))).unwrap();
    time.advance(day(20));
    run_local(incremental.create("g", "c", &graph(&[1, 2, 3]))).unwrap();
    assert!(run_local(full.prune("g")).unwrap().is_empty());
    time.advance(day(20));
    // `c` is 20 days old and adds to `b`, which is 40 days old, as `a` is.
    assert_eq!(run_local(full.prune("g")).unwrap(), ["a"]);
    assert_eq!(
        run_local(full.restore("g", "c", None)).unwrap(),
        graph(&[1, 2, 3])
    );
    time.advance(day(400));
    // The latest one stays, however old.
    assert!(run_local(full.prune("g")).unwrap().is_empty());
    run_local(full.create("g", "d", &graph(&[4]))).unwrap();
    assert_eq!(run_local(full.prune("g")).unwrap(), ["c", "b"]);
    assert_eq!(files(directory.path(), "").len(), 2);
    // With a damaged manifest nobody knows what is needed.
    std::fs::write(directory.path().join("g/x.json"), "{").unwrap();
    assert!(run_local(full.prune("g")).is_err());
    assert_eq!(run_local(full.list("g")).unwrap().unreadable, ["g/x.json"]);
}

#[test]
fn a_chain_ends_with_a_full_backup() {
    let directory = tempfile::tempdir().unwrap();
    let backups = manager(directory.path());
    let mut bases = Vec::new();
    for n in 0..MAX_CHAIN + 3 {
        let numbers: Vec<usize> = (0..=n).collect();
        let made = run_local(backups.create("g", &format!("b{n}"), &graph(&numbers))).unwrap();
        bases.push(made.manifest.base.is_some());
    }
    assert_eq!(bases.iter().filter(|incremental| !**incremental).count(), 2);
    let last = format!("b{}", MAX_CHAIN);
    let restored = run_local(backups.restore("g", &last, None)).unwrap();
    assert_eq!(restored.len(), MAX_CHAIN + 1);
}

#[test]
fn names_stay_inside_of_the_directory() {
    let directory = tempfile::tempdir().unwrap();
    let backups = manager(directory.path());
    for name in [
        "", ".", "..", "a/b", "../x", "a\\b", ".x", "x.", "a..b", "\u{e9}",
    ] {
        assert!(run_local(backups.create("g", name, &[])).is_err(), "{name}");
        assert!(run_local(backups.create(name, "b", &[])).is_err(), "{name}");
        assert!(
            run_local(backups.restore(name, "b", None)).is_err(),
            "{name}"
        );
    }
    // Nor can a manifest name the file of somebody else.
    let made = run_local(backups.create("g", "a", &graph(&[1]))).unwrap();
    for file in ["../../secret", "g/a.x/../../b", "g/b.data", ""] {
        let mut manifest = made.manifest.clone();
        manifest.data_file = file.to_string();
        let bytes = serde_json::to_vec(&manifest).unwrap();
        assert!(parse_manifest("g", "a", &bytes).is_err(), "{file}");
    }
}

#[test]
fn limits_and_missing_configuration_are_errors() {
    for location in ["", "s3://bucket/x"] {
        let config = BackupConfig {
            storage_location: location.to_string(),
            ..BackupConfig::default()
        };
        assert!(
            BackupManager::local(config)
                .unwrap_err()
                .is_not_configured()
        );
    }
    let directory = tempfile::tempdir().unwrap();
    let backups = manager(directory.path());
    let many = graph(&(0..2000).collect::<Vec<_>>());
    run_local(backups.create("g", "a", &many)).unwrap();
    let small = backups.with_max_data_bytes(1000);
    assert!(run_local(small.create("g2", "a", &many)).is_err());
    assert!(run_local(small.restore("g", "a", None)).is_err());
}

#[test]
fn an_error_of_the_directory_is_told() {
    let directory = tempfile::tempdir().unwrap();
    // The directory of the graph cannot be made: there is a file.
    std::fs::write(directory.path().join("g"), "").unwrap();
    let backups = manager(directory.path());
    let error = run_local(backups.create("g", "a", &[])).unwrap_err();
    assert!(!error.to_string().contains(".tmp"), "{error}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let closed = directory.path().join("closed");
        std::fs::create_dir(&closed).unwrap();
        let mode = std::fs::Permissions::from_mode;
        std::fs::set_permissions(&closed, mode(0o500)).unwrap();
        let writable = std::fs::write(closed.join("x"), "").is_ok();
        let made = run_local(backups.create("closed", "a", &[]));
        std::fs::set_permissions(&closed, mode(0o700)).unwrap();
        // The superuser may write everywhere.
        if !writable {
            let error = made.unwrap_err().to_string().to_lowercase();
            assert!(error.contains("permission"), "{error}");
        }
    }
}

#[test]
fn a_failed_attempt_can_be_repeated() {
    let directory = tempfile::tempdir().unwrap();
    let backups = manager(directory.path());
    let state = graph(&[1, 2]);
    run_local(backups.create("g", "a", &state)).unwrap();
    // As if the manifest had never been written.
    std::fs::remove_file(directory.path().join("g/a.json")).unwrap();
    run_local(backups.create("g", "a", &state)).unwrap();
    assert_eq!(run_local(backups.restore("g", "a", None)).unwrap(), state);
    assert!(files(directory.path(), ".tmp").is_empty());
}

proptest! {
    #[test]
    fn a_difference_leads_from_one_graph_to_the_other(
        old in prop::collection::vec(0usize..6, 0..12),
        new in prop::collection::vec(0usize..6, 0..12),
    ) {
        let (old, new) = (graph(&old), graph(&new));
        let data = difference(&old, &new).unwrap();
        prop_assert_eq!(apply(old, &data).unwrap(), new);
    }

    #[test]
    fn no_data_makes_the_reader_panic(at in any::<prop::sample::Index>(), new in any::<u8>()) {
        let old = graph(&[1, 2, 3, 4]);
        let mut data = difference(&old, &graph(&[2, 4, 5])).unwrap();
        let at = at.index(data.len());
        data[at] = new;
        let _ = apply(old, &data);
        let _ = parse_manifest("g", "a", &data);
    }
}

#[cfg(all(
    feature = "backup-s3",
    feature = "backup-azure",
    feature = "backup-gcs"
))]
mod object_stores {
    use super::*;
    use legalis_net::blob::{AzureSettings, BlobClient, BlobConfig, GcsSettings, S3Settings};
    use legalis_net::http::RetryPolicy;
    use legalis_net::test_util::blob::{MockAzureBlob, MockGcs, MockS3};

    async fn round_trip(client: BlobClient) {
        let time = clock();
        let config = BackupConfig {
            storage_location: "bucket".to_string(),
            ..BackupConfig::default()
        };
        let storage = Arc::new(BlobStorage::new(client, "graphs/"));
        let backups = BackupManager::with_storage(config, storage).with_clock(time.clone());
        let states = [graph(&[1, 2, 3]), graph(&[1, 3, 4])];
        let first = backups.create("g", "a", &states[0]).await.unwrap();
        let second = backups.create("g", "b", &states[1]).await.unwrap();
        assert!(second.backup.incremental);
        assert!(backups.create("g", "a", &states[0]).await.is_err());
        for (made, state) in [(&first, &states[0]), (&second, &states[1])] {
            let digest = Some(made.manifest_sha256.as_str());
            let restored = backups.restore("g", &made.backup.id, digest).await;
            assert_eq!(&restored.unwrap(), state);
        }
        assert!(backups.restore("g", "c", None).await.is_err());
        time.advance(chrono::Duration::days(40));
        // Longer than the chain, so that a full one is made.
        let full = BackupConfig {
            incremental: false,
            ..backups.config.clone()
        };
        let full = BackupManager {
            config: full,
            ..backups
        };
        full.create("g", "c", &states[0]).await.unwrap();
        assert_eq!(full.prune("g").await.unwrap(), ["b", "a"]);
        assert_eq!(full.list("g").await.unwrap().backups.len(), 1);
    }

    fn client(config: BlobConfig, options: legalis_net::http::HttpClientOptions) -> BlobClient {
        BlobClient::builder(config)
            .http_options(options)
            .retry_policy(RetryPolicy::no_retries())
            .build()
            .unwrap()
    }

    #[tokio::test]
    async fn s3_keeps_backups() {
        let server = MockS3::start("us-east-1", "bucket", "key", "secret").unwrap();
        let settings = S3Settings::new(&server.endpoint(), "us-east-1", "bucket", "key", "secret")
            .path_style(true);
        round_trip(client(BlobConfig::s3(settings), server.client_options())).await;
        assert!(server.verified_signatures() > 0);
    }

    #[tokio::test]
    async fn azure_keeps_backups() {
        let key = legalis_crypto::encoding::base64_encode(b"a key of the storage account");
        let server = MockAzureBlob::start("account", &key, "container").unwrap();
        let settings =
            AzureSettings::new("account", &key, "container").endpoint(&server.endpoint());
        round_trip(client(BlobConfig::azure(settings), server.client_options())).await;
        assert!(server.verified_signatures() > 0);
    }

    #[tokio::test]
    async fn google_keeps_backups() {
        let server = MockGcs::start("bucket").unwrap();
        let settings =
            GcsSettings::new("bucket", &server.service_account_json()).endpoint(&server.endpoint());
        round_trip(client(BlobConfig::gcs(settings), server.client_options())).await;
        assert!(server.rejected_assertions().is_empty());
    }

    #[test]
    fn an_operation_on_a_store_needs_a_runtime() {
        #[derive(Debug)]
        struct Never;
        impl BackupStorage for Never {
            fn put_new<'a>(&'a self, _: &'a str, _: Vec<u8>) -> StorageFuture<'a, bool> {
                Box::pin(std::future::pending())
            }
            fn get<'a>(&'a self, _: &'a str, _: u64) -> StorageFuture<'a, Option<Vec<u8>>> {
                Box::pin(std::future::pending())
            }
            fn list<'a>(&'a self, _: &'a str) -> StorageFuture<'a, Vec<String>> {
                Box::pin(std::future::pending())
            }
            fn delete<'a>(&'a self, _: &'a str) -> StorageFuture<'a, ()> {
                Box::pin(std::future::pending())
            }
        }
        let backups = BackupManager::with_storage(BackupConfig::default(), Arc::new(Never));
        assert!(run_local(backups.list("g")).unwrap_err().is_unsupported());
    }
}
