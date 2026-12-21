//! Shared filesystem locations for CLI state.
//!
//! This module is the single place where the CLI resolves its per-user
//! directories. Every other module goes through it instead of calling the
//! `dirs` crate directly, so one set of environment variables can redirect
//! all CLI state (for example into a temporary directory in tests).
//!
//! | Kind    | Override variable      | Default (when the variable is unset or empty) | Relocates                                                                  |
//! |---------|------------------------|-----------------------------------------------|----------------------------------------------------------------------------|
//! | data    | `LEGALIS_DATA_DIR`     | `<platform data dir>/legalis`                 | audit log, usage stats, checkpoints, policy, central config, **`plugins/`, `scripts/`** |
//! | config  | `LEGALIS_CONFIG_DIR`   | `<platform config dir>/legalis`               | user `config.toml`                                                         |
//! | cache   | `LEGALIS_CACHE_DIR`    | `<platform cache dir>/legalis`                | cache entries                                                              |
//! | history | `LEGALIS_HISTORY_FILE` | `<home dir>/.legalis_history`                 | REPL history file                                                          |
//!
//! What lives under the data directory (and therefore moves with
//! `LEGALIS_DATA_DIR`): the audit log, usage statistics, crash-recovery
//! checkpoints, the global policy (`policy.toml`), the central configuration
//! (`central.toml`), and also the `plugins/` and `scripts/` directories.
//! Behavior change: before [`CliDirs`] existed, `LEGALIS_DATA_DIR` relocated
//! only the audit/usage/checkpoint/policy/central state, while plugins and
//! scripts always stayed under `<platform data dir>/legalis`. Setting the
//! variable now relocates plugins and scripts as well, so previously installed
//! plugins and scripts are not visible under a custom data directory until
//! they are moved or reinstalled there.
//!
//! An override replaces the whole `<platform dir>/legalis` path (or, for the
//! history, the whole file path); it is used verbatim. Each override must name
//! a directory dedicated to legalis, not a shared parent: for example
//! `legalis clean --cache` deletes the whole cache directory, so setting
//! `LEGALIS_CACHE_DIR=~/.cache` would wipe every application's cache.
//!
//! Platform directories follow the `dirs` crate:
//! - data: `~/Library/Application Support` (macOS), `$XDG_DATA_HOME` or
//!   `~/.local/share` (Linux), `{FOLDERID_RoamingAppData}` (Windows).
//! - config: `~/Library/Application Support` (macOS), `$XDG_CONFIG_HOME` or
//!   `~/.config` (Linux), `{FOLDERID_RoamingAppData}` (Windows).
//! - cache: `~/Library/Caches` (macOS), `$XDG_CACHE_HOME` or `~/.cache`
//!   (Linux), `{FOLDERID_LocalAppData}` (Windows).
//!
//! Fallbacks when the platform directory cannot be determined:
//! - data: `<platform cache dir>/legalis`, then `<temp dir>/legalis`.
//! - config / cache: none (`None`); each call site keeps its own fallback.
//! - history: `.legalis_history` in the current directory.

use anyhow::{Context, Result};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Environment variable that overrides the CLI data directory.
pub const DATA_DIR_ENV: &str = "LEGALIS_DATA_DIR";

/// Environment variable that overrides the CLI config directory.
pub const CONFIG_DIR_ENV: &str = "LEGALIS_CONFIG_DIR";

/// Environment variable that overrides the CLI cache directory.
pub const CACHE_DIR_ENV: &str = "LEGALIS_CACHE_DIR";

/// Environment variable that overrides the REPL history file path.
pub const HISTORY_FILE_ENV: &str = "LEGALIS_HISTORY_FILE";

/// Every environment variable that redirects CLI state.
pub const ALL_DIR_ENVS: [&str; 4] = [
    DATA_DIR_ENV,
    CONFIG_DIR_ENV,
    CACHE_DIR_ENV,
    HISTORY_FILE_ENV,
];

/// Application sub-directory name appended to platform directories.
const APP_DIR_NAME: &str = "legalis";

/// File name of the REPL history under the home directory.
const HISTORY_FILE_NAME: &str = ".legalis_history";

/// The resolved set of directories used by the CLI.
///
/// Resolving does not touch the filesystem; directories are created only by
/// the accessors documented to do so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliDirs {
    data: PathBuf,
    config: Option<PathBuf>,
    cache: Option<PathBuf>,
    history: PathBuf,
}

impl CliDirs {
    /// Resolves directories from the process environment and platform defaults.
    pub fn from_env() -> Self {
        Self::from_lookup(|key| std::env::var_os(key))
    }

