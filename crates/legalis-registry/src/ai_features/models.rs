//! Which language model an [`AiProvider`] names, and the local back ends.
//!
//! * `OpenAI`, `Anthropic`, `Cohere`: the provider's public API through
//!   [`HttpModelClient`] at [`OPENAI_BASE_URL`], [`ANTHROPIC_BASE_URL`] or
//!   [`COHERE_BASE_URL`]. An empty API key or model name is
//!   [`ServiceError::NotConfigured`]. To reach another endpoint (a proxy, a
//!   test server), build an [`HttpModelClient`] and hand it to the engine's
//!   `with_completion_model`.
//! * `Local { model_path }`:
//!   - an `http://` or `https://` URL is a local server speaking the
//!     OpenAI-compatible API (llama.cpp, vLLM, Ollama's `/v1`); write it as
//!     `<base URL>#<model name>`, e.g. `http://127.0.0.1:8080#llama-3`;
//!   - a path to an executable file is a [`LocalCommandModel`] (see there
//!     for its protocol);
//!   - a path that does not exist is [`ServiceError::NotConfigured`];
//!   - any other file (model weights such as a GGUF file) is
//!     [`ServiceError::Unsupported`]: this crate contains no inference
//!     engine. Serve the weights through a local server or a command, or
//!     pass any [`CompletionModel`] to `with_completion_model`.
//! * `Mock`: no language model; the engines use their offline algorithms.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{AiError, AiProvider};
use crate::error::{ServiceError, ServiceResult};
use crate::model_provider::{
    Completion, CompletionModel, CompletionRequest, HttpModelClient, HttpModelConfig,
    ProviderFamily,
};

/// Base URL of the OpenAI API.
pub const OPENAI_BASE_URL: &str = "https://api.openai.com";
/// Base URL of the Anthropic API.
pub const ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com";
/// Base URL of the Cohere API.
pub const COHERE_BASE_URL: &str = "https://api.cohere.com";

/// Largest answer read from a [`LocalCommandModel`], in bytes.
pub const MAX_COMMAND_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;

/// Default limit of one [`LocalCommandModel`] call.
pub const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(120);

/// The completion model `provider` names; `None` for [`AiProvider::Mock`].
///
/// # Errors
///
/// [`ServiceError::NotConfigured`] for a missing key, model name or model
/// file; [`ServiceError::Unsupported`] for model weights without a runtime
/// (see the module documentation).
pub fn completion_model_for(
    provider: &AiProvider,
) -> ServiceResult<Option<Arc<dyn CompletionModel>>> {
    let http = |family, base: &str, key: &str, model: &str| -> ServiceResult<_> {
        let client =
            HttpModelClient::new(HttpModelConfig::new(family, base, model).with_api_key(key))?;
        Ok(Some(Arc::new(client) as Arc<dyn CompletionModel>))
    };
    match provider {
        AiProvider::Mock => Ok(None),
        AiProvider::OpenAI { api_key, model } => http(
            ProviderFamily::OpenAiCompatible,
            OPENAI_BASE_URL,
            api_key,
            model,
        ),
        AiProvider::Anthropic { api_key, model } => http(
            ProviderFamily::Anthropic,
            ANTHROPIC_BASE_URL,
            api_key,
            model,
        ),
        AiProvider::Cohere { api_key, model } => {
            http(ProviderFamily::Cohere, COHERE_BASE_URL, api_key, model)
        }
        AiProvider::Local { model_path } => open_local_model(model_path).map(Some),
    }
}

