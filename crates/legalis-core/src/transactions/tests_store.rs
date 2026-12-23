#![allow(clippy::unwrap_used)]

use super::*;
use crate::StatuteRegistry;
use crate::clock::FixedClock;
use std::collections::BTreeMap;

fn s(id: &str) -> Statute {
    Statute::new(id, id.to_uppercase(), Effect::grant("Benefit"))
}

fn same_list(a: &[Statute], b: &[Statute]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| store::same_statute(x, y))
}

fn same_map(a: &BTreeMap<String, Statute>, b: &BTreeMap<String, Statute>) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|((ka, va), (kb, vb))| ka == kb && store::same_statute(va, vb))
}

fn registry() -> StatuteRegistry {
    StatuteRegistry::from_statutes(vec![s("a"), s("b"), s("c")])
}

#[test]
fn failing_third_operation_leaves_the_store_unchanged() {
    let mut store = registry();
    let before = store.all().to_vec();
    let mut txn = Transaction::new();
    txn.remove_statute("b");
    txn.modify_effect("a", Effect::revoke("Benefit"));
    txn.remove_statute("missing");
    let err = txn.commit_to(&mut store).unwrap_err();
    assert_eq!(
        err,
        CommitError::OperationFailed {
            index: 2,
            description: "Remove statute: missing".to_string(),
            error: StoreError::NotFound("missing".to_string()),
        }
    );
    // Same statutes in the same order: "b" went back to position 1.
    assert!(same_list(store.all(), &before));
    assert!(!txn.is_committed());
}

#[test]
fn applied_operations_change_the_store() {
    let mut store = registry();
    let mut txn = Transaction::new();
    txn.add_statute(s("d"));
    txn.remove_statute("a");
    txn.update_statute(s("b"), s("b").with_version(2));
    txn.modify_effect("c", Effect::revoke("Benefit"));
    txn.commit_to(&mut store).unwrap();
    let ids: Vec<&str> = store.iter().map(|x| x.id.as_str()).collect();
    assert_eq!(ids, vec!["b", "c", "d"]);
    assert_eq!(store.get("b").unwrap().version, 2);
    assert_eq!(store.get("c").unwrap().effect, Effect::revoke("Benefit"));
}

#[test]
fn adding_an_existing_id_is_refused() {
    let mut store = registry();
    let mut txn = Transaction::new();
    txn.add_statute(s("a"));
    assert!(matches!(
        txn.commit_to(&mut store),
        Err(CommitError::OperationFailed {
            error: StoreError::AlreadyExists(_),
            ..
        })
    ));
    assert_eq!(store.len(), 3);
}

#[test]
fn update_requires_the_expected_old_version() {
    let mut store = registry();
    let stale = s("a").with_version(7);
    let mut txn = Transaction::new();
    txn.update_statute(stale, s("a").with_version(8));
    assert!(matches!(
        txn.commit_to(&mut store),
        Err(CommitError::OperationFailed {
            error: StoreError::Conflict { .. },
            ..
        })
    ));
    assert_eq!(store.get("a").unwrap().version, 1);
}

#[test]
fn renaming_update_and_rollback_from() {
    let mut store: BTreeMap<String, Statute> =
        [("a".to_string(), s("a")), ("b".to_string(), s("b"))].into();
    let before = store.clone();
    let mut txn = Transaction::new();
    txn.update_statute(s("a"), s("z"));
    txn.commit_to(&mut store).unwrap();
    assert!(store.contains_key("z") && !store.contains_key("a"));
    // rollback() without a store does not pretend to undo a commit.
    assert!(matches!(
        txn.rollback(),
        TransactionResult::RolledBack { reason } if reason.starts_with("not rolled back")
    ));
    assert!(txn.is_committed());
    assert_eq!(txn.operation_count(), 1);
    assert_eq!(
        txn.commit_to(&mut store),
        Err(CommitError::AlreadyCommitted)
    );
    txn.rollback_from(&mut store).unwrap();
    assert!(same_map(&store, &before));
    assert!(!txn.is_committed());
    assert_eq!(
        txn.rollback_from(&mut store),
        Err(CommitError::NotCommitted)
    );
}

#[test]
fn renaming_onto_an_existing_id_is_refused() {
    let mut store = registry();
    let mut txn = Transaction::new();
    txn.update_statute(s("a"), s("b"));
    assert!(txn.commit_to(&mut store).is_err());
    assert!(same_list(store.all(), registry().all()));
}

#[test]
fn batch_stops_and_undoes_earlier_commits() {
    let mut store = registry();
    let before = store.all().to_vec();
    let mut t1 = Transaction::new();
    t1.add_statute(s("d"));
    let mut t2 = Transaction::new();
    t2.remove_statute("a");
    let mut t3 = Transaction::new();
    t3.remove_statute("missing");
    let mut t4 = Transaction::new();
    t4.add_statute(s("e"));
    let mut batch = BatchProcessor::new();
    for t in [t1, t2, t3, t4] {
        batch.add_transaction(t);
    }
    let results = batch.execute_on(&mut store).unwrap();
    assert_eq!(results.len(), 3, "the fourth transaction is not attempted");
    for r in &results {
        assert!(matches!(r, TransactionResult::RolledBack { .. }), "{r:?}");
    }
    assert!(same_list(store.all(), &before));
    assert!(batch.transactions().iter().all(|t| !t.is_committed()));
}

#[test]
fn batch_without_stop_commits_the_others() {
    let mut store = registry();
    let mut t1 = Transaction::new();
    t1.remove_statute("missing");
    let mut t2 = Transaction::new();
    t2.add_statute(s("d"));
    let mut batch = BatchProcessor::new().stop_on_error(false);
    batch.add_transaction(t1);
    batch.add_transaction(t2);
    let results = batch.execute_on(&mut store).unwrap();
    assert!(matches!(results[0], TransactionResult::RolledBack { .. }));
    assert!(matches!(results[1], TransactionResult::Success { .. }));
    assert_eq!(store.len(), 4);
}

#[test]
fn commit_time_comes_from_the_clock() {
    let clock = Arc::new(FixedClock::from_unix_seconds(1_000_000_000).unwrap());
    let mut txn = TransactionBuilder::new().with_clock(clock.clone()).build();
    assert_eq!(txn.created_at().timestamp(), 1_000_000_000);
    clock.advance(chrono::Duration::seconds(60));
    txn.add_statute(s("x"));
    let mut store = HashMap::new();
    match txn.commit_to(&mut store).unwrap() {
        TransactionResult::Success {
            operations_count,
            timestamp,
        } => {
            assert_eq!(operations_count, 1);
            assert_eq!(timestamp.timestamp(), 1_000_000_060);
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
#[allow(deprecated)]
fn deprecated_commit_no_longer_reports_success() {
    let mut txn = Transaction::new();
    txn.add_statute(s("x"));
    assert!(matches!(
        txn.commit(),
        Err(TransactionResult::RolledBack { .. })
    ));
    assert!(!txn.is_committed());
    let mut batch = BatchProcessor::new();
    batch.add_transaction(txn);
    assert!(
        batch
            .execute()
            .iter()
            .all(|r| !matches!(r, TransactionResult::Success { .. }))
    );
}
