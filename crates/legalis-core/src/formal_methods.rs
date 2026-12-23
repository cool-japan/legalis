//! Export of statutes to formal-methods tools: Coq, Lean 4, TLA+, Alloy and
//! SMT-LIB.
//!
//! ## Meaning
//!
//! Every exporter translates conditions the same way (the shared
//! translation is described in the `ir` submodule's documentation): a
//! condition stands for "[`Condition::evaluate`] returns `Ok(true)`", with
//! `AND`/`OR` following the engine's left-to-right short-circuit rules and
//! errors (missing facts) neither true nor false. A statute's `applies`
//! formula holds exactly where [`crate::applicability::assess`] returns
//! [`Applies`](crate::applicability::Applicability::Applies): in force on
//! the current day, every precondition true, every exception false.
//!
//! The translation is checked against the engine in this crate's tests: for
//! random contexts, evaluating the translated formulas in exact decimal
//! arithmetic gives true, false or neither exactly where
//! [`Condition::evaluate`] gives `Ok(true)`, `Ok(false)` or an error, and
//! the OxiZ solver finds the SMT-LIB script satisfiable with a context's
//! facts exactly when `assess` says the statute applies. (The solver runs
//! use comparisons with constants around 0: OxiZ 0.3.4 computes with
//! 64-bit rationals and overflows on the bound `v / (1 - 1e-15)` that the
//! relative tolerance gives other constants.) The Lean 4 output is
//! type-checked by the OxiLean kernel in the tests. No Coq, TLA+ or Alloy
//! tool runs in the tests; that output is compared with hand-checked
//! expected text.
//!
//! ## What is not exact
//!
//! - Lean, Coq, TLA+ and Alloy output has no real arithmetic, so
//!   `Calculation`, `Threshold` and `Fuzzy` become *opaque* predicates
//!   there (declared, uninterpreted, keyed by the condition's full text, so
//!   different conditions never share one). `Temporal` with a non-zero rate
//!   (an exponential in time) is opaque in every target, and so is
//!   `Custom`, which the engine never decides. A `Pattern` is exact only
//!   when its regular expression is a literal (no metacharacters: then it
//!   matches exactly the texts containing it); any other regular
//!   expression is opaque in every target.
//! - The `export_*` methods return text in every case (opaque predicates
//!   stand in where needed and are commented as such); the `try_export_*`
//!   methods return [`FormalExportError`] instead: the SMT-LIB exporter for
//!   any opaque predicate, the others for `Custom` conditions, statute ids
//!   that collide as identifiers and text a literal cannot hold.
//! - `f64` constants are read as the shortest decimal that converts back
//!   to the same `f64`, and arithmetic as exact; at a boundary the engine's
//!   floating-point rounding can differ.
//!
//! ## Example
//!
//! ```
//! use legalis_core::formal_methods::CoqExporter;
//! use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
//!
//! let statute = Statute::new("s1", "Adult Benefit", Effect::new(EffectType::Grant, "Benefit"))
//!     .with_precondition(Condition::Age { operator: ComparisonOp::GreaterOrEqual, value: 18 });
//!
//! let exporter = CoqExporter::new();
//! let coq_code = exporter.export_statute(&statute);
//! assert!(coq_code.contains("Definition s1_applies"));
//! assert!(coq_code.contains("((entity_age e) >= 18)%N"));
//! ```

mod alloy;
mod coq;
mod ir;
mod lean;
mod smt;
mod tla;

#[cfg(test)]
mod tests;

pub use ir::FormalExportError;
use ir::Strictness;

use crate::{Condition, Statute};

/// Coq exporter (binary naturals `N`, `string`, one `Parameter` per fact).
pub struct CoqExporter {
    /// Module name for exported Coq code
    module_name: String,
}

impl CoqExporter {
    /// Creates a new Coq exporter with default module name.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::formal_methods::CoqExporter;
    ///
    /// let exporter = CoqExporter::new();
    /// ```
    pub fn new() -> Self {
        Self {
            module_name: "LegalReasoning".to_string(),
        }
    }

