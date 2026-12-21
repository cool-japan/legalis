//! Scripting support for custom commands and automation.
//!
//! Two engines run scripts, chosen per script by the manifest's `engine`
//! field or by file extension:
//!
//! - **Rhai** (`.rhai`, the default): Pure Rust, built in, see
//!   [`rhai_engine`];
//! - **Lua** (`.lua`): runs in the sandboxed `legalis-lua` binary of the
//!   `legalis-adapter-lua` crate (a separate install, because it links C
//!   Lua), see [`lua_external`].
//!
//! Permissions are enforced the same way by both: `filesystem = true`
//! unlocks file functions confined to the working directory, `env = true`
//! exposes the supplied environment entries, and `network` / `process` are
//! refused with a typed [`ScriptError`].

pub mod engine;
#[cfg(test)]
mod hardening_tests;
mod heap_gauge;
pub mod lua_external;
pub mod lua_locate;
pub mod lua_protocol;
mod main_path;
mod regular_file;
pub mod rhai_engine;
mod rhai_fs;
pub mod templates;

pub use engine::{
    EngineKind, FailureKind, ScriptEngine, ScriptError, ScriptFailure, ScriptInput, ScriptOutcome,
};
pub use lua_external::ExternalLuaEngine;
pub use rhai_engine::RhaiEngine;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Script metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptManifest {
    /// Script name
    pub name: String,

    /// Script version
    pub version: String,

    /// Script description
    pub description: String,

    /// Script author
    pub author: String,

    /// Main script file. Its extension selects the engine (`.rhai` or
    /// `.lua`) unless the manifest has an `engine = "rhai" | "lua"` field;
    /// see [`ScriptManager::script_engine`].
    pub main: String,

    /// Required Legalis version
    #[serde(default)]
    pub requires: Option<String>,

    /// Script dependencies
    #[serde(default)]
    pub dependencies: Vec<String>,

    /// Script permissions
    #[serde(default)]
    pub permissions: ScriptPermissions,
}

/// Script permissions for sandboxing.
///
/// Each permission either unlocks a confined host API or makes the engine
/// refuse the script with a typed [`ScriptError`]; none is accepted and
/// ignored. A key that is not one of the six below (for example a
/// misspelled `timout`) makes the manifest fail to load with an error
/// naming the key, instead of silently falling back to a default. The
/// default is the same as an empty `[permissions]` table: nothing granted,
/// 30 s timeout, 100 MiB memory limit.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptPermissions {
    /// Allow file access, confined to the script's working directory
    #[serde(default)]
    pub filesystem: bool,

    /// Allow network access (not implemented: scripts asking for it are
    /// refused)
    #[serde(default)]
    pub network: bool,

    /// Allow process execution (not implemented: scripts asking for it are
    /// refused)
    #[serde(default)]
    pub process: bool,

    /// Allow environment variable access
    #[serde(default)]
    pub env: bool,

    /// Maximum execution time in seconds
    #[serde(default = "default_timeout")]
    pub timeout: u64,

    /// Memory limit in MiB.
    ///
    /// Lua: the adapter's allocator limit for the whole Lua state. Rhai
    /// (in-process, which has no per-engine allocator): when the host
    /// program has registered a heap gauge with
    /// [`rhai_engine::register_heap_gauge`] (the `legalis` binary does), the
    /// growth of the live heap during the run is bounded by this value; in
    /// every case each single string is capped at a quarter of it (at most
    /// 16 MiB) and each array or map at one element per 64 bytes of it (at
    /// most one million).
    #[serde(default = "default_memory_limit")]
    pub memory_limit: usize,
}

fn default_timeout() -> u64 {
    30
}

fn default_memory_limit() -> usize {
    100
}

impl Default for ScriptPermissions {
    fn default() -> Self {
        Self {
            filesystem: false,
            network: false,
            process: false,
            env: false,
            timeout: default_timeout(),
            memory_limit: default_memory_limit(),
        }
    }
}

/// The optional `engine` field of `script.toml`, read next to
/// [`ScriptManifest`] (which ignores unknown keys) so that the manifest type
/// keeps its fields.
#[derive(Debug, Default, Deserialize)]
struct EngineHint {
    #[serde(default)]
    engine: Option<EngineKind>,
}

/// Script execution context.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptContext {
    /// Arguments passed to the script
    pub args: Vec<String>,

    /// Environment variables
    pub env: HashMap<String, String>,

    /// Working directory
    pub cwd: PathBuf,
}

