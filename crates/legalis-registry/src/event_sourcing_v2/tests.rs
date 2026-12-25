use super::*;
use crate::{ServiceError, ServiceResult};
use legalis_core::clock::FixedClock;
use legalis_core::{Effect, EffectType, Statute};
use legalis_net::http::{HttpClient, HttpClientOptions};
use legalis_net::smtp::{Mailbox, SmtpClient};
use legalis_net::test_util::smtp::{MockSmtpServer, SmtpFault};
use legalis_net::test_util::{MockHttpServer, MockResponse};
use legalis_net::webhook::{SIGNATURE_HEADER, WebhookSecret, WebhookSender};
use proptest::prelude::*;
use std::time::Duration;

fn at(seconds: i64) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp(seconds, 0).unwrap_or(DateTime::<Utc>::MIN_UTC)
}

fn entry(id: &str, title: &str) -> StatuteEntry {
    StatuteEntry::new(
        Statute::new(id, title, Effect::new(EffectType::Grant, "g")),
        "JP",
    )
}

fn json<T: serde::Serialize>(value: &T) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or(serde_json::Value::Null)
}

fn http() -> ServiceResult<HttpClient> {
    Ok(HttpClient::new(
        &HttpClientOptions::new()
            .no_proxy()
            .timeout(Duration::from_secs(10)),
    )?)
}

// --- Replay ---------------------------------------------------------------

/// A registry history: S1 registered at 100, status changed at 200, updated
/// at 300; S2 registered at 400, archived at 500 and registered again
/// (unarchived) at 600.
fn history() -> ServiceResult<(StatuteRegistry, Arc<FixedClock>)> {
    let clock = Arc::new(FixedClock::new(at(100)));
    let mut registry = StatuteRegistry::new().with_clock(clock.clone());
    registry.register(entry("S1", "First").with_tag("t"))?;
    clock.set(at(200));
    registry.set_status("S1", StatuteStatus::Active)?;
    clock.set(at(300));
    registry.update(
        "S1",
        Statute::new("S1", "Second", Effect::new(EffectType::Grant, "g2")),
    )?;
    clock.set(at(400));
    registry.register(entry("S2", "Other"))?;
    clock.set(at(500));
    registry.archive_statute("S2", "superseded".into())?;
    clock.set(at(600));
    registry.unarchive_statute("S2")?;
    Ok((registry, clock))
}

fn replay_at(engine: &EventReplayEngine, seconds: i64) -> ServiceResult<ReplayResult> {
    engine.replay_checked(TimeTravelQuery::new(at(seconds)))
}

#[test]
fn replay_reconstructs_every_point_of_the_history() -> ServiceResult<()> {
    let (registry, _) = history()?;
    let engine = EventReplayEngine::from_registry(&registry);
    let v1 = registry.versions["S1"][&1].clone();
    let v2 = registry.versions["S1"][&2].clone();

    assert!(replay_at(&engine, 99)?.statutes.is_empty());

    let r = replay_at(&engine, 150)?;
    assert_eq!(json(&r.statutes["S1"]), json(&v1));
    assert_eq!(r.events_replayed, 1);

    // The status change, as set_status made it.
    let r = replay_at(&engine, 250)?;
    let mut expected = v1.clone();
    expected.status = StatuteStatus::Active;
    expected.modified_at = at(200);
    expected.update_etag();
    assert_eq!(json(&r.statutes["S1"]), json(&expected));

    let r = replay_at(&engine, 350)?;
    assert_eq!(json(&r.statutes["S1"]), json(&v2));
    assert_eq!(r.statutes["S1"].statute.title, "Second");
    assert_eq!(r.statutes["S1"].status, StatuteStatus::Active);

    assert!(replay_at(&engine, 450)?.statutes.contains_key("S2"));
    assert!(!replay_at(&engine, 550)?.statutes.contains_key("S2"));

    // The end of the history is the registry's current state.
    let r = replay_at(&engine, 10_000)?;
    assert_eq!(r.statutes.len(), registry.statutes.len());
    for (id, current) in &registry.statutes {
        assert_eq!(json(&r.statutes[id]), json(current), "{id}");
    }
    Ok(())
}

