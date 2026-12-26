use super::*;
use legalis_core::clock::FixedClock;
use legalis_core::{Effect, EffectType, Statute};
use legalis_net::test_util::memcached::MockMemcachedServer;

fn version(title: &str) -> StatuteDiff {
    let with = |title: &str| Statute::new("law", title, Effect::new(EffectType::Grant, "Benefit"));
    crate::diff(&with("Law"), &with(title)).unwrap()
}

fn title(diff: Option<StatuteDiff>) -> Option<String> {
    diff.and_then(|diff| diff.changes[0].new_value.clone())
}

fn config(strategy: InvalidationStrategy, max_size: usize) -> CacheConfig {
    CacheConfig {
        invalidation_strategy: strategy,
        max_size,
        ttl_seconds: 100,
        ..CacheConfig::default()
    }
}

fn kept(cache: &CacheManager, keys: &[&str]) -> Vec<String> {
    keys.iter()
        .filter(|key| cache.try_get(key).unwrap().is_some())
        .map(ToString::to_string)
        .collect()
}

#[test]
fn a_full_level_gives_up_what_its_strategy_says() {
    let fill = |strategy| {
        let cache = CacheManager::new(config(strategy, 2));
        cache.try_put("a", version("A")).unwrap();
        cache.try_put("b", version("B")).unwrap();
        for key in ["a", "a", "b"] {
            assert!(cache.try_get(key).unwrap().is_some());
        }
        // Not one more entry, so nothing has to go.
        cache.try_put("b", version("B2")).unwrap();
        assert_eq!(cache.stats().primary_size, 2);
        cache.try_put("c", version("C")).unwrap();
        kept(&cache, &["a", "b", "c"])
    };
    assert_eq!(fill(InvalidationStrategy::Lru), ["b", "c"]);
    assert_eq!(fill(InvalidationStrategy::Lfu), ["a", "c"]);
    assert_eq!(fill(InvalidationStrategy::Ttl), ["b", "c"]);
    assert_eq!(fill(InvalidationStrategy::Manual), ["b", "c"]);
    let none = CacheManager::new(config(InvalidationStrategy::Lru, 0));
    none.try_put("a", version("A")).unwrap();
    assert!(none.try_get("a").unwrap().is_none());
}

#[test]
fn an_entry_lives_as_long_as_configured() {
    let clock = Arc::new(FixedClock::from_unix_seconds(1_000).unwrap());
    let cache = CacheManager::new(config(InvalidationStrategy::Ttl, 10)).with_clock(clock.clone());
    cache.try_put("a", version("A")).unwrap();
    clock.advance(chrono::Duration::seconds(99));
    assert!(cache.try_get("a").unwrap().is_some());
    clock.advance(chrono::Duration::seconds(1));
    assert!(cache.try_get("a").unwrap().is_none());
    assert_eq!(cache.stats().primary_size, 0);
}

#[test]
fn a_level_without_a_server_is_an_error() {
    for backend in [CacheBackend::Redis, CacheBackend::Memcached] {
        let cache = CacheManager::new(CacheConfig {
            secondary_backend: Some(backend),
            enable_preloading: true,
            ..CacheConfig::default()
        });
        let is_open = |err: ServiceError| err.is_not_configured() || err.is_unsupported();
        assert!(cache.try_get("a").is_err_and(is_open));
        assert!(cache.try_put("a", version("A")).is_err_and(is_open));
        // The other level has it.
        assert_eq!(title(cache.try_get("a").unwrap()).as_deref(), Some("A"));
        assert!(cache.last_failure().is_some());
        assert!(cache.try_invalidate("a").is_err_and(is_open));
        assert_eq!(cache.stats().primary_size, 0);
        assert!(cache.try_invalidate_all().is_err_and(is_open));
        let report = cache.preload_with(|_| Ok(version("A"))).unwrap();
        assert!(report.loaded.is_empty());
        cache.preload(vec!["b".to_string()]);
        assert_eq!(cache.wanted(), ["b"]);
        assert_eq!(
            cache
                .preload_with(|_| Ok(version("B")))
                .unwrap()
                .failed
                .len(),
            1
        );
    }
}

