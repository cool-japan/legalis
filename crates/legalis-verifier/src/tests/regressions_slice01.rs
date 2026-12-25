//! Regression tests for the 0.1.6 pretences replaced in wave 3b-1 (slice 1):
//! timed reachability, circular-reference proofs, compliance games and
//! notification delivery. The formal-methods generators are tested in
//! `formal_methods::tests`.

use crate::error::VerifierError;
use crate::game_theory::{
    BENEFIT_TO_OTHERS, COMPLIANCE_COST, FULL_COMPLIANCE, NON_COMPLIANCE, PENALTY,
    mixed_equilibria_2x2, try_detect_nash_equilibria, try_predict_game_outcomes,
};
use crate::notifications::{DeliveryStatus, NotificationCallback, NotificationDispatcher};
use crate::{
    Clock, ClockConstraint, GameOutcome, GameTheoreticModel, NotificationChannel,
    NotificationConfig, NotificationMessage, NotificationType, Stakeholder, TimedAutomaton,
    TimedLocation, TimedTransition, VerificationError, detect_nash_equilibria,
    try_generate_circular_reference_proof, try_verify_timed_reachability,
};
use chrono::TimeZone;
use legalis_core::clock::FixedClock;
use legalis_core::money::Ratio;
use legalis_core::{Condition, Effect, EffectType, Statute};
use std::sync::{Arc, Mutex};

// ---------------------------------------------------------------------
// Timed reachability: dense time, zones.

fn guarded(guard: ClockConstraint, reset: bool) -> TimedAutomaton {
    let x = Clock::new("x");
    let mut automaton = TimedAutomaton::new("l0");
    automaton.add_clock(x.clone());
    automaton.add_location(TimedLocation::new("l0"));
    automaton.add_location(TimedLocation::new("l1"));
    automaton.add_location(TimedLocation::new("l2").accepting());
    let mut first = TimedTransition::new("l0", "l1", "a").with_guard(guard);
    if reset {
        first = first.with_reset(x.clone());
    }
    automaton.add_transition(first);
    automaton.add_transition(
        TimedTransition::new("l1", "l2", "b").with_guard(ClockConstraint::GreaterOrEqual(x, 3)),
    );
    automaton
}

#[test]
fn timed_reachability_respects_the_time_bound() {
    let x = Clock::new("x");
    // l0 -(x >= 5)-> l1 -(x >= 3)-> l2: reachable at time 5.
    let a = guarded(ClockConstraint::GreaterOrEqual(x.clone(), 5), false);
    assert!(matches!(try_verify_timed_reachability(&a, 5), Ok(true)));
    assert!(matches!(try_verify_timed_reachability(&a, 4), Ok(false)));
    // With a reset on the first edge, the second needs 3 more: time 8.
    let b = guarded(ClockConstraint::GreaterOrEqual(x.clone(), 5), true);
    assert!(matches!(try_verify_timed_reachability(&b, 8), Ok(true)));
    assert!(matches!(try_verify_timed_reachability(&b, 7), Ok(false)));
    // A strict guard x > 5 is reachable at any bound above 5 in dense time,
    // but not at 5.
    let c = guarded(ClockConstraint::Greater(x, 5), false);
    assert!(matches!(try_verify_timed_reachability(&c, 5), Ok(false)));
    assert!(matches!(try_verify_timed_reachability(&c, 6), Ok(true)));
}

#[test]
fn timed_reachability_honours_invariants_and_rejects_huge_bounds() {
    let x = Clock::new("x");
    let mut automaton = TimedAutomaton::new("l0");
    automaton.add_clock(x.clone());
    automaton.add_location(
        TimedLocation::new("l0").with_invariant(ClockConstraint::LessOrEqual(x.clone(), 2)),
    );
    automaton.add_location(TimedLocation::new("l1").accepting());
    automaton.add_transition(
        TimedTransition::new("l0", "l1", "late").with_guard(ClockConstraint::GreaterOrEqual(x, 3)),
    );
    assert!(matches!(
        try_verify_timed_reachability(&automaton, 1000),
        Ok(false)
    ));
    let huge = try_verify_timed_reachability(&automaton, u64::MAX);
    assert!(
        matches!(huge, Err(VerificationError::LogicalContradiction { .. })),
        "{huge:?}"
    );
    // The deprecated entry point answers false instead of an error.
    #[allow(deprecated)]
    let old = crate::verify_timed_reachability(&automaton, u64::MAX);
    assert!(!old);
}

// ---------------------------------------------------------------------
// Circular-reference proofs.

