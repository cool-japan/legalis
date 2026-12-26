use super::*;
use crate::diff;
use crate::integration::{Platform, TriggerCondition, WebhookEvent};
use legalis_core::clock::FixedClock;
use legalis_core::{Effect, EffectType};
use legalis_net::test_util::smtp::{MockSmtpServer, SmtpFault};
use legalis_net::test_util::{MockHttpServer, MockResponse};
use legalis_net::webhook::WebhookSecret;
use serde_json::{Value, json};

/// 2024-05-01T12:00:00Z
const NOW: i64 = 1_714_564_800;

fn versions() -> (Statute, Statute) {
    let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
    let mut new = old.clone();
    new.title = "New".into();
    (old, new)
}

fn change() -> StatuteDiff {
    let (old, new) = versions();
    diff(&old, &new).unwrap()
}

fn trigger(actions: impl IntoIterator<Item = TriggerAction>) -> CiCdTrigger {
    actions.into_iter().fold(
        CiCdTrigger::new("gate", TriggerCondition::AnyChange),
        CiCdTrigger::add_action,
    )
}

fn executor() -> TriggerExecutor {
    TriggerExecutor::new().with_clock(Arc::new(FixedClock::from_unix_seconds(NOW).unwrap()))
}

fn fail_build() -> TriggerAction {
    TriggerAction::FailBuild {
        reason: "not reviewed".into(),
    }
}

fn webhook(url: &str) -> TriggerAction {
    TriggerAction::SendWebhook {
        url: url.into(),
        event: WebhookEvent::DiffCreated,
    }
}

fn mail(to: &[&str]) -> TriggerAction {
    TriggerAction::SendEmail {
        to: to.iter().map(ToString::to_string).collect(),
        subject: "Law changed".into(),
    }
}

/// Runs one action and gives its result.
fn one(executor: &mut TriggerExecutor, action: TriggerAction) -> ActionResult {
    let diff = change();
    let mut report = executor
        .run(&trigger([action]), TriggerInput::new(&diff))
        .unwrap();
    assert!(report.fired);
    let failed = matches!(report.actions[0].result, ActionResult::Failed(_));
    assert_eq!(report.check().is_err(), failed);
    report.actions.remove(0).result
}

#[test]
fn nothing_is_reachable_by_default() {
    for action in [
        TriggerAction::RunCommand("true".into()),
        webhook("https://hooks.example/"),
        TriggerAction::CreateCommit {
            message: "m".into(),
        },
        TriggerAction::CreatePullRequest {
            title: "t".into(),
            description: "d".into(),
            target_branch: "main".into(),
        },
        mail(&["a@example.org"]),
    ] {
        let result = one(&mut executor(), action.clone());
        assert!(
            matches!(
                result,
                ActionResult::Failed(ServiceError::NotConfigured { .. })
            ),
            "{action:?}: {result:?}"
        );
    }
}

#[test]
fn a_trigger_that_does_not_hold_does_nothing() {
    let diff = change();
    let mut off = trigger([fail_build()]);
    off.enabled = false;
    let custom = |text: &str| {
        CiCdTrigger::new("custom", TriggerCondition::Custom(text.into())).add_action(fail_build())
    };
    for quiet in [off, custom("diff.change_count > 1")] {
        let report = executor().run(&quiet, TriggerInput::new(&diff)).unwrap();
        assert!(!report.fired && report.actions.is_empty());
        assert!(report.check().is_ok());
    }
    let loud = custom("diff.change_count == 1 && diff.statute_id == \"law\"");
    let report = executor().run(&loud, TriggerInput::new(&diff)).unwrap();
    let failure = report.check().unwrap_err();
    assert_eq!(failure.to_string(), "trigger \"custom\": not reviewed");
    // A gate that cannot be evaluated does not let anything pass.
    for broken in [
        "diff.change_count >",
        "diff.change_count",
        "loop {}",
        "diff.x > 1",
    ] {
        let result = executor().run(&custom(broken), TriggerInput::new(&diff));
        assert!(
            matches!(result, Err(ServiceError::InvalidInput(_))),
            "{broken}"
        );
    }
}

#[test]
fn the_rest_is_skipped_after_a_failure_but_the_build_still_fails() {
    let diff = change();
    let report = executor()
        .run(
            &trigger([
                mail(&["a@example.org"]),
                webhook("https://x.example"),
                fail_build(),
            ]),
            TriggerInput::new(&diff),
        )
        .unwrap();
    assert!(matches!(
        report.actions.iter().map(|a| &a.result).collect::<Vec<_>>()[..],
        [
            ActionResult::Failed(_),
            ActionResult::Skipped,
            ActionResult::Done(_)
        ]
    ));
    assert_eq!(report.check().unwrap_err().reasons.len(), 2);
}