    /// Creates a Coq exporter with custom module name.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::formal_methods::CoqExporter;
    ///
    /// let exporter = CoqExporter::with_module("TaxLaw");
    /// ```
    pub fn with_module(module_name: &str) -> Self {
        Self {
            module_name: module_name.to_string(),
        }
    }

    /// Exports a statute: `Definition <id>_preconditions`, `<id>_applies`,
    /// `<id>_effect` and `Axiom <id>_rule`. The `Parameter`s these use are
    /// declared by [`Self::export_module`].
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::formal_methods::CoqExporter;
    /// use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
    ///
    /// let statute = Statute::new("adult_benefit", "Adult Benefit",
    ///     Effect::new(EffectType::Grant, "Benefit"))
    ///     .with_precondition(Condition::Age {
    ///         operator: ComparisonOp::GreaterOrEqual,
    ///         value: 18
    ///     });
    ///
    /// let exporter = CoqExporter::new();
    /// let coq = exporter.export_statute(&statute);
    /// assert!(coq.contains("Definition adult_benefit"));
    /// ```
    pub fn export_statute(&self, statute: &Statute) -> String {
        coq::statute(statute, Strictness::Lenient)
            .unwrap_or_else(|e| format!("(* {} *)\n", coq::comment_text(&e.to_string())))
    }

    /// [`Self::export_statute`], refusing `Custom` conditions and text that
    /// is not printable ASCII.
    ///
    /// # Errors
    ///
    /// [`FormalExportError`].
    pub fn try_export_statute(&self, statute: &Statute) -> Result<String, FormalExportError> {
        coq::statute(statute, Strictness::RejectUndecidable)
    }

    /// Exports a condition as a Coq proposition about `e : Entity`.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::formal_methods::CoqExporter;
    /// use legalis_core::{Condition, ComparisonOp};
    ///
    /// let condition = Condition::Age {
    ///     operator: ComparisonOp::GreaterOrEqual,
    ///     value: 18
    /// };
    ///
    /// let exporter = CoqExporter::new();
    /// let coq = exporter.export_condition(&condition);
    /// assert_eq!(coq, "((entity_age e) >= 18)%N");
    /// ```
    pub fn export_condition(&self, condition: &Condition) -> String {
        coq::condition(condition, Strictness::Lenient)
            .unwrap_or_else(|e| format!("(* {} *) False", coq::comment_text(&e.to_string())))
    }

    /// [`Self::export_condition`], refusing `Custom` conditions and text
    /// that is not printable ASCII.
    ///
    /// # Errors
    ///
    /// [`FormalExportError`].
    pub fn try_export_condition(&self, condition: &Condition) -> Result<String, FormalExportError> {
        coq::condition(condition, Strictness::RejectUndecidable)
    }

    /// Exports statutes as a module: the `Require`s, a `Parameter` for each
    /// fact used and each statute's definitions.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::formal_methods::CoqExporter;
    /// use legalis_core::{Statute, Effect, EffectType};
    ///
    /// let statutes = vec![
    ///     Statute::new("s1", "Statute 1", Effect::new(EffectType::Grant, "Benefit")),
    ///     Statute::new("s2", "Statute 2", Effect::new(EffectType::Revoke, "Penalty")),
    /// ];
    ///
    /// let exporter = CoqExporter::new();
    /// let coq_module = exporter.export_module(&statutes);
    /// assert!(coq_module.contains("Module LegalReasoning"));
    /// ```
    pub fn export_module(&self, statutes: &[Statute]) -> String {
        coq::module(&self.module_name, statutes, Strictness::Lenient)
            .unwrap_or_else(|e| format!("(* {} *)\n", coq::comment_text(&e.to_string())))
    }

    /// [`Self::export_module`], refusing `Custom` conditions, statute ids
    /// that become the same identifier and text that is not printable
    /// ASCII.
    ///
    /// # Errors
    ///
    /// [`FormalExportError`].
    pub fn try_export_module(&self, statutes: &[Statute]) -> Result<String, FormalExportError> {
        coq::module(&self.module_name, statutes, Strictness::RejectUndecidable)
    }
}

