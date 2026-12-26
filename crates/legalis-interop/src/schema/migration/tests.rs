use super::*;
use proptest::prelude::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn run(step: MigrationStep, content: &str) -> InteropResult<(String, MigrationReport)> {
    let mut migrator = SchemaMigrator::new();
    migrator.register_transformation("fail", |_| Err("no".to_string()));
    migrator.register_transformation("add one", |v| {
        v.parse::<u32>()
            .map(|n| (n + 1).to_string())
            .map_err(|e| e.to_string())
    });
    migrator.register_migration(SchemaMigration {
        from_version: "1".into(),
        to_version: "2".into(),
        steps: vec![step],
    });
    migrator.migrate_with_report(content, "1", "2")
}

fn rename(from: &str, to: &str) -> MigrationStep {
    MigrationStep::Rename {
        from: from.into(),
        to: to.into(),
    }
}

fn remove(name: &str) -> MigrationStep {
    MigrationStep::RemoveField { name: name.into() }
}

fn add(name: &str) -> MigrationStep {
    MigrationStep::AddField {
        name: name.into(),
        default_value: "a<\"b".into(),
    }
}

fn transform(function: &str) -> MigrationStep {
    MigrationStep::Transform {
        field: "x".into(),
        function: function.into(),
    }
}

#[test]
fn json_members_are_changed_in_place() -> TestResult {
    for (step, before, after) in [
        (
            rename("x", "y"),
            r#"{ "x" : {"x":[{"x":1e400}]}, "ax":"x\":", "n":12345678901234567890123 }"#,
            r#"{ "y" : {"y":[{"y":1e400}]}, "ax":"x\":", "n":12345678901234567890123 }"#,
        ),
        // The name may be written with escapes.
        (rename("x", "\"q"), "{\"\\u0078\":1}", r#"{"\"q":1}"#),
        (remove("x"), r#"{"x":1,"b":2}"#, r#"{"b":2}"#),
        (remove("x"), r#"{"b":2, "x":{"x":1}}"#, r#"{"b":2}"#),
        (remove("x"), r#"{"b":2,"x":1,"x":[3]}"#, r#"{"b":2}"#),
        (
            remove("x"),
            r#"[{"x":1}, {"c":{"x":null}}]"#,
            r#"[{}, {"c":{}}]"#,
        ),
        (add("x"), r#"{"a":[1]}"#, r#"{"a":[1], "x": "a<\"b"}"#),
        (add("x"), r#"[{}, {"x":0}]"#, r#"[{"x": "a<\"b"}, {"x":0}]"#),
        (
            add("x"),
            r#"{"a":{"x":1}}"#,
            r#"{"a":{"x":1}, "x": "a<\"b"}"#,
        ),
        (
            transform("add one"),
            r#"[{"x":1},{"x":"1"},1]"#,
            r#"[{"x":2},{"x":"2"},1]"#,
        ),
    ] {
        let (out, report) = run(step, before)?;
        assert_eq!(out, after);
        assert!(
            report.is_complete() && report.applied.len() == 1,
            "{report:?}"
        );
    }
    Ok(())
}

#[test]
fn xml_fields_are_changed_in_place() -> TestResult {
    let all = "<?xml version=\"1.0\"?><!DOCTYPE r [<!ENTITY x \"<x>\">]>\
               <r xx=\"x\"><!-- <x> --><x a='x' x = \"1\"/><![CDATA[<x>]]><x >x &lt;x</x></r>\n";
    for (step, before, after) in [
        (
            rename("x", "y"),
            all,
            all.replace("<x a='x' x = ", "<y a='x' y = ")
                .replace("<x >x &lt;x</x>", "<y >x &lt;x</y>"),
        ),
        (
            remove("x"),
            all,
            all.replace("<x a='x' x = \"1\"/>", "")
                .replace("<x >x &lt;x</x>", ""),
        ),
        (remove("x"), "<r x='1' y='2'/>", "<r y='2'/>".into()),
        (
            add("x"),
            "<r a='1' />",
            "<r a='1' ><x>a&lt;&quot;b</x></r>".into(),
        ),
        (
            add("x"),
            "<r><a><x/></a></r>",
            "<r><a><x/></a><x>a&lt;&quot;b</x></r>".into(),
        ),
        (
            transform("uppercase"),
            "<r x='a&amp;b'><x>c&lt;</x><x/></r>",
            "<r x='A&amp;B'><x>C&lt;</x><x/></r>".into(),
        ),
    ] {
        let (out, report) = run(step, before)?;
        assert_eq!(out, after);
        assert!(
            report.is_complete() && report.applied.len() == 1,
            "{report:?}"
        );
    }
    Ok(())
}

#[test]
fn what_cannot_be_migrated_is_reported_and_left_alone() -> TestResult {
    for (step, content) in [
        (rename("x", "y"), r#"{"x":1,"y":2}"#),
        (rename("x", "y"), "<r><x/><y/></r>"),
        (rename("x", "y"), "<r x='1' y='2'/>"),
        (rename("x", "not a name"), "<r><x/></r>"),
        (remove("x"), "<x>1</x>"),
        (add("x"), "[1, 2]"),
        (add("not a name"), "<r/>"),
        (transform("trim"), r#"{"x":[1]}"#),
        (transform("trim"), "<r><x>a<b/></x></r>"),
        (transform("fail"), r#"{"x":1}"#),
        (transform("fail"), "<r x='1'/>"),
    ] {
        let mut migrator = SchemaMigrator::new();
        migrator.register_transformation("fail", |_| Err("no".to_string()));
        migrator.register_migration(SchemaMigration {
            from_version: "1".into(),
            to_version: "2".into(),
            steps: vec![step],
        });
        let (out, report) = migrator.migrate_with_report(content, "1", "2")?;
        assert_eq!(out, content);
        assert_eq!(report.not_migrated.len(), 1, "{content}: {report:?}");
        assert!(migrator.migrate(content, "1", "2").is_err());
    }
    let (_, report) = run(rename("x", "y"), "{}")?;
    assert!(report.is_complete() && report.without_effect.len() == 1);
    Ok(())
}

#[test]
fn text_that_is_neither_json_nor_xml_is_refused() {
    for content in [
        "",
        "x = 1",
        "{",
        "{\"x\":1}}",
        "<r>",
        "<r></x>",
        "<r/><r/>",
        "<r x=1/>",
        "<r x='1' x='2'/>",
        "text<r/>",
        "<!-- <r/>",
        "<r><![CDATA[</r>",
        "<>",
        "</r>",
    ] {
        assert!(run(rename("x", "y"), content).is_err(), "{content}");
    }
}

fn json() -> impl Strategy<Value = serde_json::Value> {
    let leaf = prop_oneof![
        Just(serde_json::Value::Null),
        any::<i64>().prop_map(serde_json::Value::from),
        "[x\"\\\\{}:, é]{0,5}".prop_map(serde_json::Value::from),
    ];
    leaf.prop_recursive(4, 32, 4, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..4).prop_map(serde_json::Value::from),
            proptest::collection::vec(("[xa\"]{1,2}", inner), 0..4)
                .prop_map(|m| serde_json::Value::Object(m.into_iter().collect())),
        ]
    })
}

fn without(value: &serde_json::Value, name: &str) -> serde_json::Value {
    match value {
        serde_json::Value::Array(items) => items.iter().map(|v| without(v, name)).collect(),
        serde_json::Value::Object(members) => serde_json::Value::Object(
            members
                .iter()
                .filter(|(k, _)| *k != name)
                .map(|(k, v)| (k.clone(), without(v, name)))
                .collect(),
        ),
        other => other.clone(),
    }
}

proptest! {
    #[test]
    fn removing_from_text_is_removing_from_the_value(value in json(), pretty: bool) {
        let text = if pretty { format!("{value:#}") } else { value.to_string() };
        let (out, _) = run(remove("x"), &text).expect("well-formed");
        prop_assert_eq!(
            serde_json::from_str::<serde_json::Value>(&out).expect("still JSON"),
            without(&value, "x")
        );
    }

    #[test]
    fn no_text_makes_the_scanners_panic(
        text in "[<{\\[]([<>/!?=\"'\\[\\]{}:,\\\\&; é-]|x|CDATA|<r>|</r>|<x a='1'>|\"x\":){0,24}",
    ) {
        for step in [rename("x", "y"), remove("x"), add("x"), transform("trim")] {
            if let Ok((out, _)) = run(step, &text) {
                prop_assert!(run(add("z"), &out).is_ok(), "{} -> {}", text, out);
            }
        }
    }
}