fn refers(id: &str, target: Option<&str>) -> Statute {
    let statute = Statute::new(id, id, Effect::new(EffectType::Grant, "g"));
    match target {
        Some(t) => statute.with_precondition(Condition::Custom {
            description: format!("statute:{t}"),
        }),
        None => statute,
    }
}

fn clock() -> FixedClock {
    FixedClock::new(
        chrono::Utc
            .with_ymd_and_hms(2026, 1, 2, 3, 4, 5)
            .single()
            .unwrap_or_default(),
    )
}

#[test]
fn circular_proof_checks_every_edge() -> Result<(), VerifierError> {
    let statutes = vec![
        refers("A", Some("B")),
        refers("B", Some("A")),
        refers("C", None),
    ];
    let ids = |v: &[&str]| v.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
    let proof = try_generate_circular_reference_proof(&statutes, &ids(&["A", "B", "A"]), &clock())?;
    assert!(proof.is_complete);
    assert_eq!(proof.statute_id, "A");
    assert!(proof.generated_at.starts_with("2026-01-02T03:04:05"));
    assert!(proof.steps.iter().any(|s| s.formula == "A → B"));
    assert!(proof.steps.iter().any(|s| s.formula == "B → A"));
    // A fabricated cycle: C references nothing.
    let fake = try_generate_circular_reference_proof(&statutes, &ids(&["A", "C"]), &clock());
    assert!(
        matches!(fake, Err(VerifierError::InvalidInput { .. })),
        "{fake:?}"
    );
    // Missing statute, empty cycle, repeated id.
    assert!(try_generate_circular_reference_proof(&statutes, &ids(&["A", "Z"]), &clock()).is_err());
    assert!(try_generate_circular_reference_proof(&statutes, &[], &clock()).is_err());
    assert!(
        try_generate_circular_reference_proof(&statutes, &ids(&["A", "B", "A", "B"]), &clock())
            .is_err()
    );
    // A one-element cycle that is not a self-reference no longer panics.
    assert!(try_generate_circular_reference_proof(&statutes, &ids(&["A"]), &clock()).is_err());
    // A real self-reference is a cycle of one.
    let selfish = vec![refers("S", Some("S"))];
    assert!(try_generate_circular_reference_proof(&selfish, &ids(&["S"]), &clock())?.is_complete);
    #[allow(deprecated)]
    let old = crate::generate_circular_reference_proof(&statutes, &ids(&["A", "C"]));
    assert!(!old.is_complete);
    Ok(())
}

// ---------------------------------------------------------------------
// Compliance games.

fn costly_public_good(id: &str) -> Statute {
    Statute::new(
        id,
        id,
        Effect::new(EffectType::Obligation, "contribute")
            .with_parameter(COMPLIANCE_COST, "5")
            .with_parameter(PENALTY, "1")
            .with_parameter(BENEFIT_TO_OTHERS, "8"),
    )
}

fn two_players(statute: &str) -> Vec<Stakeholder> {
    vec![
        Stakeholder::new("S1", "Alice").affected_by_statute(statute),
        Stakeholder::new("S2", "Bob").affected_by_statute(statute),
    ]
}

#[test]
fn prisoners_dilemma_has_only_mutual_non_compliance() -> Result<(), VerifierError> {
    let model = try_predict_game_outcomes(&two_players("pg"), &[costly_public_good("pg")])?;
    assert_eq!(model.outcomes.len(), 4);
    let equilibria = try_detect_nash_equilibria(&model)?;
    assert_eq!(equilibria.len(), 1);
    assert_eq!(
        equilibria[0].strategies,
        vec![NON_COMPLIANCE, NON_COMPLIANCE]
    );
    // Both comply: 8 - 5 = 3 each, better than the equilibrium (-1 each).
    let both = model
        .outcomes
        .iter()
        .find(|o| o.strategies == vec![FULL_COMPLIANCE, FULL_COMPLIANCE]);
    assert_eq!(both.map(|o| o.payoffs.clone()), Some(vec![3, 3]));
    assert_eq!(equilibria[0].payoffs, vec![-1, -1]);
    assert!(
        model.outcomes.iter().all(
            |o| o.is_nash_equilibrium == (o.strategies == vec![NON_COMPLIANCE, NON_COMPLIANCE])
        )
    );
    Ok(())
}

#[test]
fn games_without_payoffs_are_refused() {
    let statutes = vec![Statute::new("x", "x", Effect::new(EffectType::Grant, "g"))];
    assert!(try_predict_game_outcomes(&two_players("x"), &statutes).is_err());
    assert!(try_predict_game_outcomes(&two_players("missing"), &statutes).is_err());
    let bad = vec![Statute::new(
        "x",
        "x",
        Effect::new(EffectType::Grant, "g").with_parameter(COMPLIANCE_COST, "a lot"),
    )];
    assert!(try_predict_game_outcomes(&two_players("x"), &bad).is_err());
    #[allow(deprecated)]
    let old = crate::predict_game_outcomes(&two_players("x"), &statutes);
    assert!(old.outcomes.is_empty());
}

