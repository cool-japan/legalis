//! Scripting support for custom diff analysis using Rhai.
//!
//! This module provides a scripting interface for customizing diff analysis behavior
//! using the Rhai scripting language. Scripts can define custom analyzers, validators,
//! and transformations.
//!
//! # Example
//!
//! ```
//! use legalis_diff::scripting::ScriptEngine;
//!
//! let mut engine = ScriptEngine::new();
//!
//! // Load a script
//! let script = r#"
//!     fn analyze_diff(diff) {
//!         let change_count = diff.changes.len();
//!         if change_count > 10 {
//!             return #{
//!                 severity: "high",
//!                 message: "Too many changes"
//!             };
//!         }
//!         return #{
//!             severity: "low",
//!             message: "Normal change count"
//!         };
//!     }
//! "#;
//!
//! engine.load_script("analyzer", script).unwrap();
//! ```
//!
//! # What a script returns
//!
//! A map with `severity` and `message` (one finding), or with `findings` (an
//! array of maps with `severity`, `message` and optionally `category`, as
//! `create_finding` makes them), and optionally `metadata` (a map) and
//! `confidence` (a number from 0 to 1; a script that gives none is taken at
//! its word: 1).
//!
//! # Limits
//!
//! A script runs under [`ScriptLimits`] and is stopped with
//! [`PluginError::ExecutionFailed`] when it exceeds one of them. The time
//! limit cannot be caught by `try`. A script has no file system, no network,
//! no `import`, no `eval` and no `sleep`; what it prints is discarded.

use crate::StatuteDiff;
use crate::plugins::{AnalysisResult, Finding, FindingSeverity, PluginError};
use rhai::module_resolvers::DummyModuleResolver;
use rhai::{AST, Array, Dynamic, Engine, EvalAltResult, FLOAT, INT, Map, Scope};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Largest confidence a script can report, and the one it gets by default.
const FULL_CONFIDENCE: f64 = 1.0;

/// Limits of a script run.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ScriptLimits {
    /// Wall-clock time of one run.
    pub timeout: Duration,
    /// Operations of one run.
    pub max_operations: u64,
    /// Nesting of function calls.
    pub max_call_depth: usize,
    /// Nesting of expressions.
    pub max_expression_depth: usize,
    /// Length of a string in bytes.
    pub max_string_size: usize,
    /// Number of elements of an array or of a map.
    pub max_collection_size: usize,
    /// Length of the source text in bytes.
    pub max_source_size: usize,
}

impl Default for ScriptLimits {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(5),
            max_operations: 10_000_000,
            max_call_depth: 64,
            max_expression_depth: 64,
            max_string_size: 1 << 20,
            max_collection_size: 100_000,
            max_source_size: 1 << 20,
        }
    }
}

impl ScriptLimits {
    /// The default limits with another time limit.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The default limits with another number of operations. Zero allows no
    /// operation; there is no way to ask for an unlimited run.
    #[must_use]
    pub fn with_max_operations(mut self, max_operations: u64) -> Self {
        self.max_operations = max_operations;
        self
    }

    fn apply(&self, engine: &mut Engine) {
        // Rhai reads 0 as "unlimited".
        engine
            .set_max_operations(self.max_operations.max(1))
            .set_max_call_levels(self.max_call_depth.max(1))
            .set_max_expr_depths(
                self.max_expression_depth.max(1),
                self.max_expression_depth.max(1),
            )
            .set_max_string_size(self.max_string_size.max(1))
            .set_max_array_size(self.max_collection_size.max(1))
            .set_max_map_size(self.max_collection_size.max(1))
            .set_module_resolver(DummyModuleResolver::new())
            .set_max_modules(0);
        engine.disable_symbol("eval");
        engine.on_print(|_| {});
        engine.on_debug(|_, _, _| {});
        // The `sleep` of the standard package blocks the thread, where no
        // limit is checked.
        engine.register_fn("sleep", |_: INT| no_sleep());
        engine.register_fn("sleep", |_: FLOAT| no_sleep());
    }
}

fn no_sleep() -> Result<(), Box<EvalAltResult>> {
    Err("sleep is not available to scripts".into())
}

