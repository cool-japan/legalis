//! Shared helpers for integration tests that launch the `legalis` binary.
//!
//! Every launched command starts from a scrubbed environment:
//!
//! - every host variable whose name starts with `LEGALIS_` is removed (output
//!   format, theme, verbosity, quiet, strict verification, jurisdiction,
//!   compliance, policy file, central config, directory overrides, and any
//!   variable added later);
//! - the color variables `NO_COLOR`, `CLICOLOR` and `CLICOLOR_FORCE` are
//!   removed, so color is pinned to the binary's default (on, even when piped);
//! - only then are the CLI directory overrides (`LEGALIS_DATA_DIR`,
//!   `LEGALIS_CONFIG_DIR`, `LEGALIS_CACHE_DIR`, `LEGALIS_HISTORY_FILE`)
//!   pointed into a fresh [`tempfile::TempDir`], so no test reads or writes
//!   the developer's real home directory.
//!
//! Color per test file: `cli_integration` and `contract_tests` use
//! [`TestEnv::cmd`] (color on); `enterprise_integration` uses
//! [`TestEnv::cmd_no_color`] (`NO_COLOR=1`) for plain-text matching.

// Each integration test binary compiles this module separately and uses only
// part of it.
#![allow(dead_code)]

use legalis::paths;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

/// Prefix of every variable the CLI reads for its own configuration.
const LEGALIS_ENV_PREFIX: &str = "LEGALIS_";

/// Color-control variables that would make output depend on the host shell.
const HOST_COLOR_ENV: [&str; 3] = ["NO_COLOR", "CLICOLOR", "CLICOLOR_FORCE"];

/// An isolated CLI environment. The temporary directory is removed when this
/// value is dropped, so keep it alive for as long as commands run.
pub struct TestEnv {
    root: TempDir,
}

impl TestEnv {
    /// Creates a fresh isolated environment (with its data directory created).
    pub fn new() -> Self {
        let root = TempDir::new().expect("create temp root for CLI state");
        let env = Self { root };
        std::fs::create_dir_all(env.data_dir()).expect("create data dir");
        env
    }

    /// The root of the isolated environment.
    pub fn path(&self) -> &Path {
        self.root.path()
    }

    /// Directory passed as `LEGALIS_DATA_DIR`.
    pub fn data_dir(&self) -> PathBuf {
        self.path().join("data")
    }

    /// Directory passed as `LEGALIS_CONFIG_DIR`.
    pub fn config_dir(&self) -> PathBuf {
        self.path().join("config")
    }

    /// Directory passed as `LEGALIS_CACHE_DIR`.
    pub fn cache_dir(&self) -> PathBuf {
        self.path().join("cache")
    }

    /// File passed as `LEGALIS_HISTORY_FILE`.
    pub fn history_file(&self) -> PathBuf {
        self.path().join("history").join(".legalis_history")
    }

    /// A `legalis` command whose state is confined to this environment, with
    /// all host `LEGALIS_*` and color variables removed (color stays on).
    pub fn cmd(&self) -> Command {
        let mut cmd = Command::new(assert_cmd::cargo::cargo_bin!("legalis"));
        // Scrub first: the directory overrides below also start with
        // `LEGALIS_` and must not be removed again.
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with(LEGALIS_ENV_PREFIX) {
                cmd.env_remove(&key);
            }
        }
        for key in HOST_COLOR_ENV {
            cmd.env_remove(key);
        }
        cmd.env(paths::DATA_DIR_ENV, self.data_dir());
        cmd.env(paths::CONFIG_DIR_ENV, self.config_dir());
        cmd.env(paths::CACHE_DIR_ENV, self.cache_dir());
        cmd.env(paths::HISTORY_FILE_ENV, self.history_file());
        cmd
    }

    /// Like [`TestEnv::cmd`], but with color disabled via `NO_COLOR=1`.
    pub fn cmd_no_color(&self) -> Command {
        let mut cmd = self.cmd();
        cmd.env("NO_COLOR", "1");
        cmd
    }
}

impl Default for TestEnv {
    fn default() -> Self {
        Self::new()
    }
}

/// A `legalis` command in a fresh isolated environment. Bind the returned
/// [`TestEnv`] (e.g. `let (_env, mut cmd) = legalis_cmd();`) so its temporary
/// directory outlives the command.
pub fn legalis_cmd() -> (TestEnv, Command) {
    let env = TestEnv::new();
    let cmd = env.cmd();
    (env, cmd)
}
