use super::*;
use crate::event_sourcing_v2::SmsGateway;
use chrono::TimeZone;
use legalis_core::clock::FixedClock;
use legalis_net::http::{HttpClient, HttpClientOptions};
use legalis_net::smtp::{Mailbox, SmtpClient};
use legalis_net::test_util::smtp::{MockSmtpServer, SmtpFault};
use legalis_net::test_util::{MockHttpServer, MockResponse};
use legalis_net::webhook::{SIGNATURE_HEADER, WebhookSecret, WebhookSender};
use std::time::Duration;

fn http() -> HttpClient {
    HttpClient::new(
        &HttpClientOptions::new()
            .no_proxy()
            .connect_timeout(Duration::from_secs(2)),
    )
    .expect("client")
}

fn webhooks() -> NotificationDispatcher {
    let secret = WebhookSecret::new(vec![7u8; 32]).expect("secret");
    NotificationDispatcher::new()
        .with_webhooks(WebhookSender::new(http(), secret).expect("sender"))
        .allow_plaintext_webhooks(true)
}

fn note() -> Notification {
    Notification::new(
        "u1",
        NotificationType::TaskAssigned,
        "New task",
        "Review S1",
    )
    .with_related_entity("S1")
}

fn hook(server: &MockHttpServer) -> NotificationChannel {
    NotificationChannel::Webhook {
        url: server.url("/hook"),
    }
}

#[test]
fn a_refused_webhook_is_unsent_until_a_retry_succeeds() {
    let server = MockHttpServer::start().expect("server");
    server
        .on("POST", "/hook")
        .respond_sequence([MockResponse::new(403), MockResponse::ok()]);
    let at = Utc
        .with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
        .single()
        .expect("time");
    let mut manager = NotificationManager::new()
        .with_dispatcher(webhooks())
        .with_clock(Arc::new(FixedClock::new(at)));
    let n = note().with_channel(hook(&server));
    let id = n.notification_id;

    let first = manager.send_with_report(n.clone());
    assert!(first[0].status.is_delivered(), "in-app: {first:?}");
    assert!(matches!(first[1].status, DeliveryStatus::Failed { .. }));
    assert_eq!(manager.unsent().len(), 1);
    // The inbox has it all the same.
    assert_eq!(manager.unread_for_user("u1").len(), 1);

    let second = manager.retry(id).expect("known");
    assert!(second.iter().all(|o| o.status.is_delivered()));
    assert_eq!((second[0].attempts, second[1].attempts), (1, 2));
    assert_eq!(manager.for_user("u1")[0].sent_at, Some(at));
    assert_eq!(manager.deliveries(id), second);

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let body: serde_json::Value = requests[1].json().expect("json");
    assert_eq!(body["notification"]["title"], "New task");
    assert_eq!(body["event_id"], second[1].event_id.as_str());
    let before: serde_json::Value = requests[0].json().expect("json");
    assert_eq!(
        before["event_id"], body["event_id"],
        "the id survives a retry"
    );
    assert!(requests[1].header(SIGNATURE_HEADER).is_some());

    // Nothing is delivered twice, by a retry or by sending it again.
    manager.retry(id);
    manager.send(n);
    assert_eq!(server.requests().len(), 2);
    assert_eq!(manager.for_user("u1").len(), 1);
    assert!(manager.retry(Uuid::new_v4()).is_none());
}

#[test]
fn a_sent_time_claimed_by_the_caller_is_dropped() {
    let mut manager = NotificationManager::new();
    let mut n = note().with_channel(NotificationChannel::Email);
    n.mark_sent();
    manager.send(n);
    assert_eq!(manager.unsent().len(), 1);
}

#[test]
fn what_is_missing_is_named() {
    let mut manager = NotificationManager::new();
    let n = note()
        .with_channel(NotificationChannel::Email)
        .with_channel(NotificationChannel::Sms)
        .with_channel(NotificationChannel::Custom("pager".into()))
        .with_channel(NotificationChannel::Webhook {
            url: "https://hook.invalid/".into(),
        });
    let id = n.notification_id;
    let missing = |outcomes: &[ChannelOutcome]| -> Vec<String> {
        outcomes
            .iter()
            .filter_map(|o| match &o.status {
                DeliveryStatus::NotConfigured { what } => Some(what.clone()),
                _ => None,
            })
            .collect()
    };
    assert_eq!(
        missing(&manager.send_with_report(n)),
        [
            "email address of user 'u1'",
            "phone number of user 'u1'",
            "transport of the custom notification channel 'pager'",
            "notification dispatcher (with_dispatcher)",
        ]
    );
    // With contacts and a dispatcher the transports are what is missing.
    manager.set_contact(
        "u1",
        RecipientContact::new()
            .with_email("u1@example.org")
            .with_phone("+819012345678"),
    );
    let mut manager = manager.with_dispatcher(NotificationDispatcher::new());
    let outcomes = manager.retry(id).expect("known");
    let named = missing(&outcomes);
    assert!(
        named[0].contains("SMTP") && named[1].contains("SMS"),
        "{named:?}"
    );
    assert!(named[3].contains("webhook"), "{named:?}");
}

