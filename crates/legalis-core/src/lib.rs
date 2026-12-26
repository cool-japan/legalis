//! Legalis-Core: Core types and traits for the Legalis-RS legal framework.
//!
//! This module defines the foundational types that represent legal concepts,
//! including the distinction between deterministic (computable) and
//! discretionary (requiring human judgment) legal outcomes.
//!
//! ## Design Philosophy
//!
//! ### "Not Everything Should Be Computable"
//!
//! Legalis-RS is built on the principle that while many legal determinations can be
//! automated, some require human judgment and interpretation. This is reflected in the
//! [`LegalResult`] type, which explicitly distinguishes between:
//!
//! - **Deterministic** outcomes: Mechanically derivable from rules (age >= 18, income < $50k)
//! - **Judicial Discretion**: Requires human interpretation (just cause, public welfare)
//! - **Void**: Logical contradictions in the law itself
//!
//! This design prevents "AI theocracy" by preserving human agency in legal interpretation
//! where it matters most.
//!
//! ### Type-Safe Legal Modeling
//!
//! The crate uses Rust's type system to enforce legal invariants at compile time:
//!
//! - Statutes must have IDs, titles, and effects
//! - Temporal validity is checked (expiry dates must follow effective dates)
//! - Conditions are strongly typed and composable
//! - Entity attributes can be type-safe via [`TypedEntity`]
//!
//! ### Builder Pattern for Clarity
//!
//! Complex legal structures use the builder pattern for readability:
//!
//! ```no_run
//! # use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp, TemporalValidity};
//! # use chrono::NaiveDate;
//! let statute = Statute::new("tax-law-2025", "Income Tax", Effect::new(EffectType::Grant, "Tax credit"))
//!     .with_precondition(Condition::Income { operator: ComparisonOp::LessThan, value: 50000 })
//!     .with_temporal_validity(TemporalValidity::new()
//!         .with_effective_date(NaiveDate::from_ymd_opt(2025, 1, 1).unwrap()))
//!     .with_jurisdiction("US")
//!     .with_version(1);
//! ```
//!
//! ### Validation Over Panics
//!
//! The crate prefers validation methods that return errors over runtime panics:
//!
//! - [`Statute::validate()`] returns a list of validation errors
//! - [`Statute::validated()`] returns `Result<Statute, Vec<ValidationError>>`
//! - [`TypedEntity`] returns `Result` for type mismatches
//!
//! This allows calling code to decide how to handle invalid states.
//!
//! ### Temporal Awareness
//!
//! Legal rules change over time. The [`TemporalValidity`] type tracks:
//!
//! - Effective dates (when laws come into force)
//! - Expiry dates (sunset clauses)
//! - Enactment and amendment timestamps
//!
//! This enables historical legal queries and version management.
//!
//! ## Architecture Decisions
//!
//! ### Why ADTs for Conditions?
//!
//! The [`Condition`] enum uses algebraic data types (ADTs) with recursive composition
//! (AND/OR/NOT) rather than a trait-based visitor pattern. This provides:
//!
//! - Pattern matching exhaustiveness checking at compile time
//! - Easier serialization/deserialization
//! - Simpler mental model for legal rule composition
//! - Better performance (no dynamic dispatch)
//!
//! ### Why Trait Objects for Entities?
//!
//! [`LegalEntity`] is a trait rather than a concrete type because:
//!
//! - Different systems may have different entity storage needs
//! - Allows integration with existing database models
//! - Supports both simple ([`BasicEntity`]) and type-safe ([`TypedEntity`]) implementations
//! - Enables custom entity types for domain-specific needs
//!
//! ### Why HashMap for Effect Parameters?
//!
//! Effect parameters use `HashMap<String, String>` for flexibility:
//!
//! - Legal effects vary widely in their parameters
//! - Allows extension without breaking changes
//! - Simple serialization format
//! - Type safety can be added at higher layers if needed
//!
//! ## Type Relationships
//!
//! The following diagrams illustrate the core type relationships in legalis-core:
//!
//! ### Core Legal Types
//!
//! ```mermaid
//! classDiagram
//!     class Statute {
//!         +String id
//!         +String title
//!         +Effect effect
//!         +Option~Condition~ precondition
//!         +Option~TemporalValidity~ temporal
//!         +Vec~String~ tags
//!         +validate() Vec~ValidationError~
//!     }
//!
//!     class Effect {
//!         +EffectType effect_type
//!         +String description
//!         +HashMap parameters
//!     }
//!
//!     class EffectType {
//!         <<enumeration>>
//!         Grant
//!         Obligation
//!         Prohibition
//!         Conditional
//!         Delayed
//!         Compound
//!     }
//!
//!     class LegalResult~T~ {
//!         <<enumeration>>
//!         Deterministic(T)
//!         JudicialDiscretion
//!         Void
//!         +map(f) LegalResult~U~
//!         +and_then(f) LegalResult~U~
//!     }
//!
//!     class TemporalValidity {
//!         +Option~NaiveDate~ effective_date
//!         +Option~NaiveDate~ expiry_date
//!         +Option~DateTime~ enactment_date
//!         +is_valid_on(date) bool
//!     }
//!
//!     Statute --> Effect : contains
//!     Statute --> Condition : optional precondition
//!     Statute --> TemporalValidity : optional temporal
//!     Effect --> EffectType : has type
//!     Statute ..> LegalResult : validation returns
//! ```
//!
//! ### Condition Composition
//!
//! ```mermaid
//! classDiagram
//!     class Condition {
//!         <<enumeration>>
//!         Age
//!         Income
//!         Geographic
//!         DateRange
//!         EntityRelationship
//!         ResidencyDuration
//!         And(Vec~Condition~)
//!         Or(Vec~Condition~)
//!         Not(Box~Condition~)
//!         +evaluate(entity) LegalResult~bool~
//!         +normalize() Condition
//!     }
//!
//!     class ComparisonOp {
//!         <<enumeration>>
//!         Equal
//!         NotEqual
//!         LessThan
//!         LessThanOrEqual
//!         GreaterThan
//!         GreaterThanOrEqual
//!     }
//!
//!     Condition --> Condition : recursive composition
//!     Condition --> ComparisonOp : uses for comparisons
//! ```
//!
//! ### Entity Type Hierarchy
//!
//! ```mermaid
//! classDiagram
//!     class LegalEntity {
//!         <<trait>>
//!         +id() String
//!         +entity_type() String
//!         +get_attribute(key) Option~String~
//!         +set_attribute(key, value)
//!         +attributes() HashMap
//!     }
//!
//!     class BasicEntity {
//!         +String id
//!         +String entity_type
//!         +HashMap attributes
//!     }
//!
//!     class TypedEntity {
//!         +String id
//!         +String entity_type
//!         +TypedAttributes attributes
//!         +get_typed~T~(key) Result~T~
//!         +set_typed~T~(key, value)
//!     }
//!
//!     class TypedAttributes {
//!         +HashMap~String,AttributeValue~ data
//!         +get~T~(key) Result~T~
//!         +set~T~(key, value)
//!     }
//!
//!     class AttributeValue {
//!         <<enumeration>>
//!         String(String)
//!         U32(u32)
//!         Bool(bool)
//!         Date(NaiveDate)
//!     }
//!
//!     LegalEntity <|.. BasicEntity : implements
//!     LegalEntity <|.. TypedEntity : implements
//!     TypedEntity --> TypedAttributes : contains
//!     TypedAttributes --> AttributeValue : stores
//! ```
//!
//! ### Case Law Structure
//!
//! ```mermaid
//! classDiagram
//!     class Case {
//!         +String id
//!         +String title
//!         +Court court
//!         +NaiveDate decision_date
//!         +Vec~CaseRule~ rules
//!     }
//!
//!     class Court {
//!         +String name
//!         +String jurisdiction
//!         +u8 level
//!     }
//!
//!     class CaseRule {
//!         +String principle
//!         +String reasoning
//!         +Vec~String~ facts
//!     }
//!
//!     class Precedent {
//!         +String case_id
//!         +PrecedentWeight weight
//!     }
//!
//!     class PrecedentWeight {
//!         <<enumeration>>
//!         Binding
//!         Persuasive
//!         Distinguishable
//!     }
//!
//!     Case --> Court : decided by
//!     Case --> CaseRule : contains
//!     Precedent --> PrecedentWeight : has
//! ```
//!
//! ## Features
//!
//! - `serde` (default): Enable serialization/deserialization support for all types
//! - `schema`: JSON Schema derives (implies `serde`)
//! - `parallel`: rayon-based parallel iteration where modules offer it
//! - `yaml`, `toml`: YAML and TOML conversion (imply `serde`)
//! - `net`: legalis-net for modules that do network I/O
//! - `transport-tls`: TLS for [`transport::tcp::TcpTransport`] (implies `net`)
//! - `transport-tls-tests`: test-only, runs the TLS transport tests against
//!   legalis-net's test PKI
//!
//! ## Shared legal utilities
//!
//! - [`period`]: statutory periods and ages (Japanese Civil Code arts.
//!   138-143, BGB §§ 187-193, AO § 108, Regulation 1182/71, CPR r. 2.8,
//!   clear days, the Act on the Calculation of Ages, Family Law Reform Act
//!   1969 s. 9), calendar months with an explicit end-of-month rule,
//!   injected business-day calendars
//! - [`effective_table`]: values valid between dates with provenance;
//!   lookups outside the known range are typed errors
//! - [`money`]: exact decimals, rational shares, money with rounding modes
//!   named after the rules that prescribe them, exact allocation
//! - [`text`]: NFKC, full case folding, width and kana folding, grapheme
//!   edit distance, TF-IDF and BM25 with an injectable tokenizer
//! - [`transport`]: framed messages to named peers, in-process hub and TCP
//!   (optionally TLS)
//!
//! ## Performance Considerations
//!
//! - Condition evaluation is non-allocating where possible
//! - Entity attributes use copy-on-write semantics
//! - Statutes are cheaply cloneable (most fields are small or reference-counted)
//! - Property-based tests ensure reasonable performance across edge cases