/// The local model `model_path` names (see the module documentation).
///
/// # Errors
///
/// As for [`completion_model_for`].
pub fn open_local_model(model_path: &str) -> ServiceResult<Arc<dyn CompletionModel>> {
    let trimmed = model_path.trim();
    if trimmed.is_empty() {
        return Err(ServiceError::not_configured("local model path"));
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let Some((base, model)) = trimmed.split_once('#') else {
            return Err(ServiceError::not_configured(
                "model name of the local server: write the URL as <base URL>#<model name>",
            ));
        };
        let client = HttpModelClient::new(HttpModelConfig::new(
            ProviderFamily::LocalOpenAiCompatible,
            base,
            model,
        ))?;
        return Ok(Arc::new(client));
    }
    let path = Path::new(trimmed);
    let metadata = std::fs::metadata(path).map_err(|_| {
        ServiceError::not_configured(format!("local model {} (no such file)", path.display()))
    })?;
    if metadata.is_file() && is_executable(&metadata, path) {
        return Ok(Arc::new(LocalCommandModel::new(path)));
    }
    Err(ServiceError::unsupported(format!(
        "in-process inference of the model file {}: this crate has no inference engine; serve \
         the model through an OpenAI-compatible local server (Local {{ model_path: \
         \"http://host:port#model\" }}) or an executable, or pass a CompletionModel with \
         with_completion_model",
        path.display()
    )))
}

#[cfg(unix)]
fn is_executable(metadata: &std::fs::Metadata, _path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_metadata: &std::fs::Metadata, path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ["exe", "cmd", "bat"].contains(&e.to_ascii_lowercase().as_str()))
}

/// A completion model run as an external program, once per request.
///
/// The program receives one JSON object on its standard input,
///
/// ```text
/// {"op":"complete","system":<string or null>,"prompt":"...","max_tokens":n,"temperature":<number or null>}
/// ```
///
/// and must answer with one JSON object on its standard output and exit
/// with status 0 before the timeout: `{"text":"...","model":"..."}`
/// (`model` optional) or `{"error":"message"}`. Output beyond
/// [`MAX_COMMAND_RESPONSE_BYTES`], a missing or empty `text`, a non-zero
/// exit status and a timeout are errors; the program is killed on timeout.
#[derive(Debug, Clone)]
pub struct LocalCommandModel {
    program: PathBuf,
    args: Vec<String>,
    timeout: Duration,
}

impl LocalCommandModel {
    /// A model run as `program`.
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            timeout: DEFAULT_COMMAND_TIMEOUT,
        }
    }

    /// Arguments passed to the program.
    #[must_use]
    pub fn with_args(mut self, args: Vec<String>) -> Self {
        self.args = args;
        self
    }

    /// The limit of one call.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The program.
    #[must_use]
    pub fn program(&self) -> &Path {
        &self.program
    }

    fn run(&self, request: &Value) -> ServiceResult<Value> {
        let fail = |what: String| ServiceError::Integrity(format!("local model: {what}"));
        let mut child = Command::new(&self.program)
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                ServiceError::not_configured(format!(
                    "local model {} (cannot start it: {e})",
                    self.program.display()
                ))
            })?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| ServiceError::Internal("no standard input pipe".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ServiceError::Internal("no standard output pipe".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| ServiceError::Internal("no standard error pipe".into()))?;
        let reader = |mut pipe: Box<dyn Read + Send>| {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let mut buffer = Vec::new();
                let result = (&mut pipe)
                    .take(MAX_COMMAND_RESPONSE_BYTES + 1)
                    .read_to_end(&mut buffer);
                let _ = tx.send(result.map(|_| buffer));
            });
            rx
        };
        let out_rx = reader(Box::new(stdout));
        let err_rx = reader(Box::new(stderr));
        // No deadline when it lies beyond what the clock can represent.
        let deadline = Instant::now().checked_add(self.timeout);
        let mut line = request.to_string();
        line.push('\n');
        // Written on a thread of its own: a program that does not read its
        // input would otherwise block this one past the deadline. A program
        // that exits (or is killed) without reading closes the pipe, which
        // ends the thread; its exit status and output are judged below. The
        // thread is not joined: a process the program left behind may hold
        // the pipe open.
        std::thread::spawn(move || {
            let _ = stdin.write_all(line.as_bytes());
        });

        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if deadline.is_some_and(|at| Instant::now() >= at) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(fail(format!(
                        "{} did not answer within {:?}",
                        self.program.display(),
                        self.timeout
                    )));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                Err(e) => return Err(fail(format!("waiting for the program failed: {e}"))),
            }
        };
        let collect = |rx: mpsc::Receiver<std::io::Result<Vec<u8>>>| {
            rx.recv_timeout(Duration::from_secs(5))
                .map_err(|_| fail("the program's output was not closed".into()))?
                .map_err(|e| fail(format!("reading the program's output failed: {e}")))
        };
        let out = collect(out_rx)?;
        let err = collect(err_rx)?;
        if out.len() as u64 > MAX_COMMAND_RESPONSE_BYTES {
            return Err(fail(format!(
                "answer longer than {MAX_COMMAND_RESPONSE_BYTES} bytes"
            )));
        }
        if !status.success() {
            let text: String = String::from_utf8_lossy(&err).chars().take(200).collect();
            return Err(fail(format!(
                "{} exited with {status}: {text}",
                self.program.display()
            )));
        }
        let value: Value =
            serde_json::from_slice(&out).map_err(|e| fail(format!("answer is not JSON: {e}")))?;
        if let Some(message) = value.get("error").and_then(Value::as_str) {
            return Err(fail(format!("the program reported: {message}")));
        }
        Ok(value)
    }
}