#[test]
fn email_is_sent_when_the_server_accepts_the_recipient() {
    let server = MockSmtpServer::builder()
        .starttls()
        .fault(SmtpFault::reject_recipient("nobody@example.org"))
        .start()
        .expect("server");
    let client = SmtpClient::builder("localhost", server.port())
        .tls_options(server.tls_options().expect("tls"))
        .build()
        .expect("client");
    let from = Mailbox::new("registry@example.org").expect("from");
    let mut manager = NotificationManager::new()
        .with_dispatcher(NotificationDispatcher::new().with_email(client, from));
    manager.set_contact("u1", RecipientContact::new().with_email("u1@example.org"));
    manager.set_contact(
        "u2",
        RecipientContact::new().with_email("nobody@example.org"),
    );

    manager.send(note().with_channel(NotificationChannel::Email));
    let mut other = note().with_channel(NotificationChannel::Email);
    other.recipient = "u2".into();
    manager.send(other);

    assert!(manager.for_user("u1")[0].is_sent());
    assert!(!manager.for_user("u2")[0].is_sent());
    let mails = server
        .wait_for_messages(1, Duration::from_secs(5))
        .expect("mail");
    assert_eq!(mails[0].rcpt_to(), ["u1@example.org".to_string()]);
    let data = mails[0].data_text();
    assert!(data.contains("New task") && data.contains("Review S1"));
}

#[test]
fn sms_needs_a_message_id() {
    let server = MockHttpServer::start().expect("server");
    server.on("POST", "/sms").respond_sequence([
        MockResponse::json(200, &serde_json::json!({"queued": true})),
        MockResponse::json(200, &serde_json::json!({"id": "m-1"})),
    ]);
    let gateway = SmsGateway::new(http(), server.url("/sms"), "tok", "LEGALIS").expect("gw");
    let mut manager =
        NotificationManager::new().with_dispatcher(NotificationDispatcher::new().with_sms(gateway));
    manager.set_contact("u1", RecipientContact::new().with_phone("+819012345678"));
    let n = note().with_channel(NotificationChannel::Sms);
    let id = n.notification_id;
    let first = manager.send_with_report(n);
    assert!(matches!(
        first[1].status,
        DeliveryStatus::OutcomeUnknown { .. }
    ));
    assert_eq!(manager.unsent().len(), 1);
    manager.retry(id);
    assert!(manager.unsent().is_empty());
    let body: serde_json::Value = server.requests()[0].json().expect("json");
    assert_eq!(body["to"], "+819012345678");
    assert_eq!(body["text"], "New task");
}

struct Pager(bool);

impl CustomNotificationTransport for Pager {
    fn deliver(&self, event_id: &str, n: &Notification) -> ServiceResult<String> {
        if self.0 {
            Ok(format!("paged {} with {event_id}", n.recipient))
        } else {
            Err(ServiceError::Refused("pager is off".into()))
        }
    }
}

#[test]
fn custom_channels_use_their_registered_transport() {
    for on in [true, false] {
        let mut manager =
            NotificationManager::new().with_custom_transport("pager", Arc::new(Pager(on)));
        manager.send(note().with_channel(NotificationChannel::Custom("pager".into())));
        assert_eq!(manager.unsent().is_empty(), on);
    }
}

#[test]
fn rotation_drops_the_outcomes_too() {
    let mut manager = NotificationManager::new();
    manager.max_notifications = 2;
    let first = note();
    let id = first.notification_id;
    manager.send(first);
    manager.send(note());
    manager.send(note());
    assert_eq!(manager.for_user("u1").len(), 2);
    assert!(manager.deliveries(id).is_empty());
    assert_eq!(manager.outcomes.len(), 2);
}

#[test]
fn auto_traits_are_kept() {
    fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    check::<NotificationManager>();
}
