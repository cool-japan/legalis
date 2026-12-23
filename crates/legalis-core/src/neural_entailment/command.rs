//! A [`NeuralBackend`] that asks an external program.
//!
//! The program is the user's: for instance a script around an NLI model. It
//! is started once per request (no shared state, no daemon), receives one
//! JSON object on its standard input and must answer with one JSON object on
//! its standard output before the deadline. Its exit status must be 0.
//!
//! | request | response |
//! |---|---|
//! | `{"op":"entailment","premise":"...","hypothesis":"..."}` | `{"entails":p,"contradicts":p,"neutral":p}`, three finite numbers in `[0, 1]` that sum to 1 within `1e-6` |
//! | `{"op":"embed","text":"..."}` | `{"embedding":[x, ...]}`, a non-empty list of finite numbers |
//!
//! Any request may be answered with `{"error":"message"}`, which becomes an
//! [`NeuralError::InferenceError`]. The predicted label is the largest
//! probability (ties go to entails, then contradicts, then neutral) and the
//! confidence is that probability.
//!
//! Output is read up to [`MAX_RESPONSE_BYTES`]; a program that writes more,
//! or does not finish within the timeout, is killed and reported as failed.
//! No program is configured by default: [`CommandBackend::from_config`]
//! without one returns [`BackendError::NotConfigured`].

use super::{EntailmentLabel, EntailmentPrediction, NeuralBackend, NeuralError};
use crate::backend::BackendError;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Largest response (and error output) read from the program.
pub const MAX_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;

/// Default time a request may take.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// A backend that runs an external program per request (see the [module
/// documentation](self)).
#[derive(Debug, Clone)]
pub struct CommandBackend {
    program: PathBuf,
    args: Vec<String>,
    timeout: Duration,
    name: String,
}

impl CommandBackend {
    /// A backend running `program`.
    pub fn new(program: impl Into<PathBuf>) -> Self {
        let program = program.into();
        let name = format!("command:{}", program.display());
        Self {
            program,
            args: Vec::new(),
            timeout: DEFAULT_TIMEOUT,
            name,
        }
    }

    /// A backend from an optional configuration value.
    ///
    /// # Errors
    ///
    /// [`BackendError::NotConfigured`] when `program` is `None`.
    pub fn from_config(program: Option<PathBuf>) -> Result<Self, BackendError> {
        program
            .map(Self::new)
            .ok_or_else(|| BackendError::not_configured("neural entailment command"))
    }

    /// Arguments passed to the program.
    #[must_use]
    pub fn with_args(mut self, args: Vec<String>) -> Self {
        self.args = args;
        self
    }