    /// Resolves directories using `lookup` for environment variables and the
    /// `dirs` crate for platform defaults.
    pub fn from_lookup<F>(lookup: F) -> Self
    where
        F: Fn(&str) -> Option<OsString>,
    {
        Self {
            data: resolve_data(&lookup),
            config: resolve_config(&lookup),
            cache: resolve_cache(&lookup),
            history: resolve_history(&lookup),
        }
    }

    /// All directories placed under a single root (`<root>/data`,
    /// `<root>/config`, `<root>/cache`, `<root>/history/.legalis_history`).
    ///
    /// Intended for tests and embedding; nothing is created until used.
    pub fn rooted_at(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref();
        Self {
            data: root.join("data"),
            config: Some(root.join("config")),
            cache: Some(root.join("cache")),
            history: root.join("history").join(HISTORY_FILE_NAME),
        }
    }

    /// The data directory, without creating it.
    pub fn data_root(&self) -> &Path {
        &self.data
    }

    /// The data directory, creating it if necessary.
    pub fn data_dir(&self) -> Result<PathBuf> {
        create_dir(&self.data, "data directory")?;
        Ok(self.data.clone())
    }

    /// `<data_dir>/<name>`, creating both directories.
    pub fn data_subdir(&self, name: &str) -> Result<PathBuf> {
        let dir = self.data_dir()?.join(name);
        create_dir(&dir, "directory")?;
        Ok(dir)
    }

    /// Path of the JSONL audit log (creates the data directory).
    pub fn audit_log_path(&self) -> Result<PathBuf> {
        Ok(self.data_dir()?.join("audit.jsonl"))
    }

    /// Path of the usage-statistics store (creates the data directory).
    pub fn usage_stats_path(&self) -> Result<PathBuf> {
        Ok(self.data_dir()?.join("usage_stats.json"))
    }

    /// Path of the global policy file (creates the data directory).
    pub fn policy_path(&self) -> Result<PathBuf> {
        Ok(self.data_dir()?.join("policy.toml"))
    }

    /// Path of the central configuration file (creates the data directory).
    pub fn central_config_path(&self) -> Result<PathBuf> {
        Ok(self.data_dir()?.join("central.toml"))
    }

    /// Directory of crash-recovery checkpoints (created).
    pub fn checkpoint_dir(&self) -> Result<PathBuf> {
        self.data_subdir("checkpoints")
    }

    /// Directory of installed plugins (`<data>/plugins`), not created.
    ///
    /// Follows `LEGALIS_DATA_DIR` when it is set; earlier releases always
    /// used `<platform data dir>/legalis/plugins` regardless of the variable.
    pub fn plugin_dir(&self) -> PathBuf {
        self.data.join("plugins")
    }

    /// Directory of user scripts (`<data>/scripts`), not created.
    ///
    /// Follows `LEGALIS_DATA_DIR` when it is set; earlier releases always
    /// used `<platform data dir>/legalis/scripts` regardless of the variable.
    pub fn script_dir(&self) -> PathBuf {
        self.data.join("scripts")
    }

    /// The config directory, if one could be determined. Not created.
    pub fn config_dir(&self) -> Option<&Path> {
        self.config.as_deref()
    }

    /// The user-level config file (`<config>/config.toml`), not created.
    pub fn user_config_file(&self) -> Option<PathBuf> {
        self.config.as_ref().map(|dir| dir.join("config.toml"))
    }

    /// Directory of team data (`<config>/team`), not created.
    pub fn team_dir(&self) -> Option<PathBuf> {
        self.config.as_ref().map(|dir| dir.join("team"))
    }

    /// The cache directory, if one could be determined. Not created.
    pub fn cache_dir(&self) -> Option<&Path> {
        self.cache.as_deref()
    }

    /// Directory of the offline store (`<cache>/offline`), not created.
    pub fn offline_dir(&self) -> Option<PathBuf> {
        self.cache.as_ref().map(|dir| dir.join("offline"))
    }

    /// Directory of performance profiles (`<cache>/performance`), not created.
    pub fn performance_dir(&self) -> Option<PathBuf> {
        self.cache.as_ref().map(|dir| dir.join("performance"))
    }

    /// Path of the REPL history file. Not created.
    pub fn history_file(&self) -> &Path {
        &self.history
    }
}

