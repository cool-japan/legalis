//! Finding the `legalis-lua` adapter binary.
//!
//! Order: the `LEGALIS_LUA_BIN` variable (when set it must name an existing
//! file; there is no fallback, so a wrong value is reported instead of
//! silently replaced), then the directory of the running `legalis`
//! executable, then every directory on `PATH`.

use super::engine::ScriptError;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Variable naming the adapter binary explicitly.
pub const LUA_BIN_ENV: &str = "LEGALIS_LUA_BIN";

/// File name of the adapter binary on this platform.
pub fn adapter_file_name() -> String {
    format!("legalis-lua{}", std::env::consts::EXE_SUFFIX)
}

/// Locate the adapter from the process environment.
pub fn locate_adapter() -> Result<PathBuf, ScriptError> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    locate_adapter_with(
        std::env::var_os(LUA_BIN_ENV),
        exe_dir.as_deref(),
        std::env::var_os("PATH"),
    )
}

/// Make a found path absolute against the current working directory, so a
/// child later spawned with another `current_dir` runs the same file (Rust
/// leaves relative program resolution after `current_dir` platform-specific).
/// Falls back to the path as found only if the working directory is gone.
fn absolute(path: PathBuf) -> PathBuf {
    std::path::absolute(&path).unwrap_or(path)
}

/// Locate the adapter from explicit inputs (testable without touching the
/// process environment).
pub fn locate_adapter_with(
    env_bin: Option<OsString>,
    exe_dir: Option<&Path>,
    path_var: Option<OsString>,
) -> Result<PathBuf, ScriptError> {
    if let Some(explicit) = env_bin.filter(|value| !value.is_empty()) {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Ok(absolute(path));
        }
        return Err(ScriptError::AdapterNotFound {
            searched: vec![format!("{LUA_BIN_ENV}={}", path.display())],
        });
    }

    let name = adapter_file_name();
    let mut searched = Vec::new();
    if let Some(dir) = exe_dir {
        let candidate = dir.join(&name);
        if candidate.is_file() {
            return Ok(absolute(candidate));
        }
        searched.push(candidate.display().to_string());
    }
    if let Some(path_var) = path_var {
        for dir in std::env::split_paths(&path_var) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            let candidate = dir.join(&name);
            if candidate.is_file() {
                return Ok(absolute(candidate));
            }
        }
        searched.push("PATH".to_string());
    }
    searched.insert(0, format!("{LUA_BIN_ENV} (unset)"));
    Err(ScriptError::AdapterNotFound { searched })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path) {
        std::fs::write(path, b"").expect("create fake adapter");
    }

    #[test]
    fn explicit_variable_wins_and_must_exist() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let explicit = root.path().join("custom-lua");
        touch(&explicit);
        let sibling_dir = root.path().join("bin");
        std::fs::create_dir_all(&sibling_dir).expect("mkdir");
        touch(&sibling_dir.join(adapter_file_name()));

        let found = locate_adapter_with(
            Some(explicit.clone().into_os_string()),
            Some(&sibling_dir),
            None,
        )
        .expect("found");
        assert_eq!(found, explicit);

        // A set but wrong variable is an error, never a silent fallback.
        let missing = root.path().join("missing");
        let error = locate_adapter_with(
            Some(missing.clone().into_os_string()),
            Some(&sibling_dir),
            None,
        );
        match error {
            Err(ScriptError::AdapterNotFound { searched }) => {
                assert!(searched[0].contains(LUA_BIN_ENV));
                assert!(searched[0].contains("missing"));
            }
            other => panic!("expected AdapterNotFound, got {other:?}"),
        }
    }

    #[test]
    fn sibling_of_executable_then_path() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let exe_dir = root.path().join("exe");
        let path_dir = root.path().join("path");
        std::fs::create_dir_all(&exe_dir).expect("mkdir");
        std::fs::create_dir_all(&path_dir).expect("mkdir");
        touch(&path_dir.join(adapter_file_name()));
        let path_var = std::env::join_paths([path_dir.clone()]).expect("join");

        let found =
            locate_adapter_with(None, Some(&exe_dir), Some(path_var.clone())).expect("found");
        assert_eq!(found, path_dir.join(adapter_file_name()));

        touch(&exe_dir.join(adapter_file_name()));
        let found = locate_adapter_with(None, Some(&exe_dir), Some(path_var)).expect("found");
        assert_eq!(found, exe_dir.join(adapter_file_name()));
    }

    /// A relative value is resolved against the process working directory
    /// at lookup time, so a later spawn with another `current_dir` still
    /// runs the file that was found.
    #[test]
    fn relative_results_are_made_absolute() {
        let cwd = std::env::current_dir().expect("cwd");
        // Under cargo/nextest the working directory is the crate root.
        if !cwd.join("Cargo.toml").is_file() {
            eprintln!("skipped: no Cargo.toml in the working directory");
            return;
        }
        let found =
            locate_adapter_with(Some(OsString::from("Cargo.toml")), None, None).expect("found");
        assert!(found.is_absolute(), "{}", found.display());
        assert_eq!(found, cwd.join("Cargo.toml"));
    }

    #[test]
    fn nothing_found_lists_the_search() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let path_var = std::env::join_paths([root.path().to_path_buf()]).expect("join");
        let error = locate_adapter_with(Some(OsString::new()), Some(root.path()), Some(path_var));
        match error {
            Err(ScriptError::AdapterNotFound { searched }) => {
                assert_eq!(searched.len(), 3, "{searched:?}");
                assert!(searched.iter().any(|s| s == "PATH"));
            }
            other => panic!("expected AdapterNotFound, got {other:?}"),
        }
    }
}
