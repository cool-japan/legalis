//! End-to-end integration tests for the enterprise, UX, and self-healing
//! commands wired into the CLI (audit-log, policy, central-config, assistant,
//! diagnose, repair, recover) plus the cross-cutting policy/compliance gating.
//!
//! Each test isolates all CLI state in a fresh [`common::TestEnv`] (data,
//! config, cache and history redirected into a temporary directory), and
//! disables color with `NO_COLOR` for stable matching.

use assert_cmd::assert::OutputAssertExt;
use common::TestEnv;
use predicates::prelude::*;
use std::process::Command;

mod common;

/// Builds a `legalis` command confined to `env` with color disabled. The
/// policy file under `<data_dir>/policy.toml` is discovered from there.
fn legalis(env: &TestEnv) -> Command {
    env.cmd_no_color()
}

#[test]
fn test_diagnose_runs_and_reports() {
    let env = TestEnv::new();
    legalis(&env)
        .arg("diagnose")
        .assert()
        .success()
        .stdout(predicate::str::contains("data-dir"));
}

#[test]
fn test_diagnose_json_format() {
    let env = TestEnv::new();
    legalis(&env)
        .args(["--format", "json", "diagnose"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"checks\""));
}

#[test]
fn test_policy_init_then_show() {
    let env = TestEnv::new();
    legalis(&env)
        .args(["policy", "init"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Starter policy"));
    legalis(&env)
        .args(["policy", "show"])
        .assert()
        .success()
        .stdout(predicate::str::contains("enterprise"));
}

#[test]
fn test_policy_denies_command() {
    let env = TestEnv::new();
    std::fs::write(
        env.data_dir().join("policy.toml"),
        "name = \"corp\"\ndenied_commands = [\"clean\"]\n",
    )
    .expect("write policy");

    // The denied command must fail with a clear message.
    legalis(&env)
        .args(["clean", "--all"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("Blocked by enterprise policy"));

    // A non-denied command must still run.
    legalis(&env)
        .args(["list", "-d"])
        .arg(env.path().join("does-not-exist-statutes"))
        .assert()
        .success();
}

#[test]
fn test_policy_allow_list_blocks_others() {
    let env = TestEnv::new();
    std::fs::write(
        env.data_dir().join("policy.toml"),
        "name = \"locked\"\nallowed_commands = [\"diagnose\", \"policy\"]\n",
    )
    .expect("write policy");

    // 'diagnose' is allowed.
    legalis(&env).arg("diagnose").assert().success();

    // 'list' is not in the allow-list -> blocked.
    legalis(&env)
        .args(["list", "-d"])
        .arg(env.path().join("x"))
        .assert()
        .failure()
        .stderr(predicate::str::contains("allow-list"));
}

#[test]
fn test_policy_check_limit_enforced() {
    let env = TestEnv::new();
    std::fs::write(
        env.data_dir().join("policy.toml"),
        "name = \"capped\"\n[limits]\nmax_population = 500\n",
    )
    .expect("write policy");

    legalis(&env)
        .args(["policy", "check-limit", "-k", "population", "-v", "400"])
        .assert()
        .success();

    legalis(&env)
        .args(["policy", "check-limit", "-k", "population", "-v", "600"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("limits population to 500"));
}

#[test]
fn test_compliance_blocks_unconfirmed_sensitive() {
    let env = TestEnv::new();
    legalis(&env)
        .args(["--compliance", "publish", "-i"])
        .arg(env.path().join("nope.ldsl"))
        .assert()
        .failure()
        .stderr(predicate::str::contains("Blocked by compliance mode"));
}

#[test]
fn test_compliance_allows_confirmed_sensitive() {
    let env = TestEnv::new();
    // With --dry-run (treated as confirmation), the sensitive publish is not
    // blocked by compliance; it then fails for a *different* reason (missing
    // file), which proves the compliance gate let it through.
    legalis(&env)
        .args(["--compliance", "publish", "-i"])
        .arg(env.path().join("nope.ldsl"))
        .arg("--dry-run")
        .assert()
        .failure()
        .stderr(predicate::str::contains("Blocked by compliance mode").not());
}

#[test]
fn test_audit_log_records_and_verifies() {
    let env = TestEnv::new();
    // Run a couple of harmless commands to generate audit records.
    let _ = legalis(&env).arg("diagnose").assert();
    let _ = legalis(&env).args(["assistant", "stats"]).assert();

    // The audit log must verify clean and contain records.
    legalis(&env)
        .args(["audit-log", "verify"])
        .assert()
        .success()
        .stdout(predicate::str::contains("intact"));

    legalis(&env)
        .args(["audit-log", "show", "--limit", "5"])
        .assert()
        .success();
}

#[test]
fn test_audit_log_with_a_removed_record_is_refused() {
    let env = TestEnv::new();
    for _ in 0..4 {
        let _ = legalis(&env).args(["assistant", "stats"]).assert();
    }
    let path = env.data_dir().join("audit.jsonl");
    let log = std::fs::read_to_string(&path).expect("read log");
    let kept: Vec<&str> = log
        .lines()
        .enumerate()
        .filter_map(|(i, line)| (i != 1).then_some(line))
        .collect();
    std::fs::write(&path, format!("{}\n", kept.join("\n"))).expect("write log");

    legalis(&env)
        .args(["audit-log", "verify"])
        .assert()
        .failure()
        .stdout(predicate::str::contains("intact").not());
    // Neither option turns a broken chain into a good one.
    legalis(&env)
        .args(["audit-log", "verify", "--repair", "--migrate"])
        .assert()
        .failure();
}

#[test]
fn test_audit_log_repair_sets_a_torn_line_aside() {
    let env = TestEnv::new();
    let _ = legalis(&env).args(["assistant", "stats"]).assert();
    let path = env.data_dir().join("audit.jsonl");
    let mut log = std::fs::read(&path).expect("read log");
    log.extend_from_slice(b"{\"id\":");
    std::fs::write(&path, &log).expect("write log");

    legalis(&env)
        .args(["audit-log", "verify", "--repair"])
        .assert()
        .success()
        .stdout(
            predicate::str::contains("records may be missing")
                .and(predicate::str::contains("intact").not()),
        );
}

#[test]
fn test_assistant_learns_and_suggests() {
    let env = TestEnv::new();
    // Teach the assistant a verify -> publish pattern.
    for _ in 0..3 {
        let _ = legalis(&env)
            .args(["assistant", "record", "-c", "verify"])
            .assert();
        let _ = legalis(&env)
            .args(["assistant", "record", "-c", "publish"])
            .assert();
    }
    legalis(&env)
        .args(["assistant", "suggest", "--previous", "verify"])
        .assert()
        .success()
        .stdout(predicate::str::contains("publish"));
}

#[test]
fn test_central_config_validate() {
    let env = TestEnv::new();
    legalis(&env)
        .args(["central-config", "validate"])
        .assert()
        .success()
        .stdout(predicate::str::contains("valid"));
}

#[test]
fn test_central_config_show_provenance() {
    let env = TestEnv::new();
    legalis(&env)
        .args(["--format", "json", "central-config", "show"])
        .assert()
        .success()
        .stdout(predicate::str::contains("default"));
}

#[test]
fn test_repair_fixes_invalid_config() {
    let env = TestEnv::new();
    let cfg = env.data_dir().join("legalis.toml");
    std::fs::write(&cfg, "[output]\nformat = \"bogus\"\n").expect("write config");

    legalis(&env)
        .args(["repair", "--config"])
        .arg(&cfg)
        .assert()
        .success()
        .stdout(predicate::str::contains("output.format"));

    let fixed = std::fs::read_to_string(&cfg).expect("read");
    assert!(fixed.contains("text"), "format should be reset to text");
}

#[test]
fn test_repair_dry_run_keeps_config() {
    let env = TestEnv::new();
    let cfg = env.data_dir().join("legalis.toml");
    std::fs::write(&cfg, "[output]\nformat = \"bogus\"\n").expect("write config");

    legalis(&env)
        .args(["repair", "--dry-run", "--config"])
        .arg(&cfg)
        .assert()
        .success();

    let unchanged = std::fs::read_to_string(&cfg).expect("read");
    assert!(
        unchanged.contains("bogus"),
        "dry-run must not modify the file"
    );
}

#[test]
fn test_recover_list_empty() {
    let env = TestEnv::new();
    legalis(&env)
        .args(["recover", "list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("No resumable operations"));
}

#[test]
fn test_verbosity_flag_accepted() {
    let env = TestEnv::new();
    // An explicit --verbosity should be accepted and influence detail; we only
    // assert the command still succeeds with the flag present.
    legalis(&env)
        .args(["--verbosity", "verbose", "diagnose"])
        .assert()
        .success();
}

#[test]
fn test_high_contrast_theme_flag_accepted() {
    let env = TestEnv::new();
    legalis(&env)
        .args(["--theme", "high-contrast", "diagnose"])
        .assert()
        .success();
}
