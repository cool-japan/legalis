//! What `semantic`, `advanced_cache`, `llm` and `collaborative_review`
//! pretended in 0.1.6, seen through the entry points that existed then. Every
//! test here failed on that code.
#![allow(deprecated)]

use legalis_core::{ComparisonOp, Condition, Effect, EffectType, RegionType, Statute};
use legalis_diff::advanced_cache::{
    CacheConfig, CacheManager, InvalidationStrategy, MemcachedCache, RedisCache,
};
use legalis_diff::collaborative_review::{ReviewRole, ReviewSession, ReviewState};
use legalis_diff::llm::{LlmAnalyzer, LlmConfig, LlmProvider, MergeConflict};
use legalis_diff::semantic::{
    BreakingType, SemanticChangeType, analyze_semantic_diff, are_semantically_equivalent,
    is_intent_preserving_refactoring,
};
use legalis_diff::{StatuteDiff, diff};
use legalis_net::test_util::memcached::MockMemcachedServer;

fn law(effect: Effect, preconditions: Vec<Condition>) -> Statute {
    let mut statute = Statute::new("law", "Law", effect);
    statute.preconditions = preconditions;
    statute
}

fn grant(preconditions: Vec<Condition>) -> Statute {
    law(Effect::new(EffectType::Grant, "Benefit"), preconditions)
}

fn change() -> StatuteDiff {
    let old = grant(vec![Condition::age(ComparisonOp::GreaterOrEqual, 65)]);
    let new = grant(vec![Condition::age(ComparisonOp::GreaterOrEqual, 60)]);
    diff(&old, &new).unwrap()
}

#[test]
fn equivalence_is_about_meaning() {
    let from_18 = grant(vec![Condition::age(ComparisonOp::GreaterOrEqual, 18)]);
    let over_17 = grant(vec![Condition::age(ComparisonOp::GreaterThan, 17)]);
    assert!(are_semantically_equivalent(&from_18, &over_17));

    let pays = |amount: &str| {
        law(
            Effect::new(EffectType::Grant, "Benefit").with_parameter("amount", amount),
            Vec::new(),
        )
    };
    assert!(!are_semantically_equivalent(&pays("100"), &pays("1000")));
    let says = |text: &str| law(Effect::new(EffectType::Grant, text), Vec::new());
    assert!(!are_semantically_equivalent(
        &says("Grant 100"),
        &says("Grant 1000")
    ));
}

#[test]
fn the_direction_of_a_threshold_follows_from_its_operator() {
    let kind = |old: Condition, new: Condition| {
        let diff = diff(&grant(vec![old]), &grant(vec![new])).unwrap();
        assert_eq!(diff.changes.len(), 1);
        analyze_semantic_diff(&diff).semantic_changes[0]
            .semantic_type
            .clone()
    };
    use ComparisonOp::*;
    // The same people, written in another way.
    assert_eq!(
        kind(
            Condition::age(GreaterThan, 17),
            Condition::age(GreaterOrEqual, 18)
        ),
        SemanticChangeType::MeaningPreserving
    );
    // 0.1.6 read "at least 20" -> "at most 30" as two lower bounds.
    assert_eq!(
        kind(
            Condition::age(GreaterOrEqual, 20),
            Condition::age(LessOrEqual, 30)
        ),
        SemanticChangeType::IntentChange
    );
    // Not equal to 18 -> nothing about 18 is a bound.
    assert_eq!(
        kind(Condition::age(NotEqual, 18), Condition::age(NotEqual, 21)),
        SemanticChangeType::IntentChange
    );
}

#[test]
fn another_region_is_not_a_clarification() {
    let within = |id: &str| {
        grant(vec![Condition::Geographic {
            region_type: RegionType::State,
            region_id: id.to_string(),
        }])
    };
    let diff = diff(&within("CA"), &within("NY")).unwrap();
    assert!(!is_intent_preserving_refactoring(&diff));
}

#[test]
fn a_duty_that_becomes_a_ban_is_another_type_of_effect() {
    let old = law(Effect::new(EffectType::Obligation, "Register"), Vec::new());
    let new = law(Effect::new(EffectType::Prohibition, "Register"), Vec::new());
    let semantic = analyze_semantic_diff(&diff(&old, &new).unwrap());
    assert!(semantic.semantic_impact.intent_changed);
    assert!(
        semantic
            .breaking_classification
            .breaking_types
            .contains(&BreakingType::EffectTypeChange)
    );
}

#[test]
fn no_population_no_estimate() {
    let old = grant(vec![Condition::age(ComparisonOp::GreaterOrEqual, 65)]);
    let removed = diff(&old, &grant(Vec::new())).unwrap();
    for diff in [removed, change()] {
        let metrics = analyze_semantic_diff(&diff).relaxation_metrics;
        assert!(
            metrics.per_condition_impact[0]
                .estimated_population_change
                .is_nan()
        );
    }
}

