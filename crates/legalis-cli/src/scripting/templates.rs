//! Built-in scripts and the templates of `legalis script new`.
//!
//! Rhai is the default engine; the Lua templates remain available through
//! `legalis script new --engine lua` (they run through the `legalis-lua`
//! adapter).

use super::BuiltinScript;
use super::engine::EngineKind;
use crate::ScriptTemplate;

/// The built-in script library (Rhai).
pub fn builtin_scripts() -> Vec<BuiltinScript> {
    vec![
        BuiltinScript {
            name: "hello".to_string(),
            description: "Hello world example script".to_string(),
            code: r#"
print("Hello from Legalis Rhai script!");
print(`Arguments: ${join(args, ", ")}`);

fn join(items, separator) {
    let text = "";
    for (item, i) in items {
        if i > 0 { text += separator; }
        text += item;
    }
    text
}
"#
            .to_string(),
        },
        BuiltinScript {
            name: "batch-verify".to_string(),
            description: "Batch verify multiple statute files".to_string(),
            code: r#"
// Batch verification script
print("Batch verifying statutes...");
for file in args {
    print(`Verifying: ${file}`);
}
print("Done!");
"#
            .to_string(),
        },
        BuiltinScript {
            name: "report-gen".to_string(),
            description: "Generate custom reports".to_string(),
            code: r#"
// Report generation script
print("Generating report...");
print(`Working directory: ${cwd}`);
print("Report generated successfully!");
"#
            .to_string(),
        },
    ]
}

/// Source of the `template` for `engine`.
pub fn template_source(template: &ScriptTemplate, engine: EngineKind) -> &'static str {
    match engine {
        EngineKind::Lua => lua_template(template),
        EngineKind::Rhai => rhai_template(template),
    }
}

fn rhai_template(template: &ScriptTemplate) -> &'static str {
    match template {
        ScriptTemplate::Basic => {
            r#"// Basic Legalis Script (Rhai)
// `args` is a 0-based array of strings; `env` and `cwd` are also available.
let who = if args.len() > 0 { args[0] } else { "Legalis" };
print(`Hello from ${who}`);

let joined = "";
for (arg, i) in args {
    if i > 0 { joined += ", "; }
    joined += arg;
}
print(`Arguments: ${joined}`);
"#
        }
        ScriptTemplate::Batch => {
            r#"// Batch Processing Script (Rhai)
print("Batch processing script");
print(`Processing ${args.len()} items...`);

for (item, i) in args {
    print(`Processing item ${i + 1}: ${item}`);
}

print("Batch processing complete!");
"#
        }
        ScriptTemplate::Report => {
            r#"// Report Generation Script (Rhai)
print("=== Legalis Report ===");
print(`Generated at: ${date()}`);
print(`Working directory: ${cwd}`);
print("");
print(`Arguments provided: ${args.len()}`);
for (arg, i) in args {
    print(`  ${i + 1}. ${arg}`);
}
print("");
print("=== End of Report ===");
"#
        }
        ScriptTemplate::Transform => {
            r#"// Data Transformation Script (Rhai)
let input = if args.len() > 0 { args[0] } else { "none" };
let output = if args.len() > 1 { args[1] } else { "none" };
print("Data transformation script");
print(`Input: ${input}`);
print(`Output: ${output}`);
print("");
print("Transformation complete!");
"#
        }
    }
}

