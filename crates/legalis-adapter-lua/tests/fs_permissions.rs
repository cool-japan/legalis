//! The `fs` host functions and their directory confinement.

mod common;

use common::{expect_error, expect_ok, test_limits};
use legalis_adapter_lua::protocol::{ErrorKind, Request};
use serde_json::json;
use std::path::Path;

struct Sandbox {
    _root: tempfile::TempDir,
    allowed: std::path::PathBuf,
    outside: std::path::PathBuf,
}

fn sandbox() -> Sandbox {
    let root = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let allowed = root.path().join("allowed");
    let outside = root.path().join("outside");
    std::fs::create_dir_all(allowed.join("sub")).unwrap_or_else(|e| panic!("mkdir: {e}"));
    std::fs::create_dir_all(&outside).unwrap_or_else(|e| panic!("mkdir: {e}"));
    std::fs::write(allowed.join("in.txt"), "inside").unwrap_or_else(|e| panic!("write: {e}"));
    std::fs::write(outside.join("secret.txt"), "secret").unwrap_or_else(|e| panic!("write: {e}"));
    Sandbox {
        _root: root,
        allowed,
        outside,
    }
}

fn request(source: &str, cwd: &Path, read: &[&Path], write: &[&Path]) -> Request {
    let mut req = Request::from_source(source);
    req.limits = test_limits();
    req.cwd = cwd.display().to_string();
    req.permissions.filesystem.read = read.iter().map(|p| p.display().to_string()).collect();
    req.permissions.filesystem.write = write.iter().map(|p| p.display().to_string()).collect();
    req
}

#[test]
fn fs_is_absent_without_a_grant() {
    let sb = sandbox();
    let req = request("return type(fs)", &sb.allowed, &[], &[]);
    assert_eq!(expect_ok(&common::run_request(req.clone())), json!("nil"));
}

#[test]
fn read_inside_the_grant_works() {
    let sb = sandbox();
    let req = request(
        "return { fs.read('in.txt'), fs.exists('in.txt'), fs.exists('nope.txt'), fs.list('.') }",
        &sb.allowed,
        &[&sb.allowed],
        &[],
    );
    assert_eq!(
        expect_ok(&common::run_request(req.clone())),
        json!(["inside", true, false, ["in.txt", "sub"]])
    );
}

#[test]
fn read_outside_the_grant_is_denied() {
    let sb = sandbox();
    let secret = sb.outside.join("secret.txt").display().to_string();
    for source in [
        format!("return fs.read({secret:?})"),
        "return fs.read('../outside/secret.txt')".to_string(),
        "return fs.list('..')".to_string(),
        format!("return fs.exists({secret:?})"),
    ] {
        let req = request(&source, &sb.allowed, &[&sb.allowed], &[]);
        expect_error(
            &common::run_request(req.clone()),
            ErrorKind::PermissionDenied,
        );
    }
}

#[cfg(unix)]
#[test]
fn symlink_escape_is_denied() {
    let sb = sandbox();
    let link = sb.allowed.join("link.txt");
    std::os::unix::fs::symlink(sb.outside.join("secret.txt"), &link)
        .unwrap_or_else(|e| panic!("symlink: {e}"));
    let dir_link = sb.allowed.join("dirlink");
    std::os::unix::fs::symlink(&sb.outside, &dir_link).unwrap_or_else(|e| panic!("symlink: {e}"));
    for source in [
        "return fs.read('link.txt')",
        "return fs.read('dirlink/secret.txt')",
        "fs.write('dirlink/new.txt', 'x')",
        "fs.write('link.txt', 'overwrite')",
    ] {
        let req = request(source, &sb.allowed, &[&sb.allowed], &[&sb.allowed]);
        expect_error(
            &common::run_request(req.clone()),
            ErrorKind::PermissionDenied,
        );
    }
    let secret = std::fs::read_to_string(sb.outside.join("secret.txt"))
        .unwrap_or_else(|e| panic!("read: {e}"));
    assert_eq!(secret, "secret");
    assert!(!sb.outside.join("new.txt").exists());
}

#[test]
fn write_requires_a_write_grant() {
    let sb = sandbox();
    let req = request("fs.write('out.txt', 'x')", &sb.allowed, &[&sb.allowed], &[]);
    expect_error(
        &common::run_request(req.clone()),
        ErrorKind::PermissionDenied,
    );
    assert!(!sb.allowed.join("out.txt").exists());

    let req = request(
        "fs.write('sub/out.txt', 'hello') return fs.read('sub/out.txt')",
        &sb.allowed,
        &[],
        &[&sb.allowed],
    );
    assert_eq!(expect_ok(&common::run_request(req.clone())), json!("hello"));
    let written = std::fs::read_to_string(sb.allowed.join("sub/out.txt"))
        .unwrap_or_else(|e| panic!("read: {e}"));
    assert_eq!(written, "hello");
}