fn table(rows: [(&str, &str, i32, i32); 4]) -> GameTheoreticModel {
    let mut model = GameTheoreticModel::new(vec!["P1".to_string(), "P2".to_string()]);
    for (s1, s2, a, b) in rows {
        model.add_outcome(GameOutcome {
            strategies: vec![s1.to_string(), s2.to_string()],
            payoffs: vec![a, b],
            is_nash_equilibrium: false,
            description: String::new(),
        });
    }
    model
}

fn ratio(n: i128, d: i128) -> Result<Ratio, VerifierError> {
    Ratio::new(n, d).map_err(|e| VerifierError::invalid_input(e.to_string()))
}

#[test]
fn battle_of_the_sexes_has_two_pure_and_one_mixed_equilibrium() -> Result<(), VerifierError> {
    let model = table([
        ("Opera", "Opera", 2, 1),
        ("Opera", "Football", 0, 0),
        ("Football", "Opera", 0, 0),
        ("Football", "Football", 1, 2),
    ]);
    assert_eq!(try_detect_nash_equilibria(&model)?.len(), 2);
    let all = mixed_equilibria_2x2(&model)?;
    assert_eq!(all.len(), 3);
    let mixed: Vec<_> = all.iter().filter(|e| !e.is_pure()).collect();
    assert_eq!(mixed.len(), 1);
    assert_eq!(mixed[0].probabilities[0], vec![ratio(2, 3)?, ratio(1, 3)?]);
    assert_eq!(mixed[0].probabilities[1], vec![ratio(1, 3)?, ratio(2, 3)?]);
    assert_eq!(mixed[0].expected_payoffs, vec![ratio(2, 3)?, ratio(2, 3)?]);
    Ok(())
}

#[test]
fn matching_pennies_has_only_the_half_half_equilibrium() -> Result<(), VerifierError> {
    let model = table([
        ("H", "H", 1, -1),
        ("H", "T", -1, 1),
        ("T", "H", -1, 1),
        ("T", "T", 1, -1),
    ]);
    assert!(try_detect_nash_equilibria(&model)?.is_empty());
    let all = mixed_equilibria_2x2(&model)?;
    assert_eq!(all.len(), 1);
    let half = ratio(1, 2)?;
    assert_eq!(
        all[0].probabilities,
        vec![vec![half, half], vec![half, half]]
    );
    Ok(())
}

#[test]
fn nash_flags_are_computed_not_trusted() {
    let mut model = GameTheoreticModel::new(vec!["S1".to_string(), "S2".to_string()]);
    model.add_outcome(GameOutcome {
        strategies: vec!["Comply".to_string(), "Comply".to_string()],
        payoffs: vec![5, 5],
        is_nash_equilibrium: true,
        description: "claims to be an equilibrium".to_string(),
    });
    model.add_outcome(GameOutcome {
        strategies: vec!["Comply".to_string(), "Defect".to_string()],
        payoffs: vec![2, 7],
        is_nash_equilibrium: false,
        description: "S2 gains by defecting".to_string(),
    });
    let equilibria = detect_nash_equilibria(&model);
    assert_eq!(equilibria.len(), 1);
    assert_eq!(equilibria[0].payoffs, vec![2, 7]);
    // A table missing a needed deviation is refused by the checked entry:
    // whether (Defect, Defect) is an equilibrium depends on the absent
    // (Defect, Comply); the deprecated entry leaves it out.
    let mut partial = model.clone();
    partial.add_outcome(GameOutcome {
        strategies: vec!["Defect".to_string(), "Defect".to_string()],
        payoffs: vec![3, 0],
        is_nash_equilibrium: false,
        description: String::new(),
    });
    assert!(try_detect_nash_equilibria(&partial).is_err());
    assert!(detect_nash_equilibria(&partial).is_empty());
}

// ---------------------------------------------------------------------
// Notifications.

fn runtime() -> Result<tokio::runtime::Runtime, VerifierError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(VerifierError::from)
}

#[test]
fn deprecated_send_notification_never_claims_delivery() {
    let config = NotificationConfig::new().with_webhook("https://example.com");
    let message = NotificationMessage::new(NotificationType::Error, "Test", "Message");
    #[allow(deprecated)]
    let sent = crate::send_notification(&config, &message);
    assert!(!sent);
}

