use super::*;
use std::os::unix::fs::PermissionsExt;

/// Runs a shell script as the program.
fn run(script: &str, request: &[u8], timeout: Duration) -> Result<Vec<u8>, ProgramError> {
    let folder = Folder::new();
    let path = folder.0.join("program");
    std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    UserProgram::new(path)
        .args(["first", "second argument"])
        .timeout(timeout)
        .max_answer_bytes(1000)
        .run(request.to_vec())
}

struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        let name = format!("legalis-subprocess-{}", uuid::Uuid::new_v4().simple());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const LONG: Duration = Duration::from_secs(30);
const SHORT: Duration = Duration::from_millis(400);

#[test]
fn request_and_arguments_arrive_unchanged() {
    let answer = run(
        "cat; printf '|%s|%s' \"$1\" \"$2\"",
        b"question $HOME",
        LONG,
    );
    assert_eq!(answer.unwrap(), b"question $HOME|first|second argument");
}

#[test]
fn a_program_need_not_read_its_request() {
    let answer = run("echo done", &vec![b'x'; 1 << 20], LONG);
    assert_eq!(answer.unwrap(), b"done\n");
    // A time without end is one.
    assert_eq!(run("echo done", b"", Duration::MAX).unwrap(), b"done\n");
}

#[test]
fn failures_are_told_apart() {
    let missing = UserProgram::new("/no/such/legalis/program").run(Vec::new());
    assert!(matches!(missing, Err(ProgramError::NotFound { .. })));
    let failed = run("echo 'bad\nmodel' >&2; echo partial; exit 3", b"", LONG).unwrap_err();
    assert!(
        matches!(&failed, ProgramError::Failed { status, message }
        if status.code() == Some(3) && message == "bad model"),
        "{failed:?}"
    );
    // At the limit, over it, and without an end.
    assert_eq!(run("printf '%01000d' 0", b"", LONG).unwrap().len(), 1000);
    for script in ["printf '%01001d' 0", "exec yes"] {
        let long = run(script, b"", LONG).unwrap_err();
        assert!(matches!(long, ProgramError::AnswerTooLong { limit: 1000 }));
    }
    // A flood of messages does not block a program that then succeeds.
    let noisy = run("printf '%0300000d' 0 >&2; echo ok", b"", LONG);
    assert_eq!(noisy.unwrap(), b"ok\n");
}

#[test]
fn the_deadline_ends_the_whole_group() {
    for script in [
        // Never reads, closes its outputs and stays, leaves a process behind
        // that keeps the output open.
        "sleep 20",
        "exec >&- 2>&-; sleep 20",
        "sleep 20 & exit 0",
    ] {
        let start = Instant::now();
        let late = run(script, &vec![b'x'; 1 << 20], SHORT).unwrap_err();
        assert!(matches!(late, ProgramError::TimedOut { .. }), "{script}");
        assert!(start.elapsed() < Duration::from_secs(10), "{script}");
    }
}

#[test]
fn processes_the_program_started_do_not_survive_the_deadline() {
    let folder = Folder::new();
    let mark = folder.0.join("mark");
    // The program itself ends; the process it leaves behind would write.
    let script = format!("(sleep 2; echo alive > '{}') & exit 0", mark.display());
    let late = run(&script, b"", SHORT).unwrap_err();
    assert!(matches!(late, ProgramError::TimedOut { .. }));
    std::thread::sleep(Duration::from_millis(2500));
    assert!(!mark.exists());
}