#[test]
fn replay_without_content_is_refused_naming_the_statute() -> ServiceResult<()> {
    let (registry, _) = history()?;
    let store = Arc::new(Mutex::new(registry.event_store.clone()));
    let bare = EventReplayEngine::new(store.clone());
    let err = replay_at(&bare, 10_000)
        .err()
        .ok_or(ServiceError::invalid("must fail"))?;
    assert!(matches!(err, ServiceError::Refused(_)));
    assert!(err.to_string().contains("'S1'"), "{err}");

    // A snapshot store missing version 2 fails at the update.
    let mut partial = StatuteSnapshots::new();
    partial.insert(registry.versions["S1"][&1].clone());
    let engine = EventReplayEngine::with_snapshots(store.clone(), partial);
    assert!(replay_at(&engine, 250).is_ok());
    let err = replay_at(&engine, 350)
        .err()
        .ok_or(ServiceError::invalid("must fail"))?;
    assert!(err.to_string().contains("version 2"), "{err}");

    // A snapshot of another registration does not stand in.
    let mut foreign = StatuteSnapshots::new();
    foreign.insert(entry("S1", "Impostor"));
    engine.set_snapshots(foreign);
    assert!(replay_at(&engine, 150).is_err());
    Ok(())
}

#[test]
fn replay_filters_by_statute_and_event_type() -> ServiceResult<()> {
    let (registry, _) = history()?;
    let engine = EventReplayEngine::from_registry(&registry);
    let only_s2 = engine.replay_checked(TimeTravelQuery::new(at(450)).for_statute("S2".into()))?;
    assert_eq!(only_s2.statutes.len(), 1);
    assert_eq!(only_s2.events_replayed, 1);

    let registrations = engine.replay_checked(
        TimeTravelQuery::new(at(350)).with_event_types(vec!["StatuteRegistered".into()]),
    )?;
    assert_eq!(registrations.events_replayed, 1);
    assert_eq!(registrations.statutes["S1"].statute.title, "First");
    assert_eq!(registrations.statutes["S1"].status, StatuteStatus::Draft);

    // Status changes alone: nothing is registered, the events are skipped.
    let statuses = engine.replay_checked(
        TimeTravelQuery::new(at(350)).with_event_types(vec!["StatusChanged".into()]),
    )?;
    assert!(statuses.statutes.is_empty());
    assert_eq!(statuses.events_replayed, 0);
    Ok(())
}

#[test]
fn field_events_are_applied_as_the_registry_would() -> ServiceResult<()> {
    let base = entry("S1", "T");
    let mut snapshots = StatuteSnapshots::new();
    snapshots.insert(base.clone());
    let store = Arc::new(Mutex::new(EventStore::new()));
    {
        let mut s = crate::sync_util::lock(&store);
        s.record(RegistryEvent::StatuteRegistered {
            registry_id: base.registry_id,
            statute_id: "S1".into(),
            jurisdiction: "JP".into(),
            timestamp: at(1),
        });
        for event in [
            RegistryEvent::TagAdded {
                statute_id: "S1".into(),
                tag: "a".into(),
                timestamp: at(2),
            },
            RegistryEvent::ReferenceAdded {
                statute_id: "S1".into(),
                referenced_id: "S9".into(),
                timestamp: at(3),
            },
            RegistryEvent::MetadataUpdated {
                statute_id: "S1".into(),
                key: "k".into(),
                old_value: None,
                new_value: Some("v".into()),
                timestamp: at(4),
            },
            RegistryEvent::TagRemoved {
                statute_id: "S1".into(),
                tag: "a".into(),
                timestamp: at(5),
            },
        ] {
            s.record(event);
        }
    }
    let engine = EventReplayEngine::with_snapshots(store, snapshots);
    let r = replay_at(&engine, 10)?;
    let s1 = &r.statutes["S1"];
    assert!(s1.tags.is_empty());
    assert_eq!(s1.references, vec!["S9"]);
    assert_eq!(s1.metadata.get("k").map(String::as_str), Some("v"));
    assert_eq!(s1.modified_at, at(5));
    let mut expected = s1.clone();
    expected.update_etag();
    assert_eq!(expected.etag, s1.etag);
    assert_eq!(r.events_replayed, 5);

    // An event about a statute that is not registered is refused.
    let lonely = Arc::new(Mutex::new(EventStore::new()));
    crate::sync_util::lock(&lonely).record(RegistryEvent::TagAdded {
        statute_id: "S7".into(),
        tag: "x".into(),
        timestamp: at(1),
    });
    let engine = EventReplayEngine::new(lonely);
    assert!(replay_at(&engine, 10).is_err());
    Ok(())
}

// --- Notifications ----------------------------------------------------------

fn event() -> RegistryEvent {
    RegistryEvent::StatusChanged {
        statute_id: "S1".into(),
        old_status: StatuteStatus::Draft,
        new_status: StatuteStatus::Active,
        timestamp: at(1_700_000_000),
    }
}