// -------------------------------------------------------------------------
// Sub-crate modules (pre-existing)
// -------------------------------------------------------------------------
pub mod case_law;
pub mod const_collections;
pub mod formats;

// Groundwork shared by every module (0.1.7): absent back ends, injected time
// and randomness, tolerant float comparison, canonical content digests,
// builder errors, programs the user configured as back ends.
pub mod applicability;
pub mod backend;
pub mod build_error;
pub mod clock;
pub mod digest;
pub mod numeric;
pub mod sim_rng;
pub mod subprocess;

// Shared legal utilities (0.1.7): statutory periods and ages, effective-dated
// parameter tables, exact money arithmetic, legal text similarity, message
// transport between nodes.
// Statute relations (0.1.7): exact subsumption, exact contradiction
// detection, entry-by-entry amendment diffs; recurrence rules (cron and
// RFC 5545 RRULE).
pub mod amendment;
pub mod contradiction;
pub mod effective_table;
pub mod forward_chaining;
pub mod money;
pub mod nesting;
pub mod pattern;
pub mod period;
pub mod recurrence;
mod simple_eval;
pub use simple_eval::validate_probabilistic;
pub mod subsumption;
pub mod testing;
pub mod text;
pub mod transactions;
pub mod transport;
pub mod typed_attributes;
pub mod typed_effects;
pub mod workflows;