/// Script execution result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptResult {
    /// Exit code
    pub exit_code: i32,

    /// Standard output
    pub stdout: String,

    /// Standard error
    pub stderr: String,

    /// Execution time in milliseconds
    pub execution_time_ms: u128,
}

/// Script manager for discovering and executing scripts (Rhai and Lua).
pub struct ScriptManager {
    script_dir: PathBuf,
    scripts: HashMap<String, ScriptManifest>,
    engines: HashMap<String, Option<EngineKind>>,
}

impl ScriptManager {
    /// Create a new script manager.
    pub fn new() -> Result<Self> {
        Self::new_at(Self::script_directory()?)
    }

    /// Create a script manager rooted at `script_dir`.
    pub fn new_at(script_dir: impl Into<PathBuf>) -> Result<Self> {
        let script_dir = script_dir.into();

        if !script_dir.exists() {
            fs::create_dir_all(&script_dir).with_context(|| {
                format!(
                    "Failed to create script directory: {}",
                    script_dir.display()
                )
            })?;
        }

        Ok(Self {
            script_dir,
            scripts: HashMap::new(),
            engines: HashMap::new(),
        })
    }

    /// Get the script directory path.
    pub fn script_directory() -> Result<PathBuf> {
        Ok(crate::paths::script_dir())
    }

    /// Discover and load all scripts from the script directory.
    pub fn discover_scripts(&mut self) -> Result<usize> {
        let mut count = 0;

        if !self.script_dir.exists() {
            return Ok(0);
        }

        for entry in fs::read_dir(&self.script_dir)? {
            let entry = entry?;
            let path = entry.path();

            if path.is_dir() {
                let manifest_path = path.join("script.toml");
                if manifest_path.exists() {
                    match self.load_script_manifest(&manifest_path) {
                        Ok((manifest, engine)) => {
                            self.engines.insert(manifest.name.clone(), engine);
                            self.scripts.insert(manifest.name.clone(), manifest);
                            count += 1;
                        }
                        Err(e) => {
                            // `{:#}` prints the whole cause chain, so a
                            // manifest error names the offending key.
                            eprintln!(
                                "Warning: Failed to load script from {}: {:#}",
                                path.display(),
                                e
                            );
                        }
                    }
                }
            }
        }

        Ok(count)
    }

    /// Load a script manifest and its optional `engine` field from a file.
    fn load_script_manifest(
        &self,
        manifest_path: &Path,
    ) -> Result<(ScriptManifest, Option<EngineKind>)> {
        let content = fs::read_to_string(manifest_path).with_context(|| {
            format!(
                "Failed to read script manifest: {}",
                manifest_path.display()
            )
        })?;

        let manifest: ScriptManifest = toml::from_str(&content).with_context(|| {
            format!(
                "Failed to parse script manifest: {}",
                manifest_path.display()
            )
        })?;

        let hint: EngineHint = toml::from_str(&content).with_context(|| {
            format!(
                "Invalid `engine` in script manifest {} (expected \"rhai\" or \"lua\")",
                manifest_path.display()
            )
        })?;

        Ok((manifest, hint.engine))
    }

    /// Get a script by name.
    pub fn get_script(&self, name: &str) -> Option<&ScriptManifest> {
        self.scripts.get(name)
    }

    /// List all available scripts.
    pub fn list_scripts(&self) -> Vec<&ScriptManifest> {
        self.scripts.values().collect()
    }

    /// The engine of an installed script: the manifest's `engine` field when
    /// present, otherwise inferred from the extension of `main`.
    pub fn script_engine(&self, name: &str) -> Result<EngineKind, ScriptError> {
        let manifest = self
            .get_script(name)
            .ok_or_else(|| ScriptError::UnknownEngine {
                script: name.to_string(),
            })?;
        match self.engines.get(name).copied().flatten() {
            Some(kind) => Ok(kind),
            None => EngineKind::for_path(Path::new(&manifest.main)),
        }
    }

    /// Execute a script with the given context.
    ///
    /// The engine is chosen by the manifest (see [`Self::script_engine`]);
    /// Lua scripts need the `legalis-lua` adapter binary.
    pub fn execute_script(&self, name: &str, context: ScriptContext) -> Result<ScriptResult> {
        self.execute_script_outcome(name, context)
            .map(|outcome| outcome.result)
    }

