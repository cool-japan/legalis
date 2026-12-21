//! Tests for how installed scripts are located and read: special files as
//! `main`, `main` paths that leave the script directory, and unknown
//! `[permissions]` keys.

use super::engine::ScriptEngine;
use super::*;
#[cfg(unix)]
use std::sync::Arc;
#[cfg(unix)]
use std::time::Duration;

/// Write an installed script directory `<scripts>/<name>` with `manifest`
/// (without creating `main`) and return the directory.
fn installed_dir(scripts: &Path, name: &str, main: &str, extra: &str) -> PathBuf {
    let dir = scripts.join(name);
    fs::create_dir_all(&dir).expect("mkdir");
    fs::write(
        dir.join("script.toml"),
        format!(
            "name = \"{name}\"\nversion = \"0.1.0\"\ndescription = \"d\"\nauthor = \"a\"\nmain = \"{main}\"\n{extra}"
        ),
    )
    .expect("manifest");
    dir
}

fn context(cwd: &Path) -> ScriptContext {
    ScriptContext {
        args: Vec::new(),
        env: HashMap::new(),
        cwd: cwd.to_path_buf(),
    }
}

#[cfg(unix)]
fn mkfifo(path: &Path) {
    let made = std::process::Command::new("mkfifo")
        .arg(path)
        .status()
        .expect("run mkfifo");
    assert!(made.success(), "mkfifo failed");
}

/// Run `work` on a thread; fail (after unblocking `fifo`) if it does not
/// return within 10 s.
#[cfg(unix)]
fn within_deadline<T: Send + 'static>(
    fifo: &Path,
    what: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(value) => value,
        Err(_) => {
            // Open the other end so the stuck thread can finish.
            let _ = fs::OpenOptions::new().read(true).write(true).open(fifo);
            panic!("{what} on a FIFO did not return within 10 s");
        }
    }
}

/// An installed script whose `main` is a FIFO is refused at once by both
/// engines (it used to block in `open`, before any limit was armed).
#[cfg(unix)]
#[test]
fn installed_fifo_main_is_refused_within_the_deadline() {
    let root = tempfile::TempDir::new().expect("tempdir");
    let scripts = root.path().join("scripts");
    for (name, main) in [("fiforhai", "main.rhai"), ("fifolua", "main.lua")] {
        let dir = installed_dir(&scripts, name, main, "[permissions]\ntimeout = 1\n");
        mkfifo(&dir.join(main));
    }
    let mut manager = ScriptManager::new_at(&scripts).expect("manager");
    assert_eq!(manager.discover_scripts().expect("discover"), 2);
    let manager = Arc::new(manager);
    for name in ["fiforhai", "fifolua"] {
        let fifo = scripts.join(name).join(if name == "fiforhai" {
            "main.rhai"
        } else {
            "main.lua"
        });
        let shared = Arc::clone(&manager);
        let cwd = root.path().to_path_buf();
        let result = within_deadline(&fifo, name, move || {
            shared
                .execute_script_outcome(name, context(&cwd))
                .map(|o| o.result.exit_code)
                .map_err(|e| e.to_string())
        });
        let error = result.expect_err("a FIFO main must be refused");
        assert!(error.contains("not a regular file"), "{name}: {error}");
    }
}

/// `read_source_file` (used by `ScriptInput::File`) refuses a FIFO with a
/// typed error instead of blocking.
#[cfg(unix)]
#[test]
fn script_input_file_refuses_a_fifo() {
    let root = tempfile::TempDir::new().expect("tempdir");
    let fifo = root.path().join("pipe.rhai");
    mkfifo(&fifo);
    let path = fifo.clone();
    let cwd = root.path().to_path_buf();
    let result = within_deadline(&fifo, "RhaiEngine::execute", move || {
        RhaiEngine::new()
            .execute(
                &ScriptInput::file(&path),
                &context(&cwd),
                &ScriptPermissions::default(),
            )
            .map(|o| o.result.exit_code)
    });
    assert!(
        matches!(result, Err(ScriptError::NotRegularFile { .. })),
        "{result:?}"
    );
    let path = fifo.clone();
    let validated = within_deadline(&fifo, "RhaiEngine::validate", move || {
        RhaiEngine::new().validate(&ScriptInput::file(&path))
    });
    assert!(
        matches!(validated, Err(ScriptError::NotRegularFile { .. })),
        "{validated:?}"
    );
}

/// A directory named like a script is refused by `read_source_file` too.
#[test]
fn script_input_file_refuses_a_directory() {
    let root = tempfile::TempDir::new().expect("tempdir");
    let dir = root.path().join("dir.rhai");
    fs::create_dir_all(&dir).expect("mkdir");
    let result = engine::read_source_file(&dir);
    assert!(
        matches!(result, Err(ScriptError::NotRegularFile { .. })),
        "{result:?}"
    );
}