#[test]
fn callbacks_are_delivered_and_unregistered_ones_refused() -> Result<(), VerifierError> {
    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let callback: NotificationCallback = Arc::new(move |m: &NotificationMessage| {
        sink.lock()
            .map_err(|e| e.to_string())?
            .push(m.title.clone());
        Ok(())
    });
    let failing: NotificationCallback = Arc::new(|_: &NotificationMessage| Err("full".to_string()));
    let dispatcher = NotificationDispatcher::new()
        .register_callback("audit", callback)
        .register_callback("broken", failing);
    let mut config = NotificationConfig::new();
    for name in ["audit", "broken", "nobody"] {
        config.channels.push(NotificationChannel::Callback {
            name: name.to_string(),
        });
    }
    let message = NotificationMessage::new(NotificationType::Error, "Failed", "3 errors");
    let report = runtime()?.block_on(dispatcher.dispatch(&config, &message));
    assert!(report.triggered);
    assert!(!report.all_delivered());
    assert!(matches!(
        report.outcomes[0].status,
        DeliveryStatus::Delivered { .. }
    ));
    assert!(matches!(
        &report.outcomes[1].status,
        DeliveryStatus::Failed {
            error: VerifierError::Network {
                outcome_unknown: false,
                ..
            }
        }
    ));
    assert!(matches!(
        &report.outcomes[2].status,
        DeliveryStatus::Failed {
            error: VerifierError::NotConfigured { .. }
        }
    ));
    assert_eq!(
        seen.lock()
            .map_err(|e| VerifierError::invalid_input(e.to_string()))?
            .as_slice(),
        ["Failed".to_string()]
    );
    // Not a trigger: nothing is sent.
    let info = NotificationMessage::new(NotificationType::Success, "Done", "fyi");
    let report = runtime()?.block_on(dispatcher.dispatch(&config, &info));
    assert!(!report.triggered && report.outcomes.is_empty());
    Ok(())
}

#[cfg(not(feature = "notifications"))]
#[test]
fn transports_without_the_feature_are_unsupported() -> Result<(), VerifierError> {
    let config = NotificationConfig::new()
        .with_webhook("http://127.0.0.1:9/hook")
        .with_email(vec!["ops@example.org".to_string()], "Failed");
    let message = NotificationMessage::new(NotificationType::Error, "Failed", "x");
    let report = runtime()?.block_on(NotificationDispatcher::new().dispatch(&config, &message));
    assert_eq!(report.outcomes.len(), 2);
    for outcome in &report.outcomes {
        assert!(matches!(
            &outcome.status,
            DeliveryStatus::Failed {
                error: VerifierError::Unsupported { .. }
            }
        ));
    }
    Ok(())
}

#[cfg(feature = "notifications")]
mod transport {
    use super::*;
    use legalis_net::http::HttpClient;
    use legalis_net::smtp::{Mailbox, SmtpClient, SmtpTimeouts};
    use legalis_net::test_util::smtp::MockSmtpServer;
    use legalis_net::test_util::{MockHttpServer, MockResponse};
    use legalis_net::webhook::{EVENT_ID_HEADER, SIGNATURE_HEADER, WebhookSecret, verify};
    use std::collections::HashMap;
    use std::time::{Duration, SystemTime};

    fn net(e: legalis_net::NetError) -> VerifierError {
        VerifierError::invalid_input(e.to_string())
    }

    fn secret() -> Result<WebhookSecret, VerifierError> {
        WebhookSecret::new(b"0123456789abcdef-slice01".to_vec()).map_err(net)
    }

