//! Running the commands of [`super::TriggerAction::RunCommand`].

use crate::endpoint::excerpt;
use crate::service_error::{ServiceError, ServiceResult};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

/// Bytes of each output stream that are kept.
const MAX_OUTPUT: usize = 64 * 1024;

/// Splits a command line into the program and its arguments.
///
/// Words are separated by blanks. Quotes, single or double, keep what is
/// between them as it is. There is no shell: whatever a shell would give a
/// meaning (operators, variables, patterns, escapes) is refused outside of
/// single quotes instead of being passed on as text.
pub(super) fn split(line: &str) -> ServiceResult<Vec<String>> {
    let refuse = |what: &str| {
        Err(ServiceError::invalid(format!(
            "the command {}: {what}",
            excerpt(line)
        )))
    };
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    for c in line.chars() {
        if c.is_control() && c != '\t' {
            return refuse("it has a control character in it");
        }
        match quote {
            Some(open) if c == open => quote = None,
            Some('"') if matches!(c, '$' | '`' | '\\') => {
                return refuse("there is no shell to expand it; use single quotes");
            }
            Some(_) => word.get_or_insert_default().push(c),
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    word.get_or_insert_default();
                }
                ' ' | '\t' => words.extend(word.take()),
                '|' | '&' | ';' | '<' | '>' | '(' | ')' | '{' | '}' | '[' | ']' | '$' | '`'
                | '\\' | '*' | '?' | '~' | '#' | '!' => {
                    return refuse("there is no shell to interpret it; put it into a script");
                }
                _ => word.get_or_insert_default().push(c),
            },
        }
    }
    if quote.is_some() {
        return refuse("a quote is not closed");
    }
    words.extend(word);
    if words.first().is_none_or(String::is_empty) {
        return refuse("it names no program");
    }
    Ok(words)
}

/// Ends the process group of a command when it is dropped before it is
/// disarmed. As long as the command was not waited for, its id names no other
/// process.
struct Group(Option<u32>);

impl Drop for Group {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use rustix::process::{Pid, Signal, kill_process_group};
            let id = self.0.and_then(|id| i32::try_from(id).ok());
            if let Some(group) = id.and_then(Pid::from_raw) {
                // Fails only when the group has already ended.
                let _ = kill_process_group(group, Signal::KILL);
            }
        }
    }
}

/// Reads a stream to its end and keeps the beginning.
async fn read(stream: Option<impl AsyncRead + Unpin>) -> std::io::Result<(Vec<u8>, bool)> {
    let mut kept = Vec::new();
    let mut cut = false;
    let Some(mut stream) = stream else {
        return Ok((kept, cut));
    };
    let mut buffer = [0_u8; 8192];
    loop {
        let count = stream.read(&mut buffer).await?;
        if count == 0 {
            return Ok((kept, cut));
        }
        let room = MAX_OUTPUT - kept.len();
        cut |= count > room;
        kept.extend_from_slice(&buffer[..count.min(room)]);
    }
}

/// Runs a program with `input` on its standard input, and returns what it
/// wrote to its standard output and whether that was cut.
///
/// On Unix, all processes the program started are ended with it when it takes
/// longer than `limit`; elsewhere only the program itself is.
pub(super) async fn run(
    words: &[String],
    directory: Option<&Path>,
    input: &[u8],
    limit: Duration,
) -> ServiceResult<(String, bool)> {
    let Some((program, arguments)) = words.split_first() else {
        return Err(ServiceError::invalid("a command without a program"));
    };
    let mut command = Command::new(program);
    command
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(directory) = directory {
        command.current_dir(directory);
    }
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn().map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => {
            ServiceError::not_configured(format!("program or directory of the command {program:?}"))
        }
        _ => ServiceError::CommandFailed(format!("{program:?} could not be started: {err}")),
    })?;
    let mut group = Group(child.id());
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let failed = |err: std::io::Error| ServiceError::CommandFailed(format!("{program:?}: {err}"));
    let work = async {
        let write = async {
            if let Some(mut stdin) = stdin {
                // A program does not have to read its input.
                let _ = stdin.write_all(input).await;
                let _ = stdin.shutdown().await;
            }
        };
        let ((), output, errors) = tokio::join!(write, read(stdout), read(stderr));
        let (output, errors) = (output.map_err(failed)?, errors.map_err(failed)?);
        let status = child.wait().await.map_err(failed)?;
        ServiceResult::Ok((status, output, errors))
    };
    let done = tokio::time::timeout(limit, work).await;
    if let Ok(Ok(_)) = done {
        group.0 = None;
    }
    drop(group);
    let (status, (output, cut), (errors, _)) = done.map_err(|_| {
        ServiceError::OutcomeUnknown(format!(
            "the command {program:?} did not end within {limit:?} and was stopped"
        ))
    })??;
    if !status.success() {
        let tail = errors.len().saturating_sub(300);
        return Err(ServiceError::CommandFailed(format!(
            "{program:?} ended with {status}: {}",
            excerpt(&String::from_utf8_lossy(&errors[tail..]))
        )));
    }
    Ok((String::from_utf8_lossy(&output).into_owned(), cut))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_split_as_written_or_refused() {
        let words = |line: &str| split(line).ok();
        let expect = |list: &[&str]| Some(list.iter().map(ToString::to_string).collect::<Vec<_>>());
        assert_eq!(
            words(" cargo  test --workspace "),
            expect(&["cargo", "test", "--workspace"])
        );
        assert_eq!(
            words("say 'a $b | c' \"d 'e'\" f'g'\"h\" '' x=1"),
            expect(&["say", "a $b | c", "d 'e'", "fgh", "", "x=1"])
        );
        for bad in [
            "",
            "  ",
            "''",
            "a | b",
            "a && b",
            "a; b",
            "a > b",
            "echo $HOME",
            "echo \"$HOME\"",
            "echo `id`",
            "echo \"`id`\"",
            "a \\ b",
            "ls *",
            "ls ~",
            "a 'b",
            "a\nb",
            "a\0",
        ] {
            assert!(words(bad).is_none(), "{bad:?}");
        }
    }
}
