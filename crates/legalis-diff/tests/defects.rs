//! Regression tests of the defects found before 0.1.7. Each of them failed on
//! the code of 0.1.6, except
//! `a_condition_deleted_here_and_modified_there_is_a_conflict`, which passed.
//!
//! `tests/data/v016/*.json` was written by the genuine 0.1.6 code of
//! `security`, `quantum`, `governance` and `blockchain` (those files were
//! unchanged since the v0.1.6 commit when the data was made): the diff of
//! statute `law-1` with a new title and an added age condition, signed and
//! encrypted with `KeyPair::generate()` / `EncryptionKey::generate()`, and
//! recorded, minted and logged by the actors named in the files.

use chrono::{Duration, NaiveDate, TimeZone, Utc};
use legalis_core::{
    ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException, TemporalValidity,
};
use legalis_diff::governance::sso::{InMemoryIdentityProvider, SsoProvider, SsoToken};
use legalis_diff::merge::{MergeStrategy, auto_merge, interactive_merge_start, three_way_merge};
use legalis_diff::scripting::ScriptEngine;
use legalis_diff::{ChangeTarget, ChangeType, Severity, diff, has_breaking_changes};

fn age(value: u32) -> Condition {
    Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value,
    }
}

fn income(value: u64) -> Condition {
    Condition::Income {
        operator: ComparisonOp::LessOrEqual,
        value,
    }
}

fn attribute(key: &str) -> Condition {
    Condition::HasAttribute {
        key: key.to_string(),
    }
}

fn base() -> Statute {
    let mut statute = Statute::new("law", "Law", Effect::new(EffectType::Grant, "Benefit"))
        .with_precondition(age(18))
        .with_precondition(income(100));
    statute.jurisdiction = Some("JP".to_string());
    statute.applies_to = vec!["person".to_string()];
    statute
}

fn day(year: i32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, 4, 1).expect("valid date")
}

type Edit = fn(&mut Statute);

/// One edit for every field of a statute except its id.
const EDITS: [(&str, Edit); 10] = [
    ("title", |s| s.title = "Edited".into()),
    ("preconditions", |s| s.preconditions.push(attribute("x"))),
    ("effect", |s| {
        s.effect = Effect::new(EffectType::Revoke, "Gone")
    }),
    ("discretion_logic", |s| {
        s.discretion_logic = Some("Judge".into())
    }),
    ("temporal_validity", |s| {
        s.temporal_validity = TemporalValidity::new().with_effective_date(day(2027));
    }),
    ("version", |s| s.version = 7),
    ("jurisdiction", |s| s.jurisdiction = Some("US".into())),
    ("derives_from", |s| s.derives_from = vec!["parent".into()]),
    ("applies_to", |s| s.applies_to = vec!["company".into()]),
    ("exceptions", |s| {
        s.exceptions = vec![StatuteException::new("e", "Exception", income(5))];
    }),
];

fn json(statute: &Statute) -> serde_json::Value {
    serde_json::to_value(statute).expect("statute serializes")
}

#[test]
fn a_change_of_any_field_is_reported() {
    for (field, edit) in EDITS {
        let mut new = base();
        edit(&mut new);
        let result = diff(&base(), &new).expect("same id");
        assert_eq!(result.changes.len(), 1, "{field}: {:?}", result.changes);
        assert!(result.impact.severity > Severity::None, "{field}");
        let back = diff(&new, &base()).expect("same id");
        assert_eq!(back.changes.len(), 1, "{field} reversed");
    }
}

#[test]
fn a_new_effective_date_is_a_breaking_change() {
    let mut new = base();
    new.temporal_validity = TemporalValidity::new().with_effective_date(day(2027));
    let result = diff(&base(), &new).expect("same id");
    assert!(has_breaking_changes(&result));
    assert_eq!(
        result.changes[0].target,
        ChangeTarget::Metadata {
            key: "temporal_validity.effective_date".into()
        }
    );
}

#[test]
fn an_inserted_precondition_is_one_addition() {
    let mut new = base();
    new.preconditions.insert(0, attribute("citizen"));
    let result = diff(&base(), &new).expect("same id");
    assert_eq!(result.changes.len(), 1);
    assert_eq!(result.changes[0].change_type, ChangeType::Added);
    assert_eq!(
        result.changes[0].target,
        ChangeTarget::Precondition { index: 0 }
    );
    let back = diff(&new, &base()).expect("same id");
    assert_eq!(back.changes.len(), 1);
    assert_eq!(back.changes[0].change_type, ChangeType::Removed);
}

#[test]
fn a_merge_keeps_every_edit_of_either_side() {
    for strategy in [
        MergeStrategy::Ours,
        MergeStrategy::Theirs,
        MergeStrategy::Union,
        MergeStrategy::Strict,
    ] {
        for (ours_field, ours_edit) in EDITS {
            for (theirs_field, theirs_edit) in EDITS {
                if ours_field == theirs_field {
                    continue;
                }
                let (mut ours, mut theirs, mut both) = (base(), base(), base());
                ours_edit(&mut ours);
                theirs_edit(&mut theirs);
                ours_edit(&mut both);
                theirs_edit(&mut both);
                let merged = three_way_merge(&base(), &ours, &theirs, strategy).expect("merge");
                let what = format!("{ours_field} + {theirs_field} ({strategy:?})");
                assert!(merged.clean, "{what}: {:?}", merged.conflicts);
                assert_eq!(json(&merged.statute), json(&both), "{what}");
            }
        }
    }
}