impl Default for CoqExporter {
    fn default() -> Self {
        Self::new()
    }
}

/// Lean 4 exporter (axiomatised `Entity`, `noncomputable def`s, `Nat`).
pub struct Lean4Exporter {
    /// Namespace for exported Lean code
    namespace: String,
}

impl Lean4Exporter {
    /// Creates a new Lean 4 exporter with default namespace.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::formal_methods::Lean4Exporter;
    ///
    /// let exporter = Lean4Exporter::new();
    /// ```
    pub fn new() -> Self {
        Self {
            namespace: "LegalReasoning".to_string(),
        }
    }

    /// Creates a Lean 4 exporter with custom namespace.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::formal_methods::Lean4Exporter;
    ///
    /// let exporter = Lean4Exporter::with_namespace("TaxLaw");
    /// ```
    pub fn with_namespace(namespace: &str) -> Self {
        Self {
            namespace: namespace.to_string(),
        }
    }

    /// Exports a statute: `<id>_preconditions`, `<id>_applies`,
    /// `<id>_effect` and the axiom `<id>_rule`. The axioms these use are
    /// declared by [`Self::export_module`].
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::formal_methods::Lean4Exporter;
    /// use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
    ///
    /// let statute = Statute::new("adult_benefit", "Adult Benefit",
    ///     Effect::new(EffectType::Grant, "Benefit"))
    ///     .with_precondition(Condition::Age {
    ///         operator: ComparisonOp::GreaterOrEqual,
    ///         value: 18
    ///     });
    ///
    /// let exporter = Lean4Exporter::new();
    /// let lean = exporter.export_statute(&statute);
    /// assert!(lean.contains("def adult_benefit_preconditions"));
    /// ```
    pub fn export_statute(&self, statute: &Statute) -> String {
        lean::statute(statute, Strictness::Lenient)
            .unwrap_or_else(|e| format!("/- {} -/\n", lean::comment_text(&e.to_string())))
    }

    /// [`Self::export_statute`], refusing `Custom` conditions.
    ///
    /// # Errors
    ///
    /// [`FormalExportError`].
    pub fn try_export_statute(&self, statute: &Statute) -> Result<String, FormalExportError> {
        lean::statute(statute, Strictness::RejectUndecidable)
    }

    /// Exports a condition as a Lean 4 proposition about `e : Entity`.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::formal_methods::Lean4Exporter;
    /// use legalis_core::{Condition, ComparisonOp};
    ///
    /// let condition = Condition::Age {
    ///     operator: ComparisonOp::GreaterOrEqual,
    ///     value: 18
    /// };
    ///
    /// let exporter = Lean4Exporter::new();
    /// let lean = exporter.export_condition(&condition);
    /// assert_eq!(lean, "(Nat.le 18 (Entity.age e))");
    /// ```
    pub fn export_condition(&self, condition: &Condition) -> String {
        lean::condition(condition, Strictness::Lenient)
            .unwrap_or_else(|e| format!("/- {} -/ False", lean::comment_text(&e.to_string())))
    }

    /// [`Self::export_condition`], refusing `Custom` conditions.
    ///
    /// # Errors
    ///
    /// [`FormalExportError`].
    pub fn try_export_condition(&self, condition: &Condition) -> Result<String, FormalExportError> {
        lean::condition(condition, Strictness::RejectUndecidable)
    }

    /// Exports statutes as a namespace: the axioms for each fact used and
    /// each statute's definitions.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::formal_methods::Lean4Exporter;
    /// use legalis_core::{Statute, Effect, EffectType};
    ///
    /// let statutes = vec![
    ///     Statute::new("s1", "Statute 1", Effect::new(EffectType::Grant, "Benefit")),
    ///     Statute::new("s2", "Statute 2", Effect::new(EffectType::Revoke, "Penalty")),
    /// ];
    ///
    /// let exporter = Lean4Exporter::new();
    /// let lean_module = exporter.export_module(&statutes);
    /// assert!(lean_module.contains("namespace LegalReasoning"));
    /// ```
    pub fn export_module(&self, statutes: &[Statute]) -> String {
        lean::module(&self.namespace, statutes, Strictness::Lenient)
            .unwrap_or_else(|e| format!("/- {} -/\n", lean::comment_text(&e.to_string())))
    }

