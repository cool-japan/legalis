#![allow(clippy::unwrap_used)]

use super::*;
use crate::{ComparisonOp, Effect, StatuteChange};
use proptest::prelude::*;

fn base() -> Statute {
    Statute::new("t", "T", Effect::grant("Credit"))
}

fn age(v: u32) -> Condition {
    Condition::age(ComparisonOp::GreaterOrEqual, v)
}

#[test]
fn income_threshold_change_is_one_modification() {
    let v1 = base().with_precondition(Condition::income(ComparisonOp::LessThan, 50_000));
    let v2 = base().with_precondition(Condition::income(ComparisonOp::LessThan, 60_000));
    let d = diff_statutes(&v1, &v2);
    assert_eq!(d.changes.len(), 1);
    assert!(matches!(
        d.changes[0],
        AmendmentChange::Precondition(ListEdit::Modified {
            old_index: 0,
            new_index: 0,
            ..
        })
    ));
    assert_eq!(
        v1.diff(&v2).changes,
        vec![StatuteChange::PreconditionsChanged {
            added: 1,
            removed: 1
        }]
    );
}

#[test]
fn insertion_in_front_does_not_report_kept_entries() {
    let has = |k: &str| Condition::has_attribute(k);
    let v1 = base()
        .with_precondition(has("a"))
        .with_precondition(has("b"))
        .with_precondition(has("c"));
    let v2 = base()
        .with_precondition(has("x"))
        .with_precondition(has("a"))
        .with_precondition(has("c"));
    let d = diff_statutes(&v1, &v2);
    let edits: Vec<_> = d.precondition_edits().cloned().collect();
    // "b" removed (old index 1), "x" added (new index 0); a and c kept.
    // "b" and "x" are HasAttribute of different keys: different subjects.
    assert_eq!(
        edits,
        vec![
            ListEdit::Added {
                new_index: 0,
                item: has("x")
            },
            ListEdit::Removed {
                old_index: 1,
                item: has("b")
            },
        ]
    );
    // Old API: one added, one removed (0.1.6 reported 0 / 0 for equal lengths).
    assert_eq!(
        v1.diff(&v2).changes,
        vec![StatuteChange::PreconditionsChanged {
            added: 1,
            removed: 1
        }]
    );
}

#[test]
fn exceptions_and_effect_parameters_are_reported() {
    let v1 = base().with_exception(StatuteException::new("minor", "minors", age(0)));
    let mut v2 = base()
        .with_exception(StatuteException::new("minor", "minors", age(1)))
        .with_exception(StatuteException::new("new", "new one", age(5)));
    v2.effect = Effect::grant("Credit").with_parameter("amount", "1000");
    let d = diff_statutes(&v1, &v2);
    assert_eq!(
        d.changes,
        vec![
            AmendmentChange::EffectParameter {
                key: "amount".to_string(),
                old: None,
                new: Some("1000".to_string())
            },
            AmendmentChange::Exception(ListEdit::Modified {
                old_index: 0,
                new_index: 0,
                old: StatuteException::new("minor", "minors", age(0)),
                new: StatuteException::new("minor", "minors", age(1)),
            }),
            AmendmentChange::Exception(ListEdit::Added {
                new_index: 1,
                item: StatuteException::new("new", "new one", age(5)),
            }),
        ]
    );
    // The old API reports the effect change with distinguishable texts.
    let old_api = v1.diff(&v2);
    match &old_api.changes[0] {
        StatuteChange::EffectChanged { old, new } => assert_ne!(old, new),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn scalar_fields_and_id_sets() {
    let mut v1 = base();
    v1.derives_from = vec!["a".into(), "b".into()];
    v1.applies_to = vec!["person".into()];
    let mut v2 = base();
    v2.derives_from = vec!["b".into(), "c".into()];
    v2.applies_to = vec!["person".into()];
    v2.discretion_logic = Some("judge decides".into());
    v2.version = 3;
    let d = diff_statutes(&v1, &v2);
    assert_eq!(
        d.changes,
        vec![
            AmendmentChange::Discretion {
                old: None,
                new: Some("judge decides".into())
            },
            AmendmentChange::Version { old: 1, new: 3 },
            AmendmentChange::DerivesFromRemoved("a".into()),
            AmendmentChange::DerivesFromAdded("c".into()),
        ]
    );
    assert!(diff_statutes(&v1, &v1).is_empty());
}

fn condition_strategy() -> impl Strategy<Value = Condition> {
    prop_oneof![
        (0u32..5).prop_map(age),
        (0u64..5).prop_map(|v| Condition::income(ComparisonOp::LessThan, v)),
        (0u8..4).prop_map(|k| Condition::has_attribute(format!("k{k}"))),
    ]
}

/// Applies an edit script to `old` and returns the result.
fn apply(old: &[Condition], edits: &[ListEdit<Condition>], new_len: usize) -> Vec<Condition> {
    let mut removed = vec![false; old.len()];
    let mut placed: Vec<Option<Condition>> = vec![None; new_len];
    for e in edits {
        match e {
            ListEdit::Added { new_index, item } => placed[*new_index] = Some(item.clone()),
            ListEdit::Removed { old_index, .. } => removed[*old_index] = true,
            ListEdit::Modified {
                old_index,
                new_index,
                new,
                ..
            } => {
                removed[*old_index] = true;
                placed[*new_index] = Some(new.clone());
            }
        }
    }
    let mut kept = old
        .iter()
        .zip(&removed)
        .filter(|(_, r)| !**r)
        .map(|(c, _)| c.clone());
    placed
        .into_iter()
        .map(|slot| slot.or_else(|| kept.next()))
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default()
}

/// LCS length by an independent recursive definition (memoised).
fn lcs_len(a: &[Condition], b: &[Condition]) -> usize {
    let mut memo = vec![vec![usize::MAX; b.len() + 1]; a.len() + 1];
    fn go(
        a: &[Condition],
        b: &[Condition],
        i: usize,
        j: usize,
        memo: &mut Vec<Vec<usize>>,
    ) -> usize {
        if i == a.len() || j == b.len() {
            return 0;
        }
        if memo[i][j] != usize::MAX {
            return memo[i][j];
        }
        let r = if a[i] == b[j] {
            1 + go(a, b, i + 1, j + 1, memo)
        } else {
            go(a, b, i + 1, j, memo).max(go(a, b, i, j + 1, memo))
        };
        memo[i][j] = r;
        r
    }
    go(a, b, 0, 0, &mut memo)
}

proptest! {
    #[test]
    fn edit_script_rebuilds_the_new_list_and_keeps_a_longest_common_subsequence(
        old in proptest::collection::vec(condition_strategy(), 0..8),
        new in proptest::collection::vec(condition_strategy(), 0..8),
    ) {
        let edits = list_edits(&old, &new, condition_subject);
        prop_assert_eq!(apply(&old, &edits, new.len()), new.clone());
        let touched_old = edits.iter().filter(|e| !matches!(e, ListEdit::Added { .. })).count();
        prop_assert_eq!(old.len() - touched_old, lcs_len(&old, &new));
        for e in &edits {
            if let ListEdit::Modified { old: o, new: n, .. } = e {
                prop_assert_ne!(o, n);
                prop_assert_eq!(condition_subject(o), condition_subject(n));
            }
        }
    }
}
