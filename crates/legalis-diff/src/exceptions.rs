//! Comparison of the exceptions of two statutes.
//!
//! An exception decides who a statute applies to as much as a precondition
//! does. [`ChangeTarget`] has no variant of its own for it (the enum is matched
//! exhaustively outside this crate), so a change to an exception is reported
//! under [`ChangeTarget::Metadata`] with the key `exceptions[<position>]`, and
//! everything in this crate that classifies changes asks [`is_exception`]
//! before it treats a metadata change as harmless.

use crate::{Change, ChangeTarget, ChangeType, ImpactAssessment, Severity};
use legalis_core::StatuteException;

const KEY_PREFIX: &str = "exceptions[";

/// Whether a change concerns an exception of the statute.
pub(crate) fn is_exception(target: &ChangeTarget) -> bool {
    matches!(target, ChangeTarget::Metadata { key } if key.starts_with(KEY_PREFIX))
}

/// Lists the differences between two lists of exceptions, by position.
pub(crate) fn exception_changes(old: &[StatuteException], new: &[StatuteException]) -> Vec<Change> {
    (0..old.len().max(new.len()))
        .filter_map(|i| {
            let (before, after) = (old.get(i), new.get(i));
            let (change_type, verb) = match (before, after) {
                (None, Some(_)) => (ChangeType::Added, "added"),
                (Some(_), None) => (ChangeType::Removed, "removed"),
                (Some(a), Some(b)) if a != b => (ChangeType::Modified, "modified"),
                _ => return None,
            };
            Some(Change {
                change_type,
                target: ChangeTarget::Metadata {
                    key: format!("{KEY_PREFIX}{i}]"),
                },
                description: format!("Exception {} was {verb}", i + 1),
                old_value: before.map(|e| format!("{e:?}")),
                new_value: after.map(|e| format!("{e:?}")),
            })
        })
        .collect()
}

/// Appends the differences between two lists of exceptions and raises the
/// impact the way a change to the preconditions does.
pub(crate) fn diff_exceptions(
    old: &[StatuteException],
    new: &[StatuteException],
    changes: &mut Vec<Change>,
    impact: &mut ImpactAssessment,
) {
    let found = exception_changes(old, new);
    if found.is_empty() {
        return;
    }
    impact.affects_eligibility = true;
    impact.severity = impact.severity.max(severity(&found));
    impact
        .notes
        .push("Exceptions to the statute changed".to_string());
    changes.extend(found);
}

/// The severity of a non-empty list of exception changes.
pub(crate) fn severity(found: &[Change]) -> Severity {
    if found.iter().all(|c| c.change_type == ChangeType::Modified) {
        Severity::Moderate
    } else {
        Severity::Major
    }
}

#[cfg(test)]
mod tests {
    use crate::analysis::{
        ChangeCompatibility, EquivalenceResult, analyze_changes, detect_equivalent_statutes,
        filter_equivalent_changes,
    };
    use crate::merge::{MergeStrategy, three_way_merge};
    use crate::semantic::{SemanticChangeType, analyze_semantic_diff, are_semantically_equivalent};
    use crate::{ChangeType, Severity, diff};
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException};

    fn base() -> Statute {
        Statute::new("law", "Law", Effect::new(EffectType::Grant, "Benefit"))
    }

    fn exception(id: &str, value: u64) -> StatuteException {
        StatuteException::new(
            id,
            "High income",
            Condition::Income {
                operator: ComparisonOp::GreaterThan,
                value,
            },
        )
    }

    fn with(exceptions: &[StatuteException]) -> Statute {
        let mut statute = base();
        statute.exceptions = exceptions.to_vec();
        statute
    }

    #[test]
    fn a_new_exception_is_a_major_change_of_eligibility() {
        let (old, new) = (base(), with(&[exception("e1", 90_000)]));
        let result = diff(&old, &new).expect("diff");
        assert_eq!(result.changes.len(), 1);
        assert_eq!(result.changes[0].change_type, ChangeType::Added);
        assert!(result.impact.affects_eligibility);
        assert_eq!(result.impact.severity, Severity::Major);

        assert!(!are_semantically_equivalent(&old, &new));
        assert_eq!(
            detect_equivalent_statutes(&old, &new),
            EquivalenceResult::NotEquivalent
        );
        assert_eq!(filter_equivalent_changes(&result).len(), 1);
        let analysis = analyze_changes(&result);
        assert!(analysis[0].tightens_conditions);
        assert_ne!(analysis[0].compatibility, ChangeCompatibility::NonBreaking);
        let semantic = analyze_semantic_diff(&result);
        assert_eq!(
            semantic.semantic_changes[0].semantic_type,
            SemanticChangeType::ScopeReduction
        );

        let streamed = crate::streaming::StreamingDiffer::new()
            .stream_diff(&old, &new)
            .expect("stream");
        assert_eq!(streamed.changes.len(), 1);
        assert!(streamed.impact.affects_eligibility);
    }

    #[test]
    fn a_repeated_exception_does_not_hide_another_one() {
        let (a, b) = (exception("e1", 90_000), exception("e2", 80_000));
        let repeated = with(&[a.clone(), a.clone()]);
        let both = with(&[a.clone(), b.clone()]);
        assert!(!are_semantically_equivalent(&repeated, &both));
        assert!(!are_semantically_equivalent(&both, &repeated));
        assert!(are_semantically_equivalent(&both, &with(&[b, a])));
    }

    #[test]
    fn a_removed_or_modified_exception_is_reported() {
        let old = with(&[exception("e1", 90_000)]);
        let removed = diff(&old, &base()).expect("diff");
        assert_eq!(removed.changes[0].change_type, ChangeType::Removed);
        assert!(analyze_changes(&removed)[0].relaxes_conditions);

        let modified = diff(&old, &with(&[exception("e1", 80_000)])).expect("diff");
        assert_eq!(modified.changes[0].change_type, ChangeType::Modified);
        assert_eq!(modified.impact.severity, Severity::Moderate);
        assert_eq!(
            analyze_changes(&modified)[0].compatibility,
            ChangeCompatibility::Breaking
        );
        assert!(diff(&old, &old.clone()).expect("diff").changes.is_empty());
    }

    #[test]
    fn a_merge_keeps_an_exception_that_one_side_added() {
        let changed = with(&[exception("e1", 90_000)]);
        for strategy in [
            MergeStrategy::Ours,
            MergeStrategy::Theirs,
            MergeStrategy::Union,
            MergeStrategy::Strict,
        ] {
            for (ours, theirs) in [(&changed, &base()), (&base(), &changed)] {
                let merged = three_way_merge(&base(), ours, theirs, strategy).expect("merge");
                assert_eq!(merged.statute.exceptions, changed.exceptions);
                assert!(merged.clean);
            }
        }
    }

    #[test]
    fn a_merge_reports_exceptions_changed_on_both_sides() {
        let ours = with(&[exception("e1", 90_000)]);
        let theirs = with(&[exception("e2", 80_000)]);
        let merge = |s| three_way_merge(&base(), &ours, &theirs, s).expect("merge");

        assert_eq!(
            merge(MergeStrategy::Ours).statute.exceptions,
            ours.exceptions
        );
        assert_eq!(
            merge(MergeStrategy::Theirs).statute.exceptions,
            theirs.exceptions
        );
        let union = merge(MergeStrategy::Union);
        assert_eq!(union.statute.exceptions.len(), 2);
        assert!(!union.clean);
        assert!(!merge(MergeStrategy::Strict).clean);
    }
}