fn lua_template(template: &ScriptTemplate) -> &'static str {
    match template {
        ScriptTemplate::Basic => {
            r#"-- Basic Legalis Script (Lua, run by the legalis-lua adapter)
print("Hello from", args[1] or "Legalis")
print("Arguments:", table.concat(args, ", "))
"#
        }
        ScriptTemplate::Batch => {
            r#"-- Batch Processing Script (Lua, run by the legalis-lua adapter)
print("Batch processing script")
print("Processing", #args, "items...")

for i, item in ipairs(args) do
    print("Processing item", i, ":", item)
end

print("Batch processing complete!")
"#
        }
        ScriptTemplate::Report => {
            r#"-- Report Generation Script (Lua, run by the legalis-lua adapter)
print("=== Legalis Report ===")
print("Generated at:", os.date())
print("Working directory:", cwd)
print()
print("Arguments provided:", #args)
for i, arg in ipairs(args) do
    print("  " .. i .. ". " .. arg)
end
print()
print("=== End of Report ===")
"#
        }
        ScriptTemplate::Transform => {
            r#"-- Data Transformation Script (Lua, run by the legalis-lua adapter)
print("Data transformation script")
print("Input:", args[1] or "none")
print("Output:", args[2] or "none")
print()
print("Transformation complete!")
"#
        }
    }
}

/// The `script.toml` written by `legalis script new`.
pub fn manifest(name: &str, engine: EngineKind) -> String {
    format!(
        r#"name = "{name}"
version = "0.1.0"
description = "A new Legalis script"
author = "Your Name"
main = "main.{ext}"
engine = "{engine}"

# Permissions: each one unlocks a confined host API or the script is refused.
# filesystem = true grants file access inside the working directory only;
# network and process are not implemented and are rejected when true.
[permissions]
filesystem = false
network = false
process = false
env = false
timeout = 30
memory_limit = 100
"#,
        ext = engine.default_extension(),
        engine = engine.name(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripting::engine::{ScriptEngine, ScriptInput};
    use crate::scripting::rhai_engine::RhaiEngine;
    use crate::scripting::{ScriptContext, ScriptManifest, ScriptPermissions};
    use std::collections::HashMap;

    const TEMPLATES: [ScriptTemplate; 4] = [
        ScriptTemplate::Basic,
        ScriptTemplate::Batch,
        ScriptTemplate::Report,
        ScriptTemplate::Transform,
    ];

    fn run_rhai(code: &str) -> crate::scripting::engine::ScriptOutcome {
        let root = tempfile::TempDir::new().expect("tempdir");
        let context = ScriptContext {
            args: vec!["alpha.legalis".to_string(), "beta.legalis".to_string()],
            env: HashMap::new(),
            cwd: root.path().to_path_buf(),
        };
        RhaiEngine::new()
            .execute(
                &ScriptInput::source("t.rhai", code),
                &context,
                &ScriptPermissions::default(),
            )
            .expect("accepted")
    }

    #[test]
    fn builtin_scripts_are_rhai_and_run() {
        let scripts = builtin_scripts();
        assert!(scripts.iter().any(|s| s.name == "hello"));
        for script in scripts {
            RhaiEngine::new()
                .validate(&ScriptInput::source(&script.name, &script.code))
                .expect("compiles");
            let outcome = run_rhai(&script.code);
            assert!(
                outcome.is_success(),
                "{}: {:?}",
                script.name,
                outcome.failure
            );
        }
        let hello = run_rhai(&builtin_scripts()[0].code);
        assert!(
            hello
                .result
                .stdout
                .contains("Arguments: alpha.legalis, beta.legalis")
        );
    }

    #[test]
    fn rhai_templates_run() {
        for template in TEMPLATES {
            let code = template_source(&template, EngineKind::Rhai);
            let outcome = run_rhai(code);
            assert!(outcome.is_success(), "{template:?}: {:?}", outcome.failure);
            assert!(!outcome.result.stdout.is_empty());
        }
        let basic = run_rhai(template_source(&ScriptTemplate::Basic, EngineKind::Rhai));
        assert!(basic.result.stdout.contains("Hello from alpha.legalis"));
    }

    #[test]
    fn lua_templates_are_lua() {
        for template in TEMPLATES {
            let code = template_source(&template, EngineKind::Lua);
            assert!(code.starts_with("--"), "{template:?}");
        }
    }

    #[test]
    fn manifest_parses_and_names_the_engine() {
        for engine in EngineKind::ALL {
            let text = manifest("demo", engine);
            let parsed: ScriptManifest = toml::from_str(&text).expect("manifest parses");
            assert_eq!(parsed.main, format!("main.{}", engine.default_extension()));
            assert_eq!(parsed.permissions.timeout, 30);
            assert!(text.contains(&format!("engine = \"{}\"", engine.name())));
        }
    }
}