/// A scripting engine for custom diff analysis.
pub struct ScriptEngine {
    limits: ScriptLimits,
    scripts: HashMap<String, AST>,
}

impl ScriptEngine {
    /// Creates a new script engine with the default limits.
    #[must_use]
    pub fn new() -> Self {
        Self::with_limits(ScriptLimits::default())
    }

    /// Creates a new script engine with the given limits.
    #[must_use]
    pub fn with_limits(limits: ScriptLimits) -> Self {
        Self {
            limits,
            scripts: HashMap::new(),
        }
    }

    /// The limits every run of this engine is under.
    #[must_use]
    pub fn limits(&self) -> &ScriptLimits {
        &self.limits
    }

    /// An engine for one run: the deadline counts from here.
    fn runtime(&self) -> Engine {
        let mut engine = Engine::new();
        self.limits.apply(&mut engine);
        let started = Instant::now();
        let timeout = self.limits.timeout;
        engine.on_progress(move |operations| {
            // Once passed, the deadline stays passed: no `catch` continues.
            (operations % 64 == 0 && started.elapsed() >= timeout)
                .then(|| Dynamic::from("time limit"))
        });

        // Register custom types
        engine.register_type::<ScriptDiff>();
        engine.register_type::<ScriptChange>();
        engine.register_type::<ScriptImpact>();

        // Register getters for ScriptDiff
        engine.register_get("change_count", |diff: &mut ScriptDiff| diff.change_count);
        engine.register_get("statute_id", |diff: &mut ScriptDiff| {
            diff.statute_id.clone()
        });
        engine.register_get("changes", |diff: &mut ScriptDiff| -> Array {
            diff.changes.iter().cloned().map(Dynamic::from).collect()
        });
        engine.register_get("impact", |diff: &mut ScriptDiff| diff.impact.clone());

        // Register getters for ScriptChange
        engine.register_get("change_type", |change: &mut ScriptChange| {
            change.change_type.clone()
        });
        engine.register_get("target", |change: &mut ScriptChange| change.target.clone());
        engine.register_get("description", |change: &mut ScriptChange| {
            change.description.clone()
        });

        // Register getters for ScriptImpact
        engine.register_get("severity", |impact: &mut ScriptImpact| {
            impact.severity.clone()
        });
        engine.register_get("affects_eligibility", |impact: &mut ScriptImpact| {
            impact.affects_eligibility
        });
        engine.register_get("affects_outcome", |impact: &mut ScriptImpact| {
            impact.affects_outcome
        });
        engine.register_get("discretion_changed", |impact: &mut ScriptImpact| {
            impact.discretion_changed
        });

        // Register helper functions
        engine.register_fn("create_finding", create_finding);
        engine.register_fn("create_result", create_analysis_result);

        engine
    }

    /// Loads a script into the engine.
    ///
    /// # Errors
    ///
    /// [`PluginError::InitializationFailed`] when the source is longer than
    /// [`ScriptLimits::max_source_size`] or does not compile.
    pub fn load_script(&mut self, name: &str, script: &str) -> Result<(), PluginError> {
        if script.len() > self.limits.max_source_size {
            return Err(PluginError::InitializationFailed(format!(
                "Script is {} bytes long, the limit is {}",
                script.len(),
                self.limits.max_source_size
            )));
        }
        let ast = self.runtime().compile(script).map_err(|e| {
            PluginError::InitializationFailed(format!("Script compilation failed: {e}"))
        })?;
        self.scripts.insert(name.to_string(), ast);
        Ok(())
    }

    fn script(&self, name: &str) -> Result<&AST, PluginError> {
        self.scripts
            .get(name)
            .ok_or_else(|| PluginError::NotFound(name.to_string()))
    }