// Performance & Memory (v0.1.9)
pub mod arena;
pub mod compact;
pub mod interning;
pub mod lazy;
pub mod parallel_eval;

// Distributed Legal Reasoning (v0.2.0)
pub mod distributed;

// Formal Methods Integration (v0.2.1)
pub mod formal;
pub mod formal_methods;

// Legal Knowledge Graphs (v0.2.2)
pub mod knowledge_graph;

// Advanced Temporal Logic (v0.2.3)
pub mod temporal;

// Legal Document Processing (v0.2.4)
pub mod document_processing;

// Probabilistic Legal Reasoning (v0.2.5)
pub mod probabilistic;

// Multi-Jurisdictional Support (v0.2.6)
pub mod multi_jurisdictional;

// Legal Explanation Generation (v0.2.7)
pub mod explanation;

// Rule Learning & Discovery (v0.2.8)
pub mod rule_learning;

// Performance Optimization (v0.2.9)
pub mod adaptive_cache;
pub mod gpu_offload;
pub mod jit_framework;
pub mod memory_pool;
pub mod simd_eval;
pub mod similarity;

// AI-Native Legal Reasoning (v0.3.0)
pub mod explainable_ai;
pub mod finetuned_llm;
pub mod hybrid_reasoning;
#[cfg(feature = "llm-http")]
pub mod llm_backends;
pub mod llm_interpretation;
pub mod neural_entailment;