/// Returns the override from `key`, treating an empty value as unset.
fn env_override<F>(lookup: &F, key: &str) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<OsString>,
{
    lookup(key)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn resolve_data<F>(lookup: &F) -> PathBuf
where
    F: Fn(&str) -> Option<OsString>,
{
    if let Some(custom) = env_override(lookup, DATA_DIR_ENV) {
        custom
    } else if let Some(dir) = dirs::data_dir() {
        dir.join(APP_DIR_NAME)
    } else if let Some(dir) = dirs::cache_dir() {
        dir.join(APP_DIR_NAME)
    } else {
        std::env::temp_dir().join(APP_DIR_NAME)
    }
}

fn resolve_config<F>(lookup: &F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<OsString>,
{
    env_override(lookup, CONFIG_DIR_ENV)
        .or_else(|| dirs::config_dir().map(|d| d.join(APP_DIR_NAME)))
}

fn resolve_cache<F>(lookup: &F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<OsString>,
{
    env_override(lookup, CACHE_DIR_ENV).or_else(|| dirs::cache_dir().map(|d| d.join(APP_DIR_NAME)))
}

fn resolve_history<F>(lookup: &F) -> PathBuf
where
    F: Fn(&str) -> Option<OsString>,
{
    env_override(lookup, HISTORY_FILE_ENV).unwrap_or_else(|| {
        dirs::home_dir()
            .map(|home| home.join(HISTORY_FILE_NAME))
            .unwrap_or_else(|| PathBuf::from(HISTORY_FILE_NAME))
    })
}

fn create_dir(dir: &Path, what: &str) -> Result<()> {
    std::fs::create_dir_all(dir)
        .with_context(|| format!("Failed to create {what}: {}", dir.display()))
}

/// Returns the base directory for CLI state, creating it if necessary.
pub fn data_dir() -> Result<PathBuf> {
    CliDirs::from_env().data_dir()
}

/// Returns `<data_dir>/<name>`, creating the parent directory.
pub fn data_subdir(name: &str) -> Result<PathBuf> {
    CliDirs::from_env().data_subdir(name)
}

/// Returns the path to the JSONL audit log.
pub fn audit_log_path() -> Result<PathBuf> {
    CliDirs::from_env().audit_log_path()
}

/// Returns the path to the usage-statistics database.
pub fn usage_stats_path() -> Result<PathBuf> {
    CliDirs::from_env().usage_stats_path()
}

/// Returns the directory holding crash-recovery checkpoints.
pub fn checkpoint_dir() -> Result<PathBuf> {
    CliDirs::from_env().checkpoint_dir()
}

/// Returns the plugin directory (`<data>/plugins`, not created).
///
/// Relocated by `LEGALIS_DATA_DIR`, like all other data; earlier releases
/// ignored the variable for plugins.
pub fn plugin_dir() -> PathBuf {
    CliDirs::from_env().plugin_dir()
}

/// Returns the script directory (`<data>/scripts`, not created).
///
/// Relocated by `LEGALIS_DATA_DIR`, like all other data; earlier releases
/// ignored the variable for scripts.
pub fn script_dir() -> PathBuf {
    CliDirs::from_env().script_dir()
}

/// Returns the config directory, if determinable (not created).
pub fn config_dir() -> Option<PathBuf> {
    CliDirs::from_env().config_dir().map(Path::to_path_buf)
}

/// Returns the cache directory, if determinable (not created).
pub fn cache_dir() -> Option<PathBuf> {
    CliDirs::from_env().cache_dir().map(Path::to_path_buf)
}

/// Returns the REPL history file path (not created).
pub fn history_file() -> PathBuf {
    CliDirs::from_env().history_file().to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup_from(map: HashMap<&'static str, PathBuf>) -> impl Fn(&str) -> Option<OsString> {
        move |key| map.get(key).map(|p| p.clone().into_os_string())
    }

    fn no_env(_: &str) -> Option<OsString> {
        None
    }

    /// Pins the default locations to the platform conventions themselves,
    /// not to whatever the `dirs` crate currently returns, so a `dirs`
    /// upgrade that moved a directory (and with it users' config, audit log,
    /// plugins, scripts and cache) would fail here.
    #[cfg(target_os = "macos")]
    #[test]
    fn test_defaults_pinned_to_macos_conventions() {
        let Some(home) = dirs::home_dir() else {
            return;
        };
        let resolved = CliDirs::from_lookup(no_env);
        let support = home.join("Library").join("Application Support");
        let caches = home.join("Library").join("Caches");
        assert_eq!(resolved.data_root(), support.join("legalis"));
        assert_eq!(
            resolved.config_dir().map(Path::to_path_buf),
            Some(support.join("legalis"))
        );
        assert_eq!(
            resolved.cache_dir().map(Path::to_path_buf),
            Some(caches.join("legalis"))
        );
        assert_eq!(resolved.history_file(), home.join(".legalis_history"));
    }

    /// Linux counterpart of the macOS pin: with no XDG variables set, the
    /// XDG base-directory defaults under $HOME apply.
    #[cfg(target_os = "linux")]
    #[test]
    fn test_defaults_pinned_to_xdg_conventions() {
        let xdg_set = ["XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME"]
            .iter()
            .any(|key| std::env::var_os(key).is_some());
        let Some(home) = dirs::home_dir() else {
            return;
        };
        if xdg_set {
            return;
        }
        let resolved = CliDirs::from_lookup(no_env);
        assert_eq!(
            resolved.data_root(),
            home.join(".local").join("share").join("legalis")
        );
        assert_eq!(
            resolved.config_dir().map(Path::to_path_buf),
            Some(home.join(".config").join("legalis"))
        );
        assert_eq!(
            resolved.cache_dir().map(Path::to_path_buf),
            Some(home.join(".cache").join("legalis"))
        );
    }

    #[test]
    fn test_defaults_match_platform_dirs() {
        // These expressions are exactly what each call site used before the
        // directories were centralized; they must stay byte-for-byte equal.
        let dirs_resolved = CliDirs::from_lookup(no_env);
        if let Some(data) = dirs::data_dir() {
            assert_eq!(dirs_resolved.data_root(), data.join("legalis"));
            assert_eq!(
                dirs_resolved.plugin_dir(),
                data.join("legalis").join("plugins")
            );
            assert_eq!(
                dirs_resolved.script_dir(),
                data.join("legalis").join("scripts")
            );
        }
        assert_eq!(
            dirs_resolved.config_dir().map(Path::to_path_buf),
            dirs::config_dir().map(|d| d.join("legalis"))
        );
        assert_eq!(
            dirs_resolved.user_config_file(),
            dirs::config_dir().map(|d| d.join("legalis").join("config.toml"))
        );
        assert_eq!(
            dirs_resolved.team_dir(),
            dirs::config_dir().map(|d| d.join("legalis").join("team"))
        );
        assert_eq!(
            dirs_resolved.cache_dir().map(Path::to_path_buf),
            dirs::cache_dir().map(|d| d.join("legalis"))
        );
        assert_eq!(
            dirs_resolved.offline_dir(),
            dirs::cache_dir().map(|d| d.join("legalis").join("offline"))
        );
        assert_eq!(
            dirs_resolved.performance_dir(),
            dirs::cache_dir().map(|d| d.join("legalis").join("performance"))
        );
        assert_eq!(
            dirs_resolved.history_file(),
            dirs::home_dir()
                .map(|p| p.join(".legalis_history"))
                .unwrap_or_else(|| PathBuf::from(".legalis_history"))
        );
    }

    #[test]
    fn test_overrides_are_used_verbatim() {
        let base = std::env::temp_dir().join(format!("legalis-paths-{}", uuid::Uuid::new_v4()));
        let mut map = HashMap::new();
        map.insert(DATA_DIR_ENV, base.join("d"));
        map.insert(CONFIG_DIR_ENV, base.join("c"));
        map.insert(CACHE_DIR_ENV, base.join("k"));
        map.insert(HISTORY_FILE_ENV, base.join("h.txt"));
        let resolved = CliDirs::from_lookup(lookup_from(map));
        assert_eq!(resolved.data_root(), base.join("d"));
        assert_eq!(resolved.plugin_dir(), base.join("d").join("plugins"));
        assert_eq!(resolved.config_dir(), Some(base.join("c").as_path()));
        assert_eq!(resolved.team_dir(), Some(base.join("c").join("team")));
        assert_eq!(resolved.cache_dir(), Some(base.join("k").as_path()));
        assert_eq!(resolved.offline_dir(), Some(base.join("k").join("offline")));
        assert_eq!(resolved.history_file(), base.join("h.txt"));
        // Resolution itself never touches the filesystem.
        assert!(!base.exists());
    }

    #[test]
    fn test_empty_override_is_ignored() {
        let lookup = |key: &str| (key == CACHE_DIR_ENV).then(OsString::new);
        let resolved = CliDirs::from_lookup(lookup);
        assert_eq!(
            resolved.cache_dir().map(Path::to_path_buf),
            dirs::cache_dir().map(|d| d.join("legalis"))
        );
    }

    #[test]
    fn test_rooted_subdir_paths() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let dirs_rooted = CliDirs::rooted_at(root.path());
        let data = root.path().join("data");
        let cp = dirs_rooted.checkpoint_dir().expect("checkpoint_dir");
        assert_eq!(cp, data.join("checkpoints"));
        assert!(cp.exists());
        assert_eq!(
            dirs_rooted.audit_log_path().expect("audit"),
            data.join("audit.jsonl")
        );
        assert_eq!(
            dirs_rooted.usage_stats_path().expect("usage"),
            data.join("usage_stats.json")
        );
        assert_eq!(
            dirs_rooted.policy_path().expect("policy"),
            data.join("policy.toml")
        );
        assert_eq!(
            dirs_rooted.user_config_file(),
            Some(root.path().join("config").join("config.toml"))
        );
    }
}
