//! Recovery actions are carried out by an executor, and their outcome is
//! what the executor reports.

use super::*;
use legalis_core::clock::FixedClock;

fn failed_node(id: u128, failures: u32) -> HealableNode {
    let mut node = HealableNode::new(Uuid::from_u128(id));
    for _ in 0..failures {
        node.report_health(false, Some("timeout".to_string()));
    }
    node
}

#[test]
#[allow(deprecated)]
fn without_an_executor_no_node_is_marked_recovering() {
    let manager = SelfHealingManager::new();
    let node = failed_node(1, 3);
    let id = node.node_id;
    manager.register_node(node);
    assert!(manager.heal_nodes().is_empty());
    assert_eq!(manager.get_node_health(id), Some(NodeHealth::Failed));
    assert!(
        manager
            .get_healing_log()
            .iter()
            .all(|e| e.action_taken.is_none())
    );
}

#[derive(Debug, Default)]
struct Recorder {
    calls: Mutex<Vec<(Uuid, RecoveryAction)>>,
    fail: bool,
}

impl RecoveryExecutor for Recorder {
    fn execute(&self, node: &HealableNode, action: &RecoveryAction) -> ServiceResult<String> {
        lock(&self.calls).push((node.node_id, action.clone()));
        if self.fail {
            Err(ServiceError::Refused("platform said no".into()))
        } else {
            Ok("restarted".into())
        }
    }
}

#[test]
fn the_executor_is_called_per_node_and_failures_are_recorded() {
    let clock = Arc::new(FixedClock::from_unix_seconds(1_800_000_000).unwrap_or_else(|| panic!()));
    let ok = Arc::new(Recorder::default());
    let manager = SelfHealingManager::new()
        .with_executor(ok.clone())
        .with_clock(clock.clone());
    manager.register_node(failed_node(1, 1));
    manager.register_node(failed_node(2, 3));
    manager.register_node(HealableNode::new(Uuid::from_u128(3)));
    let outcomes = manager.try_heal_nodes().unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        *lock(&ok.calls),
        vec![
            (Uuid::from_u128(1), RecoveryAction::SoftRestart),
            (Uuid::from_u128(2), RecoveryAction::HardRestart),
        ]
    );
    assert!(
        outcomes
            .iter()
            .all(|o| o.succeeded && o.started_at == clock.now())
    );
    assert_eq!(
        manager.get_node_health(Uuid::from_u128(1)),
        Some(NodeHealth::Recovering)
    );

    let failing = Arc::new(Recorder {
        fail: true,
        ..Recorder::default()
    });
    let manager = SelfHealingManager::new().with_executor(failing);
    manager.register_node(failed_node(4, 2));
    let outcomes = manager.try_heal_nodes().unwrap_or_else(|e| panic!("{e}"));
    assert!(!outcomes[0].succeeded);
    assert!(outcomes[0].detail.contains("platform said no"));
    assert_eq!(
        manager.get_node_health(Uuid::from_u128(4)),
        Some(NodeHealth::Failed)
    );
    let log = manager.get_healing_log();
    let last = log.last().cloned().unwrap_or_else(|| panic!("an event"));
    assert_eq!(last.action_taken, Some(RecoveryAction::SoftRestart));
    assert_eq!(last.new_health, NodeHealth::Failed);
}

#[test]
fn manual_intervention_is_never_executed() {
    let recorder = Arc::new(Recorder::default());
    let manager = SelfHealingManager::new().with_executor(recorder.clone());
    let mut node = failed_node(5, 3);
    node.max_recovery_attempts = 0;
    manager.register_node(node);
    let outcomes = manager.try_heal_nodes().unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        outcomes[0].action,
        RecoveryAction::RequiresManualIntervention
    );
    assert!(!outcomes[0].succeeded);
    assert!(lock(&recorder.calls).is_empty(), "the executor was called");
    #[allow(deprecated)]
    let healed = manager.heal_nodes();
    assert!(healed.is_empty());
    // Called directly, the command executor refuses it as well.
    let command = CommandRecoveryExecutor::new();
    let refused = command.execute(
        &failed_node(6, 3),
        &RecoveryAction::RequiresManualIntervention,
    );
    assert!(refused.is_err());
}