// Blockchain & Smart Contract Bridge (v0.3.1)
pub mod blockchain_verification;
pub mod decentralized_registry;
pub mod oracle;
pub mod smart_contract;
pub mod zkp;

// Legal Digital Twins (v0.3.2)
pub mod digital_twin;
pub mod event_sourcing;
pub mod realtime_sync;
pub mod scenario_simulation;
pub mod time_travel;

// Quantum-Ready Legal Logic (v0.3.3)
pub mod quantum;

// Autonomous Legal Agents (v0.3.4)
pub mod autonomous_agents;

// -------------------------------------------------------------------------
// Split modules — contain types previously inlined in lib.rs
// -------------------------------------------------------------------------
pub mod functions;
pub mod trait_impls;
pub mod types;
pub mod types_3;
pub mod types_4;
pub mod types_5;
pub mod types_6;

// Re-export builder_states at crate root so sibling modules can find it
// via `use builder_states::*`
pub use functions::builder_states;

// -------------------------------------------------------------------------
// Re-exports — preserve the original public API
// -------------------------------------------------------------------------

// From case_law
pub use case_law::{
    Case, CaseDatabase, CaseRule, Court, DamageType, Precedent, PrecedentApplication,
    PrecedentWeight,
};

// From typed_attributes
pub use typed_attributes::{AttributeError, AttributeValue, TypedAttributes};

// From functions (traits + core context items)
pub use functions::{EvaluationContext, Jurisdiction, LegalEntity};

// From types (Effect, TypedEntity, entailment, jurisdictions, builders, etc.)
pub use types::{
    AbductiveReasoner, AnyJurisdiction, California, ConditionCache, ConditionalEffect,
    ConflictResolution, Contradiction, CrossJurisdictionAnalyzer, EU, Effect, EntailmentResult,
    ErrorSeverity, ExplanationStep, InferenceStep, LegalExplanation, NewYork, SourceLocation,
    StatuteException, StatuteGraph, TypedEntity, TypedStatuteBuilder, UK, ValidationError,
};

// From types_3 (evaluators, builders, diagnostics, more)
pub use types_3::{
    AttributeBasedContext, BasicEntity, ConditionBuilder, ConditionError, ConflictReason,
    ContradictionType, DefaultValueContext, DiagnosticContext, DiagnosticReporter, DurationUnit,
    EffectBuilder, EffectType, EvaluationAuditTrail, EvaluationError, EvaluationExplanation,
    EvaluationRecord, JurisdictionStatute, JurisdictionStatuteRegistry, PartialBool, ReasoningStep,
    RegionType, RegistryConflicts, StatuteRegistry, StepResult, TemporalEffect, US,
};

// From types_4 (conditions support, conflict analysis, entailment, temporal)
pub use types_4::{
    ComparisonOp, DiagnosticValidationError, EffectDependencyGraph, EntailmentEngine,
    RecurrencePattern, RelationshipType, StatuteChange, StatuteConflictAnalyzer,
    SubsumptionAnalyzer, TemporalValidity,
};

// From types_5 (Condition, ComposedEffect, ForwardChaining, StatuteDiff)
pub use types_5::{
    ComposedEffect, Condition, ForwardChainingEngine, MAX_CONDITION_DEPTH, StatuteDiff,
};

// From types_6 (LegalResult, Statute, StatuteBuilder, FallbackContext, CompositionStrategy)
pub use types_6::{
    CompositionStrategy, FallbackContext, LegalResult, Statute, StatuteBuilder, StatuteQuery,
};

