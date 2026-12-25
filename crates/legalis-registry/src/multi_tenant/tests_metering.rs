//! Metering and quota enforcement.

use super::*;
use legalis_core::clock::FixedClock;
use legalis_core::{Effect, EffectType, Statute};

fn entry(id: &str) -> StatuteEntry {
    StatuteEntry::new(
        Statute::new(id, "An Act", Effect::new(EffectType::Grant, "grant")),
        "JP",
    )
}

fn at(rfc3339: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(rfc3339)
        .map(|t| t.with_timezone(&Utc))
        .unwrap_or(DateTime::<Utc>::MIN_UTC)
}

fn tenant(mt: &MultiTenantRegistry, quotas: TenantQuotas) -> TenantId {
    let id = TenantId::new("t1");
    mt.create_tenant(TenantMetadata::new(id.clone(), "T1").with_quotas(quotas))
        .expect("tenant");
    id
}

#[test]
fn counts_and_sizes_are_measured_after_each_call() {
    let mt = MultiTenantRegistry::new();
    let t = tenant(&mt, TenantQuotas::default());
    mt.with_tenant_registry(&t, |r| {
        r.register(entry("S1")).expect("S1");
        r.register(entry("S2")).expect("S2");
        r.update(
            "S2",
            Statute::new("S2", "v2", Effect::new(EffectType::Grant, "g")),
        )
        .expect("update");
        let _ = r.get("S1");
        let _ = r.search(&crate::SearchQuery::new());
    })
    .expect("call");
    let usage = mt.get_usage_metrics(&t).expect("usage");
    assert_eq!(usage.statute_count, 2);
    assert_eq!(usage.version_count, 3);
    let expected = mt
        .get_tenant_registry(&t)
        .expect("copy")
        .health_check()
        .memory_estimate_bytes;
    assert_eq!(usage.storage_bytes, expected);
    assert!(usage.storage_bytes > 0);
    assert_eq!(usage.writes, 3);
    assert_eq!(usage.reads, 1);
    assert_eq!(usage.searches, 1);
    // The snapshot read is one more call.
    assert_eq!(mt.get_usage_metrics(&t).expect("usage").api_calls, 2);
}

#[test]
fn a_call_over_the_statute_quota_is_undone() {
    let mt = MultiTenantRegistry::new();
    let t = tenant(
        &mt,
        TenantQuotas {
            max_statutes: Some(2),
            ..TenantQuotas::default()
        },
    );
    mt.with_tenant_registry(&t, |r| r.register(entry("S1")).map(|_| ()))
        .expect("call")
        .expect("S1");
    let err = mt
        .with_tenant_registry(&t, |r| {
            r.register(entry("S2")).expect("S2");
            r.register(entry("S3")).expect("S3");
        })
        .expect_err("three statutes are over the quota");
    assert!(
        matches!(&err, TenantError::QuotaExceeded { quota_type, .. } if quota_type == "max_statutes"),
        "{err:?}"
    );
    let copy = mt.get_tenant_registry(&t).expect("copy");
    assert_eq!(copy.count(), 1, "the refused call left statutes behind");
    let usage = mt.get_usage_metrics(&t).expect("usage");
    assert_eq!(usage.statute_count, 1);
    assert!(mt.check_quotas(&t).is_ok());
    // At the limit is allowed.
    mt.with_tenant_registry(&t, |r| r.register(entry("S2")).map(|_| ()))
        .expect("call")
        .expect("S2");
}

#[test]
fn storage_and_version_quotas_are_enforced() {
    let mt = MultiTenantRegistry::new();
    let t = tenant(
        &mt,
        TenantQuotas {
            max_versions_per_statute: Some(2),
            max_storage_bytes: Some(1_000_000),
            ..TenantQuotas::default()
        },
    );
    mt.with_tenant_registry(&t, |r| r.register(entry("S1")).map(|_| ()))
        .expect("call")
        .expect("S1");
    let bump = |title: &str| {
        let title = title.to_string();
        mt.with_tenant_registry(&t, move |r| {
            r.update(
                "S1",
                Statute::new("S1", title, Effect::new(EffectType::Grant, "g")),
            )
        })
    };
    assert!(bump("v2").is_ok());
    assert!(matches!(
        bump("v3"),
        Err(TenantError::QuotaExceeded { ref quota_type, .. }) if quota_type == "max_versions_per_statute"
    ));
    assert_eq!(
        mt.get_tenant_registry(&t)
            .expect("copy")
            .list_versions("S1"),
        vec![1, 2]
    );

    let small = MultiTenantRegistry::new();
    let t2 = tenant(
        &small,
        TenantQuotas {
            max_storage_bytes: Some(10),
            ..TenantQuotas::default()
        },
    );
    assert!(matches!(
        small.with_tenant_registry(&t2, |r| r.register(entry("S1")).map(|_| ())),
        Err(TenantError::QuotaExceeded { ref quota_type, .. }) if quota_type == "max_storage_bytes"
    ));
    assert_eq!(small.get_tenant_registry(&t2).expect("copy").count(), 0);
}