impl CompletionModel for LocalCommandModel {
    fn complete(&self, request: &CompletionRequest) -> ServiceResult<Completion> {
        if request.prompt.trim().is_empty() {
            return Err(ServiceError::invalid("empty prompt"));
        }
        let answer = self.run(&json!({
            "op": "complete",
            "system": request.system,
            "prompt": request.prompt,
            "max_tokens": request.max_tokens,
            "temperature": request.temperature,
        }))?;
        let text = answer
            .get("text")
            .and_then(Value::as_str)
            .filter(|t| !t.trim().is_empty())
            .ok_or_else(|| ServiceError::Integrity("local model: answer without text".into()))?;
        Ok(Completion {
            text: text.to_string(),
            model: answer
                .get("model")
                .and_then(Value::as_str)
                .map_or_else(|| self.program.display().to_string(), str::to_string),
            finish_reason: None,
            input_tokens: None,
            output_tokens: None,
        })
    }
}

/// Message prefix of an [`AiError`] that reports a missing configuration.
pub(crate) const NOT_CONFIGURED_PREFIX: &str = "not configured: ";
/// Message prefix of an [`AiError`] that reports an unsupported capability.
pub(crate) const UNSUPPORTED_PREFIX: &str = "unsupported: ";

impl From<ServiceError> for AiError {
    fn from(err: ServiceError) -> Self {
        let detail = match &err {
            ServiceError::NotConfigured { what } | ServiceError::Unsupported { what } => {
                what.clone()
            }
            other => other.to_string(),
        };
        if err.is_not_configured() {
            AiError::ServiceUnavailable(format!("{NOT_CONFIGURED_PREFIX}{detail}"))
        } else if err.is_unsupported() {
            AiError::ServiceUnavailable(format!("{UNSUPPORTED_PREFIX}{detail}"))
        } else if let ServiceError::InvalidInput(what) = err {
            AiError::InvalidInput(what)
        } else {
            AiError::ProcessingFailed(detail)
        }
    }
}

impl AiError {
    /// Whether the error reports a missing configuration (API key, model
    /// name, model file, endpoint).
    #[must_use]
    pub fn is_not_configured(&self) -> bool {
        matches!(self, AiError::ServiceUnavailable(m) | AiError::ModelNotFound(m)
            if m.starts_with(NOT_CONFIGURED_PREFIX))
    }

    /// Whether the error reports a capability this build cannot provide
    /// (e.g. in-process inference of model weights).
    #[must_use]
    pub fn is_unsupported(&self) -> bool {
        matches!(self, AiError::ServiceUnavailable(m) if m.starts_with(UNSUPPORTED_PREFIX))
    }
}