#[cfg(unix)]
#[test]
fn a_command_gets_the_diff() {
    let mut executor = executor().allow_command("cat").unwrap();
    let ActionResult::Done(ActionOutcome::CommandSucceeded { output, truncated }) =
        one(&mut executor, TriggerAction::RunCommand("cat".into()))
    else {
        panic!("cat failed");
    };
    assert!(!truncated);
    assert_eq!(output, serde_json::to_string(&change()).unwrap());
}

#[cfg(unix)]
#[test]
fn only_allowed_commands_run() {
    let directory = tempfile::tempdir().unwrap();
    let mut executor = executor()
        .with_command_directory(directory.path())
        .allow_command("touch 'a b' $x")
        .err()
        .map(|_| TriggerExecutor::new().with_command_directory(directory.path()))
        .unwrap()
        .allow_command("touch 'a b'")
        .unwrap();
    for other in [
        "touch c",
        "touch 'a b' c",
        "touch 'a b' ",
        "touch 'a b'; touch c",
    ] {
        let result = one(&mut executor, TriggerAction::RunCommand(other.into()));
        assert!(matches!(result, ActionResult::Failed(_)), "{other}");
    }
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
    let result = one(
        &mut executor,
        TriggerAction::RunCommand("touch 'a b'".into()),
    );
    assert!(matches!(result, ActionResult::Done(_)), "{result:?}");
    assert!(directory.path().join("a b").exists());
}

#[cfg(unix)]
#[test]
fn a_command_that_fails_is_a_failure() {
    let run = |line: &str| {
        let mut executor = executor().allow_command(line).unwrap();
        one(&mut executor, TriggerAction::RunCommand(line.into()))
    };
    let ActionResult::Failed(err) = run("sh -c 'echo reason >&2; exit 3'") else {
        panic!("a failure was reported as a success");
    };
    let text = err.to_string();
    assert!(text.contains("reason") && text.contains('3'), "{text}");
    assert!(matches!(
        run("legalis-no-such-program"),
        ActionResult::Failed(ServiceError::NotConfigured { .. })
    ));
    // Output beyond the limit is read, so that the program can end.
    let ActionResult::Done(ActionOutcome::CommandSucceeded { output, truncated }) =
        run("sh -c 'yes legalis | dd bs=1024 count=300 2>/dev/null'")
    else {
        panic!("a long output was reported as a failure");
    };
    assert!(truncated && output.len() == 64 * 1024);
}

#[cfg(unix)]
#[test]
fn a_command_out_of_time_is_stopped_with_its_children() {
    use rustix::process::{Pid, test_kill_process};
    let directory = tempfile::tempdir().unwrap();
    let line = "sh -c 'sleep 60 & echo $! > pid.tmp; mv pid.tmp pid; wait'";
    let mut executor = executor()
        .with_command_directory(directory.path())
        .with_command_timeout(Duration::from_secs(3))
        .allow_command(line)
        .unwrap();
    let result = one(&mut executor, TriggerAction::RunCommand(line.into()));
    let ActionResult::Failed(err) = result else {
        panic!("a stopped command was reported as a success");
    };
    assert!(err.is_outcome_unknown(), "{err}");
    let pid = std::fs::read_to_string(directory.path().join("pid")).unwrap();
    let pid = Pid::from_raw(pid.trim().parse().unwrap()).unwrap();
    let gone = (0..500).any(|_| {
        std::thread::sleep(Duration::from_millis(20));
        test_kill_process(pid).is_err()
    });
    assert!(gone, "the child is still running");
}

#[test]
fn a_webhook_goes_to_a_registered_receiver_only() {
    let server = MockHttpServer::start().unwrap();
    server.on("POST", "/hook").respond(MockResponse::new(204));
    server.on("POST", "/broken").respond(MockResponse::new(400));
    let secret = WebhookSecret::generate().unwrap();
    let receiver = |path: &str| {
        WebhookClient::new(&server.url(path), secret.clone())
            .unwrap()
            .with_http_options(server.client_options())
    };
    let mut executor = executor()
        .with_webhook(receiver("/hook"))
        .with_webhook(receiver("/broken"));

    let result = one(&mut executor, webhook(&server.url("/hook")));
    let ActionResult::Done(ActionOutcome::WebhookDelivered { event_id }) = result else {
        panic!("{result:?}");
    };
    assert!(!event_id.is_empty());
    let sent = &server.requests()[0];
    let payload: WebhookPayload = sent.json().unwrap();
    assert_eq!(payload.timestamp.timestamp(), NOW);
    assert_eq!(payload.metadata["trigger"], "gate");
    assert_eq!(payload.diff.changes[0].new_value.as_deref(), Some("New"));
    assert!(
        sent.headers()
            .iter()
            .any(|(name, value)| name.contains("signature") && !value.is_empty())
    );

    for (path, missing) in [("/broken", false), ("/other", true), ("/hook?x", true)] {
        let ActionResult::Failed(err) = one(&mut executor, webhook(&server.url(path))) else {
            panic!("{path} was reported as delivered");
        };
        assert_eq!(
            matches!(err, ServiceError::NotConfigured { .. }),
            missing,
            "{err}"
        );
    }
    assert_eq!(server.requests().len(), 2);
}

