//! Intrusion detection judges each user against that user's own baseline.

use super::*;
use chrono::Duration;
use chrono::TimeZone;

fn day(d: u32, hour: u32, minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 5, d, hour, minute, 0)
        .single()
        .unwrap_or(DateTime::<Utc>::MIN_UTC)
}

fn access(user: &str, at: DateTime<Utc>) -> SecurityEvent {
    SecurityEvent {
        timestamp: at,
        event_type: SecurityEventType::LoginAttempt,
        source_ip: "10.0.0.7".to_string(),
        user_id: Some(user.to_string()),
        resource: "/api/v1/statutes".to_string(),
        details: String::new(),
    }
}

fn record(detector: &IntrusionDetector, event: SecurityEvent) -> AnomalyDetection {
    detector
        .record_event(event)
        .unwrap_or_else(|| panic!("a detection for every event"))
}

#[test]
fn a_night_shift_user_is_judged_by_their_own_hours() {
    let detector = IntrusionDetector::new();
    // Thirty nights of work at 02:00-03:00 UTC.
    for d in 1..=30 {
        record(&detector, access("night", day(d, 2, 10)));
        record(&detector, access("night", day(d, 2, 30)));
        record(&detector, access("night", day(d, 2, 50)));
    }
    let usual = record(&detector, access("night", day(31, 2, 40)));
    assert!(!usual.is_anomaly, "{usual:?}");
    assert!(usual.reason.is_empty(), "{}", usual.reason);
    assert_eq!(
        usual.threat_score,
        SecurityEventType::LoginAttempt.base_threat_score()
    );

    // An hour this user has never been seen in, after 91 events:
    // (0 + 1) / (91 + 24) < 0.01.
    let unusual = record(&detector, access("night", day(31, 14, 0)));
    assert!(unusual.is_anomaly);
    assert!(unusual.reason.contains("14:00"), "{}", unusual.reason);
}

#[test]
fn a_machine_client_with_a_fast_steady_pace_is_not_an_intruder() {
    let detector = IntrusionDetector::new();
    let start = day(2, 10, 0);
    let mut flagged = 0;
    for i in 0..60 {
        let at = start + Duration::milliseconds(200 * i);
        if record(&detector, access("batch-client", at)).is_anomaly {
            flagged += 1;
        }
    }
    assert_eq!(flagged, 0);
}

#[test]
fn a_burst_far_faster_than_the_users_pace_is_flagged() {
    let detector = IntrusionDetector::new();
    let start = day(3, 9, 0);
    // One access every 10 to 14 minutes during the working day.
    let mut at = start;
    for i in 0..30 {
        at += Duration::minutes(10 + (i % 5));
        record(&detector, access("clerk", at));
    }
    let burst = record(&detector, access("clerk", at + Duration::milliseconds(300)));
    assert!(burst.is_anomaly, "{burst:?}");
    assert!(burst.reason.contains("faster"), "{}", burst.reason);
}

#[test]
fn confidence_grows_with_the_baseline() {
    let detector = IntrusionDetector::new();
    let first = record(&detector, access("new", day(4, 9, 0)));
    assert_eq!(first.confidence, 0.0);
    let mut last = first;
    for i in 1..=80 {
        last = record(
            &detector,
            access("new", day(4, 9, 0) + Duration::minutes(i * 5)),
        );
    }
    // n / (n + 20) with n = 80 events learnt before the last one.
    assert!((last.confidence - 80.0 / 100.0).abs() < 1e-12, "{last:?}");
    assert_eq!(detector.baseline_size("new"), 81);
}

#[test]
fn counted_failed_login_bursts_are_certain() {
    let detector = IntrusionDetector::new();
    let mut last = None;
    for i in 0..7 {
        last = Some(record(
            &detector,
            SecurityEvent {
                timestamp: day(5, 1, 0) + Duration::seconds(i * 20),
                event_type: SecurityEventType::FailedLogin,
                source_ip: "203.0.113.9".to_string(),
                user_id: None,
                resource: "/login".to_string(),
                details: String::new(),
            },
        ));
    }
    let last = last.unwrap_or_else(|| panic!("events"));
    assert!(last.is_anomaly);
    assert_eq!(last.confidence, 1.0);
    assert!(last.reason.contains("203.0.113.9"), "{}", last.reason);
}