    /// Executes a script function with a diff.
    ///
    /// # Errors
    ///
    /// [`PluginError::NotFound`] for an unknown script,
    /// [`PluginError::ExecutionFailed`] when the script fails, exceeds a limit
    /// or returns something that is not a result.
    pub fn execute(
        &self,
        script_name: &str,
        function_name: &str,
        diff: &StatuteDiff,
    ) -> Result<AnalysisResult, PluginError> {
        let ast = self.script(script_name)?;
        let script_diff = ScriptDiff::from_statute_diff(diff);
        let result: Dynamic = self
            .runtime()
            .call_fn(&mut Scope::new(), ast, function_name, (script_diff,))
            .map_err(|e| self.failure("Script execution failed", &e))?;
        self.convert_result(result, script_name)
    }

    /// Evaluates an expression with a diff.
    ///
    /// # Errors
    ///
    /// As [`Self::execute`], except that any value is a valid result.
    pub fn evaluate(&self, script_name: &str, diff: &StatuteDiff) -> Result<Dynamic, PluginError> {
        let ast = self.script(script_name)?;
        let mut scope = Scope::new();
        scope.push("diff", ScriptDiff::from_statute_diff(diff));
        self.runtime()
            .eval_ast_with_scope(&mut scope, ast)
            .map_err(|e| self.failure("Evaluation failed", &e))
    }

    fn failure(&self, what: &str, error: &EvalAltResult) -> PluginError {
        let reason = match error.unwrap_inner() {
            EvalAltResult::ErrorTerminated(..) => {
                format!("time limit of {:?} exceeded", self.limits.timeout)
            }
            EvalAltResult::ErrorTooManyOperations(..) => {
                format!(
                    "limit of {} operations exceeded",
                    self.limits.max_operations
                )
            }
            _ => error.to_string(),
        };
        PluginError::ExecutionFailed(format!("{what}: {reason}"))
    }

    /// Converts a dynamic result to an AnalysisResult.
    fn convert_result(
        &self,
        result: Dynamic,
        script_name: &str,
    ) -> Result<AnalysisResult, PluginError> {
        let Some(map) = result.try_cast::<Map>() else {
            return Err(PluginError::ExecutionFailed(
                "Script must return a map with severity and message".to_string(),
            ));
        };
        let mut findings: Vec<Finding> = finding(&map, script_name).into_iter().collect();
        if let Some(list) = map.get("findings") {
            let list = list.clone().into_typed_array::<Map>().map_err(|_| {
                PluginError::ExecutionFailed("findings must be an array of maps".to_string())
            })?;
            for item in &list {
                findings.push(finding(item, script_name).ok_or_else(|| {
                    PluginError::ExecutionFailed(
                        "Every finding needs a severity and a message".to_string(),
                    )
                })?);
            }
        }
        let metadata = map
            .get("metadata")
            .and_then(|v| v.clone().try_cast::<Map>())
            .unwrap_or_default()
            .into_iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        let confidence = match map.get("confidence") {
            None => FULL_CONFIDENCE,
            Some(value) => value
                .as_float()
                .or_else(|_| value.as_int().map(|whole| whole as f64))
                .ok()
                .filter(|value| (0.0..=FULL_CONFIDENCE).contains(value))
                .ok_or_else(|| {
                    PluginError::ExecutionFailed(
                        "confidence must be a number from 0 to 1".to_string(),
                    )
                })?,
        };
        Ok(AnalysisResult {
            plugin_name: format!("script:{script_name}"),
            findings,
            confidence,
            metadata,
        })
    }
}

/// The finding a map describes; `None` without a severity and a message.
fn finding(map: &Map, script_name: &str) -> Option<Finding> {
    let text = |key: &str| map.get(key).and_then(|v| v.clone().try_cast::<String>());
    let severity = match text("severity")?.to_lowercase().as_str() {
        "critical" => FindingSeverity::Critical,
        "high" => FindingSeverity::High,
        "medium" => FindingSeverity::Medium,
        "low" => FindingSeverity::Low,
        _ => FindingSeverity::Info,
    };
    Some(Finding {
        severity,
        category: text("category").unwrap_or_else(|| script_name.to_string()),
        message: text("message")?,
        location: None,
        suggestion: None,
    })
}

impl Default for ScriptEngine {
    fn default() -> Self {
        Self::new()
    }
}