#[test]
fn write_outside_the_grant_is_denied() {
    let sb = sandbox();
    let target = sb.outside.join("x.txt").display().to_string();
    for source in [
        format!("fs.write({target:?}, 'x')"),
        "fs.write('../outside/x.txt', 'x')".to_string(),
        "fs.write('.', 'x')".to_string(),
    ] {
        let req = request(&source, &sb.allowed, &[], &[&sb.allowed]);
        expect_error(
            &common::run_request(req.clone()),
            ErrorKind::PermissionDenied,
        );
    }
    assert!(!sb.outside.join("x.txt").exists());
}

#[test]
fn denial_can_be_caught_by_the_script() {
    let sb = sandbox();
    let req = request(
        "local ok, err = pcall(fs.read, '../outside/secret.txt') return { ok = ok, msg = tostring(err):find('permission denied') ~= nil }",
        &sb.allowed,
        &[&sb.allowed],
        &[],
    );
    assert_eq!(
        expect_ok(&common::run_request(req.clone())),
        json!({ "ok": false, "msg": true })
    );
}

#[test]
fn missing_grant_directory_is_an_invalid_request() {
    let sb = sandbox();
    let missing = sb.allowed.join("does-not-exist");
    let req = request("return 1", &sb.allowed, &[&missing], &[]);
    expect_error(&common::run_request(req.clone()), ErrorKind::InvalidRequest);
}

#[test]
fn reads_larger_than_the_memory_limit_fail() {
    let sb = sandbox();
    let big = vec![b'a'; 20 * 1024 * 1024];
    std::fs::write(sb.allowed.join("big.bin"), big).unwrap_or_else(|e| panic!("write: {e}"));
    let req = request(
        "return #fs.read('big.bin')",
        &sb.allowed,
        &[&sb.allowed],
        &[],
    );
    expect_error(&common::run_request(req.clone()), ErrorKind::MemoryLimit);
}

#[cfg(unix)]
fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .unwrap_or_else(|e| panic!("metadata {}: {e}", path.display()))
        .permissions()
        .mode()
        & 0o7777
}

#[cfg(unix)]
#[test]
fn write_keeps_the_mode_of_an_existing_file() {
    use std::os::unix::fs::PermissionsExt;
    let sb = sandbox();
    for mode in [0o644, 0o640, 0o600, 0o755] {
        let target = sb.allowed.join("keep.txt");
        std::fs::write(&target, "old").unwrap_or_else(|e| panic!("write: {e}"));
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode))
            .unwrap_or_else(|e| panic!("chmod: {e}"));
        let req = request(
            "fs.write('keep.txt', 'new')",
            &sb.allowed,
            &[],
            &[&sb.allowed],
        );
        expect_ok(&common::run_request(req.clone()));
        assert_eq!(
            std::fs::read_to_string(&target).unwrap_or_else(|e| panic!("read: {e}")),
            "new"
        );
        assert_eq!(mode_of(&target), mode, "mode {mode:o} was not kept");
    }
}

#[cfg(unix)]
#[test]
fn write_creates_new_files_with_the_default_mode() {
    let sb = sandbox();
    // std::fs::write creates with 0666 & !umask, the same default as fs.write.
    let reference = sb.allowed.join("reference.txt");
    std::fs::write(&reference, "r").unwrap_or_else(|e| panic!("write: {e}"));
    let req = request(
        "fs.write('fresh.txt', 'x')",
        &sb.allowed,
        &[],
        &[&sb.allowed],
    );
    expect_ok(&common::run_request(req.clone()));
    assert_eq!(mode_of(&sb.allowed.join("fresh.txt")), mode_of(&reference));
}

#[test]
fn write_leaves_no_temporary_files_behind() {
    let sb = sandbox();
    let req = request(
        "fs.write('a.txt', '1') fs.write('a.txt', '2') return fs.list('.')",
        &sb.allowed,
        &[&sb.allowed],
        &[&sb.allowed],
    );
    assert_eq!(
        expect_ok(&common::run_request(req.clone())),
        json!(["a.txt", "in.txt", "sub"])
    );
}