    /// Execute an installed script and return the full outcome (including
    /// the return value and the failure kind).
    pub fn execute_script_outcome(
        &self,
        name: &str,
        context: ScriptContext,
    ) -> Result<ScriptOutcome> {
        let manifest = self
            .get_script(name)
            .ok_or_else(|| anyhow::anyhow!("Script '{}' not found", name))?;

        let script_path =
            main_path::resolve_main(&self.script_dir.join(name), name, &manifest.main)?;
        regular_file::require_regular_path(&script_path)?;

        let kind = self.script_engine(name)?;
        let engine = engine::engine_for(kind)?;
        Ok(engine.execute(
            &ScriptInput::file(script_path),
            &context,
            &manifest.permissions,
        )?)
    }

    /// Execute a script file; the engine is chosen by its extension.
    pub fn execute_file(
        &self,
        path: &Path,
        context: ScriptContext,
        permissions: &ScriptPermissions,
    ) -> Result<ScriptOutcome> {
        let engine = engine::engine_for(EngineKind::for_path(path)?)?;
        Ok(engine.execute(&ScriptInput::file(path), &context, permissions)?)
    }

    /// Execute Lua script content.
    ///
    /// Lua now runs in the sandboxed `legalis-lua` binary of the
    /// `legalis-adapter-lua` crate; this returns an error (a
    /// [`ScriptError::AdapterNotFound`] inside the `anyhow::Error`) when the
    /// adapter is not installed. Captured `print` output is in
    /// [`ScriptResult::stdout`].
    #[deprecated(
        since = "0.1.7",
        note = "Lua runs through the external legalis-lua adapter; use ScriptManager::execute_file or scripting::engine::engine_for(EngineKind::Lua). Rhai (.rhai) is the built-in engine."
    )]
    pub fn execute_lua_script(
        &self,
        script: &str,
        context: ScriptContext,
        permissions: &ScriptPermissions,
    ) -> Result<ScriptResult> {
        let engine = ExternalLuaEngine::locate()?;
        let outcome = engine.execute(
            &ScriptInput::source("script.lua", script),
            &context,
            permissions,
        )?;
        Ok(outcome.result)
    }

    /// Install a script from a directory.
    pub fn install_script(&mut self, source_dir: &Path) -> Result<()> {
        let manifest_path = source_dir.join("script.toml");

        if !manifest_path.exists() {
            anyhow::bail!("No script.toml found in {}", source_dir.display());
        }

        let (manifest, engine) = self.load_script_manifest(&manifest_path)?;
        main_path::check_main(&manifest.name, &manifest.main)?;

        let target_dir = self.script_dir.join(&manifest.name);

        if target_dir.exists() {
            anyhow::bail!("Script {} is already installed", manifest.name);
        }

        // Copy script directory to scripts folder
        copy_dir_all(source_dir, &target_dir)?;

        self.engines.insert(manifest.name.clone(), engine);
        self.scripts.insert(manifest.name.clone(), manifest);

        Ok(())
    }

    /// Uninstall a script by name.
    pub fn uninstall_script(&mut self, name: &str) -> Result<()> {
        if !self.scripts.contains_key(name) {
            anyhow::bail!("Script {} is not installed", name);
        }

        let script_dir = self.script_dir.join(name);

        if script_dir.exists() {
            fs::remove_dir_all(&script_dir).with_context(|| {
                format!(
                    "Failed to remove script directory: {}",
                    script_dir.display()
                )
            })?;
        }

        self.scripts.remove(name);
        self.engines.remove(name);

        Ok(())
    }

    /// Get built-in scripts library (Rhai scripts).
    pub fn get_builtin_scripts() -> Vec<BuiltinScript> {
        templates::builtin_scripts()
    }
}

impl Default for ScriptManager {
    /// A manager for the default script directory. If that directory cannot
    /// be created, the manager starts empty (discovery then finds nothing)
    /// instead of panicking.
    fn default() -> Self {
        Self::new().unwrap_or_else(|_| Self {
            script_dir: crate::paths::script_dir(),
            scripts: HashMap::new(),
            engines: HashMap::new(),
        })
    }
}

/// Built-in script definition.
#[derive(Debug, Clone)]
pub struct BuiltinScript {
    pub name: String,
    pub description: String,
    pub code: String,
}