#[test]
fn wanted_keys_are_loaded() {
    let cache = CacheManager::new(CacheConfig {
        enable_preloading: true,
        ..config(InvalidationStrategy::Lru, 3)
    });
    for key in ["rare", "often", "often", "broken", "broken", "broken"] {
        assert!(cache.try_get(key).unwrap().is_none());
    }
    cache.preload(vec!["asked".to_string()]);
    assert_eq!(cache.wanted(), ["asked", "broken", "often", "rare"]);
    let report = cache
        .preload_with(|key| {
            if key == "broken" {
                return Err(crate::DiffError::InvalidComparison("no such law".into()));
            }
            Ok(version(key))
        })
        .unwrap();
    assert_eq!(report.loaded, ["asked", "often"]);
    assert_eq!(report.failed.len(), 1);
    assert_eq!(cache.wanted(), ["broken", "rare"]);
    assert_eq!(
        title(cache.try_get("often").unwrap()).as_deref(),
        Some("often")
    );

    for i in 0..1_000 {
        cache.preload(vec![format!("k{i}")]);
    }
    assert!(cache.wanted().len() <= 64);

    let without = CacheManager::new(CacheConfig::default());
    without.preload(vec!["a".to_string()]);
    assert!(without.wanted().is_empty());
    let result = without.preload_with(|_| Ok(version("A")));
    assert!(result.is_err_and(|err| err.is_not_configured()));
}

#[test]
fn an_entry_that_is_not_ours_is_not_used() {
    let bytes = Entry::new("a", 5, version("A")).encode().unwrap();
    assert_eq!(Entry::decode("a", &bytes).unwrap().stored_at, 5);
    assert!(Entry::decode("b", &bytes).is_err());
    let text = String::from_utf8(bytes).unwrap();
    let other = text.replace("\"format\":1", "\"format\":2");
    assert!(Entry::decode("a", other.as_bytes()).is_err());
    assert!(Entry::decode("a", b"garbage").is_err());
    let cut = &text.as_bytes()[..text.len() / 2];
    assert!(Entry::decode("a", cut).is_err());
}

#[test]
fn a_cache_is_given_only_where_one_is_configured() {
    let cache = CacheManager::new(CacheConfig::default());
    assert!(cache.clone().with_redis(RedisCache::new("")).is_err());
    let memcached = MemcachedCache::new(Vec::new());
    assert!(cache.with_memcached(memcached).is_err());
}

#[test]
fn memcached_forgets_one_namespace_only() {
    let server = MockMemcachedServer::start().unwrap();
    let open = |namespace: &str| {
        MemcachedCache::new(vec![server.addr().to_string()]).with_namespace(namespace)
    };
    let (ours, theirs) = (open("a"), open("b"));
    let long = "k".repeat(1_000);
    ours.put(&long, version("A"), 0).unwrap();
    theirs.put(&long, version("B"), 0).unwrap();
    assert_eq!(title(ours.get(&long).unwrap()).as_deref(), Some("A"));
    // Another process sees the same.
    assert_eq!(title(open("a").get(&long).unwrap()).as_deref(), Some("A"));
    ours.clear().unwrap();
    assert!(ours.get(&long).unwrap().is_none());
    assert!(open("a").get(&long).unwrap().is_none());
    assert_eq!(title(theirs.get(&long).unwrap()).as_deref(), Some("B"));
    ours.put(&long, version("C"), 0).unwrap();
    assert_eq!(title(open("a").get(&long).unwrap()).as_deref(), Some("C"));
    // Connections are kept: two caches, and two that were dropped.
    assert!(server.connections() <= 5, "{}", server.connections());
}

#[test]
fn memcached_keeps_the_time_to_live() {
    let server = MockMemcachedServer::start().unwrap();
    let cache = MemcachedCache::new(vec![server.addr().to_string()]);
    cache.put("short", version("A"), 60).unwrap();
    cache.put("long", version("B"), 0).unwrap();
    server.advance(std::time::Duration::from_secs(61));
    assert!(cache.get("short").unwrap().is_none());
    assert!(cache.get("long").unwrap().is_some());
}

#[test]
fn a_dead_server_is_an_error() {
    let gone = MockMemcachedServer::start().unwrap().addr().to_string();
    let cache = MemcachedCache::new(vec![gone]);
    assert!(cache.get("a").is_err());
    assert!(cache.put("a", version("A"), 0).is_err());
    assert!(cache.clear().is_err());
}

#[test]
fn other_machines_need_tls_or_permission() {
    let config = |servers: &str| MemcachedCache::new(vec![servers.to_string()]);
    let error = config("cache.invalid:11211").get("a").unwrap_err();
    assert!(error.to_string().contains("TLS"), "{error}");
}