    /// The deadline of one request.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The configured program.
    #[must_use]
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// Sends `request` and returns the parsed response object.
    fn call(&self, request: &Value) -> Result<Value, NeuralError> {
        let fail = |what: String| NeuralError::InferenceError(what);
        let mut child = Command::new(&self.program)
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                NeuralError::ModelLoadError(format!("cannot start {}: {e}", self.program.display()))
            })?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| fail("no standard input pipe".to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| fail("no standard output pipe".to_string()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| fail("no standard error pipe".to_string()))?;

        let reader = |mut pipe: Box<dyn Read + Send>| {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let mut buffer = Vec::new();
                let result = (&mut pipe)
                    .take(MAX_RESPONSE_BYTES + 1)
                    .read_to_end(&mut buffer);
                let _ = tx.send(result.map(|_| buffer));
            });
            rx
        };
        let out_rx = reader(Box::new(stdout));
        let err_rx = reader(Box::new(stderr));

        let mut line = request.to_string();
        line.push('\n');
        // A program that exits without reading its input closes the pipe;
        // its answer (or exit status) is judged below.
        let _ = stdin.write_all(line.as_bytes());
        drop(stdin);

        let deadline = Instant::now() + self.timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() >= deadline => {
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
                .map_err(|_| fail("the program's output was not closed".to_string()))?
                .map_err(|e| fail(format!("reading the program's output failed: {e}")))
        };
        let out = collect(out_rx)?;
        let err = collect(err_rx)?;
        if out.len() as u64 > MAX_RESPONSE_BYTES {
            return Err(fail(format!(
                "response longer than {MAX_RESPONSE_BYTES} bytes"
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
            serde_json::from_slice(&out).map_err(|e| fail(format!("response is not JSON: {e}")))?;
        if let Some(message) = value.get("error").and_then(Value::as_str) {
            return Err(fail(format!("the program reported: {message}")));
        }
        Ok(value)
    }
}

fn probability(value: &Value, key: &str) -> Result<f64, NeuralError> {
    let p = value
        .get(key)
        .and_then(Value::as_f64)
        .ok_or_else(|| NeuralError::InferenceError(format!("response lacks the number {key:?}")))?;
    if p.is_finite() && (0.0..=1.0).contains(&p) {
        Ok(p)
    } else {
        Err(NeuralError::InferenceError(format!(
            "{key} = {p} is not a probability"
        )))
    }
}

/// Parses an entailment response.
///
/// # Errors
///
/// [`NeuralError::InferenceError`] when a probability is missing, outside
/// `[0, 1]`, or the three do not sum to 1 within `1e-6`.
pub fn parse_prediction(value: &Value) -> Result<EntailmentPrediction, NeuralError> {
    let entails = probability(value, "entails")?;
    let contradicts = probability(value, "contradicts")?;
    let neutral = probability(value, "neutral")?;
    if (entails + contradicts + neutral - 1.0).abs() > 1e-6 {
        return Err(NeuralError::InferenceError(format!(
            "probabilities sum to {}, not 1",
            entails + contradicts + neutral
        )));
    }
    let mut label = EntailmentLabel::Entails;
    let mut best = entails;
    for (candidate, p) in [
        (EntailmentLabel::Contradicts, contradicts),
        (EntailmentLabel::Neutral, neutral),
    ] {
        if p > best {
            label = candidate;
            best = p;
        }
    }
    let probabilities = HashMap::from([
        (EntailmentLabel::Entails, entails),
        (EntailmentLabel::Contradicts, contradicts),
        (EntailmentLabel::Neutral, neutral),
    ]);
    Ok(EntailmentPrediction {
        label,
        confidence: best,
        probabilities,
    })
}

impl NeuralBackend for CommandBackend {
    fn predict_entailment(
        &self,
        premise: &str,
        hypothesis: &str,
    ) -> Result<EntailmentPrediction, NeuralError> {
        let response = self.call(&json!({
            "op": "entailment",
            "premise": premise,
            "hypothesis": hypothesis,
        }))?;
        parse_prediction(&response)
    }

    fn batch_predict(
        &self,
        pairs: &[(String, String)],
    ) -> Result<Vec<EntailmentPrediction>, NeuralError> {
        pairs
            .iter()
            .map(|(premise, hypothesis)| self.predict_entailment(premise, hypothesis))
            .collect()
    }

    fn embed_text(&self, text: &str) -> Result<Vec<f32>, NeuralError> {
        let response = self.call(&json!({"op": "embed", "text": text}))?;
        let list = response
            .get("embedding")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                NeuralError::EmbeddingError("response lacks \"embedding\"".to_string())
            })?;
        let mut out = Vec::with_capacity(list.len());
        for item in list {
            let x = item.as_f64().filter(|x| x.is_finite()).ok_or_else(|| {
                NeuralError::EmbeddingError("non-numeric embedding entry".to_string())
            })?;
            out.push(x as f32);
        }
        if out.is_empty() {
            return Err(NeuralError::EmbeddingError("empty embedding".to_string()));
        }
        Ok(out)
    }

    fn backend_name(&self) -> &str {
        &self.name
    }

    fn is_ready(&self) -> bool {
        std::fs::metadata(&self.program).is_ok_and(|m| m.is_file())
    }
}