fn manager_with(
    channel: NotificationChannel,
    dispatcher: NotificationDispatcher,
) -> NotificationManager {
    let manager = NotificationManager::new().with_dispatcher(dispatcher);
    manager.add_rule(NotificationRule::new("status".into(), "Status".into()).add_channel(channel));
    manager
}

#[test]
fn unconfigured_channels_send_nothing_and_count_nothing() {
    for channel in [
        NotificationChannel::Webhook("https://example.invalid/hook".into()),
        NotificationChannel::Email("a@example.org".into()),
        NotificationChannel::Sms("+819012345678".into()),
    ] {
        let manager = manager_with(channel, NotificationDispatcher::new());
        let report = manager.process_event_with_report(&event());
        assert_eq!(report.delivered(), 0);
        assert!(matches!(
            report.deliveries[0].status,
            DeliveryStatus::NotConfigured { .. }
        ));
        assert_eq!(manager.process_event(&event()), 0);
    }
}

#[test]
fn webhooks_are_signed_and_count_only_when_acknowledged() -> ServiceResult<()> {
    let server = MockHttpServer::start()?;
    server.on("POST", "/hook").respond(MockResponse::ok());
    server.on("POST", "/refuse").respond(MockResponse::new(403));
    let sender = WebhookSender::new(http()?, WebhookSecret::new(vec![7u8; 32])?)?;
    let dispatcher = || -> ServiceResult<NotificationDispatcher> {
        Ok(NotificationDispatcher::new()
            .with_webhooks(WebhookSender::new(
                http()?,
                WebhookSecret::new(vec![7u8; 32])?,
            )?)
            .allow_plaintext_webhooks(true))
    };
    let manager = manager_with(
        NotificationChannel::Webhook(server.url("/hook")),
        dispatcher()?,
    );
    let report = manager.process_event_with_report(&event());
    assert_eq!(report.delivered(), 1, "{report:?}");
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].header(SIGNATURE_HEADER).is_some());
    let body: serde_json::Value = requests[0].json()?;
    assert_eq!(body["rule"], "status");
    assert_eq!(body["event_id"], report.deliveries[0].event_id.as_str());
    assert_eq!(body["event"]["StatusChanged"]["statute_id"], "S1");

    // The id is stable across retries of the same notification.
    let again = manager.process_event_with_report(&event());
    assert_eq!(again.deliveries[0].event_id, report.deliveries[0].event_id);

    let refusing = manager_with(
        NotificationChannel::Webhook(server.url("/refuse")),
        dispatcher()?,
    );
    let report = refusing.process_event_with_report(&event());
    assert_eq!(report.delivered(), 0);
    assert!(matches!(
        report.deliveries[0].status,
        DeliveryStatus::Failed { .. }
    ));

    // Plain http is refused unless allowed.
    let strict = manager_with(
        NotificationChannel::Webhook(server.url("/hook")),
        NotificationDispatcher::new().with_webhooks(sender),
    );
    let before = server.requests().len();
    assert_eq!(strict.process_event(&event()), 0);
    assert_eq!(server.requests().len(), before);
    Ok(())
}

#[test]
fn sms_goes_through_the_gateway_contract() -> ServiceResult<()> {
    let server = MockHttpServer::start()?;
    server.on("POST", "/messages").respond_sequence([
        MockResponse::json(200, &serde_json::json!({"id": "m-1"})),
        MockResponse::json(200, &serde_json::json!({"queued": true})),
    ]);
    let gateway = SmsGateway::new(http()?, server.url("/messages"), "tok", "LEGALIS")?;
    let manager = manager_with(
        NotificationChannel::Sms("+819012345678".into()),
        NotificationDispatcher::new().with_sms(gateway.clone()),
    );
    let report = manager.process_event_with_report(&event());
    assert_eq!(report.delivered(), 1, "{report:?}");
    let requests = server.requests();
    assert_eq!(requests[0].header("authorization"), Some("Bearer tok"));
    let body: serde_json::Value = requests[0].json()?;
    assert_eq!(body["to"], "+819012345678");
    assert_eq!(body["from"], "LEGALIS");
    assert!(
        body["text"]
            .as_str()
            .is_some_and(|t| t.contains("StatusChanged"))
    );

    // An answer without a message id is no acknowledgement.
    let report = manager.process_event_with_report(&event());
    assert!(matches!(
        report.deliveries[0].status,
        DeliveryStatus::OutcomeUnknown { .. }
    ));

    // A number that is not E.164 is refused before sending.
    let before = server.requests().len();
    let bad = manager_with(
        NotificationChannel::Sms("090-1234-5678".into()),
        NotificationDispatcher::new().with_sms(gateway),
    );
    assert_eq!(bad.process_event(&event()), 0);
    assert_eq!(server.requests().len(), before);

    assert!(SmsGateway::new(http()?, "http://example.org/x", "t", "s").is_err());
    assert!(
        SmsGateway::new(http()?, server.url("/messages"), "", "s")
            .is_err_and(|e| e.is_not_configured())
    );
    let debug = format!(
        "{:?}",
        SmsGateway::new(http()?, server.url("/m"), "secret-token", "s")?
    );
    assert!(!debug.contains("secret-token"));
    Ok(())
}

