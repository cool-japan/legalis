use super::*;
use crate::chain::tests::{legacy_chain, sample};
use crate::{Actor, AuditTrail, DecisionContext, DecisionResult, EventType};
use std::collections::HashMap;

fn new_record() -> AuditRecord {
    AuditRecord::new(
        EventType::AutomaticDecision,
        Actor::System {
            component: "test".to_string(),
        },
        "test-statute".to_string(),
        Uuid::new_v4(),
        DecisionContext::default(),
        DecisionResult::Deterministic {
            effect_applied: "test".to_string(),
            parameters: HashMap::new(),
        },
        None,
    )
}

fn line_of(record: &AuditRecord) -> String {
    serde_json::to_string(record).expect("json")
}

#[test]
fn test_jsonl_storage() {
    let temp_dir = tempfile::TempDir::new().expect("tempdir");
    let temp_file = temp_dir.path().join("test_audit_trail.jsonl");

    let mut storage = JsonlStorage::new(&temp_file).expect("open");
    let record = new_record();
    let id = record.id;
    storage.store(record).expect("store");

    let retrieved = storage.get(id).expect("get");
    assert_eq!(retrieved.id, id);
}

#[test]
fn test_jsonl_persistence() {
    let temp_dir = tempfile::TempDir::new().expect("tempdir");
    let temp_file = temp_dir.path().join("test_audit_persistence.jsonl");

    let id = {
        let mut storage = JsonlStorage::new(&temp_file).expect("open");
        let record = new_record();
        let id = record.id;
        storage.store(record).expect("store");
        id
    };

    let storage = JsonlStorage::new(&temp_file).expect("reopen");
    let retrieved = storage.get(id).expect("get");
    assert_eq!(retrieved.id, id);
}

#[test]
fn two_instances_on_one_file_form_one_chain() {
    // Two handles on one file stand in for two processes: each appends with
    // a stale cache. 0.1.6 linked both onto its own cached head (a fork).
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("shared.jsonl");
    let mut a = AuditTrail::with_jsonl_file(&path).expect("a");
    let mut b = AuditTrail::with_jsonl_file(&path).expect("b");
    for _ in 0..3 {
        a.record(new_record()).expect("a record");
        b.record(new_record()).expect("b record");
    }
    let reader = AuditTrail::with_jsonl_file(&path).expect("reader");
    assert_eq!(reader.try_count().expect("count"), 6);
    assert!(reader.verify_integrity().expect("one chain"));
}

#[test]
fn concurrent_appenders_on_threads_form_one_chain() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("threads.jsonl");
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let path = path.clone();
            std::thread::spawn(move || {
                let mut trail = AuditTrail::with_jsonl_file(&path).expect("open");
                for _ in 0..10 {
                    trail.record(new_record()).expect("record");
                }
            })
        })
        .collect();
    for h in handles {
        h.join().expect("join");
    }
    let content = std::fs::read_to_string(&path).expect("read");
    assert_eq!(content.lines().count(), 40, "one record per line");
    let trail = AuditTrail::with_jsonl_file(&path).expect("reader");
    assert!(trail.verify_integrity().expect("one chain"));
}

#[test]
fn a_corrupt_line_is_reported_by_number_not_fatal() {
    // 0.1.6 refused to open the whole log because of one bad line.
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("corrupt.jsonl");
    let mut trail = AuditTrail::with_jsonl_file(&path).expect("open");
    for _ in 0..3 {
        trail.record(new_record()).expect("record");
    }
    drop(trail);
    let content = std::fs::read_to_string(&path).expect("read");
    let mut lines: Vec<&str> = content.lines().collect();
    lines.insert(1, "{not json");
    std::fs::write(&path, format!("{}\n", lines.join("\n"))).expect("write");

    let storage = JsonlStorage::new(&path).expect("opens despite the bad line");
    assert_eq!(storage.count().expect("count"), 3);
    let faults = storage.storage_faults().expect("faults");
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].location, "line 2");

    let trail = AuditTrail::with_storage(Box::new(storage));
    let err = trail.verify_integrity().expect_err("unreadable entry");
    assert!(
        matches!(err, AuditError::TamperDetected(ref m) if m.contains("line 2")),
        "{err}"
    );
}