/// Copy a directory recursively.
fn copy_dir_all(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;

    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());

        if ty.is_dir() {
            copy_dir_all(&src_path, &dst_path)?;
        } else {
            fs::copy(&src_path, &dst_path)?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_script_manager_creation() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let manager = ScriptManager::new_at(root.path().join("scripts"));
        assert!(manager.is_ok());
    }

    #[test]
    #[allow(deprecated)]
    fn test_lua_execution_goes_through_the_adapter() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let manager = ScriptManager::new_at(root.path().join("scripts")).expect("manager");
        let context = ScriptContext {
            args: vec!["test".to_string()],
            env: HashMap::new(),
            cwd: root.path().to_path_buf(),
        };

        let permissions = ScriptPermissions::default();
        let script = r#"
            print("Hello from Lua!")
            return 42
        "#;

        match (
            ExternalLuaEngine::locate(),
            manager.execute_lua_script(script, context, &permissions),
        ) {
            // The adapter is installed: the script really runs.
            (Ok(_), Ok(result)) => {
                assert_eq!(result.exit_code, 0, "{}", result.stderr);
                assert!(result.stdout.contains("Hello from Lua!"));
            }
            // Not installed: a typed error, never a fake success.
            (Err(_), Err(error)) => {
                assert!(matches!(
                    error.downcast_ref::<ScriptError>(),
                    Some(ScriptError::AdapterNotFound { .. })
                ));
            }
            (located, result) => panic!("inconsistent: {located:?} / {result:?}"),
        }
    }

    fn install(
        manager: &mut ScriptManager,
        root: &Path,
        name: &str,
        manifest_extra: &str,
        main: &str,
        code: &str,
    ) {
        let src = root.join(format!("src-{name}"));
        fs::create_dir_all(&src).expect("mkdir");
        fs::write(
            src.join("script.toml"),
            format!(
                "name = \"{name}\"\nversion = \"0.1.0\"\ndescription = \"d\"\nauthor = \"a\"\nmain = \"{main}\"\n{manifest_extra}"
            ),
        )
        .expect("manifest");
        fs::write(src.join(main), code).expect("main");
        manager.install_script(&src).expect("install");
    }

    #[test]
    fn engine_comes_from_manifest_or_main_extension() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let mut manager = ScriptManager::new_at(root.path().join("scripts")).expect("manager");
        install(
            &mut manager,
            root.path(),
            "legacy",
            "",
            "main.lua",
            "print('x')",
        );
        install(
            &mut manager,
            root.path(),
            "modern",
            "",
            "main.rhai",
            "print(\"x\");",
        );
        install(
            &mut manager,
            root.path(),
            "explicit",
            "engine = \"rhai\"\n",
            "entry.script",
            "40 + 2",
        );
        assert_eq!(manager.script_engine("legacy").ok(), Some(EngineKind::Lua));
        assert_eq!(manager.script_engine("modern").ok(), Some(EngineKind::Rhai));
        assert_eq!(
            manager.script_engine("explicit").ok(),
            Some(EngineKind::Rhai)
        );

        // Discovery from disk sees the same.
        let mut fresh = ScriptManager::new_at(root.path().join("scripts")).expect("manager");
        assert_eq!(fresh.discover_scripts().expect("discover"), 3);
        assert_eq!(fresh.script_engine("legacy").ok(), Some(EngineKind::Lua));
        assert_eq!(fresh.script_engine("explicit").ok(), Some(EngineKind::Rhai));

        let context = ScriptContext {
            args: Vec::new(),
            env: HashMap::new(),
            cwd: root.path().to_path_buf(),
        };
        let outcome = fresh
            .execute_script_outcome("explicit", context.clone())
            .expect("runs");
        assert_eq!(outcome.value, serde_json::json!(42));
        let result = fresh.execute_script("modern", context).expect("runs");
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "x\n");
    }

    #[test]
    fn invalid_engine_field_is_rejected() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let src = root.path().join("bad");
        fs::create_dir_all(&src).expect("mkdir");
        fs::write(
            src.join("script.toml"),
            "name = \"bad\"\nversion = \"0.1.0\"\ndescription = \"d\"\nauthor = \"a\"\nmain = \"main.rhai\"\nengine = \"python\"\n",
        )
        .expect("manifest");
        let mut manager = ScriptManager::new_at(root.path().join("scripts")).expect("manager");
        let error = manager.install_script(&src).expect_err("rejected");
        assert!(error.to_string().contains("engine"), "{error}");
    }

    #[test]
    fn default_permissions_match_an_empty_table() {
        let parsed: ScriptPermissions = toml::from_str("").expect("parse");
        let default = ScriptPermissions::default();
        assert_eq!(parsed.timeout, default.timeout);
        assert_eq!(parsed.memory_limit, default.memory_limit);
        assert_eq!(default.timeout, 30);
        assert_eq!(default.memory_limit, 100);
        assert!(!default.filesystem && !default.network && !default.process && !default.env);
    }

    #[test]
    fn test_builtin_scripts() {
        let scripts = ScriptManager::get_builtin_scripts();
        assert!(!scripts.is_empty());
        assert!(scripts.iter().any(|s| s.name == "hello"));
    }
}