    /// [`Self::export_module`], refusing `Custom` conditions and statute ids
    /// that become the same identifier.
    ///
    /// # Errors
    ///
    /// [`FormalExportError`].
    pub fn try_export_module(&self, statutes: &[Statute]) -> Result<String, FormalExportError> {
        lean::module(&self.namespace, statutes, Strictness::RejectUndecidable)
    }
}

impl Default for Lean4Exporter {
    fn default() -> Self {
        Self::new()
    }
}

/// TLA+ exporter: a specification with `TypeOK`, `Init`, one guarded
/// action per statute, `Next` and `Spec`.
///
/// `Init` is `TypeOK`, which lets each fact range over its whole domain
/// (`0..4294967295`, `STRING`, ...): TLC needs a model that narrows these
/// domains (or fixes the facts) before it can enumerate initial states.
pub struct TLAPlusExporter {
    module_name: String,
}

impl TLAPlusExporter {
    /// Creates a new TLA+ exporter.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::formal_methods::TLAPlusExporter;
    ///
    /// let exporter = TLAPlusExporter::new();
    /// ```
    pub fn new() -> Self {
        Self {
            module_name: "LegalReasoning".to_string(),
        }
    }

    /// Creates a TLA+ exporter with a custom module name.
    pub fn with_module(module_name: &str) -> Self {
        Self {
            module_name: module_name.to_string(),
        }
    }

    /// Exports statutes as a TLA+ specification.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::formal_methods::TLAPlusExporter;
    /// use legalis_core::{Statute, Effect, EffectType};
    ///
    /// let statutes = vec![
    ///     Statute::new("s1", "Statute 1", Effect::new(EffectType::Grant, "Benefit")),
    /// ];
    ///
    /// let exporter = TLAPlusExporter::new();
    /// let spec = exporter.export_module(&statutes);
    /// assert!(spec.contains("MODULE LegalReasoning"));
    /// assert!(spec.contains("Spec == Init /\\ [][Next]_vars"));
    /// ```
    pub fn export_module(&self, statutes: &[Statute]) -> String {
        tla::module(&self.module_name, statutes, Strictness::Lenient)
            .unwrap_or_else(|e| format!("\\* {e}\n"))
    }

    /// [`Self::export_module`], refusing `Custom` conditions, statute ids
    /// that become the same identifier and non-ASCII text.
    ///
    /// # Errors
    ///
    /// [`FormalExportError`].
    pub fn try_export_module(&self, statutes: &[Statute]) -> Result<String, FormalExportError> {
        tla::module(&self.module_name, statutes, Strictness::RejectUndecidable)
    }
}

impl Default for TLAPlusExporter {
    fn default() -> Self {
        Self::new()
    }
}

/// Alloy exporter: an `Entity` signature, a predicate per statute and a
/// `run` command with an integer width that fits the constants.
pub struct AlloyExporter {
    module_name: String,
}

impl AlloyExporter {
    /// Creates a new Alloy exporter.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::formal_methods::AlloyExporter;
    ///
    /// let exporter = AlloyExporter::new();
    /// ```
    pub fn new() -> Self {
        Self {
            module_name: "LegalReasoning".to_string(),
        }
    }

    /// Creates an Alloy exporter with a custom module name.
    pub fn with_module(module_name: &str) -> Self {
        Self {
            module_name: module_name.to_string(),
        }
    }

    /// Exports statutes as an Alloy model.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::formal_methods::AlloyExporter;
    /// use legalis_core::{Statute, Effect, EffectType};
    ///
    /// let statutes = vec![
    ///     Statute::new("s1", "Statute 1", Effect::new(EffectType::Grant, "Benefit")),
    /// ];
    ///
    /// let exporter = AlloyExporter::new();
    /// let spec = exporter.export_module(&statutes);
    /// assert!(spec.contains("module LegalReasoning"));
    /// assert!(spec.contains("pred applies_s1[e: Entity]"));
    /// ```
    pub fn export_module(&self, statutes: &[Statute]) -> String {
        alloy::module(&self.module_name, statutes, Strictness::Lenient)
            .unwrap_or_else(|e| format!("// {e}\n"))
    }