#[test]
fn email_counts_only_accepted_recipients() -> ServiceResult<()> {
    let server = MockSmtpServer::builder()
        .starttls()
        .fault(SmtpFault::reject_recipient("nobody@example.org"))
        .start()?;
    let tls = server
        .tls_options()
        .ok_or(ServiceError::invalid("mock SMTP without TLS"))?;
    let client = SmtpClient::builder("localhost", server.port())
        .tls_options(tls)
        .build()?;
    let from = Mailbox::new("registry@example.org")?;
    let dispatcher = NotificationDispatcher::new().with_email(client, from);
    let manager = NotificationManager::new().with_dispatcher(dispatcher);
    manager.add_rule(
        NotificationRule::new("status".into(), "*".into())
            .add_channel(NotificationChannel::Email("counsel@example.org".into()))
            .add_channel(NotificationChannel::Email("nobody@example.org".into())),
    );
    let report = manager.process_event_with_report(&event());
    assert!(report.deliveries[0].status.is_delivered(), "{report:?}");
    assert!(!report.deliveries[1].status.is_delivered());
    assert_eq!(report.delivered(), 1);
    let mails = server.wait_for_messages(1, Duration::from_secs(5))?;
    assert_eq!(mails[0].rcpt_to(), ["counsel@example.org".to_string()]);
    assert!(mails[0].tls());
    assert!(mails[0].data_text().contains("StatusChanged"));
    Ok(())
}

#[test]
fn in_app_inbox_is_bounded_and_deduplicated() {
    let clock = Arc::new(FixedClock::new(at(42)));
    let dispatcher = NotificationDispatcher::new().with_clock(clock);
    let manager = manager_with(NotificationChannel::InApp("alice".into()), dispatcher);
    for i in 0..(MAX_INBOX_PER_RECIPIENT + 5) {
        let e = RegistryEvent::StatusChanged {
            statute_id: format!("S{i}"),
            old_status: StatuteStatus::Draft,
            new_status: StatuteStatus::Active,
            timestamp: at(1),
        };
        assert_eq!(manager.process_event(&e), 1);
    }
    let inbox = manager.dispatcher().inbox("alice");
    assert_eq!(inbox.len(), MAX_INBOX_PER_RECIPIENT);
    assert_eq!(inbox[0].delivered_at, at(42));
    assert_eq!(event_statute_id(&inbox[0].event), "S5");
}

// --- Archive ----------------------------------------------------------------

fn archiver(dir: &std::path::Path, compression: bool, now: i64) -> EventArchiver {
    EventArchiver::new(ColdStorageConfig {
        archive_after: chrono::Duration::seconds(100),
        compression,
        archive_path: dir.to_string_lossy().into_owned(),
    })
    .with_clock(Arc::new(FixedClock::new(at(now))))
}

fn store_with(times: &[i64]) -> EventStore {
    let mut store = EventStore::new();
    for (i, t) in times.iter().enumerate() {
        store.record(RegistryEvent::TagAdded {
            statute_id: format!("S{i}"),
            tag: "t".into(),
            timestamp: at(*t),
        });
    }
    store
}

#[test]
fn an_archive_age_beyond_the_calendar_archives_nothing() -> ServiceResult<()> {
    let dir = tempfile::tempdir().map_err(|e| ServiceError::Persistence(e.to_string()))?;
    let mut store = store_with(&[10, 20]);
    let archiver = EventArchiver::new(ColdStorageConfig {
        archive_after: chrono::Duration::MAX,
        compression: false,
        archive_path: dir.path().to_string_lossy().into_owned(),
    })
    .with_clock(Arc::new(FixedClock::new(at(1000))));
    assert_eq!(archiver.try_archive_old_events(&mut store)?, 0);
    assert_eq!(store.count(), 2);
    Ok(())
}

