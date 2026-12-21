//! `legalis-lua`: run sandboxed Lua scripts for the Legalis CLI over the
//! JSON protocol of `legalis_adapter_lua::protocol`.

#![deny(unsafe_code)]

mod watchdog;

use clap::{Parser, Subcommand};
use legalis_adapter_lua::protocol::{
    self, ErrorInfo, ErrorKind, PROTOCOL_VERSION, Response, exit_code,
};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Sandboxed Lua script runner (quarantine adapter for the Legalis CLI).
///
/// Exit codes: 0 success, 1 script error, 2 usage error, 3 limit exceeded
/// (timeout, memory, output), 4 protocol error, 5 internal error.
#[derive(Parser)]
#[command(name = "legalis-lua", version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run one request: request JSON on stdin (or --request FILE), response
    /// JSON on stdout, diagnostics on stderr.
    Run {
        /// Read the request from this file instead of stdin ("-" = stdin).
        #[arg(long, value_name = "FILE")]
        request: Option<PathBuf>,
    },
    /// Compile a Lua file without executing it.
    Validate {
        /// Lua source file.
        file: PathBuf,
    },
    /// Print the protocol version this runner speaks.
    ProtocolVersion,
}

fn code(value: i32) -> ExitCode {
    ExitCode::from(u8::try_from(value).unwrap_or(1))
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            let usage = error.use_stderr();
            let _ = error.print();
            return if usage {
                code(exit_code::USAGE)
            } else {
                code(exit_code::SUCCESS)
            };
        }
    };
    match cli.command {
        Command::Run { request } => code(run(request)),
        Command::Validate { file } => code(validate(&file)),
        Command::ProtocolVersion => {
            println!("{PROTOCOL_VERSION}");
            code(exit_code::SUCCESS)
        }
    }
}

fn read_request(path: Option<&PathBuf>) -> Result<String, ErrorInfo> {
    let limit = legalis_adapter_lua::MAX_SOURCE_BYTES;
    let bytes = match path {
        // A named request file must be a regular file: a FIFO or device
        // would block here, before the watchdog is armed.
        Some(p) if p.as_os_str() != "-" => {
            legalis_adapter_lua::read_regular_file(p, limit, "request")?
        }
        _ => {
            let mut bytes = Vec::new();
            std::io::stdin()
                .lock()
                .take(limit + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| {
                    ErrorInfo::new(
                        ErrorKind::Io,
                        format!("cannot read request from stdin: {e}"),
                    )
                })?;
            if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > limit {
                return Err(ErrorInfo::new(
                    ErrorKind::InvalidRequest,
                    format!("request is larger than {limit} bytes"),
                ));
            }
            bytes
        }
    };
    String::from_utf8(bytes)
        .map_err(|_| ErrorInfo::new(ErrorKind::InvalidRequest, "request is not UTF-8"))
}

fn run(request_path: Option<PathBuf>) -> i32 {
    let request =
        match read_request(request_path.as_ref()).and_then(|text| protocol::parse_request(&text)) {
            Ok(request) => request,
            Err(error) => return emit(&Response::failure(error, 0)),
        };
    let guard = watchdog::Watchdog::arm(request.limits.timeout_ms);
    let response = legalis_adapter_lua::run(&request);
    match guard {
        Some(guard) => guard.finish(|| emit(&response)),
        None => emit(&response),
    }
}

/// Write the response to stdout and a diagnostic to stderr; return the
/// exit code.
pub(crate) fn emit(response: &Response) -> i32 {
    if let Some(error) = &response.error {
        eprintln!("legalis-lua: {error}");
    }
    let text = match serde_json::to_string(response) {
        Ok(text) => text,
        Err(e) => {
            eprintln!("legalis-lua: cannot encode response: {e}");
            return exit_code::INTERNAL;
        }
    };
    let mut stdout = std::io::stdout().lock();
    if writeln!(stdout, "{text}")
        .and_then(|()| stdout.flush())
        .is_err()
    {
        eprintln!("legalis-lua: cannot write response to stdout");
        return exit_code::INTERNAL;
    }
    response.exit_code()
}

fn validate(file: &Path) -> i32 {
    let source = match legalis_adapter_lua::load_source(&protocol::ScriptSource::Path(
        file.display().to_string(),
    )) {
        Ok(source) => source,
        Err(error) => {
            eprintln!("legalis-lua: {error}");
            return error.kind.exit_code();
        }
    };
    // Lua keeps only the start of a long chunk name; the file name is what
    // identifies the script in messages.
    let name = file.file_name().map_or_else(
        || file.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    match legalis_adapter_lua::validate_source(&source, &name) {
        Ok(()) => {
            println!("valid: {}", file.display());
            exit_code::SUCCESS
        }
        Err(error) => {
            eprintln!("legalis-lua: {error}");
            error.kind.exit_code()
        }
    }
}