    #[test]
    fn webhooks_are_signed_and_acknowledged() -> Result<(), VerifierError> {
        let server = MockHttpServer::start().map_err(net)?;
        server.on("POST", "/hook").respond(MockResponse::ok());
        // A 4xx is a refusal (known not delivered); a 5xx is retried and, when
        // the retries run out, of unknown outcome (the receiver may have
        // acted before failing).
        server.on("POST", "/refuse").respond(MockResponse::new(422));
        server.on("POST", "/broken").respond(MockResponse::new(500));
        let client = HttpClient::new(&server.client_options()).map_err(net)?;
        let dispatcher = NotificationDispatcher::new().with_webhooks(&client, secret()?)?;
        let mut headers = HashMap::new();
        headers.insert("X-Team".to_string(), "compliance".to_string());
        let mut config = NotificationConfig::new();
        config.channels.push(NotificationChannel::Webhook {
            url: server.url("/hook"),
            headers,
        });
        config.channels.push(NotificationChannel::Webhook {
            url: server.url("/refuse"),
            headers: HashMap::new(),
        });
        config.channels.push(NotificationChannel::Webhook {
            url: server.url("/broken"),
            headers: HashMap::new(),
        });
        let mut forged = HashMap::new();
        forged.insert("Legalis-Signature".to_string(), "t=1,v1=00".to_string());
        config.channels.push(NotificationChannel::Webhook {
            url: server.url("/hook"),
            headers: forged,
        });
        let message = NotificationMessage::new(NotificationType::Error, "Failed", "2 errors");
        let report = runtime()?.block_on(dispatcher.dispatch(&config, &message));
        assert!(
            matches!(report.outcomes[0].status, DeliveryStatus::Delivered { .. }),
            "{report:?}"
        );
        assert!(
            matches!(
                &report.outcomes[1].status,
                DeliveryStatus::Failed {
                    error: VerifierError::Network {
                        outcome_unknown: false,
                        ..
                    }
                }
            ),
            "{report:?}"
        );
        // A 5xx is retried by the client with the same event id; when the
        // retries run out the receiver may have acted, so the outcome is
        // unknown.
        assert!(
            matches!(
                &report.outcomes[2].status,
                DeliveryStatus::Failed {
                    error: VerifierError::Network {
                        outcome_unknown: true,
                        ..
                    }
                }
            ),
            "{report:?}"
        );
        let broken: Vec<_> = server
            .requests()
            .into_iter()
            .filter(|r| r.path() == "/broken")
            .collect();
        assert!(!broken.is_empty());
        assert!(
            broken
                .windows(2)
                .all(|w| w[0].header(EVENT_ID_HEADER) == w[1].header(EVENT_ID_HEADER))
        );
        assert!(matches!(
            &report.outcomes[3].status,
            DeliveryStatus::Failed {
                error: VerifierError::InvalidInput { .. }
            }
        ));
        let hooks: Vec<_> = server
            .requests()
            .into_iter()
            .filter(|r| r.path() == "/hook")
            .collect();
        assert_eq!(hooks.len(), 1, "the reserved-header channel sent nothing");
        let request = &hooks[0];
        assert_eq!(request.header("x-team"), Some("compliance"));
        let event_id = request
            .header(EVENT_ID_HEADER)
            .unwrap_or_default()
            .to_string();
        let signature = request
            .header(SIGNATURE_HEADER)
            .unwrap_or_default()
            .to_string();
        // Verify at the signing time stated by the header itself (no wall
        // clock in the test).
        let t: u64 = signature
            .split(',')
            .find_map(|p| p.strip_prefix("t="))
            .and_then(|t| t.parse().ok())
            .unwrap_or_default();
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(t);
        verify(
            &signature,
            &event_id,
            request.body(),
            &secret()?,
            Duration::from_secs(1),
            now,
        )
        .map_err(|e| VerifierError::invalid_input(e.to_string()))?;
        let body: serde_json::Value = request.json().map_err(net)?;
        assert_eq!(body["title"], "Failed");
        // Without a secret: refused, nothing sent.
        let unsigned = NotificationDispatcher::new();
        let report = runtime()?.block_on(unsigned.dispatch(&config, &message));
        assert!(matches!(
            &report.outcomes[0].status,
            DeliveryStatus::Failed {
                error: VerifierError::NotConfigured { .. }
            }
        ));
        Ok(())
    }

    #[test]
    fn mail_goes_over_starttls_to_every_recipient() -> Result<(), VerifierError> {
        let server = MockSmtpServer::builder().starttls().start().map_err(net)?;
        let mut builder = SmtpClient::builder("localhost", server.port())
            .timeouts(SmtpTimeouts::uniform(Duration::from_secs(5)));
        if let Some(tls) = server.tls_options() {
            builder = builder.tls_options(tls);
        }
        let client = builder.build().map_err(net)?;
        let from = Mailbox::new("verifier@example.com").map_err(net)?;
        let dispatcher = NotificationDispatcher::new().with_mail(client, from);
        let config = NotificationConfig::new().with_email(
            vec![
                "ops@example.org".to_string(),
                "legal@example.org".to_string(),
            ],
            "Verification failed",
        );
        let message = NotificationMessage::new(NotificationType::Error, "Failed", "1 error");
        let report = runtime()?.block_on(dispatcher.dispatch(&config, &message));
        assert!(report.all_delivered(), "{report:?}");
        let mails = server.messages();
        assert_eq!(mails.len(), 1);
        assert!(mails[0].tls());
        assert_eq!(mails[0].rcpt_to().len(), 2);
        assert!(mails[0].data_text().contains("1 error"));
        Ok(())
    }
}
