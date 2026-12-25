use super::*;
use MigrationFormat::{AkomaNtoso, Csv, JsonCurrent, JsonV1, JsonV2, XmlLegacy};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
use proptest::prelude::*;

const ALL: [MigrationFormat; 6] = [JsonV1, JsonV2, JsonCurrent, XmlLegacy, AkomaNtoso, Csv];

fn plain() -> StatuteEntry {
    let statute = Statute::new(
        "a-1",
        "Alpha, \"A\"",
        Effect::new(EffectType::Grant, "relief"),
    )
    .with_jurisdiction("US");
    StatuteEntry::new(statute, "US")
}

fn conditional() -> StatuteEntry {
    let mut entry = plain();
    entry.statute.id = "b-2".into();
    entry
        .statute
        .preconditions
        .push(Condition::age(ComparisonOp::GreaterOrEqual, 18));
    entry
}

fn json(entries: &[StatuteEntry]) -> String {
    serde_json::to_string(entries).expect("json")
}

#[test]
fn every_path_keeps_an_unconditional_statute() {
    let migrator = FormatMigrator::new();
    let start = json(&[plain()]);
    for target in ALL {
        let (written, out) = migrator
            .migrate(JsonCurrent, target, &start)
            .unwrap_or_else(|e| panic!("{target:?}: {e}"));
        assert_eq!(
            (out.migrated, out.failed),
            (1, 0),
            "{target:?}: {:?}",
            out.errors
        );
        let (back, _) = migrator
            .migrate(target, JsonCurrent, &written)
            .unwrap_or_else(|e| panic!("{target:?} back: {e}"));
        let back: Vec<StatuteEntry> = match serde_json::from_str(&back) {
            Ok(many) => many,
            Err(e) => panic!("{target:?}: {e}: {back}"),
        };
        assert_eq!(back[0].statute.title, "Alpha, \"A\"", "{target:?}");
        assert_eq!(back[0].statute.discretion_logic, None, "{target:?}");
        assert_eq!(back[0].jurisdiction, "US", "{target:?}");
    }
}

#[test]
fn what_a_target_cannot_hold_fails_that_record_only() {
    let both = json(&[plain(), conditional()]);
    let (csv, result) = FormatMigrator::new()
        .migrate(JsonCurrent, Csv, &both)
        .expect("one record survives");
    assert_eq!((result.migrated, result.failed), (1, 1));
    assert!(result.errors[0].contains("b-2"), "{:?}", result.errors);
    assert!(!csv.contains("b-2"));
    assert_eq!(result.success_rate(), 0.5);
    assert!(
        FormatMigrator::new()
            .migrate(JsonCurrent, Csv, &json(&[conditional()]))
            .is_err()
    );
    let (xml, result) = FormatMigrator::new()
        .migrate(JsonCurrent, XmlLegacy, &both)
        .expect("XML holds conditions");
    assert_eq!(result.failed, 0, "{:?}", result.errors);
    assert!(xml.contains("b-2"));

    let mut tagged = plain();
    tagged.tags = vec!["tax".into()];
    let err = FormatMigrator::new()
        .migrate(JsonCurrent, XmlLegacy, &json(&[tagged]))
        .expect_err("tags would be lost");
    assert!(err.to_string().contains("tags"), "{err}");
}

#[test]
fn invalid_records_and_documents_are_refused() {
    let migrator = FormatMigrator::new();
    for source in ALL {
        assert!(
            migrator
                .migrate(source, JsonCurrent, "{\"test\":1}")
                .is_err(),
            "{source:?}"
        );
    }
    let mut unnamed = plain();
    unnamed.statute.title.clear();
    let lenient = FormatMigrator::new().with_validation(false);
    assert!(
        lenient
            .migrate(JsonCurrent, JsonV1, &json(&[unnamed]))
            .is_err()
    );
    assert!(
        migrator
            .migrate(JsonCurrent, AkomaNtoso, &json(&[plain(), conditional()]))
            .is_err()
    );
}

#[test]
fn records_that_clash_in_one_document_are_not_reported_as_written() {
    let mut lower = plain();
    lower.metadata.insert("note".into(), "x".into());
    let mut upper = plain();
    upper.statute.id = "c-3".into();
    upper.metadata.insert("Note".into(), "y".into());
    let err = FormatMigrator::new()
        .migrate(JsonCurrent, Csv, &json(&[lower, upper]))
        .expect_err("two columns differ by case only");
    assert!(err.to_string().contains("does not read back"), "{err}");
}

#[test]
fn a_backup_reads_as_version_two_and_names_what_it_drops() {
    let backup = serde_json::json!({ "statutes": [plain()], "events": [1], "versions": {} });
    let (_, result) = FormatMigrator::new()
        .migrate(JsonV2, JsonCurrent, &backup.to_string())
        .expect("backup");
    assert_eq!(result.migrated, 1);
    assert_eq!(result.errors, ["the document's 'events' are not migrated"]);
    let (written, _) = FormatMigrator::new()
        .migrate(JsonV2, JsonV2, &backup.to_string())
        .expect("backup");
    assert!(!written.contains("events"), "{written}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn mutated_documents_never_panic(
        which in 0usize..6,
        at in any::<prop::sample::Index>(),
        cut in 0usize..20,
        insert in "\\PC{0,8}",
    ) {
        let format = ALL[which];
        let migrator = FormatMigrator::new();
        let (written, _) = migrator.migrate(JsonCurrent, format, &json(&[plain()])).expect("write");
        let mut start = at.index(written.len());
        while !written.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = (start + cut).min(written.len());
        while !written.is_char_boundary(end) {
            end += 1;
        }
        let mutated = format!("{}{insert}{}", &written[..start], &written[end..]);
        let _ = migrator.migrate(format, JsonCurrent, &mutated);
    }
}