#[cfg(feature = "redis-cache")]
#[test]
fn a_redis_level_is_a_redis_server() {
    use legalis_net::test_util::resp::MockRedisServer;
    let server = MockRedisServer::start().unwrap();
    let manager = || {
        CacheManager::new(CacheConfig {
            secondary_backend: Some(legalis_diff::advanced_cache::CacheBackend::Redis),
            redis_url: Some(server.url()),
            enable_preloading: true,
            ..CacheConfig::default()
        })
    };
    manager().put("key", change());
    assert_eq!(server.command_count("SET"), 1);
    let other = manager();
    other.preload(vec!["key".to_string()]);
    assert_eq!(other.stats().primary_size, 1);
    assert_eq!(other.get("key").unwrap().changes.len(), 1);
}

#[test]
fn a_cache_without_a_server_says_so() {
    let redis = RedisCache::new("");
    assert!(redis.put("key", change(), 60).is_err());
    assert!(redis.get("key").is_err());
    assert!(redis.delete("key").is_err());
    let memcached = MemcachedCache::new(Vec::new());
    assert!(memcached.put("key", change(), 60).is_err());
    assert!(memcached.get("key").is_err());
    assert!(memcached.delete("key").is_err());
}

#[test]
fn memcached_keeps_what_was_put() {
    let server = MockMemcachedServer::start().unwrap();
    let cache = MemcachedCache::new(vec![server.addr().to_string()]);
    cache.put("a key with blanks", change(), 60).unwrap();
    let found = cache.get("a key with blanks").unwrap().unwrap();
    assert_eq!(found.changes[0].new_value, change().changes[0].new_value);
    cache.delete("a key with blanks").unwrap();
    assert!(cache.get("a key with blanks").unwrap().is_none());
}

#[test]
fn a_full_cache_does_not_grow() {
    let manager = CacheManager::new(CacheConfig {
        invalidation_strategy: InvalidationStrategy::Ttl,
        max_size: 2,
        ..CacheConfig::default()
    });
    for key in ["a", "b", "c", "d"] {
        manager.put(key, change());
    }
    assert_eq!(manager.stats().primary_size, 2);
}

#[test]
fn no_model_no_answer() {
    let conflict = MergeConflict {
        location: "title".to_string(),
        base_value: "Base".to_string(),
        ours_value: "Ours".to_string(),
        theirs_value: "Longer".to_string(),
    };
    let openai = LlmProvider::OpenAI {
        api_key: String::new(),
        model: "gpt".to_string(),
        temperature: 0.0,
    };
    let anthropic = LlmProvider::Anthropic {
        api_key: "key".to_string(),
        model: String::new(),
    };
    for provider in [LlmConfig::default().provider, openai, anthropic] {
        let mut analyzer = LlmAnalyzer::new(LlmConfig {
            provider,
            ..LlmConfig::default()
        });
        let diff = change();
        let errors = [
            analyzer.explain_diff(&diff).unwrap_err(),
            analyzer.detect_intent(&diff).unwrap_err(),
            analyzer.categorize_changes(&diff).unwrap_err(),
            analyzer.predict_impact(&diff).unwrap_err(),
            analyzer.resolve_conflict(&conflict).unwrap_err(),
        ];
        for error in errors {
            assert!(error.is_not_configured(), "{error}");
        }
    }
}

#[test]
fn a_configuration_does_not_print_its_secrets() {
    let config = LlmConfig {
        provider: LlmProvider::Anthropic {
            api_key: "s3cret".to_string(),
            model: "model".to_string(),
        },
        ..LlmConfig::default()
    };
    assert!(!format!("{config:?}").contains("s3cret"));
    let config = CacheConfig {
        redis_url: Some("redis://user:s3cret@localhost/".to_string()),
        ..CacheConfig::default()
    };
    assert!(!format!("{config:?}").contains("s3cret"));
}

#[test]
fn every_approver_has_to_approve() {
    let mut session = ReviewSession::new(change(), "alice");
    session.add_participant("bob", "Bob", ReviewRole::Approver);
    session.add_participant("carol", "Carol", ReviewRole::Approver);
    session.approve("bob").unwrap();
    assert_eq!(session.state, ReviewState::InProgress);
    session.approve("bob").unwrap();
    assert_eq!(session.state, ReviewState::InProgress);
    session.approve("carol").unwrap();
    assert_eq!(session.state, ReviewState::Approved);
}

#[test]
fn a_stranger_decides_nothing() {
    let mut session = ReviewSession::new(change(), "alice");
    session.add_participant("rita", "Rita", ReviewRole::Reviewer);
    session.reject("mallory", "no");
    session.request_changes("rita", "no");
    assert_eq!(session.state, ReviewState::InProgress);
}
