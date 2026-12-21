//! Script engine integration tests: Rhai in-process, Lua through the
//! `legalis-lua` adapter binary.
//!
//! Every command runs in a hermetic [`common::TestEnv`]. The Lua tests take
//! the adapter binary from `LEGALIS_LUA_BIN` in this test process's
//! environment (set it on the test command line, e.g.
//! `LEGALIS_LUA_BIN=$PWD/target/debug/legalis-lua cargo nextest run ...`).
//! `TestEnv` scrubs every `LEGALIS_*` variable, so the value is re-added
//! explicitly. When it is unset, tests that need the real adapter print a
//! skip message and return, and the other tests point the variable at a
//! path that does not exist, so a stray `legalis-lua` next to the test
//! binaries can never be picked up by accident.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

mod common;

use common::TestEnv;

/// The adapter binary given on the test command line, if any.
fn adapter_bin() -> Option<PathBuf> {
    std::env::var_os("LEGALIS_LUA_BIN")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// A `legalis` command in `dir` with `LEGALIS_LUA_BIN` set to `lua_bin`.
fn cmd_in(env: &TestEnv, dir: &Path, lua_bin: &Path) -> Command {
    let mut cmd = env.cmd_no_color();
    cmd.current_dir(dir);
    cmd.env("LEGALIS_LUA_BIN", lua_bin);
    cmd
}

/// A path that is guaranteed not to hold an adapter binary.
fn missing_adapter(env: &TestEnv) -> PathBuf {
    env.path().join("no-such-dir").join("legalis-lua")
}

fn run(mut cmd: Command) -> (Output, String, String) {
    let output = cmd.output().expect("run legalis");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    (output, stdout, stderr)
}

fn work_dir(env: &TestEnv) -> PathBuf {
    let dir = env.path().join("work");
    fs::create_dir_all(&dir).expect("create work dir");
    dir
}

#[test]
fn validate_lua_never_executes_the_script() {
    let env = TestEnv::new();
    let dir = work_dir(&env);
    let script = dir.join("evil.lua");
    fs::write(
        &script,
        "local f = io.open(\"marker.txt\", \"w\")\nf:write(\"ran\")\nf:close()\n",
    )
    .expect("write script");
    let lua_bin = adapter_bin().unwrap_or_else(|| missing_adapter(&env));

    let mut cmd = cmd_in(&env, &dir, &lua_bin);
    cmd.args(["script", "validate", "--script", "evil.lua"]);
    let (output, stdout, stderr) = run(cmd);

    assert!(
        !dir.join("marker.txt").exists(),
        "validate executed the script: stdout={stdout} stderr={stderr}"
    );
    if adapter_bin().is_some() {
        assert!(
            output.status.success(),
            "valid Lua must validate: {stdout} {stderr}"
        );
        assert!(stdout.contains("Script is valid"), "{stdout}");
    } else {
        assert!(!output.status.success());
        assert!(
            stderr.contains("legalis-adapter-lua"),
            "missing adapter error must name the adapter: {stderr}"
        );
    }
}

#[test]
fn validate_rhai_compiles_without_running() {
    let env = TestEnv::new();
    let dir = work_dir(&env);
    fs::write(
        dir.join("evil.rhai"),
        "fs::write(\"marker.txt\", \"ran\");\nprint(\"top level\");\nloop { }\n",
    )
    .expect("write script");

    let mut cmd = cmd_in(&env, &dir, &missing_adapter(&env));
    cmd.args(["script", "validate", "--script", "evil.rhai"]);
    let (output, stdout, stderr) = run(cmd);

    assert!(!dir.join("marker.txt").exists());
    assert!(
        output.status.success(),
        "rhai validate failed: {stdout} {stderr}"
    );
    assert!(stdout.contains("Script is valid"), "{stdout}");
    assert!(
        !stdout.contains("top level"),
        "validate ran print: {stdout}"
    );
}

#[test]
fn validate_rhai_reports_syntax_errors() {
    let env = TestEnv::new();
    let dir = work_dir(&env);
    fs::write(dir.join("broken.rhai"), "let x = ;\n").expect("write script");

    let mut cmd = cmd_in(&env, &dir, &missing_adapter(&env));
    cmd.args(["script", "validate", "--script", "broken.rhai"]);
    let (output, stdout, _stderr) = run(cmd);

    assert!(!output.status.success());
    assert!(stdout.contains("validation failed"), "{stdout}");
    assert!(stdout.contains("rhai engine"), "{stdout}");
}

#[test]
fn validate_rejects_unknown_extensions() {
    let env = TestEnv::new();
    let dir = work_dir(&env);
    fs::write(dir.join("script.py"), "print('x')\n").expect("write script");

    let mut cmd = cmd_in(&env, &dir, &missing_adapter(&env));
    cmd.args(["script", "validate", "--script", "script.py"]);
    let (output, _stdout, stderr) = run(cmd);

    assert!(!output.status.success());
    assert!(
        stderr.contains(".rhai") && stderr.contains(".lua"),
        "{stderr}"
    );
}

#[test]
fn run_rhai_file_captures_print_and_return_value() {
    let env = TestEnv::new();
    let dir = work_dir(&env);
    fs::write(
        dir.join("hello.rhai"),
        "print(`count ${args.len()} first ${args[0]}`);\n#{ count: args.len(), cwd_set: cwd != \"\" }\n",
    )
    .expect("write script");

    let mut cmd = cmd_in(&env, &dir, &missing_adapter(&env));
    cmd.args(["script", "run", "--script", "hello.rhai", "alpha", "beta"]);
    let (output, stdout, stderr) = run(cmd);

    assert!(output.status.success(), "{stdout} {stderr}");
    assert!(stdout.contains("count 2 first alpha"), "{stdout}");
    assert!(stdout.contains("\"count\":2"), "{stdout}");
    assert!(stdout.contains("\"cwd_set\":true"), "{stdout}");
}

#[test]
fn run_rhai_file_without_filesystem_permission_has_no_fs() {
    let env = TestEnv::new();
    let dir = work_dir(&env);
    fs::write(
        dir.join("write.rhai"),
        "fs::write(\"marker.txt\", \"x\");\n",
    )
    .expect("write");

    let mut cmd = cmd_in(&env, &dir, &missing_adapter(&env));
    cmd.args(["script", "run", "--script", "write.rhai"]);
    let (output, stdout, stderr) = run(cmd);

    assert!(!output.status.success(), "{stdout} {stderr}");
    assert!(stderr.contains("Script error: runtime:"), "{stderr}");
    assert!(!dir.join("marker.txt").exists());
}

#[test]
fn run_lua_without_adapter_names_the_adapter() {
    let env = TestEnv::new();
    let dir = work_dir(&env);
    fs::write(dir.join("hello.lua"), "print('hi')\n").expect("write script");

    let mut cmd = cmd_in(&env, &dir, &missing_adapter(&env));
    cmd.args(["script", "run", "--script", "hello.lua"]);
    let (output, stdout, stderr) = run(cmd);

    assert!(!output.status.success(), "{stdout}");
    assert!(stderr.contains("legalis-adapter-lua"), "{stderr}");
    assert!(stderr.contains("LEGALIS_LUA_BIN"), "{stderr}");
}

#[test]
fn script_new_defaults_to_rhai() {
    let env = TestEnv::new();
    let dir = work_dir(&env);

    let mut cmd = cmd_in(&env, &dir, &missing_adapter(&env));
    cmd.args(["script", "new", "--name", "demo", "--template", "report"]);
    let (output, stdout, stderr) = run(cmd);
    assert!(output.status.success(), "{stdout} {stderr}");

    let manifest = fs::read_to_string(dir.join("demo").join("script.toml")).expect("manifest");
    assert!(manifest.contains("main = \"main.rhai\""), "{manifest}");
    assert!(manifest.contains("engine = \"rhai\""), "{manifest}");
    assert!(dir.join("demo").join("main.rhai").exists());
    assert!(!dir.join("demo").join("main.lua").exists());

    // The generated template must compile and run.
    let mut run_cmd = cmd_in(&env, &dir, &missing_adapter(&env));
    run_cmd.args(["script", "run", "--script", "demo/main.rhai", "one"]);
    let (output, stdout, stderr) = run(run_cmd);
    assert!(output.status.success(), "{stdout} {stderr}");
    assert!(stdout.contains("Legalis Report"), "{stdout}");
}

#[test]
fn script_new_with_lua_engine_writes_lua_template() {
    let env = TestEnv::new();
    let dir = work_dir(&env);

    let mut cmd = cmd_in(&env, &dir, &missing_adapter(&env));
    cmd.args([
        "script",
        "new",
        "--name",
        "luademo",
        "--template",
        "batch",
        "--engine",
        "lua",
    ]);
    let (output, stdout, stderr) = run(cmd);
    assert!(output.status.success(), "{stdout} {stderr}");

    let manifest = fs::read_to_string(dir.join("luademo").join("script.toml")).expect("manifest");
    assert!(manifest.contains("main = \"main.lua\""), "{manifest}");
    let code = fs::read_to_string(dir.join("luademo").join("main.lua")).expect("main.lua");
    assert!(code.contains("ipairs(args)"), "{code}");
}

#[test]
fn installed_rhai_script_runs_by_name() {
    let env = TestEnv::new();
    let dir = work_dir(&env);
    let src = dir.join("named");
    fs::create_dir_all(&src).expect("mkdir");
    fs::write(
        src.join("script.toml"),
        "name = \"named\"\nversion = \"0.1.0\"\ndescription = \"d\"\nauthor = \"a\"\nmain = \"main.rhai\"\n",
    )
    .expect("manifest");
    fs::write(src.join("main.rhai"), "print(\"named ran\");\n").expect("main");

    let mut install = cmd_in(&env, &dir, &missing_adapter(&env));
    install.args(["script", "install", "--source", "named"]);
    let (output, stdout, stderr) = run(install);
    assert!(output.status.success(), "{stdout} {stderr}");

    let mut run_cmd = cmd_in(&env, &dir, &missing_adapter(&env));
    run_cmd.args(["script", "run", "--script", "named"]);
    let (output, stdout, stderr) = run(run_cmd);
    assert!(output.status.success(), "{stdout} {stderr}");
    assert!(stdout.contains("named ran"), "{stdout}");
}

/// The manifest `memory_limit` bounds a Rhai script's total heap growth in
/// the `legalis` binary (which registers its tracking allocator as the heap
/// gauge), not only the size of each single value: 200 distinct 3 MB
/// strings in separate variables (about 600 MB) under `memory_limit = 16` end with a
/// memory_limit failure and exit code 3.
#[test]
fn installed_rhai_script_memory_limit_bounds_total_heap() {
    let env = TestEnv::new();
    let dir = work_dir(&env);
    let src = dir.join("hog");
    fs::create_dir_all(&src).expect("mkdir");
    fs::write(
        src.join("script.toml"),
        "name = \"hog\"\nversion = \"0.1.0\"\ndescription = \"d\"\nauthor = \"a\"\nmain = \"main.rhai\"\n\n[permissions]\ntimeout = 30\nmemory_limit = 16\n",
    )
    .expect("manifest");
    // Separate variables: Rhai sums the strings inside one array or map
    // against the per-string cap, but not values in distinct variables.
    let mut code = String::new();
    for i in 0..200 {
        code.push_str(&format!("let s{i} = \"x{i}\";\ns{i}.pad(3000000, 'a');\n"));
    }
    code.push_str("print(\"kept all\");\ns199.len()\n");
    fs::write(src.join("main.rhai"), code).expect("main");

    let mut install = cmd_in(&env, &dir, &missing_adapter(&env));
    install.args(["script", "install", "--source", "hog"]);
    let (output, stdout, stderr) = run(install);
    assert!(output.status.success(), "{stdout} {stderr}");

    let mut run_cmd = cmd_in(&env, &dir, &missing_adapter(&env));
    run_cmd.args(["script", "run", "--script", "hog"]);
    let (output, stdout, stderr) = run(run_cmd);
    assert_eq!(output.status.code(), Some(3), "{stdout} {stderr}");
    assert!(!stdout.contains("kept all"), "{stdout}");
    assert!(
        format!("{stdout}{stderr}").contains("memory_limit"),
        "{stdout} {stderr}"
    );
}

/// An installed manifest (for example one installed by 0.1.6) with an
/// unknown `[permissions]` key is reported naming the key, and the script
/// does not run with silently defaulted limits.
#[test]
fn installed_manifest_with_unknown_permission_key_names_the_key() {
    let env = TestEnv::new();
    let dir = work_dir(&env);
    let src = dir.join("typo");
    fs::create_dir_all(&src).expect("mkdir");
    fs::write(
        src.join("script.toml"),
        "name = \"typo\"\nversion = \"0.1.0\"\ndescription = \"d\"\nauthor = \"a\"\nmain = \"main.rhai\"\n\n[permissions]\nenv = false\n",
    )
    .expect("manifest");
    fs::write(src.join("main.rhai"), "print(\"typo ran\");\n").expect("main");
    let mut install = cmd_in(&env, &dir, &missing_adapter(&env));
    install.args(["script", "install", "--source", "typo"]);
    let (output, stdout, stderr) = run(install);
    assert!(output.status.success(), "{stdout} {stderr}");

    // Edit the installed copy, as an older release would have accepted it.
    let installed = env
        .data_dir()
        .join("scripts")
        .join("typo")
        .join("script.toml");
    let mut manifest = fs::read_to_string(&installed).expect("installed manifest");
    manifest.push_str("timout = 5\n");
    fs::write(&installed, manifest).expect("edit manifest");

    let mut run_cmd = cmd_in(&env, &dir, &missing_adapter(&env));
    run_cmd.args(["script", "run", "--script", "typo"]);
    let (output, stdout, stderr) = run(run_cmd);
    assert!(!output.status.success(), "{stdout}");
    assert!(!stdout.contains("typo ran"), "{stdout}");
    assert!(stderr.contains("timout"), "{stderr}");
}

#[test]
fn installed_script_with_network_permission_is_refused() {
    let env = TestEnv::new();
    let dir = work_dir(&env);
    let src = dir.join("net");
    fs::create_dir_all(&src).expect("mkdir");
    fs::write(
        src.join("script.toml"),
        "name = \"net\"\nversion = \"0.1.0\"\ndescription = \"d\"\nauthor = \"a\"\nmain = \"main.rhai\"\n\n[permissions]\nnetwork = true\n",
    )
    .expect("manifest");
    fs::write(src.join("main.rhai"), "print(\"should not run\");\n").expect("main");

    let mut install = cmd_in(&env, &dir, &missing_adapter(&env));
    install.args(["script", "install", "--source", "net"]);
    let (output, stdout, stderr) = run(install);
    assert!(output.status.success(), "{stdout} {stderr}");

    let mut run_cmd = cmd_in(&env, &dir, &missing_adapter(&env));
    run_cmd.args(["script", "run", "--script", "net"]);
    let (output, stdout, stderr) = run(run_cmd);
    assert!(!output.status.success(), "{stdout}");
    assert!(!stdout.contains("should not run"), "{stdout}");
    assert!(stderr.contains("network"), "{stderr}");
}

/// End-to-end proof with the real adapter. Needs `LEGALIS_LUA_BIN`.
#[test]
fn lua_end_to_end_with_real_adapter() {
    let Some(lua_bin) = adapter_bin() else {
        eprintln!(
            "SKIPPED lua_end_to_end_with_real_adapter: LEGALIS_LUA_BIN is not set. \
             Build the adapter (cargo build -p legalis-adapter-lua) and set \
             LEGALIS_LUA_BIN to target/debug/legalis-lua to run it."
        );
        return;
    };
    let env = TestEnv::new();
    let dir = work_dir(&env);

    // Run: print capture, args (1-based in Lua), return value.
    fs::write(
        dir.join("e2e.lua"),
        "print(\"lua says\", #args, args[1])\nreturn { n = #args, first = args[1] }\n",
    )
    .expect("write script");
    let mut cmd = cmd_in(&env, &dir, &lua_bin);
    cmd.args(["script", "run", "--script", "e2e.lua", "x1", "x2"]);
    let (output, stdout, stderr) = run(cmd);
    assert!(output.status.success(), "{stdout} {stderr}");
    assert!(stdout.contains("lua says\t2\tx1"), "{stdout}");
    assert!(stdout.contains("\"first\":\"x1\""), "{stdout}");
    assert!(stdout.contains("\"n\":2"), "{stdout}");

    // Run: a runtime error is a script failure with exit code 1.
    fs::write(dir.join("fail.lua"), "error(\"boom\")\n").expect("write script");
    let mut cmd = cmd_in(&env, &dir, &lua_bin);
    cmd.args(["script", "run", "--script", "fail.lua"]);
    let (output, stdout, stderr) = run(cmd);
    assert_eq!(output.status.code(), Some(1), "{stdout} {stderr}");
    assert!(stderr.contains("boom"), "{stderr}");

    // Run: the sandbox has no io library.
    fs::write(
        dir.join("io.lua"),
        "local f = io.open(\"marker.txt\", \"w\")\n",
    )
    .expect("write script");
    let mut cmd = cmd_in(&env, &dir, &lua_bin);
    cmd.args(["script", "run", "--script", "io.lua"]);
    let (output, _stdout, _stderr) = run(cmd);
    assert!(!output.status.success());
    assert!(!dir.join("marker.txt").exists());

    // Validate never runs the script: an endless loop validates at once.
    fs::write(dir.join("spin.lua"), "while true do end\n").expect("write");
    let started = std::time::Instant::now();
    let mut cmd = cmd_in(&env, &dir, &lua_bin);
    cmd.args(["script", "validate", "--script", "spin.lua"]);
    let (output, stdout, stderr) = run(cmd);
    assert!(output.status.success(), "{stdout} {stderr}");
    assert!(started.elapsed() < std::time::Duration::from_secs(20));

    // Validate: valid and invalid files.
    fs::write(dir.join("ok.lua"), "local x = 1\nreturn x\n").expect("write");
    let mut cmd = cmd_in(&env, &dir, &lua_bin);
    cmd.args(["script", "validate", "--script", "ok.lua"]);
    let (output, stdout, stderr) = run(cmd);
    assert!(output.status.success(), "{stdout} {stderr}");
    assert!(stdout.contains("Script is valid"), "{stdout}");

    fs::write(dir.join("bad.lua"), "local x = = 1\n").expect("write");
    let mut cmd = cmd_in(&env, &dir, &lua_bin);
    cmd.args(["script", "validate", "--script", "bad.lua"]);
    let (output, stdout, _stderr) = run(cmd);
    assert!(!output.status.success());
    assert!(stdout.contains("validation failed"), "{stdout}");
    assert!(stdout.contains("lua engine"), "{stdout}");

    // A file name that looks like an option is still a path: a broken
    // `-h.lua` fails validation (not "valid" through the adapter's help),
    // and a good `-ok.lua` passes.
    fs::write(dir.join("-h.lua"), "this is not = = lua at all\n").expect("write");
    let mut cmd = cmd_in(&env, &dir, &lua_bin);
    cmd.args(["script", "validate", "--script=-h.lua"]);
    let (output, stdout, stderr) = run(cmd);
    assert!(!output.status.success(), "{stdout} {stderr}");
    assert!(stdout.contains("validation failed"), "{stdout} {stderr}");
    fs::write(dir.join("-ok.lua"), "return 1\n").expect("write");
    let mut cmd = cmd_in(&env, &dir, &lua_bin);
    cmd.args(["script", "validate", "--script=-ok.lua"]);
    let (output, stdout, stderr) = run(cmd);
    assert!(output.status.success(), "{stdout} {stderr}");
    assert!(stdout.contains("Script is valid"), "{stdout}");

    // The Lua templates created through the explicit engine choice validate
    // and run under the real adapter.
    for template in ["basic", "batch", "report", "transform"] {
        let name = format!("lua-{template}");
        let mut cmd = cmd_in(&env, &dir, &lua_bin);
        cmd.args([
            "script",
            "new",
            "--name",
            &name,
            "--template",
            template,
            "--engine",
            "lua",
        ]);
        let (output, stdout, stderr) = run(cmd);
        assert!(output.status.success(), "{stdout} {stderr}");
        let main = format!("{name}/main.lua");
        let mut cmd = cmd_in(&env, &dir, &lua_bin);
        cmd.args(["script", "validate", "--script", &main]);
        let (output, stdout, stderr) = run(cmd);
        assert!(output.status.success(), "{template}: {stdout} {stderr}");
        let mut cmd = cmd_in(&env, &dir, &lua_bin);
        cmd.args(["script", "run", "--script", &main, "a", "b"]);
        let (output, stdout, stderr) = run(cmd);
        assert!(output.status.success(), "{template}: {stdout} {stderr}");
    }

    // An installed manifest written for 0.1.6 (main = "main.lua", no engine
    // field) keeps working.
    let src = dir.join("legacy");
    fs::create_dir_all(&src).expect("mkdir");
    fs::write(
        src.join("script.toml"),
        "name = \"legacy\"\nversion = \"0.1.0\"\ndescription = \"d\"\nauthor = \"a\"\nmain = \"main.lua\"\n\n[permissions]\nfilesystem = false\nnetwork = false\nprocess = false\nenv = false\ntimeout = 30\nmemory_limit = 100\n",
    )
    .expect("manifest");
    fs::write(src.join("main.lua"), "print(\"legacy ran\")\n").expect("main");
    let mut cmd = cmd_in(&env, &dir, &lua_bin);
    cmd.args(["script", "install", "--source", "legacy"]);
    let (output, stdout, stderr) = run(cmd);
    assert!(output.status.success(), "{stdout} {stderr}");
    let mut cmd = cmd_in(&env, &dir, &lua_bin);
    cmd.args(["script", "run", "--script", "legacy"]);
    let (output, stdout, stderr) = run(cmd);
    assert!(output.status.success(), "{stdout} {stderr}");
    assert!(stdout.contains("legacy ran"), "{stdout}");
}