#[cfg(unix)]
mod commands {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    /// Writes an executable /bin/sh script under the temp directory.
    fn script(name: &str, body: &str) -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir_in(std::env::temp_dir()).unwrap_or_else(|e| panic!("{e}"));
        let path = dir.path().join(name);
        let mut file = std::fs::File::create(&path).unwrap_or_else(|e| panic!("{e}"));
        let _ = writeln!(file, "#!/bin/sh\n{body}");
        drop(file);
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755));
        (dir, path.to_string_lossy().into_owned())
    }

    #[test]
    fn the_configured_program_runs_with_the_node_id() {
        let (dir, program) = script(
            "restart.sh",
            "echo \"$1 $2\" > \"$(dirname \"$0\")/ran\"; echo restarted $2",
        );
        let executor = CommandRecoveryExecutor::new()
            .soft_restart(RecoveryCommand::new(&program, ["soft", "{node_id}"]));
        let node = failed_node(7, 1);
        let detail = executor
            .execute(&node, &RecoveryAction::SoftRestart)
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(detail.contains(&node.node_id.to_string()), "{detail}");
        let ran = std::fs::read_to_string(dir.path().join("ran")).unwrap_or_default();
        assert_eq!(ran.trim(), format!("soft {}", node.node_id));
        // Nothing configured for a hard restart.
        let missing = executor.execute(&node, &RecoveryAction::HardRestart);
        assert!(missing.is_err_and(|e| e.is_not_configured()));
    }

    #[test]
    fn a_timeout_beyond_the_clock_is_no_timeout() {
        let (_dir, program) = script("ok.sh", "echo done");
        let executor = CommandRecoveryExecutor::new()
            .soft_restart(RecoveryCommand::new(&program, Vec::<String>::new()))
            .timeout(std::time::Duration::MAX);
        let detail = executor
            .execute(&failed_node(7, 1), &RecoveryAction::SoftRestart)
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(detail.contains("done"), "{detail}");
    }

    #[test]
    fn a_failing_or_hanging_program_is_a_failure() {
        let (_dir, failing) = script("fail.sh", "echo no such unit >&2; exit 5");
        let executor = CommandRecoveryExecutor::new()
            .hard_restart(RecoveryCommand::new(&failing, Vec::<String>::new()));
        let err = executor
            .execute(&failed_node(8, 3), &RecoveryAction::HardRestart)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(err.contains("no such unit"), "{err}");

        let (_dir2, hanging) = script("hang.sh", "exec sleep 30");
        let executor = CommandRecoveryExecutor::new()
            .failover(RecoveryCommand::new(&hanging, Vec::<String>::new()))
            .timeout(std::time::Duration::from_millis(200));
        let timed_out = executor.execute(&failed_node(9, 9), &RecoveryAction::Failover);
        assert!(timed_out.is_err_and(|e| e.is_outcome_unknown()));

        // A program that leaves a daemon holding its output open returns
        // within the deadline instead of hanging.
        let (dir3, daemonizing) = script(
            "daemon.sh",
            "sleep 30 &\necho $! > \"$(dirname \"$0\")/pid\"\necho started",
        );
        let executor = CommandRecoveryExecutor::new()
            .soft_restart(RecoveryCommand::new(&daemonizing, Vec::<String>::new()))
            .timeout(std::time::Duration::from_millis(500));
        let started = std::time::Instant::now();
        let outcome = executor.execute(&failed_node(11, 1), &RecoveryAction::SoftRestart);
        let pid = std::fs::read_to_string(dir3.path().join("pid")).unwrap_or_default();
        let _ = std::process::Command::new("kill").arg(pid.trim()).status();
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        let detail = outcome.unwrap_or_else(|e| panic!("{e}"));
        assert!(detail.contains("started"), "{detail}");

        let absent = CommandRecoveryExecutor::new().soft_restart(RecoveryCommand::new(
            std::env::temp_dir()
                .join("legalis-no-such-program")
                .to_string_lossy()
                .into_owned(),
            Vec::<String>::new(),
        ));
        assert!(
            absent
                .execute(&failed_node(10, 1), &RecoveryAction::SoftRestart)
                .is_err_and(|e| e.is_not_configured())
        );
    }
}
