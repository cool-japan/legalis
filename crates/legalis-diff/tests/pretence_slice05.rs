//! What 0.1.6 pretended in `distributed`, `blockchain::consensus`,
//! `realtime`, `simd` and `vcs::git`. Every test here uses only entry points
//! of 0.1.6 and failed on its code.
#![allow(deprecated)]

use legalis_core::{Effect, EffectType, Statute};
use legalis_diff::blockchain::{ConsensusEngine, ConsensusStatus, Validator, Vote, VoteChoice};
use legalis_diff::distributed::{
    DiffTask, DistributedCoordinator, NodeConfig, distributed_diff_batch,
};
use legalis_diff::integration_examples::DistributedAnalysisWorkflow;
use legalis_diff::realtime::{IncrementalStreamer, RealtimeDiffServer};
use legalis_diff::simd::simd_hash_statute;
use legalis_diff::{Change, ChangeTarget, ChangeType};

fn statute(id: &str, title: &str) -> Statute {
    Statute::new(id, title, Effect::new(EffectType::Grant, "Benefit"))
}

fn unreachable_node() -> NodeConfig {
    NodeConfig {
        node_id: "node-1".to_string(),
        // Nothing listens on the discard port of this machine.
        address: "127.0.0.1:9".to_string(),
        max_concurrent_tasks: 4,
        capacity: 100,
    }
}

fn pairs(count: usize) -> Vec<(Statute, Statute)> {
    (0..count)
        .map(|i| {
            let id = format!("law-{i}");
            (statute(&id, "Old"), statute(&id, "New"))
        })
        .collect()
}

#[test]
fn a_node_that_was_never_contacted_gets_no_credit() {
    let coordinator = DistributedCoordinator::new(vec![unreachable_node()]);
    coordinator.submit_task(DiffTask {
        task_id: "task".to_string(),
        old_statute: statute("law", "Old"),
        new_statute: statute("law", "New"),
        priority: 0,
    });
    let _ = coordinator.process_all();
    let result = coordinator.get_result("task");
    assert!(result.is_none_or(|result| result.node_id != "node-1"));
    assert!(
        !coordinator
            .get_statistics()
            .tasks_per_node
            .contains_key("node-1")
    );
}

#[test]
fn result_i_belongs_to_pair_i() {
    let pairs = pairs(100);
    let diffs = distributed_diff_batch(&pairs, &[]).expect("computed");
    let ids: Vec<_> = diffs.iter().map(|diff| diff.statute_id.clone()).collect();
    let expected: Vec<_> = pairs.iter().map(|(old, _)| old.id.clone()).collect();
    assert_eq!(ids, expected);
}

#[test]
fn a_second_batch_does_not_return_results_of_the_first() {
    let mut workflow = DistributedAnalysisWorkflow::new(Vec::new());
    assert_eq!(
        workflow
            .process_large_batch(&pairs(20), 1)
            .expect("first")
            .len(),
        20
    );
    let second = workflow.process_large_batch(&pairs(3), 1).expect("second");
    let ids: Vec<_> = second.iter().map(|diff| diff.statute_id.as_str()).collect();
    assert_eq!(ids, ["law-0", "law-1", "law-2"]);
}

#[test]
fn one_bad_pair_does_not_lose_the_others() {
    let coordinator = DistributedCoordinator::new(Vec::new());
    let task = |id: &str, new: &str| DiffTask {
        task_id: id.to_string(),
        old_statute: statute("law", "Old"),
        new_statute: statute(new, "New"),
        priority: 0,
    };
    coordinator.submit_batch(vec![task("good", "law"), task("bad", "other")]);
    assert!(coordinator.process_all().is_err());
    assert!(coordinator.get_result("good").is_some());
}

#[test]
fn a_vote_that_nobody_signed_does_not_count() {
    let mut engine = ConsensusEngine::new(vec![Validator::voter("alice", 1)]);
    let _ = engine.cast_vote(Vote::new("alice", "proposal", VoteChoice::Approve));
    assert_eq!(engine.tally("proposal").approve_weight, 0);
    assert_eq!(engine.outcome("proposal").status, ConsensusStatus::Pending);
}

#[test]
fn nobody_commits_nothing() {
    let empty = ConsensusEngine::new(Vec::new());
    assert_ne!(empty.outcome("proposal").status, ConsensusStatus::Committed);
    let no_quorum = ConsensusEngine::new(vec![Validator::voter("alice", 1)]).with_quorum(0, 1);
    assert_ne!(
        no_quorum.outcome("proposal").status,
        ConsensusStatus::Committed
    );
}

#[test]
fn a_huge_stake_does_not_lower_the_quorum() {
    let engine = ConsensusEngine::new(vec![Validator::voter("whale", u64::MAX)]);
    // Two thirds of u64::MAX, which is divisible by three.
    assert_eq!(engine.quorum_weight(), u64::MAX / 3 * 2);
}

#[test]
fn a_change_of_an_unknown_statute_is_refused() {
    let server = RealtimeDiffServer::new();
    let session = server.create_session("law");
    let change = Change {
        change_type: ChangeType::Modified,
        target: ChangeTarget::Title,
        description: "Title was modified".to_string(),
        old_value: Some("Old".to_string()),
        new_value: Some("New".to_string()),
    };
    // 0.1.6 accepted it for a statute with the title "Placeholder".
    assert!(server.submit_change(&session, "user", change).is_err());
}

#[test]
fn a_chunk_size_of_zero_does_not_panic() {
    let streamer = IncrementalStreamer::new(statute("law", "Old")).with_chunk_size(0);
    let updates = streamer.stream_diff(&statute("law", "New")).expect("diff");
    assert_eq!(updates.len(), 1);
}

#[test]
fn the_hash_covers_every_field() {
    let law = statute("law", "Law");
    let mut elsewhere = law.clone();
    elsewhere.jurisdiction = Some("JP".to_string());
    assert_ne!(simd_hash_statute(&law), simd_hash_statute(&elsewhere));
}

#[cfg(unix)]
#[test]
fn an_installed_hook_stops_a_breaking_change() {
    use legalis_diff::vcs::git::{GitHookConfig, install_hooks};
    use std::process::Command;

    let directory = tempfile::tempdir().expect("directory");
    let git = |arguments: &[&str]| {
        let done = Command::new("git")
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.org"])
            .args(arguments)
            .current_dir(directory.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .expect("git runs");
        assert!(done.status.success(), "{done:?}");
    };
    let file = directory.path().join("law.statute.json");
    let write = |statute: &Statute| {
        std::fs::write(&file, serde_json::to_vec(statute).expect("json")).expect("written");
    };
    git(&["init", "-q"]);
    write(&statute("law", "Law"));
    git(&["add", "."]);
    git(&["commit", "-qm", "first"]);
    install_hooks(directory.path(), &GitHookConfig::default()).expect("installed");
    let mut breaking = statute("law", "Law");
    breaking.effect = Effect::new(EffectType::Revoke, "Benefit");
    write(&breaking);
    git(&["add", "."]);
    let hook = Command::new("sh")
        .arg(directory.path().join(".git/hooks/pre-commit"))
        .current_dir(directory.path())
        // Not there in 0.1.6; without it, the hook would refuse everything.
        .env("LEGALIS_DIFF_HOOK", env!("CARGO_BIN_EXE_legalis-diff-hook"))
        .output()
        .expect("hook runs");
    assert!(!hook.status.success(), "{hook:?}");
    let said = String::from_utf8_lossy(&hook.stderr);
    assert!(said.contains("breaking change"), "{said}");
}