// Re-export chrono types needed by downstream users and doctests
pub use chrono::{DateTime, NaiveDate};
pub use uuid::Uuid;

// -------------------------------------------------------------------------
// Macros (must remain in lib.rs because they reference $crate::)
// -------------------------------------------------------------------------

/// Macro for defining custom jurisdiction types with automatic boilerplate.
///
/// # Examples
///
/// ```
/// use legalis_core::{define_jurisdiction, Jurisdiction};
///
/// define_jurisdiction! {
///     /// Texas jurisdiction
///     Texas => "US-TX"
/// }
///
/// // Now Texas can be used as a jurisdiction marker
/// let code = Texas::code();
/// assert_eq!(code, "US-TX");
/// ```
#[macro_export]
macro_rules! define_jurisdiction {
    (
        $(#[$meta:meta])*
        $name:ident => $code:expr
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy)]
        pub struct $name;

        impl $crate::Jurisdiction for $name {
            fn code() -> &'static str {
                $code
            }
        }
    };
}

/// Macro for defining custom condition types with automatic boilerplate.
///
/// This macro generates a custom condition wrapper type with:
/// - A struct to hold the condition data
/// - Constructor methods
/// - Display trait implementation
/// - Conversion to `Condition::Custom` variant
/// - Evaluation helper method
///
/// # Examples
///
/// ```
/// use legalis_core::{define_custom_condition, Condition, EvaluationContext, EvaluationError};
///
/// // Define a custom "Employment Status" condition
/// define_custom_condition! {
///     /// Checks if entity has specific employment status
///     EmploymentStatus {
///         status: String,
///         requires_full_time: bool,
///     }
/// }
///
/// // Use the custom condition
/// let cond = EmploymentStatus::new("engineer".to_string(), true);
/// let custom_cond: Condition = cond.into();
/// assert!(matches!(custom_cond, Condition::Custom { .. }));
/// ```
///
/// The macro generates:
///
/// ```text
/// pub struct EmploymentStatus {
///     pub status: String,
///     pub requires_full_time: bool,
/// }
///
/// impl EmploymentStatus {
///     pub fn new(status: String, requires_full_time: bool) -> Self { ... }
///     pub fn to_condition(&self) -> Condition { ... }
/// }
///
/// impl From<EmploymentStatus> for Condition { ... }
/// impl std::fmt::Display for EmploymentStatus { ... }
/// ```
#[macro_export]
macro_rules! define_custom_condition {
    (
        $(#[$meta:meta])*
        $name:ident {
            $($field:ident: $field_type:ty),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq)]
        pub struct $name {
            $(pub $field: $field_type,)*
        }

        impl $name {
            /// Creates a new instance of this custom condition.
            #[must_use]
            pub fn new($($field: $field_type),*) -> Self {
                Self {
                    $($field,)*
                }
            }

            /// Converts this custom condition to a `Condition::Custom`.
            #[must_use]
            pub fn to_condition(&self) -> $crate::Condition {
                $crate::Condition::Custom {
                    description: self.to_string(),
                }
            }

            /// Evaluates this condition against a context.
            ///
            /// Override this method in your implementation to provide custom evaluation logic.
            #[allow(dead_code)]
            pub fn evaluate<C: $crate::EvaluationContext>(
                &self,
                _context: &C,
            ) -> Result<bool, $crate::EvaluationError> {
                // Default implementation always returns an error
                // Users should implement their own evaluation logic
                Err($crate::EvaluationError::Custom {
                    message: format!(
                        "Evaluation not implemented for custom condition type '{}'",
                        stringify!($name)
                    ),
                })
            }
        }

        impl From<$name> for $crate::Condition {
            fn from(custom: $name) -> Self {
                custom.to_condition()
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{}(", stringify!($name))?;
                let mut first = true;
                $(
                    if !first {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}: {:?}", stringify!($field), self.$field)?;
                    first = false;
                )*
                write!(f, ")")
            }
        }
    };
}

// Helper macro for adding conditions in the `statute!` condition
// mini-language (`age >= 18, income < 50000, has_attribute "x",`). Every
// item must be followed by a comma; anything else is a compile error.
#[doc(hidden)]
#[macro_export]
macro_rules! statute_impl_add_conditions {
    ($statute:ident, age >= $age:expr, $($rest:tt)*) => {
        $statute = $statute.with_precondition(
            $crate::Condition::age($crate::ComparisonOp::GreaterOrEqual, $age)
        );
        $crate::statute_impl_add_conditions!($statute, $($rest)*);
    };
    ($statute:ident, age > $age:expr, $($rest:tt)*) => {
        $statute = $statute.with_precondition(
            $crate::Condition::age($crate::ComparisonOp::GreaterThan, $age)
        );
        $crate::statute_impl_add_conditions!($statute, $($rest)*);
    };
    ($statute:ident, age < $age:expr, $($rest:tt)*) => {
        $statute = $statute.with_precondition(
            $crate::Condition::age($crate::ComparisonOp::LessThan, $age)
        );
        $crate::statute_impl_add_conditions!($statute, $($rest)*);
    };
    ($statute:ident, age <= $age:expr, $($rest:tt)*) => {
        $statute = $statute.with_precondition(
            $crate::Condition::age($crate::ComparisonOp::LessOrEqual, $age)
        );
        $crate::statute_impl_add_conditions!($statute, $($rest)*);
    };
    ($statute:ident, income >= $income:expr, $($rest:tt)*) => {
        $statute = $statute.with_precondition(
            $crate::Condition::income($crate::ComparisonOp::GreaterOrEqual, $income)
        );
        $crate::statute_impl_add_conditions!($statute, $($rest)*);
    };
    ($statute:ident, income > $income:expr, $($rest:tt)*) => {
        $statute = $statute.with_precondition(
            $crate::Condition::income($crate::ComparisonOp::GreaterThan, $income)
        );
        $crate::statute_impl_add_conditions!($statute, $($rest)*);
    };
    ($statute:ident, income < $income:expr, $($rest:tt)*) => {
        $statute = $statute.with_precondition(
            $crate::Condition::income($crate::ComparisonOp::LessThan, $income)
        );
        $crate::statute_impl_add_conditions!($statute, $($rest)*);
    };
    ($statute:ident, income <= $income:expr, $($rest:tt)*) => {
        $statute = $statute.with_precondition(
            $crate::Condition::income($crate::ComparisonOp::LessOrEqual, $income)
        );
        $crate::statute_impl_add_conditions!($statute, $($rest)*);
    };
    ($statute:ident, has_attribute $attr:expr, $($rest:tt)*) => {
        $statute = $statute.with_precondition(
            $crate::Condition::has_attribute($attr)
        );
        $crate::statute_impl_add_conditions!($statute, $($rest)*);
    };
    ($statute:ident,) => {};
    ($statute:ident) => {};
    ($statute:ident, $($unknown:tt)+) => {
        ::core::compile_error!(::core::concat!(
            "statute!: condition not understood (expected `age <op> n,`, `income <op> n,` or `has_attribute \"key\",`, each followed by a comma): ",
            ::core::stringify!($($unknown)+)
        ));
    };
}

// Helper macro for adding exceptions: a comma-separated list of
// expressions of type `StatuteException`. Every exception is added; a
// token sequence that is not such a list is a compile error.
#[doc(hidden)]
#[macro_export]
macro_rules! statute_impl_add_exceptions {
    ($statute:ident, $($exception:expr),+ $(,)?) => {
        $(
            $statute = $statute.with_exception($exception);
        )+
    };
    ($statute:ident $(,)?) => {};
}

/// Declarative macro for defining statutes with a clean, readable syntax.
///
/// This macro provides a convenient way to define statutes using a declarative syntax
/// that resembles natural language and legal documents.
///
/// # Examples
///
/// ```
/// use legalis_core::{statute, EffectType};
///
/// let voting_law = statute! {
///     id: "voting-rights-2025",
///     title: "Voting Rights Act",
///     effect: Grant("Right to vote in federal elections"),
///     jurisdiction: "US",
///     version: 1,
/// };
///
/// assert_eq!(voting_law.id, "voting-rights-2025");
/// assert_eq!(voting_law.jurisdiction, Some("US".to_string()));
/// ```
///
/// Simple syntax:
///
/// ```
/// use legalis_core::{statute, EffectType};
///
/// let tax_law = statute! {
///     id: "income-tax-2025",
///     title: "Income Tax Law",
///     effect: Obligation("Pay income tax"),
///     jurisdiction: "US",
/// };
///
/// assert_eq!(tax_law.id, "income-tax-2025");
/// ```
///
/// Preconditions (as expressions, or in the short `conditions` form) and
/// exceptions; every one of them ends up in the statute:
///
/// ```
/// use legalis_core::{statute, Condition, ComparisonOp, StatuteException};
///
/// let pension = statute! {
///     id: "pension",
///     title: "Old-age pension",
///     effect: Grant("Monthly pension"),
///     jurisdiction: "JP",
///     preconditions: [Condition::has_attribute("insured")],
///     conditions: { age >= 65, income < 3_000_000, },
///     exceptions: [
///         StatuteException::new("abroad", "Residents abroad", Condition::has_attribute("abroad")),
///     ],
/// };
///
/// assert_eq!(pension.preconditions.len(), 3);
/// assert_eq!(pension.exceptions.len(), 1);
/// assert_eq!(pension.exceptions[0].id, "abroad");
/// ```
///
/// Anything the macro does not understand is a compile error, never
/// silently dropped:
///
/// ```compile_fail
/// use legalis_core::statute;
/// // `exception` (singular) is not a field of the macro.
/// let s = statute! {
///     id: "x",
///     title: "X",
///     effect: Grant("x"),
///     exception: "minors",
/// };
/// ```
///
/// ```compile_fail
/// use legalis_core::statute;
/// // `residency` is not part of the short condition form.
/// let s = statute! {
///     id: "x",
///     title: "X",
///     effect: Grant("x"),
///     conditions: { residency >= 12, },
/// };
/// ```
///
/// ```compile_fail
/// use legalis_core::statute;
/// // Exceptions must be `StatuteException` values.
/// let s = statute! {
///     id: "x",
///     title: "X",
///     effect: Grant("x"),
///     exceptions: ["minors"],
/// };
/// ```
#[macro_export]
macro_rules! statute {
    (
        id: $id:expr,
        title: $title:expr,
        effect: $effect_type:ident($effect_desc:expr)
        $(, jurisdiction: $jurisdiction:expr)?
        $(, version: $version:expr)?
        $(, discretion: $discretion:expr)?
        $(, preconditions: [$($condition:expr),* $(,)?])?
        $(, conditions: { $($mini:tt)* })?
        $(, exceptions: [$($exception:expr),* $(,)?])?
        $(,)?
    ) => {{
        let mut statute = $crate::Statute::new(
            $id,
            $title,
            $crate::Effect::new(
                $crate::EffectType::$effect_type,
                $effect_desc
            )
        );

        $(
            statute = statute.with_jurisdiction($jurisdiction);
        )?
        $(
            statute = statute.with_version($version);
        )?
        $(
            statute = statute.with_discretion($discretion);
        )?
        $(
            $(
                statute = statute.with_precondition($condition);
            )*
        )?
        $(
            $crate::statute_impl_add_conditions!(statute, $($mini)*);
        )?
        $(
            $(
                statute = statute.with_exception($exception);
            )*
        )?

        statute
    }};
    ($($unknown:tt)*) => {
        ::core::compile_error!(::core::concat!(
            "statute!: expected `id: .., title: .., effect: Kind(\"..\")` followed by optional ",
            "`jurisdiction`, `version`, `discretion`, `preconditions: [..]`, `conditions: { .. }` ",
            "and `exceptions: [..]`, in that order; found: ",
            ::core::stringify!($($unknown)*)
        ));
    };
}

// -------------------------------------------------------------------------
// Tests
// -------------------------------------------------------------------------
#[cfg(test)]
mod attribute_context_tests;
#[cfg(test)]
mod condition_semantics_tests;
#[cfg(test)]
mod evaluate_simple_tests;
#[cfg(test)]
mod tests;
