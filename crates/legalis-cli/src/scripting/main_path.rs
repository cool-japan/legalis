//! The manifest's `main` must name a file inside the installed script's own
//! directory.
//!
//! `main` is checked lexically when a script is installed and again when it
//! runs (no root, no drive prefix, no `..`), and at run time the resolved
//! path (after following symbolic links) must still lie under the script's
//! directory, so a link that points elsewhere is refused too.

use super::engine::ScriptError;
use std::path::{Component, Path, PathBuf};

fn invalid(script: &str, main: &str, reason: &str) -> ScriptError {
    ScriptError::InvalidMain {
        script: script.to_string(),
        main: main.to_string(),
        reason: reason.to_string(),
    }
}

/// Lexical check of a manifest `main`: a non-empty relative path without
/// `..` components.
pub(crate) fn check_main(script: &str, main: &str) -> Result<(), ScriptError> {
    if main.trim().is_empty() {
        return Err(invalid(script, main, "it is empty"));
    }
    let path = Path::new(main);
    if path.is_absolute() || path.has_root() {
        return Err(invalid(
            script,
            main,
            "it is absolute; give a path relative to the script directory",
        ));
    }
    for component in path.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir => {
                return Err(invalid(
                    script,
                    main,
                    "it contains `..`; main must stay inside the script directory",
                ));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(invalid(
                    script,
                    main,
                    "it is absolute; give a path relative to the script directory",
                ));
            }
        }
    }
    Ok(())
}

/// The file `main` names inside `script_dir`, refused unless it resolves
/// (following symbolic links) to a path under `script_dir`.
pub(crate) fn resolve_main(
    script_dir: &Path,
    script: &str,
    main: &str,
) -> Result<PathBuf, ScriptError> {
    check_main(script, main)?;
    let joined = script_dir.join(main);
    let canonical_dir = script_dir
        .canonicalize()
        .map_err(|source| ScriptError::Io {
            path: script_dir.display().to_string(),
            source,
        })?;
    let canonical_main = joined.canonicalize().map_err(|source| ScriptError::Io {
        path: joined.display().to_string(),
        source,
    })?;
    if !canonical_main.starts_with(&canonical_dir) || canonical_main == canonical_dir {
        return Err(invalid(
            script,
            main,
            "it resolves (through a symbolic link) to a file outside the script directory",
        ));
    }
    Ok(canonical_main)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexical_rules() {
        for ok in ["main.rhai", "./main.lua", "src/main.rhai", "a/./b.rhai"] {
            assert!(check_main("s", ok).is_ok(), "{ok}");
        }
        for bad in ["", "  ", "../x.rhai", "a/../../x.rhai", "a/.."] {
            assert!(
                matches!(check_main("s", bad), Err(ScriptError::InvalidMain { .. })),
                "{bad}"
            );
        }
        let absolute = std::env::temp_dir().join("x.rhai");
        assert!(check_main("s", &absolute.display().to_string()).is_err());
    }
}