#[test]
fn archives_survive_a_new_archiver_and_restore() -> ServiceResult<()> {
    for compression in [true, false] {
        let dir = tempfile::tempdir().map_err(|e| ServiceError::Persistence(e.to_string()))?;
        let mut store = store_with(&[10, 20, 950]);
        let first = archiver(dir.path(), compression, 1000);
        assert_eq!(first.try_archive_old_events(&mut store)?, 2);
        assert_eq!(store.count(), 1);
        let files: Vec<_> = std::fs::read_dir(dir.path())
            .map_err(|e| ServiceError::Persistence(e.to_string()))?
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(files.len(), 1, "{files:?}");
        assert!(files[0].ends_with(".lgea"));
        let bytes = std::fs::read(dir.path().join(&files[0]))
            .map_err(|e| ServiceError::Persistence(e.to_string()))?;
        assert_eq!(&bytes[..4], b"LGEA");
        assert_eq!(bytes[38..40] == [0x1f, 0x8b], compression);

        let second = archiver(dir.path(), compression, 2000);
        let batches = second.try_get_archived_events()?;
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].events.len(), 2);
        assert_eq!(batches[0].archived_at, at(1000));
        assert_eq!(batches[0].compressed, compression);
        let mut fresh = EventStore::new();
        assert_eq!(second.try_restore_batch(batches[0].id, &mut fresh)?, 2);
        assert_eq!(fresh.count(), 2);
        assert!(second.try_restore_batch(Uuid::nil(), &mut fresh).is_err());
    }
    Ok(())
}

#[test]
fn altered_or_misnamed_archives_are_rejected() -> ServiceResult<()> {
    let io = |e: std::io::Error| ServiceError::Persistence(e.to_string());
    let dir = tempfile::tempdir().map_err(io)?;
    let a = archiver(dir.path(), true, 1000);
    a.try_archive_old_events(&mut store_with(&[1]))?;
    let id = a.try_get_archived_events()?[0].id;
    let path = archive::file_path(dir.path(), id);
    let mut bytes = std::fs::read(&path).map_err(io)?;
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(&path, &bytes).map_err(io)?;
    assert!(matches!(
        a.try_get_archived_events(),
        Err(ServiceError::Integrity(_))
    ));
    assert!(a.get_archived_events().is_empty());
    let mut store = EventStore::new();
    assert!(a.try_restore_batch(id, &mut store).is_err());
    assert_eq!(store.count(), 0);

    // A valid file under another batch's name.
    bytes[last] ^= 1;
    let other = Uuid::from_u128(7);
    std::fs::write(archive::file_path(dir.path(), other), &bytes).map_err(io)?;
    assert!(a.try_restore_batch(other, &mut store).is_err());
    // Names that are not canonical uuids are not archives.
    assert_eq!(archive::id_of(&format!("{}.lgea", id.simple())), None);
    assert_eq!(
        archive::id_of(&format!("{}.lgea", id.hyphenated())),
        Some(id)
    );
    Ok(())
}

#[test]
fn a_failed_write_keeps_the_events() -> ServiceResult<()> {
    let io = |e: std::io::Error| ServiceError::Persistence(e.to_string());
    let dir = tempfile::tempdir().map_err(io)?;
    let blocker = dir.path().join("file");
    std::fs::write(&blocker, b"x").map_err(io)?;
    let a = archiver(&blocker, true, 1000);
    let mut store = store_with(&[1, 2]);
    assert!(matches!(
        a.try_archive_old_events(&mut store),
        Err(ServiceError::Persistence(_))
    ));
    assert_eq!(store.count(), 2);
    let unconfigured = archiver(std::path::Path::new(""), true, 1000);
    assert!(
        unconfigured
            .try_archive_old_events(&mut store)
            .is_err_and(|e| e.is_not_configured())
    );
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn any_single_byte_change_is_rejected(
        compression in any::<bool>(),
        position in any::<prop::sample::Index>(),
        flip in 1u8..=255,
    ) {
        let batch = ArchivedEventBatch {
            id: Uuid::from_u128(42),
            events: store_with(&[1, 2, 3]).all_events().into_iter().cloned().collect(),
            archived_at: at(5),
            compressed: compression,
        };
        let bytes = archive::encode(&batch).map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert!(archive::decode(&bytes, batch.id).is_ok());
        let mut mutated = bytes.clone();
        let i = position.index(mutated.len());
        mutated[i] ^= flip;
        prop_assert!(archive::decode(&mutated, batch.id).is_err());
        let cut = position.index(bytes.len());
        prop_assert!(archive::decode(&bytes[..cut], batch.id).is_err());
    }
}

#[test]
fn public_types_keep_their_auto_traits() {
    fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    check::<EventReplayEngine>();
    check::<NotificationManager>();
    check::<EventArchiver>();
    check::<StatuteSnapshots>();
}