#[test]
fn daily_api_calls_are_refused_and_reset_at_utc_midnight() {
    let clock = Arc::new(FixedClock::new(at("2026-03-01T23:59:00Z")));
    let mt = MultiTenantRegistry::new().with_clock(clock.clone());
    let t = tenant(
        &mt,
        TenantQuotas {
            max_api_calls_per_day: Some(2),
            ..TenantQuotas::default()
        },
    );
    mt.with_tenant_registry(&t, |_| ()).expect("first");
    mt.with_tenant_registry(&t, |_| ()).expect("second");
    assert!(matches!(
        mt.with_tenant_registry(&t, |_| ()),
        Err(TenantError::QuotaExceeded { ref quota_type, .. }) if quota_type == "max_api_calls_per_day"
    ));
    assert!(mt.check_quotas(&t).is_err());
    let usage = mt.get_usage_metrics(&t).expect("usage");
    assert_eq!(usage.api_calls, 2, "a refused call is not counted");
    assert_eq!(usage.period_start, at("2026-03-01T00:00:00Z"));

    clock.set(at("2026-03-02T00:00:01Z"));
    assert!(
        mt.check_quotas(&t).is_ok(),
        "a new day starts a new counter"
    );
    mt.with_tenant_registry(&t, |_| ()).expect("next day");
    let usage = mt.get_usage_metrics(&t).expect("usage");
    assert_eq!(usage.api_calls, 1);
    assert_eq!(usage.period_start, at("2026-03-02T00:00:00Z"));
    assert_eq!(usage.period_end, at("2026-03-02T00:00:01Z"));
}

#[test]
fn concurrent_callers_cannot_exceed_the_daily_quota() {
    let mt = Arc::new(
        MultiTenantRegistry::new()
            .with_clock(Arc::new(FixedClock::new(at("2026-03-01T12:00:00Z")))),
    );
    let t = tenant(
        &mt,
        TenantQuotas {
            max_api_calls_per_day: Some(5),
            ..TenantQuotas::default()
        },
    );
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let (mt, t) = (Arc::clone(&mt), t.clone());
            std::thread::spawn(move || {
                (0..5)
                    .filter(|_| mt.with_tenant_registry(&t, |_| ()).is_ok())
                    .count()
            })
        })
        .collect();
    let admitted: usize = handles.into_iter().map(|h| h.join().expect("thread")).sum();
    assert_eq!(admitted, 5);
}

#[test]
fn share_counts_follow_revocation() {
    let mt = MultiTenantRegistry::new();
    let mut owner = TenantMetadata::new(TenantId::new("owner"), "O");
    owner.settings.allow_cross_tenant_sharing = true;
    let (o, r) = (owner.id.clone(), TenantId::new("reader"));
    mt.create_tenant(owner).expect("owner");
    mt.create_tenant(TenantMetadata::new(r.clone(), "R"))
        .expect("reader");
    mt.with_tenant_registry(&o, |reg| reg.register(entry("S1")).map(|_| ()))
        .expect("call")
        .expect("S1");
    mt.share_statute("S1", &o, &r, SharingPermission::Read)
        .expect("share");
    assert_eq!(mt.get_usage_metrics(&o).expect("usage").shared_statutes, 1);
    assert_eq!(mt.get_usage_metrics(&r).expect("usage").received_shares, 1);
    mt.revoke_sharing("S1", &o, &r).expect("revoke");
    assert_eq!(mt.get_usage_metrics(&o).expect("usage").shared_statutes, 0);
    assert_eq!(mt.get_usage_metrics(&r).expect("usage").received_shares, 0);
}

#[test]
fn a_zero_concurrency_quota_refuses_every_call() {
    let mt = MultiTenantRegistry::new();
    let t = tenant(
        &mt,
        TenantQuotas {
            max_concurrent_operations: Some(0),
            ..TenantQuotas::default()
        },
    );
    assert!(mt.with_tenant_registry(&t, |_| ()).is_err());
    assert!(mt.get_tenant_registry(&t).is_err());
}

#[test]
fn the_snapshot_is_a_copy() {
    let mt = MultiTenantRegistry::new();
    let t = tenant(&mt, TenantQuotas::default());
    mt.with_tenant_registry(&t, |r| r.register(entry("S1")).map(|_| ()))
        .expect("call")
        .expect("S1");
    let mut copy = mt.get_tenant_registry(&t).expect("copy");
    assert!(copy.get("S1").is_some());
    copy.register(entry("S2")).expect("in the copy");
    assert_eq!(mt.get_tenant_registry(&t).expect("copy").count(), 1);
}

#[test]
fn public_types_keep_their_auto_traits() {
    fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    check::<MultiTenantRegistry>();
}