/// Script-friendly representation of a diff.
#[derive(Debug, Clone)]
pub struct ScriptDiff {
    pub statute_id: String,
    pub changes: Vec<ScriptChange>,
    pub impact: ScriptImpact,
    pub change_count: i64,
}

impl ScriptDiff {
    fn from_statute_diff(diff: &StatuteDiff) -> Self {
        Self {
            statute_id: diff.statute_id.clone(),
            changes: diff.changes.iter().map(ScriptChange::from).collect(),
            impact: ScriptImpact::from(&diff.impact),
            change_count: diff.changes.len() as i64,
        }
    }
}

/// Script-friendly representation of a change.
#[derive(Debug, Clone)]
pub struct ScriptChange {
    pub change_type: String,
    pub target: String,
    pub description: String,
}

impl From<&crate::Change> for ScriptChange {
    fn from(change: &crate::Change) -> Self {
        Self {
            change_type: format!("{:?}", change.change_type),
            target: change.target.to_string(),
            description: change.description.clone(),
        }
    }
}

/// Script-friendly representation of impact.
#[derive(Debug, Clone)]
pub struct ScriptImpact {
    pub severity: String,
    pub affects_eligibility: bool,
    pub affects_outcome: bool,
    pub discretion_changed: bool,
}

impl From<&crate::ImpactAssessment> for ScriptImpact {
    fn from(impact: &crate::ImpactAssessment) -> Self {
        Self {
            severity: format!("{:?}", impact.severity),
            affects_eligibility: impact.affects_eligibility,
            affects_outcome: impact.affects_outcome,
            discretion_changed: impact.discretion_changed,
        }
    }
}

/// Creates a finding from script.
fn create_finding(severity: String, category: String, message: String) -> Map {
    let mut map = Map::new();
    map.insert("severity".into(), severity.into());
    map.insert("category".into(), category.into());
    map.insert("message".into(), message.into());
    map
}

/// Creates an analysis result from script.
fn create_analysis_result(findings: Array, metadata: Map) -> Map {
    let mut result = Map::new();
    result.insert("findings".into(), findings.into());
    result.insert("metadata".into(), metadata.into());
    result
}

/// A script-based diff analyzer plugin.
pub struct ScriptAnalyzer {
    engine: ScriptEngine,
    script_name: String,
    function_name: String,
}

impl ScriptAnalyzer {
    /// Creates a new script analyzer.
    pub fn new(script: &str, function_name: &str) -> Result<Self, PluginError> {
        let mut engine = ScriptEngine::new();
        let script_name = "analyzer".to_string();
        engine.load_script(&script_name, script)?;

        Ok(Self {
            engine,
            script_name,
            function_name: function_name.to_string(),
        })
    }

    /// Analyzes a diff using the script.
    pub fn analyze(&self, diff: &StatuteDiff) -> Result<AnalysisResult, PluginError> {
        self.engine
            .execute(&self.script_name, &self.function_name, diff)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Change, ChangeTarget, ChangeType, ImpactAssessment, Severity};

    #[test]
    fn test_script_engine_basic() {
        let mut engine = ScriptEngine::new();

        let script = r#"
            fn analyze(diff) {
                #{
                    severity: "high",
                    message: "Test message"
                }
            }
        "#;

        engine.load_script("test", script).unwrap();

        let diff = create_test_diff();
        let result = engine.execute("test", "analyze", &diff).unwrap();