/// `main` must name a file inside the installed script's directory.
#[test]
fn main_outside_the_script_directory_is_refused() {
    let root = tempfile::TempDir::new().expect("tempdir");
    let scripts = root.path().join("scripts");
    let marker = root.path().join("ran.txt");
    // A script outside every script directory that would leave a marker.
    fs::write(
        root.path().join("outside.rhai"),
        "print(\"outside ran\"); 1",
    )
    .expect("outside");
    installed_dir(&scripts, "escape", "../../outside.rhai", "");
    let absolute = root.path().join("outside.rhai");
    installed_dir(
        &scripts,
        "absolute",
        &absolute.display().to_string().replace('\\', "\\\\"),
        "",
    );
    let mut manager = ScriptManager::new_at(&scripts).expect("manager");
    manager.discover_scripts().expect("discover");
    for name in ["escape", "absolute"] {
        let result = manager.execute_script_outcome(name, context(root.path()));
        let error = match result {
            Ok(outcome) => panic!("{name} ran: {:?}", outcome.result.stdout),
            Err(error) => error,
        };
        assert!(
            matches!(
                error.downcast_ref::<ScriptError>(),
                Some(ScriptError::InvalidMain { .. })
            ),
            "{name}: {error}"
        );
    }
    assert!(!marker.exists());

    // Installing such a manifest is refused as well.
    let src = root.path().join("src-escape");
    fs::create_dir_all(&src).expect("mkdir");
    fs::write(
        src.join("script.toml"),
        "name = \"escape2\"\nversion = \"0.1.0\"\ndescription = \"d\"\nauthor = \"a\"\nmain = \"../outside.rhai\"\n",
    )
    .expect("manifest");
    let mut manager = ScriptManager::new_at(&scripts).expect("manager");
    assert!(manager.install_script(&src).is_err());
    assert!(!scripts.join("escape2").exists());
}

/// A symlink inside the script directory that points outside it is refused.
#[cfg(unix)]
#[test]
fn main_symlink_out_of_the_script_directory_is_refused() {
    let root = tempfile::TempDir::new().expect("tempdir");
    let scripts = root.path().join("scripts");
    fs::write(root.path().join("outside.rhai"), "1").expect("outside");
    let dir = installed_dir(&scripts, "link", "main.rhai", "");
    std::os::unix::fs::symlink(root.path().join("outside.rhai"), dir.join("main.rhai"))
        .expect("symlink");
    let mut manager = ScriptManager::new_at(&scripts).expect("manager");
    manager.discover_scripts().expect("discover");
    let error = manager
        .execute_script_outcome("link", context(root.path()))
        .expect_err("refused");
    assert!(
        matches!(
            error.downcast_ref::<ScriptError>(),
            Some(ScriptError::InvalidMain { .. })
        ),
        "{error}"
    );
}

/// A `main` in a subdirectory of the script directory still works.
#[test]
fn main_in_a_subdirectory_runs() {
    let root = tempfile::TempDir::new().expect("tempdir");
    let scripts = root.path().join("scripts");
    let dir = installed_dir(&scripts, "nested", "src/main.rhai", "");
    fs::create_dir_all(dir.join("src")).expect("mkdir");
    fs::write(dir.join("src").join("main.rhai"), "40 + 2").expect("main");
    let mut manager = ScriptManager::new_at(&scripts).expect("manager");
    manager.discover_scripts().expect("discover");
    let outcome = manager
        .execute_script_outcome("nested", context(root.path()))
        .expect("runs");
    assert_eq!(outcome.value, serde_json::json!(42));
}

/// Unknown `[permissions]` keys are refused, naming the key; the 0.1.6 key
/// set still loads.
#[test]
fn unknown_permission_keys_are_refused() {
    let error = toml::from_str::<ScriptPermissions>("gpu = true\n").expect_err("refused");
    assert!(error.to_string().contains("gpu"), "{error}");
    let misspelled = toml::from_str::<ScriptPermissions>("timout = 5\n").expect_err("refused");
    assert!(misspelled.to_string().contains("timout"), "{misspelled}");

    let full: ScriptPermissions = toml::from_str(
        "filesystem = true\nnetwork = false\nprocess = false\nenv = true\ntimeout = 5\nmemory_limit = 50\n",
    )
    .expect("the 0.1.6 keys load");
    assert!(full.filesystem && full.env);
    assert_eq!((full.timeout, full.memory_limit), (5, 50));

    let root = tempfile::TempDir::new().expect("tempdir");
    let src = root.path().join("src-gpu");
    fs::create_dir_all(&src).expect("mkdir");
    fs::write(
        src.join("script.toml"),
        "name = \"gpu\"\nversion = \"0.1.0\"\ndescription = \"d\"\nauthor = \"a\"\nmain = \"main.rhai\"\n\n[permissions]\ngpu = true\n",
    )
    .expect("manifest");
    fs::write(src.join("main.rhai"), "1").expect("main");
    let mut manager = ScriptManager::new_at(root.path().join("scripts")).expect("manager");
    let error = manager.install_script(&src).expect_err("refused");
    assert!(format!("{error:#}").contains("gpu"), "{error:#}");
}