proptest::proptest! {
    #[test]
    fn a_damaged_entry_never_panics(at in 0usize..10_000, byte: u8) {
        let mut bytes = Entry::new("a", 5, version("A")).encode().unwrap();
        let at = at % bytes.len();
        bytes[at] = byte;
        if let Ok(entry) = Entry::decode("a", &bytes) {
            proptest::prop_assert_eq!(entry.key, "a");
        }
    }
}

#[cfg(feature = "redis-cache")]
mod redis {
    use super::*;
    use legalis_net::test_util::resp::MockRedisServer;

    #[test]
    fn only_one_namespace_is_cleared() {
        let server = MockRedisServer::start().unwrap();
        let open = |namespace: &str| RedisCache::new(&server.url()).with_namespace(namespace);
        let caches = ["a", "a:b", "*", "ab"].map(open);
        for cache in &caches {
            for key in ["1", "2", "b:1"] {
                cache.put(key, version("A"), 0).unwrap();
            }
        }
        let count = |cache: &RedisCache| {
            let found = |key: &&str| cache.get(key).unwrap().is_some();
            ["1", "2", "b:1"].iter().filter(|k| found(k)).count()
        };
        caches[2].clear().unwrap();
        assert_eq!(caches.each_ref().map(count), [3, 3, 0, 3]);
        caches[0].clear().unwrap();
        assert_eq!(caches.each_ref().map(count), [0, 3, 0, 3]);
        caches[1].delete("1").unwrap();
        caches[1].delete("1").unwrap();
        assert_eq!(count(&caches[1]), 2);
        // Each keeps its connection.
        assert_eq!(server.connections(), 4);
    }

    #[test]
    fn a_level_in_redis_has_the_rest_of_the_time() {
        let server = MockRedisServer::start().unwrap();
        let clock = Arc::new(FixedClock::from_unix_seconds(1_000).unwrap());
        let open = || {
            CacheManager::new(CacheConfig {
                secondary_backend: Some(CacheBackend::Redis),
                ..config(InvalidationStrategy::Ttl, 10)
            })
            .with_clock(clock.clone())
            .with_redis(RedisCache::new(&server.url()))
            .unwrap()
        };
        open().try_put("a", version("A")).unwrap();
        let set = server
            .commands()
            .into_iter()
            .find(|c| c[0] == "SET")
            .unwrap();
        assert_eq!(set[3..], ["EX".to_string(), "100".to_string()]);
        clock.advance(chrono::Duration::seconds(60));
        let other = open();
        assert!(other.try_get("a").unwrap().is_some());
        // The copy in memory is as old as the original.
        clock.advance(chrono::Duration::seconds(40));
        assert!(other.try_get("a").unwrap().is_none());
        assert_eq!(server.command_count("DEL"), 1);
    }

    #[test]
    fn what_somebody_else_wrote_is_an_error() {
        let server = MockRedisServer::start().unwrap();
        let cache = RedisCache::new(&server.url());
        cache.put("a", version("A"), 0).unwrap();
        let client = legalis_net::redis::RedisClient::from_url(&server.url()).unwrap();
        crate::runtime::block_on_scoped(async {
            let options = legalis_net::redis::SetOptions::new();
            client.set("legalis_diff:a", "nonsense", options).await
        })
        .unwrap()
        .unwrap();
        assert!(matches!(
            cache.get("a"),
            Err(crate::DiffError::ChainIntegrity(_))
        ));
    }

    #[test]
    fn a_connection_that_broke_is_replaced() {
        let server = MockRedisServer::start().unwrap();
        let cache = RedisCache::new(&server.url());
        cache.put("a", version("A"), 0).unwrap();
        server.kill_connections();
        assert!(cache.get("a").unwrap().is_some());
    }

    #[test]
    fn addresses_are_checked() {
        for bad in [
            "http://localhost",
            "redis://cache.invalid:6379",
            "redis://user:pw@cache.invalid",
            "redis://localhost:x@cache.invalid",
            "redis://cache.invalid/0@localhost",
            "redis://cache.invalid#@localhost",
        ] {
            assert!(RedisCache::new(bad).get("a").is_err(), "{bad}");
        }
        let shown = format!("{:?}", RedisCache::new("redis://user:s3cret@cache.invalid"));
        assert!(!shown.contains("s3cret"), "{shown}");
        let error = RedisCache::new("redis://cache.invalid")
            .get("a")
            .unwrap_err();
        assert!(error.to_string().contains("rediss"), "{error}");
    }
}
