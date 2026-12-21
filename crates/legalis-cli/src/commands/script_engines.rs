//! `legalis script run | new | validate`: engine-aware implementations.
//!
//! Rhai (`.rhai`) is built in and the default; Lua (`.lua`) runs through the
//! `legalis-lua` binary of the `legalis-adapter-lua` crate.

use crate::scripting::engine::{self, EngineKind, ScriptError, ScriptInput, ScriptOutcome};
use crate::scripting::{ScriptContext, ScriptManager, ScriptPermissions, templates};
use anyhow::Result;
use colored::Colorize;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// Run a script file (engine by extension, default permissions) or an
/// installed script by name (engine and permissions from its manifest).
/// Returns the outcome; the caller decides how to exit.
pub fn run_script(script: &str, args: &[String]) -> Result<ScriptOutcome> {
    let mut manager = ScriptManager::new()?;
    manager.discover_scripts()?;
    let mut context = ScriptContext {
        args: args.to_vec(),
        env: HashMap::new(),
        cwd: std::env::current_dir()?,
    };

    let path = Path::new(script);
    if path.is_file() {
        return manager.execute_file(path, context, &ScriptPermissions::default());
    }
    let manifest = manager
        .get_script(script)
        .ok_or_else(|| anyhow::anyhow!("Script '{}' not found", script))?;
    if manifest.permissions.env {
        // The manifest grants `env`: expose this process's environment.
        // Entries whose name or value is not UTF-8 are skipped.
        context.env = std::env::vars_os()
            .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
            .collect();
    }
    manager.execute_script_outcome(script, context)
}

/// Print an outcome the way `legalis script run` does.
pub fn print_outcome(outcome: &ScriptOutcome) {
    let result = &outcome.result;
    if !result.stdout.is_empty() {
        println!("\n{}", "Output:".bold());
        print!("{}", result.stdout);
        if !result.stdout.ends_with('\n') {
            println!();
        }
        if outcome.output_truncated {
            println!("{}", "(output truncated)".dimmed());
        }
    }
    if !outcome.value.is_null() {
        println!("\n{} {}", "Return value:".bold(), outcome.value);
    }
    if !result.stderr.is_empty() {
        eprintln!("\n{}", "Errors:".red().bold());
        eprintln!("{}", result.stderr);
    }
    println!(
        "\n{} Execution completed in {}ms ({} engine)",
        if result.exit_code == 0 {
            "✓".green()
        } else {
            "✗".red()
        },
        result.execution_time_ms,
        outcome.engine
    );
}

/// Create a new script directory from a template for `engine`.
pub fn new_script(
    name: &str,
    template: &crate::ScriptTemplate,
    engine: EngineKind,
    output: Option<&str>,
) -> Result<()> {
    let output_dir = output.unwrap_or(".");
    let script_dir = Path::new(output_dir).join(name);

    if script_dir.exists() {
        anyhow::bail!("Script directory already exists: {}", script_dir.display());
    }

    fs::create_dir_all(&script_dir)?;
    fs::write(
        script_dir.join("script.toml"),
        templates::manifest(name, engine),
    )?;
    let main = format!("main.{}", engine.default_extension());
    fs::write(
        script_dir.join(&main),
        templates::template_source(template, engine),
    )?;

    println!("{}", "✓ Script created successfully!".green().bold());
    println!("  Location: {}", script_dir.display().to_string().yellow());
    println!("  Engine: {}", engine.name().yellow());
    if engine == EngineKind::Lua {
        println!(
            "  {}",
            "Lua scripts run through the legalis-lua binary (crate legalis-adapter-lua).".dimmed()
        );
    }
    println!("\n{}", "Next steps:".cyan());
    println!("  1. Edit the script.toml to configure permissions");
    println!("  2. Edit {} to implement your script logic", main);
    println!(
        "  3. Run {} to test",
        format!("legalis script run --script {}/{}", name, main).bold()
    );

    Ok(())
}

/// Validate a script by compiling it, never executing it: Rhai through
/// `Engine::compile`, Lua through `legalis-lua validate`.
pub fn validate_script(script: &str) -> Result<()> {
    println!("{}", "Validating script...".cyan().bold());
    println!("  Script: {}", script.yellow());

    let path = Path::new(script);
    if !path.is_file() {
        anyhow::bail!("Failed to read script file: {}", script);
    }
    let kind = EngineKind::for_path(path)?;
    let engine = engine::engine_for(kind)?;
    match engine.validate(&ScriptInput::file(path)) {
        Ok(()) => {
            println!(
                "\n{} Script is valid! ({} engine, compiled without running)",
                "✓".green().bold(),
                kind
            );
            Ok(())
        }
        Err(ScriptError::Syntax { engine, message }) => {
            println!(
                "\n{} Script validation failed ({} engine):",
                "✗".red().bold(),
                engine
            );
            println!("{}", format!("  {}", message).red());
            anyhow::bail!("Script validation failed")
        }
        Err(other) => Err(other.into()),
    }
}