#[test]
fn wrappers_pass_storage_faults_through() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("wrapped.jsonl");
    std::fs::write(&path, "{not json\n").expect("write");
    let cached = crate::storage::cached::CachedStorage::new(
        Box::new(JsonlStorage::new(&path).expect("open")),
        crate::storage::cached::CacheConfig::default(),
    );
    let trail = AuditTrail::with_storage(Box::new(cached));
    assert!(trail.verify_integrity().is_err(), "cached hides no fault");
    let ctx = crate::tenant::TenantContext::new(
        crate::tenant::TenantId::new("tenant-a").expect("tenant"),
    );
    let scoped = crate::tenant::isolation::TenantScopedStorage::new(
        JsonlStorage::new(&path).expect("open"),
        ctx,
    )
    .expect("scope");
    let trail = AuditTrail::with_storage(Box::new(scoped));
    assert!(
        trail.verify_integrity().is_err(),
        "tenant scope hides no fault"
    );
}

#[test]
fn joined_records_are_split_and_garbage_quarantined() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("audit.jsonl");
    let records: Vec<AuditRecord> = (0..4).map(sample).collect();
    let content = format!(
        "{}\n{}{}\n\n{}\ngarbage line\n{}",
        line_of(&records[0]),
        line_of(&records[1]),
        line_of(&records[2]),
        line_of(&records[3]),
        "{\"torn\": "
    );
    std::fs::write(&path, &content).expect("write");

    let opened = JsonlStorage::new(&path).expect("open");
    let faults = opened.storage_faults().expect("faults");
    let locations: Vec<&str> = faults.iter().map(|f| f.location.as_str()).collect();
    assert_eq!(locations, ["line 2", "line 5", "line 6"]);
    assert!(faults[0].reason.contains("2 JSON values"), "{}", faults[0]);
    drop(opened);

    let report = repair_jsonl(&path).expect("repair");
    assert!(report.changed);
    assert_eq!(report.lines_read, 6);
    assert_eq!(report.records_kept, 4);
    assert_eq!(report.blank_lines_dropped, 1);
    assert_eq!(
        report.split_lines,
        vec![SplitLine {
            line: 2,
            records: 2
        }]
    );
    assert_eq!(report.quarantined_lines, vec![5, 6]);
    let backup = report.backup_path.clone().expect("backup");
    assert_eq!(std::fs::read_to_string(&backup).expect("backup"), content);
    let quarantine = std::fs::read_to_string(report.quarantine_path.clone().expect("quarantine"))
        .expect("read quarantine");
    assert_eq!(quarantine, "garbage line\n{\"torn\": \n");

    let repaired = JsonlStorage::new(&path).expect("reopen");
    assert!(repaired.storage_faults().expect("faults").is_empty());
    let ids: Vec<Uuid> = repaired
        .get_all()
        .expect("all")
        .iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(ids, records.iter().map(|r| r.id).collect::<Vec<_>>());

    // Nothing left to repair: nothing written.
    let again = repair_jsonl(&path).expect("repair again");
    assert!(!again.changed);
    assert!(again.backup_path.is_none());
}

#[test]
fn appends_are_refused_after_a_torn_line_until_repaired() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("torn.jsonl");
    let mut trail = AuditTrail::with_jsonl_file(&path).expect("open");
    trail.record(new_record()).expect("record");
    drop(trail);
    let mut file = OpenOptions::new().append(true).open(&path).expect("open");
    file.write_all(b"{\"id\":\"half").expect("torn write");
    drop(file);

    let mut trail = AuditTrail::with_jsonl_file(&path).expect("open torn");
    let err = trail.record(new_record()).expect_err("refused");
    assert!(err.to_string().contains("repair_jsonl"), "{err}");

    let mut storage = JsonlStorage::new(&path).expect("open");
    let report = storage.repair().expect("repair");
    assert_eq!(report.quarantined_lines, vec![2]);
    let mut trail = AuditTrail::with_storage(Box::new(storage));
    trail.record(new_record()).expect("append after repair");
    assert!(trail.verify_integrity().expect("valid"));
}

#[test]
fn a_016_log_is_migrated_in_place() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("v016.jsonl");
    let chain = legacy_chain(3);
    let content: String = chain.iter().map(|r| format!("{}\n", line_of(r))).collect();
    std::fs::write(&path, &content).expect("write");

    let mut trail = AuditTrail::with_jsonl_file(&path).expect("open");
    assert!(
        trail
            .verify_integrity()
            .expect_err("legacy")
            .is_legacy_hash()
    );
    // Appending to a legacy log continues the chain in the current format.
    trail.record(new_record()).expect("append");
    let legacy = trail.verify_integrity_legacy_v016().expect("mixed");
    assert_eq!((legacy.legacy_records, legacy.current_records), (3, 1));
    drop(trail);

    let report = migrate_jsonl_file(&path).expect("migrate");
    assert_eq!((report.records, report.legacy_records), (4, 3));
    let mut backup = path.as_os_str().to_os_string();
    backup.push(".v016");
    assert!(
        std::fs::read_to_string(PathBuf::from(backup))
            .expect("backup")
            .starts_with(&content)
    );
    let trail = AuditTrail::with_jsonl_file(&path).expect("reopen");
    assert!(trail.verify_integrity().expect("current"));
    drop(trail);
    let storage = JsonlStorage::new(&path).expect("reopen storage");
    assert_eq!(
        storage.get_last_hash().expect("head"),
        report.new_head,
        "the reported head is the file's"
    );
}