    /// [`Self::export_module`], refusing `Custom` conditions and statute ids
    /// that become the same identifier.
    ///
    /// # Errors
    ///
    /// [`FormalExportError`].
    pub fn try_export_module(&self, statutes: &[Statute]) -> Result<String, FormalExportError> {
        alloy::module(&self.module_name, statutes, Strictness::RejectUndecidable)
    }
}

impl Default for AlloyExporter {
    fn default() -> Self {
        Self::new()
    }
}

/// SMT-LIB 2.6 exporter (logic `QF_LIRA`).
pub struct SMTLIBExporter;

impl SMTLIBExporter {
    /// Creates a new SMT-LIB exporter.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::formal_methods::SMTLIBExporter;
    ///
    /// let exporter = SMTLIBExporter::new();
    /// ```
    pub fn new() -> Self {
        Self
    }

    /// Exports a condition as an SMT-LIB term ("evaluates to `Ok(true)`")
    /// over generated constant names; [`Self::export_condition_script`]
    /// declares them.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::formal_methods::SMTLIBExporter;
    /// use legalis_core::{Condition, ComparisonOp};
    ///
    /// let condition = Condition::Age {
    ///     operator: ComparisonOp::GreaterOrEqual,
    ///     value: 18
    /// };
    ///
    /// let exporter = SMTLIBExporter::new();
    /// let smt = exporter.export_condition(&condition);
    /// assert_eq!(smt, "(>= age 18)");
    /// ```
    pub fn export_condition(&self, condition: &Condition) -> String {
        smt::condition_term(condition, Strictness::Lenient)
            .unwrap_or_else(|e| format!("false ; {e}"))
    }

    /// [`Self::export_condition`], refusing anything not encoded exactly.
    ///
    /// # Errors
    ///
    /// [`FormalExportError`].
    pub fn try_export_condition(&self, condition: &Condition) -> Result<String, FormalExportError> {
        smt::condition_term(condition, Strictness::RejectOpaque)
    }

    /// A complete script: declarations, domain axioms, the definitions
    /// `condition_true` / `condition_false` and `(assert condition_true)`.
    ///
    /// # Errors
    ///
    /// [`FormalExportError`] for anything not encoded exactly.
    pub fn export_condition_script(
        &self,
        condition: &Condition,
    ) -> Result<String, FormalExportError> {
        smt::condition_script(condition, Strictness::RejectOpaque)
    }

    /// Exports a statute as a script whose models are the contexts in which
    /// the statute applies.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::formal_methods::SMTLIBExporter;
    /// use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
    ///
    /// let statute = Statute::new("s1", "Adult Benefit",
    ///     Effect::new(EffectType::Grant, "Benefit"))
    ///     .with_precondition(Condition::Age {
    ///         operator: ComparisonOp::GreaterOrEqual,
    ///         value: 18
    ///     });
    ///
    /// let exporter = SMTLIBExporter::new();
    /// let smt = exporter.export_statute(&statute);
    /// assert!(smt.contains("(declare-const age Int)"));
    /// assert!(smt.contains("(define-fun s1_applies () Bool (>= age 18))"));
    /// ```
    pub fn export_statute(&self, statute: &Statute) -> String {
        smt::statute_script(statute, Strictness::Lenient).unwrap_or_else(|e| format!("; {e}\n"))
    }

    /// [`Self::export_statute`], refusing anything not encoded exactly.
    ///
    /// # Errors
    ///
    /// [`FormalExportError`].
    pub fn try_export_statute(&self, statute: &Statute) -> Result<String, FormalExportError> {
        smt::statute_script(statute, Strictness::RejectOpaque)
    }
}

impl Default for SMTLIBExporter {
    fn default() -> Self {
        Self::new()
    }
}