        assert_eq!(result.findings.len(), 1);
        assert_eq!(result.findings[0].message, "Test message");
    }

    fn error_of(script: &str, limits: ScriptLimits) -> String {
        let mut engine = ScriptEngine::with_limits(limits);
        engine.load_script("s", script).unwrap();
        match engine.execute("s", "f", &create_test_diff()) {
            Err(PluginError::ExecutionFailed(reason)) => reason,
            other => panic!("not stopped: {other:?}"),
        }
    }

    #[test]
    fn a_script_is_stopped_at_every_limit() {
        let few = || ScriptLimits::default().with_max_operations(10_000);
        assert!(error_of("fn f(d) { loop {} }", few()).contains("10000 operations"));
        let caught = "fn f(d) { loop { try { loop {} } catch { } } }";
        assert!(error_of(caught, few()).contains("operations"));
        let no_time = || {
            ScriptLimits::default()
                .with_timeout(Duration::ZERO)
                .with_max_operations(u64::MAX)
        };
        assert!(error_of("fn f(d) { loop {} }", no_time()).contains("time limit"));
        assert!(error_of(caught, no_time()).contains("time limit"));
        assert!(!error_of("fn f(d) { f(d) }", few()).is_empty());
        let doubling = |start: &str| format!("fn f(d) {{ let x = {start}; loop {{ x += x; }} }}");
        assert!(error_of(&doubling("\"abcdefgh\""), few()).contains("too large"));
        assert!(error_of(&doubling("[1, 2, 3]"), few()).contains("too large"));
    }

    #[test]
    fn a_script_cannot_sleep_import_or_evaluate_text() {
        let limits = ScriptLimits::default;
        for sleeping in [
            "sleep(1000000)",
            "sleep(1000000.0)",
            "call(\"sleep\", 1000000)",
            "Fn(\"sleep\").call(1000000)",
        ] {
            let script = format!("fn f(d) {{ {sleeping} }}");
            let mut engine = ScriptEngine::with_limits(limits());
            if engine.load_script("s", &script).is_ok() {
                assert!(engine.execute("s", "f", &create_test_diff()).is_err());
            }
        }
        let mut engine = ScriptEngine::new();
        assert!(engine.load_script("s", "fn f(d) { eval(\"1\") }").is_err());
        let import = "import \"x\" as x; fn f(d) { 1 }";
        assert!(
            engine.load_script("s", import).is_err()
                || engine.evaluate("s", &create_test_diff()).is_err()
        );
        let long = " ".repeat(limits().max_source_size + 1);
        assert!(engine.load_script("long", &long).is_err());
    }

    #[test]
    fn a_script_reads_the_changes_and_returns_findings() {
        let mut engine = ScriptEngine::new();
        engine
            .load_script(
                "s",
                r#"fn f(diff) {
                    let findings = [];
                    for change in diff.changes {
                        findings.push(create_finding("high", change.change_type, change.description));
                    }
                    let result = create_result(findings, #{ count: diff.changes.len() });
                    result.confidence = 0.5;
                    result
                }"#,
            )
            .unwrap();
        let result = engine.execute("s", "f", &create_test_diff()).unwrap();
        assert_eq!(result.findings.len(), 2);
        assert_eq!(result.findings[1].category, "Added");
        assert_eq!(result.findings[1].message, "Income requirement added");
        assert_eq!(result.metadata["count"], "2");
        assert!((result.confidence - 0.5).abs() < f64::EPSILON);
    }

    #[test]
    fn test_script_analyzer() {
        let script = r#"
            fn analyze_changes(diff) {
                let count = diff.change_count;
                if count > 5 {
                    #{
                        severity: "high",
                        message: "Too many changes"
                    }
                } else {
                    #{
                        severity: "low",
                        message: "Normal change count"
                    }
                }
            }
        "#;

        let analyzer = ScriptAnalyzer::new(script, "analyze_changes").unwrap();
        let diff = create_test_diff();
        let result = analyzer.analyze(&diff).unwrap();

        assert_eq!(result.findings.len(), 1);
    }

    fn create_test_diff() -> StatuteDiff {
        StatuteDiff {
            statute_id: "test-123".to_string(),
            version_info: None,
            changes: vec![
                Change {
                    change_type: ChangeType::Modified,
                    target: ChangeTarget::Precondition { index: 0 },
                    description: "Age changed".to_string(),
                    old_value: Some("65".to_string()),
                    new_value: Some("60".to_string()),
                },
                Change {
                    change_type: ChangeType::Added,
                    target: ChangeTarget::Precondition { index: 1 },
                    description: "Income requirement added".to_string(),
                    old_value: None,
                    new_value: Some("50000".to_string()),
                },
            ],
            impact: ImpactAssessment {
                severity: Severity::Moderate,
                affects_eligibility: true,
                affects_outcome: false,
                discretion_changed: false,
                notes: vec!["Test impact".to_string()],
            },
        }
    }
}
