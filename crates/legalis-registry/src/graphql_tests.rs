//! The mutations report what happened: an unknown statute or status is a
//! GraphQL error, and `true` / `false` say whether the registry changed.

use super::*;
use legalis_core::{Effect, EffectType, Statute};

fn schema_with_one_statute() -> (
    Schema<QueryRoot, MutationRoot, EmptySubscription>,
    Arc<RwLock<StatuteRegistry>>,
) {
    let mut registry = StatuteRegistry::new();
    let statute = Statute::new("s-1", "Title", Effect::new(EffectType::Grant, "grant"));
    let registered = registry.register(StatuteEntry::new(statute, "JP"));
    assert!(registered.is_ok());
    let registry = Arc::new(RwLock::new(registry));
    (create_schema(Arc::clone(&registry)), registry)
}

fn run(
    schema: &Schema<QueryRoot, MutationRoot, EmptySubscription>,
    query: &str,
) -> async_graphql::Response {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap_or_else(|e| panic!("runtime: {e}"));
    runtime.block_on(schema.execute(query))
}

#[test]
fn mutations_on_a_missing_statute_are_errors() {
    let (schema, _) = schema_with_one_statute();
    for mutation in [
        r#"mutation { setStatus(id: "missing", status: "Active") }"#,
        r#"mutation { addTag(id: "missing", tag: "t") }"#,
        r#"mutation { removeTag(id: "missing", tag: "t") }"#,
    ] {
        let response = run(&schema, mutation);
        assert_eq!(response.errors.len(), 1, "{mutation}: {:?}", response.data);
        assert!(
            response.errors[0].message.contains("missing"),
            "{}",
            response.errors[0].message
        );
    }
}

#[test]
fn an_unknown_status_is_an_error_and_changes_nothing() {
    let (schema, registry) = schema_with_one_statute();
    let response = run(
        &schema,
        r#"mutation { setStatus(id: "s-1", status: "Bogus") }"#,
    );
    assert_eq!(response.errors.len(), 1);
    assert!(response.errors[0].message.contains("Bogus"));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap_or_else(|e| panic!("runtime: {e}"));
    let status = runtime.block_on(async { registry.write().await.get("s-1").map(|e| e.status) });
    assert_eq!(status, Some(StatuteStatus::Draft));
}

#[test]
fn every_status_the_query_prints_is_accepted_by_the_mutation() {
    let (schema, registry) = schema_with_one_statute();
    for status in [
        StatuteStatus::Draft,
        StatuteStatus::UnderReview,
        StatuteStatus::Approved,
        StatuteStatus::Active,
        StatuteStatus::Repealed,
        StatuteStatus::Superseded,
    ] {
        let printed = format!("{status:?}");
        let response = run(
            &schema,
            &format!(r#"mutation {{ setStatus(id: "s-1", status: "{printed}") }}"#),
        );
        assert!(
            response.errors.is_empty(),
            "{printed}: {:?}",
            response.errors
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap_or_else(|e| panic!("runtime: {e}"));
        let stored =
            runtime.block_on(async { registry.write().await.get("s-1").map(|e| e.status) });
        assert_eq!(stored, Some(status));
        let echoed = run(&schema, r#"{ statute(id: "s-1") { status } }"#);
        let json = echoed.data.into_json().unwrap_or_default();
        assert_eq!(json["statute"]["status"], printed);
    }
}

#[test]
fn tag_mutations_say_whether_the_registry_changed() {
    let (schema, _) = schema_with_one_statute();
    let add = r#"mutation { addTag(id: "s-1", tag: "tax") }"#;
    let remove = r#"mutation { removeTag(id: "s-1", tag: "tax") }"#;
    let answer = |query: &str| {
        let response = run(&schema, query);
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        let json = response.data.into_json().unwrap_or_default();
        json.as_object()
            .and_then(|o| o.values().next().cloned())
            .unwrap_or_default()
    };
    assert_eq!(answer(add), serde_json::json!(true));
    assert_eq!(answer(add), serde_json::json!(false));
    assert_eq!(answer(remove), serde_json::json!(true));
    assert_eq!(answer(remove), serde_json::json!(false));
}