#[test]
fn migration_refuses_unreadable_lines() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("bad.jsonl");
    std::fs::write(&path, "nonsense\n").expect("write");
    let err = migrate_jsonl_file(&path).expect_err("refused");
    assert!(err.to_string().contains("repair_jsonl"), "{err}");
    assert_eq!(std::fs::read_to_string(&path).expect("read"), "nonsense\n");
}

mod mutation {
    use super::*;
    use proptest::prelude::*;

    fn valid_file() -> Vec<u8> {
        let mut prev = None;
        let mut out = Vec::new();
        for i in 0..3 {
            let mut r = sample(i);
            r.relink(prev.take());
            prev = Some(r.record_hash.clone());
            out.extend_from_slice(line_of(&r).as_bytes());
            out.push(b'\n');
        }
        out
    }

    #[derive(Debug, Clone)]
    enum Mutation {
        Flip(usize, u8),
        Delete(usize, usize),
        Insert(usize, Vec<u8>),
        Duplicate(usize, usize),
        Truncate(usize),
    }

    fn mutation() -> impl Strategy<Value = Mutation> {
        prop_oneof![
            (any::<usize>(), any::<u8>()).prop_map(|(i, b)| Mutation::Flip(i, b)),
            (any::<usize>(), 1usize..64).prop_map(|(i, n)| Mutation::Delete(i, n)),
            (
                any::<usize>(),
                prop::collection::vec(
                    prop_oneof![Just(b'\n'), Just(b'{'), Just(b'}'), Just(b'"'), any::<u8>()],
                    1..16
                )
            )
                .prop_map(|(i, b)| Mutation::Insert(i, b)),
            (any::<usize>(), 1usize..400).prop_map(|(i, n)| Mutation::Duplicate(i, n)),
            any::<usize>().prop_map(Mutation::Truncate),
        ]
    }

    fn apply(mut bytes: Vec<u8>, m: &Mutation) -> Vec<u8> {
        let len = bytes.len().max(1);
        match m {
            Mutation::Flip(i, b) => {
                let i = i % len;
                if let Some(x) = bytes.get_mut(i) {
                    *x ^= b | 1;
                }
            }
            Mutation::Delete(i, n) => {
                let i = i % len;
                let end = (i + n).min(bytes.len());
                if i < end {
                    bytes.drain(i..end);
                }
            }
            Mutation::Insert(i, b) => {
                let i = i % (bytes.len() + 1);
                bytes.splice(i..i, b.iter().copied());
            }
            Mutation::Duplicate(i, n) => {
                let i = i % len;
                let end = (i + n).min(bytes.len());
                let part: Vec<u8> = bytes.get(i..end).map(<[u8]>::to_vec).unwrap_or_default();
                bytes.splice(i..i, part);
            }
            Mutation::Truncate(n) => {
                let keep = n % len;
                bytes.truncate(keep);
            }
        }
        bytes
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

        #[test]
        fn reader_and_repair_never_panic_on_mutated_logs(
            mutations in prop::collection::vec(mutation(), 1..4)
        ) {
            let dir = tempfile::TempDir::new().expect("tempdir");
            let path = dir.path().join("m.jsonl");
            let bytes = mutations.iter().fold(valid_file(), apply);
            std::fs::write(&path, &bytes).expect("write");

            let storage = JsonlStorage::new(&path).expect("open never fails on content");
            let faults = storage.storage_faults().expect("faults");
            let trail = AuditTrail::with_storage(Box::new(storage));
            if !faults.is_empty() {
                prop_assert!(trail.verify_integrity().is_err());
            }
            drop(trail);

            let report = repair_jsonl(&path).expect("repair");
            let repaired = JsonlStorage::new(&path).expect("reopen");
            prop_assert!(repaired.storage_faults().expect("faults").is_empty());
            prop_assert_eq!(repaired.count().expect("count"), report.records_kept);
            let text = std::fs::read(&path).expect("read");
            prop_assert!(text.is_empty() || text.ends_with(b"\n"));
        }
    }
}