#[test]
fn the_new_version_is_committed() {
    let diff = change();
    let (old, new) = versions();
    let mut repository = StatuteGitRepository::new(PathBuf::from("laws"));
    let clock = FixedClock::from_unix_seconds(NOW - 60).unwrap();
    let first = repository
        .try_commit_at(old, "first", "Clerk <clerk@example.org>", &clock)
        .unwrap();
    let mut executor = executor().with_repository(repository, "Build <build@example.org>");
    let gate = trigger([TriggerAction::CreateCommit {
        message: "New title".into(),
    }]);
    // A diff is not the statute.
    let report = executor.run(&gate, TriggerInput::new(&diff)).unwrap();
    assert!(report.check().is_err());
    let mut other = new.clone();
    other.id = "other".into();
    let input = TriggerInput::new(&diff).with_statute(&other);
    assert!(executor.run(&gate, input).unwrap().check().is_err());

    let input = TriggerInput::new(&diff).with_statute(&new);
    let report = executor.run(&gate, input).unwrap();
    let ActionResult::Done(ActionOutcome::Committed { id }) = &report.actions[0].result else {
        panic!("{report:?}");
    };
    let history = executor.repository().unwrap().log("law");
    let commit = history
        .iter()
        .find(|commit| &commit.commit_hash == id)
        .unwrap();
    assert_eq!(history.len(), 2);
    assert_ne!(*id, first);
    assert_eq!(commit.commit_message, "New title");
}

#[test]
fn a_pull_request_is_opened() {
    let server = MockHttpServer::start().unwrap();
    server
        .on("POST", "/repos/org/laws/pulls")
        .respond(MockResponse::json(201, &json!({"id": 5, "number": 12})));
    let client = HostingClient::new(Platform::GitHub)
        .with_api_url(&server.base_url())
        .unwrap()
        .with_http_options(server.client_options())
        .with_token("t");
    let mut executor = executor().with_hosting(client, "org/laws", "change");
    let result = one(
        &mut executor,
        TriggerAction::CreatePullRequest {
            title: "New title".into(),
            description: "Why".into(),
            target_branch: "main".into(),
        },
    );
    let ActionResult::Done(ActionOutcome::PullRequestOpened(item)) = result else {
        panic!("{result:?}");
    };
    assert_eq!(item.id, 12);
    let body: Value = server.requests()[0].json().unwrap();
    assert_eq!(
        (&body["head"], &body["base"]),
        (&json!("change"), &json!("main"))
    );
}

#[test]
fn a_mail_is_sent_when_every_recipient_is_accepted() {
    let server = MockSmtpServer::builder()
        .starttls()
        .fault(SmtpFault::reject_recipient("nobody@example.org"))
        .start()
        .unwrap();
    let client = SmtpClient::builder("localhost", server.port())
        .tls_options(server.tls_options().unwrap())
        .build()
        .unwrap();
    let from = Mailbox::new("laws@example.com").unwrap();
    let mut executor = executor().with_mail(client, from);

    let result = one(&mut executor, mail(&["a@example.org", "b@example.org"]));
    let ActionResult::Done(ActionOutcome::MailAccepted { message_id }) = result else {
        panic!("{result:?}");
    };
    let received = server
        .wait_for_messages(1, Duration::from_secs(10))
        .unwrap();
    assert!(received[0].tls());
    assert_eq!(received[0].rcpt_to(), ["a@example.org", "b@example.org"]);
    let text = received[0].data_text();
    assert!(text.contains(&message_id) && text.contains("Subject: Law changed"));
    assert!(
        text.contains("Date: Wed, 01 May 2024 12:00:00 +0000"),
        "{text}"
    );

    let ActionResult::Failed(err) = one(
        &mut executor,
        mail(&["a@example.org", "nobody@example.org"]),
    ) else {
        panic!("a refused recipient was reported as a success");
    };
    assert!(err.to_string().contains("nobody@example.org"), "{err}");
    for bad in [&[][..], &["not an address"][..]] {
        assert!(matches!(
            one(&mut executor, mail(bad)),
            ActionResult::Failed(_)
        ));
    }
}