#[test]
fn a_field_edited_differently_on_both_sides_is_a_conflict() {
    let pairs: [(&str, Edit, Edit); 5] = [
        (
            "jurisdiction",
            |s| s.jurisdiction = Some("US".into()),
            |s| s.jurisdiction = Some("DE".into()),
        ),
        ("version", |s| s.version = 2, |s| s.version = 3),
        (
            "applies_to",
            |s| s.applies_to = vec!["a".into()],
            |s| s.applies_to = vec!["b".into()],
        ),
        (
            "derives_from",
            |s| s.derives_from = vec!["a".into()],
            |s| s.derives_from = vec!["b".into()],
        ),
        (
            "temporal_validity",
            |s| {
                s.temporal_validity = TemporalValidity::new().with_effective_date(day(2027));
            },
            |s| {
                s.temporal_validity = TemporalValidity::new().with_effective_date(day(2028));
            },
        ),
    ];
    for (field, ours_edit, theirs_edit) in pairs {
        let (mut ours, mut theirs) = (base(), base());
        ours_edit(&mut ours);
        theirs_edit(&mut theirs);
        for (strategy, winner) in [
            (MergeStrategy::Ours, &ours),
            (MergeStrategy::Theirs, &theirs),
            (MergeStrategy::Strict, &ours),
        ] {
            let merged = three_way_merge(&base(), &ours, &theirs, strategy).expect("merge");
            assert!(!merged.clean, "{field}");
            assert_eq!(merged.conflicts.len(), 1, "{field}");
            assert!(merged.conflicts[0].description.contains(field), "{field}");
            assert_eq!(json(&merged.statute), json(winner), "{field}");
        }
    }
}

#[test]
fn a_merge_carries_out_a_deletion() {
    let mut theirs = base();
    theirs.preconditions.remove(0);
    for (ours, theirs) in [(base(), theirs.clone()), (theirs, base())] {
        let merged = three_way_merge(&base(), &ours, &theirs, MergeStrategy::Ours).expect("merge");
        assert!(merged.clean);
        assert_eq!(merged.statute.preconditions, vec![income(100)]);
    }
}

#[test]
fn a_condition_deleted_here_and_modified_there_is_a_conflict() {
    let (mut ours, mut theirs) = (base(), base());
    ours.preconditions.remove(0);
    theirs.preconditions[0] = age(21);
    let merged = three_way_merge(&base(), &ours, &theirs, MergeStrategy::Strict).expect("merge");
    assert!(!merged.clean);
}

#[test]
fn a_merge_without_a_base_reports_every_difference() {
    let (ours, mut theirs) = (base(), base());
    theirs.effect = Effect::new(EffectType::Revoke, "Gone");
    theirs.jurisdiction = Some("US".into());
    let merged = auto_merge(&ours, &theirs, MergeStrategy::Theirs).expect("merge");
    assert!(!merged.clean);
    assert_eq!(merged.conflicts.len(), 2);
    assert_eq!(json(&merged.statute), json(&theirs));
    let same = auto_merge(&ours, &ours, MergeStrategy::Strict).expect("merge");
    assert!(same.clean);
    assert_eq!(json(&same.statute), json(&ours));
}

#[test]
fn an_interactive_merge_keeps_what_did_not_conflict() {
    let (mut ours, mut theirs) = (base(), base());
    ours.title = "Ours".into();
    ours.jurisdiction = Some("US".into());
    theirs.title = "Theirs".into();
    theirs.applies_to = vec!["company".into()];
    let mut session = interactive_merge_start(&base(), &ours, &theirs).expect("start");
    session.resolve_current(legalis_diff::merge::ConflictResolution::UsedTheirs);
    let merged = session.finalize().expect("complete").statute;
    assert_eq!(merged.title, "Theirs");
    assert_eq!(merged.jurisdiction.as_deref(), Some("US"));
    assert_eq!(merged.applies_to, vec!["company".to_string()]);
}

#[test]
fn an_endless_script_is_stopped() {
    let (send, receive) = std::sync::mpsc::channel();
    // On a thread of its own, so that code without a limit fails this test
    // instead of hanging the run.
    std::thread::spawn(move || {
        let mut engine = ScriptEngine::new();
        engine
            .load_script("endless", "fn analyze(diff) { loop {} }")
            .expect("compiles");
        let unchanged = diff(&base(), &base()).expect("same id");
        let _ = send.send(engine.execute("endless", "analyze", &unchanged).is_err());
    });
    let stopped = receive.recv_timeout(std::time::Duration::from_secs(60));
    assert_eq!(stopped, Ok(true));
}

#[test]
fn a_token_cannot_be_reread_with_shifted_fields() {
    let mut idp = InMemoryIdentityProvider::new("https://idp.example", "app", b"shared-secret");
    idp.register_user("alice", "Alice|a@x", Some(""), ["all\u{1f}admins"]);
    let now = Utc
        .with_ymd_and_hms(2026, 1, 2, 3, 4, 5)
        .single()
        .expect("valid instant");
    let token = idp
        .issue_oidc("alice", Duration::hours(1), now)
        .expect("issued");
    assert!(idp.validate(&SsoToken::Oidc(token.clone()), now).is_ok());

    let mut two_groups = token.clone();
    two_groups.groups = vec!["all".into(), "admins".into()];
    let mut shifted = token.clone();
    shifted.name = Some("Alice".into());
    shifted.email = Some("a@x|".into());
    let mut without_email = token;
    without_email.email = None;
    for forged in [two_groups, shifted, without_email] {
        assert!(idp.validate(&SsoToken::Oidc(forged), now).is_err());
    }
}

#[test]
fn the_shared_secret_is_not_printed() {
    let idp = InMemoryIdentityProvider::new("https://idp.example", "app", b"\x01\x02\x03");
    assert!(!format!("{idp:?}").contains("[1, 2, 3]"));
}
