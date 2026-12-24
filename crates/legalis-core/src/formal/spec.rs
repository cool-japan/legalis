//! The specification: facts, formulas, readings and the statutes read.
//!
//! ```
//! use legalis_core::formal::lower;
//! use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
//!
//! let statute = Statute::new("vote", "Voting", Effect::new(EffectType::Grant, "vote"))
//!     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
//!     .with_precondition(Condition::custom("is of sound mind"));
//! let lowered = lower(&[statute]).unwrap();
//! let spec = lowered.spec();
//! assert_eq!(spec.statutes()[0].id(), "vote");
//! // The second precondition is a matter of judgment: an abstraction,
//! // announced, never read as "true".
//! assert_eq!(spec.abstractions().len(), 1);
//! assert_eq!(lowered.diagnostics().len(), 1);
//! spec.validate().unwrap();
//! ```

use std::collections::{BTreeMap, HashMap};

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::error::{FormalError, malformed};
use super::exact;
use super::fact::FactSchema;
use super::formula::{FormulaId, FormulaPool};
use super::number::Int;
use super::reading::{MAX_READING_NODES, Pair, Reading, ReadingId, Reason};
use crate::{Condition, EffectType};

/// The version of the specification format; serialized with every
/// specification and certificate.
pub const FORMAL_VERSION: u32 = 1;

/// How an abstraction relates to the evaluator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum AbstractionKind {
    /// A matter of human judgment ([`Condition::Custom`]): the evaluator
    /// never decides it, so no replay can confirm a case that needs it.
    Discretionary,
    /// The evaluator decides it, the language of the specification cannot
    /// say how; a replay through the evaluator settles any single case.
    Inexpressible,
}

/// A condition the specification does not look into. It is read as two
/// free propositions - "the evaluator decides it" and "the evaluator says
/// yes" - so every result that depends on it holds only modulo this
/// abstraction.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(
    feature = "serde",
    serde(into = "AbstractionRepr", try_from = "AbstractionRepr")
)]
pub struct Abstraction {
    pub(crate) id: String,
    pub(crate) kind: AbstractionKind,
    pub(crate) construct: String,
    pub(crate) reason: String,
    pub(crate) condition: Condition,
}

/// Two abstractions are equal when their identities and descriptions are.
/// The identity is the digest of the condition, which covers every field
/// of it, so the conditions are not compared again (a condition that
/// contains NaN is not equal to itself field by field).
impl PartialEq for Abstraction {
    fn eq(&self, other: &Self) -> bool {
        (&self.id, self.kind, &self.construct, &self.reason)
            == (&other.id, other.kind, &other.construct, &other.reason)
    }
}
impl Eq for Abstraction {}

impl Abstraction {
    /// The identity: the hexadecimal [`crate::digest::condition_digest`]
    /// of [`Abstraction::condition`], which covers every field of the
    /// condition. Two different conditions never share one; the same
    /// condition always has the same one, in every specification. (The
    /// digest does not tell `-0.0` from `0.0`, nor one NaN from another;
    /// neither does the evaluator.)
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The kind.
    #[must_use]
    pub fn kind(&self) -> AbstractionKind {
        self.kind
    }

    /// The name of the abstracted construct (`"Custom"`, `"Temporal"`, ...).
    #[must_use]
    pub fn construct(&self) -> &str {
        &self.construct
    }

    /// Why it is not read exactly.
    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }

    /// The condition itself. Parts the evaluator can only answer with an
    /// error because of their depth in the source (beyond
    /// [`crate::MAX_CONDITION_DEPTH`]) are replaced by a `Custom` marker:
    /// the evaluator reports an error for either. Evaluated on its own,
    /// this condition therefore answers exactly as the original does at
    /// its place in the statute, wherever that place is.
    #[must_use]
    pub fn condition(&self) -> &Condition {
        &self.condition
    }
}

/// Calls `visit` on every floating-point field of `c`, in a fixed order.
/// The stored condition of an abstraction is at most as deep as the
/// nesting limit, which bounds the recursion.
fn each_float(c: &mut Condition, visit: &mut dyn FnMut(&mut f64)) {
    match c {
        Condition::Calculation { value, .. } => visit(value),
        Condition::Threshold {
            attributes, value, ..
        } => {
            attributes.iter_mut().for_each(|(_, m)| visit(m));
            visit(value);
        }
        Condition::Fuzzy {
            membership_points,
            min_membership,
            ..
        } => {
            for (x, y) in membership_points.iter_mut() {
                visit(x);
                visit(y);
            }
            visit(min_membership);
        }
        Condition::Temporal {
            base_value,
            rate,
            target_value,
            ..
        } => {
            visit(base_value);
            visit(rate);
            visit(target_value);
        }
        Condition::Probabilistic {
            condition,
            probability,
            threshold,
        } => {
            visit(probability);
            visit(threshold);
            each_float(condition, visit);
        }
        Condition::Composite {
            conditions,
            threshold,
        } => {
            visit(threshold);
            for (w, x) in conditions.iter_mut() {
                visit(w);
                each_float(x, visit);
            }
        }
        Condition::And(l, r) | Condition::Or(l, r) => {
            each_float(l, visit);
            each_float(r, visit);
        }
        Condition::Not(x) => each_float(x, visit),
        _ => {}
    }
}

/// The serialized form of an [`Abstraction`]. JSON has no NaN and no
/// infinity, so the numbers of the condition travel separately, bit for
/// bit, and the condition itself carries 0 in their place.
#[cfg(feature = "serde")]
#[derive(Serialize, Deserialize)]
struct AbstractionRepr {
    id: String,
    kind: AbstractionKind,
    construct: String,
    reason: String,
    condition: Condition,
    numbers: Vec<super::number::Real>,
}

#[cfg(feature = "serde")]
impl From<Abstraction> for AbstractionRepr {
    fn from(mut a: Abstraction) -> Self {
        let mut numbers = Vec::new();
        each_float(&mut a.condition, &mut |x| {
            numbers.push(super::number::Real::new(*x));
            *x = 0.0;
        });
        Self {
            id: a.id,
            kind: a.kind,
            construct: a.construct,
            reason: a.reason,
            condition: a.condition,
            numbers,
        }
    }
}

#[cfg(feature = "serde")]
impl TryFrom<AbstractionRepr> for Abstraction {
    type Error = String;

    fn try_from(mut r: AbstractionRepr) -> Result<Self, String> {
        if r.condition.exceeds_nesting(crate::MAX_CONDITION_DEPTH) {
            return Err("the condition of an abstraction is nested too deeply".to_string());
        }
        let mut numbers = r.numbers.iter();
        let mut missing = false;
        each_float(&mut r.condition, &mut |x| match numbers.next() {
            Some(n) => *x = n.get(),
            None => missing = true,
        });
        if missing || numbers.next().is_some() {
            return Err("the numbers of an abstraction do not fit its condition".to_string());
        }
        Ok(Self {
            id: r.id,
            kind: r.kind,
            construct: r.construct,
            reason: r.reason,
            condition: r.condition,
        })
    }
}

/// A restriction of the cases a specification speaks about. A statement
/// "for every case" covers only cases that satisfy every assumption; the
/// bridge refuses any other case with [`FormalError::OutOfDomain`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Assumption {
    pub(crate) fact: String,
    pub(crate) text: String,
}

impl Assumption {
    /// The name of the fact that is restricted.
    #[must_use]
    pub fn fact(&self) -> &str {
        &self.fact
    }

    /// The restriction in words.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }
}

/// What a diagnostic reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum DiagnosticKind {
    /// A construct was replaced by an abstraction.
    Abstracted,
    /// A construct can never be evaluated: it is read as "undetermined in
    /// every case", which is exact.
    NeverEvaluable,
    /// The exact reading covers only part of the cases (see
    /// [`Assumption`]).
    DomainRestricted,
    /// A part of a specification has no statute form; it was left out of
    /// the result of [`crate::formal::raise`], not approximated.
    NotRaisable,
    /// The raised statute counts a different number of conditions than the
    /// specification records as specificity (the canonical conditions are
    /// not the original ones).
    SpecificityChanged,
}

/// A message of lowering or raising about one construct.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Diagnostic {
    pub(crate) kind: DiagnosticKind,
    pub(crate) statute: String,
    pub(crate) element: String,
    pub(crate) construct: String,
    pub(crate) message: String,
}

impl Diagnostic {
    /// What is reported.
    #[must_use]
    pub fn kind(&self) -> DiagnosticKind {
        self.kind
    }

    /// The id of the statute concerned.
    #[must_use]
    pub fn statute(&self) -> &str {
        &self.statute
    }

    /// The element of the statute (`"precondition 0"`, `"exception e1"`).
    #[must_use]
    pub fn element(&self) -> &str {
        &self.element
    }

    /// The name of the construct (`"Temporal"`, `"Composite"`, ...).
    #[must_use]
    pub fn construct(&self) -> &str {
        &self.construct
    }

    /// The message.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// A formula every case satisfies, tying related facts together (an
/// attribute that equals a listed text is present; an unknown number is
/// recorded as 0).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct DomainFormula {
    pub(crate) formula: FormulaId,
    pub(crate) about: String,
}

impl DomainFormula {
    /// The formula.
    #[must_use]
    pub fn formula(&self) -> FormulaId {
        self.formula
    }

    /// What it says, in words.
    #[must_use]
    pub fn about(&self) -> &str {
        &self.about
    }
}

/// The standing of a statute when two statutes conflict: the three orders
/// [`crate::StatuteConflictAnalyzer`] uses.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Standing {
    pub(crate) rank: u32,
    pub(crate) specificity: u64,
    pub(crate) effective_day: Option<Int>,
    pub(crate) enacted_at: Option<String>,
}

impl Standing {
    /// The rank of the source
    /// ([`crate::StatuteConflictAnalyzer::jurisdiction_level`]); higher
    /// prevails.
    #[must_use]
    pub fn rank(&self) -> u32 {
        self.rank
    }

    /// The specificity: the number of conditions in the preconditions, as
    /// counted by [`Condition::count_conditions`]; higher prevails.
    #[must_use]
    pub fn specificity(&self) -> u64 {
        self.specificity
    }

    /// The day the statute takes effect (the date the analyzer compares
    /// for "the later law prevails"), as a day number.
    #[must_use]
    pub fn effective_day(&self) -> Option<Int> {
        self.effective_day
    }

    /// The moment of enactment in RFC 3339, when the statute records one.
    #[must_use]
    pub fn enacted_at(&self) -> Option<&str> {
        self.enacted_at.as_deref()
    }
}

/// The legal effect of a statute, carried through unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct EffectSpec {
    pub(crate) effect_type: EffectType,
    pub(crate) description: String,
    pub(crate) parameters: BTreeMap<String, String>,
}

impl EffectSpec {
    /// The kind of effect.
    #[must_use]
    pub fn effect_type(&self) -> &EffectType {
        &self.effect_type
    }

    /// The description.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// The parameters.
    #[must_use]
    pub fn parameters(&self) -> &BTreeMap<String, String> {
        &self.parameters
    }

    /// Whether the two effects are opposite in the sense of
    /// [`crate::contradiction::effects_conflict`]: the same description
    /// with grant against revoke or obligation against prohibition.
    #[must_use]
    pub fn opposes(&self, other: &Self) -> bool {
        crate::contradiction::effects_conflict(&self.to_effect(), &other.to_effect())
    }

    pub(crate) fn to_effect(&self) -> crate::Effect {
        crate::Effect {
            effect_type: self.effect_type.clone(),
            description: self.description.clone(),
            parameters: self.parameters.clone().into_iter().collect(),
        }
    }
}

/// One exception of a statute: a reading with its own identity.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct ExceptionSpec {
    pub(crate) id: String,
    pub(crate) description: String,
    pub(crate) reading: ReadingId,
}

impl ExceptionSpec {
    /// The id of the exception in its statute.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The description.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// The reading of its condition.
    #[must_use]
    pub fn reading(&self) -> ReadingId {
        self.reading
    }
}

/// The fields of a statute that play no part in its applicability; kept so
/// that [`crate::formal::raise`] restores them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct StatuteMeta {
    pub(crate) title: String,
    pub(crate) version: u32,
    pub(crate) jurisdiction: Option<String>,
    pub(crate) discretion_logic: Option<String>,
    pub(crate) derives_from: Vec<String>,
    pub(crate) applies_to: Vec<String>,
    pub(crate) effective_day: Option<Int>,
    pub(crate) expiry_day: Option<Int>,
    pub(crate) amended_at: Option<String>,
}

impl StatuteMeta {
    /// The title.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The version number.
    #[must_use]
    pub fn version(&self) -> u32 {
        self.version
    }

    /// The jurisdiction.
    #[must_use]
    pub fn jurisdiction(&self) -> Option<&str> {
        self.jurisdiction.as_deref()
    }

    /// The discretion note.
    #[must_use]
    pub fn discretion_logic(&self) -> Option<&str> {
        self.discretion_logic.as_deref()
    }

    /// The statutes this one derives from.
    #[must_use]
    pub fn derives_from(&self) -> &[String] {
        &self.derives_from
    }

    /// The entity types named by the statute. The evaluator does not
    /// consult them, and neither does the reading.
    #[must_use]
    pub fn applies_to(&self) -> &[String] {
        &self.applies_to
    }

    /// First day in force, as a day number.
    #[must_use]
    pub fn effective_day(&self) -> Option<Int> {
        self.effective_day
    }

    /// Last day in force, as a day number.
    #[must_use]
    pub fn expiry_day(&self) -> Option<Int> {
        self.expiry_day
    }

    /// The moment of the last amendment in RFC 3339.
    #[must_use]
    pub fn amended_at(&self) -> Option<&str> {
        self.amended_at.as_deref()
    }
}

/// The reading of one statute, shaped like
/// [`crate::applicability::assess`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct StatuteSpec {
    pub(crate) id: String,
    pub(crate) digest: String,
    pub(crate) in_force: ReadingId,
    pub(crate) preconditions: Vec<ReadingId>,
    pub(crate) base: ReadingId,
    pub(crate) exceptions: Vec<ExceptionSpec>,
    pub(crate) applicability: ReadingId,
    pub(crate) applies: FormulaId,
    pub(crate) does_not_apply: FormulaId,
    pub(crate) effect: EffectSpec,
    pub(crate) standing: Standing,
    pub(crate) meta: StatuteMeta,
}

impl StatuteSpec {
    /// The id of the statute.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The hexadecimal [`crate::digest::statute_digest`] of the statute
    /// that was lowered.
    #[must_use]
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// "The statute is in force": true without a period of validity;
    /// otherwise undetermined while the date is unknown.
    #[must_use]
    pub fn in_force(&self) -> ReadingId {
        self.in_force
    }

    /// The readings of the preconditions, in order.
    #[must_use]
    pub fn preconditions(&self) -> &[ReadingId] {
        &self.preconditions
    }

    /// The base: the order-free conjunction of the preconditions.
    #[must_use]
    pub fn base(&self) -> ReadingId {
        self.base
    }

    /// The exceptions, in order.
    #[must_use]
    pub fn exceptions(&self) -> &[ExceptionSpec] {
        &self.exceptions
    }

    /// The applicability: in force, then the base, then no exception - the
    /// three steps of `assess`, each reached only when the one before is
    /// true.
    #[must_use]
    pub fn applicability(&self) -> ReadingId {
        self.applicability
    }

    /// The classical formula "the statute applies".
    #[must_use]
    pub fn applies(&self) -> FormulaId {
        self.applies
    }

    /// The classical formula "the statute definitely does not apply".
    /// Where neither this nor [`StatuteSpec::applies`] is true the
    /// evaluator answers "undetermined".
    #[must_use]
    pub fn does_not_apply(&self) -> FormulaId {
        self.does_not_apply
    }

    /// The effect.
    #[must_use]
    pub fn effect(&self) -> &EffectSpec {
        &self.effect
    }

    /// The standing.
    #[must_use]
    pub fn standing(&self) -> &Standing {
        &self.standing
    }

    /// The remaining fields of the statute.
    #[must_use]
    pub fn meta(&self) -> &StatuteMeta {
        &self.meta
    }
}

/// The formal reading of a set of statutes.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct FormalSpec {
    pub(crate) version: u32,
    pub(crate) schema: FactSchema,
    pub(crate) formulas: FormulaPool,
    pub(crate) readings: Vec<Reading>,
    pub(crate) pairs: Vec<Pair>,
    pub(crate) statutes: Vec<StatuteSpec>,
    pub(crate) domain: Vec<DomainFormula>,
    pub(crate) abstractions: Vec<Abstraction>,
    pub(crate) assumptions: Vec<Assumption>,
}

impl FormalSpec {
    /// The format version ([`FORMAL_VERSION`]).
    #[must_use]
    pub fn version(&self) -> u32 {
        self.version
    }

    /// The facts.
    #[must_use]
    pub fn schema(&self) -> &FactSchema {
        &self.schema
    }

    /// The classical formulas.
    #[must_use]
    pub fn formulas(&self) -> &FormulaPool {
        &self.formulas
    }

    /// The reading table; every node refers only to earlier nodes.
    #[must_use]
    pub fn readings(&self) -> &[Reading] {
        &self.readings
    }

    /// The reading with this id.
    #[must_use]
    pub fn reading(&self, id: ReadingId) -> Option<&Reading> {
        self.readings.get(id.index())
    }

    /// The two classical formulas of a reading.
    #[must_use]
    pub fn pair(&self, id: ReadingId) -> Option<Pair> {
        self.pairs.get(id.index()).copied()
    }

    /// The statutes, in the order they were given.
    #[must_use]
    pub fn statutes(&self) -> &[StatuteSpec] {
        &self.statutes
    }

    /// The formulas every case satisfies.
    #[must_use]
    pub fn domain(&self) -> &[DomainFormula] {
        &self.domain
    }

    /// The abstractions, ordered by identity.
    #[must_use]
    pub fn abstractions(&self) -> &[Abstraction] {
        &self.abstractions
    }

    /// The restrictions of the cases the specification speaks about.
    #[must_use]
    pub fn assumptions(&self) -> &[Assumption] {
        &self.assumptions
    }

    /// Checks the specification against itself: every reference is in
    /// range and points backwards, the pair of every reading is the one its
    /// node determines, the accepting sets of every weighted combination
    /// are the ones its weights determine, and the applicability of every
    /// statute is built from its parts. A specification that was received
    /// from elsewhere should pass this before it is used.
    ///
    /// # Errors
    ///
    /// [`FormalError::Malformed`] naming the first defect.
    pub fn validate(&self) -> Result<(), FormalError> {
        if self.version != FORMAL_VERSION {
            return Err(malformed(format!(
                "format version {} (this build reads {FORMAL_VERSION})",
                self.version
            )));
        }
        self.formulas.validate(self.schema.len())?;
        if self.pairs.len() != self.readings.len() {
            return Err(malformed("one pair for each reading is required"));
        }
        let mut builder = Builder {
            schema: self.schema.clone(),
            pool: self.formulas.clone(),
            readings: Vec::new(),
            pairs: Vec::new(),
            index: HashMap::new(),
        };
        for (i, node) in self.readings.iter().enumerate() {
            let earlier = |r: &ReadingId| r.index() < i;
            let inside = |f: &FormulaId| f.index() < self.formulas.len();
            let ok = match node {
                Reading::Atom { defined, holds, .. } => inside(defined) && inside(holds),
                Reading::Not(a) | Reading::Decided { operand: a, .. } => earlier(a),
                Reading::And(v) | Reading::Or(v) | Reading::All(v) | Reading::Any(v) => {
                    v.iter().all(earlier)
                }
                Reading::Weighted {
                    operands,
                    weights,
                    threshold,
                    accepting,
                } => {
                    let raw: Vec<f64> = weights.iter().map(|w| w.get()).collect();
                    operands.iter().all(earlier)
                        && weights.len() == operands.len()
                        && exact::accepting_sets(&raw, threshold.get()).as_ref() == Some(accepting)
                }
            };
            if !ok {
                return Err(malformed(format!("reading node {i} is not well formed")));
            }
            let pair = builder.pair_of(node)?;
            if self.pairs.get(i) != Some(&pair) {
                return Err(malformed(format!(
                    "the formulas recorded for reading {i} are not those of its node"
                )));
            }
            builder.readings.push(node.clone());
            builder.pairs.push(pair);
        }
        let reading = |r: ReadingId| {
            self.readings
                .get(r.index())
                .ok_or_else(|| malformed("a statute refers to a reading out of range"))
        };
        for s in &self.statutes {
            let exceptions: Vec<ReadingId> = s.exceptions.iter().map(|e| e.reading).collect();
            let shaped = matches!(reading(s.base)?, Reading::All(v) if v == &s.preconditions)
                && match reading(s.applicability)? {
                    Reading::And(v) => match v.as_slice() {
                        [f, b, n] => {
                            *f == s.in_force
                                && *b == s.base
                                && matches!(reading(*n)?, Reading::Not(any)
                                    if matches!(reading(*any)?, Reading::Any(e) if e == &exceptions))
                        }
                        _ => false,
                    },
                    _ => false,
                };
            let pair = self.pair(s.applicability).unwrap_or_default();
            if !shaped || pair.holds != s.applies || pair.fails != s.does_not_apply {
                return Err(malformed(format!(
                    "the applicability of statute {} is not built from its parts",
                    s.id
                )));
            }
        }
        if self
            .domain
            .iter()
            .any(|d| d.formula.index() >= self.formulas.len())
        {
            return Err(malformed("a domain formula is out of range"));
        }
        for a in &self.abstractions {
            if a.condition.exceeds_nesting(crate::MAX_CONDITION_DEPTH)
                || crate::digest::condition_digest(&a.condition)?.to_hex() != a.id
            {
                return Err(malformed(format!(
                    "abstraction {} is not named by the digest of its condition",
                    a.id
                )));
            }
        }
        Ok(())
    }
}

/// The result of [`crate::formal::lower`]: the specification and what had
/// to be said about it.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Lowered {
    pub(crate) spec: FormalSpec,
    pub(crate) diagnostics: Vec<Diagnostic>,
}

impl Lowered {
    /// The specification.
    #[must_use]
    pub fn spec(&self) -> &FormalSpec {
        &self.spec
    }

    /// The diagnostics: one for each abstraction, each construct that can
    /// never be evaluated and each restriction of the domain.
    #[must_use]
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// The specification, by value.
    #[must_use]
    pub fn into_spec(self) -> FormalSpec {
        self.spec
    }
}

/// Builds the tables of a specification; every reading gets its pair when
/// it is added.
pub(crate) struct Builder {
    pub(crate) schema: FactSchema,
    pub(crate) pool: FormulaPool,
    pub(crate) readings: Vec<Reading>,
    pub(crate) pairs: Vec<Pair>,
    index: HashMap<Reading, ReadingId>,
}

impl Builder {
    pub(crate) fn new(schema: FactSchema) -> Self {
        Self {
            schema,
            pool: FormulaPool::new(),
            readings: Vec::new(),
            pairs: Vec::new(),
            index: HashMap::new(),
        }
    }

    pub(crate) fn pair(&self, id: ReadingId) -> Result<Pair, FormalError> {
        self.pairs
            .get(id.index())
            .copied()
            .ok_or_else(|| malformed("reading out of range"))
    }

    /// The pair a node determines, given the pairs of its operands.
    fn pair_of(&mut self, node: &Reading) -> Result<Pair, FormalError> {
        let pairs = |b: &Self, ids: &[ReadingId]| -> Result<Vec<Pair>, FormalError> {
            ids.iter().map(|id| b.pair(*id)).collect()
        };
        Ok(match node {
            Reading::Atom { defined, holds, .. } => {
                let no = self.pool.not(*holds)?;
                Pair {
                    holds: self.pool.and(&[*defined, *holds])?,
                    fails: self.pool.and(&[*defined, no])?,
                }
            }
            Reading::Not(a) => {
                let p = self.pair(*a)?;
                Pair {
                    holds: p.fails,
                    fails: p.holds,
                }
            }
            Reading::And(items) | Reading::Or(items) => {
                // `And`: true when all are; false when a prefix is true and
                // the next operand false. `Or` is the mirror image.
                let and = matches!(node, Reading::And(_));
                let ps = pairs(self, items)?;
                let mut prefix = self.pool.constant(true)?;
                let mut stops = Vec::with_capacity(ps.len());
                for p in &ps {
                    let (go, stop) = if and {
                        (p.holds, p.fails)
                    } else {
                        (p.fails, p.holds)
                    };
                    stops.push(self.pool.and(&[prefix, stop])?);
                    prefix = self.pool.and(&[prefix, go])?;
                }
                let stopped = self.pool.or(&stops)?;
                if and {
                    Pair {
                        holds: prefix,
                        fails: stopped,
                    }
                } else {
                    Pair {
                        holds: stopped,
                        fails: prefix,
                    }
                }
            }
            Reading::All(items) | Reading::Any(items) => {
                let ps = pairs(self, items)?;
                let holds: Vec<FormulaId> = ps.iter().map(|p| p.holds).collect();
                let fails: Vec<FormulaId> = ps.iter().map(|p| p.fails).collect();
                if matches!(node, Reading::All(_)) {
                    Pair {
                        holds: self.pool.and(&holds)?,
                        fails: self.pool.or(&fails)?,
                    }
                } else {
                    Pair {
                        holds: self.pool.or(&holds)?,
                        fails: self.pool.and(&fails)?,
                    }
                }
            }
            Reading::Decided { operand, value } => {
                let p = self.pair(*operand)?;
                let decided = self.pool.or(&[p.holds, p.fails])?;
                let never = self.pool.constant(false)?;
                if *value {
                    Pair {
                        holds: decided,
                        fails: never,
                    }
                } else {
                    Pair {
                        holds: never,
                        fails: decided,
                    }
                }
            }
            Reading::Weighted {
                operands,
                accepting,
                ..
            } => {
                let ps = pairs(self, operands)?;
                let mut each = Vec::with_capacity(ps.len());
                for p in &ps {
                    each.push(self.pool.or(&[p.holds, p.fails])?);
                }
                let decided = self.pool.and(&each)?;
                let mut sets = Vec::with_capacity(accepting.len());
                for set in accepting {
                    let members: Vec<FormulaId> = set
                        .iter()
                        .map(|i| {
                            ps.get(*i as usize)
                                .map(|p| p.holds)
                                .ok_or_else(|| malformed("accepting set out of range"))
                        })
                        .collect::<Result<_, _>>()?;
                    sets.push(self.pool.and(&members)?);
                }
                let accepted = self.pool.or(&sets)?;
                let rejected = self.pool.not(accepted)?;
                Pair {
                    holds: self.pool.and(&[decided, accepted])?,
                    fails: self.pool.and(&[decided, rejected])?,
                }
            }
        })
    }

    pub(crate) fn add(&mut self, node: Reading) -> Result<ReadingId, FormalError> {
        if let Some(id) = self.index.get(&node) {
            return Ok(*id);
        }
        if self.readings.len() >= MAX_READING_NODES {
            return Err(FormalError::LimitExceeded {
                what: "reading nodes of one specification".to_string(),
                limit: MAX_READING_NODES as u64,
            });
        }
        let pair = self.pair_of(&node)?;
        let id = ReadingId(self.readings.len() as u32);
        self.index.insert(node.clone(), id);
        self.readings.push(node);
        self.pairs.push(pair);
        Ok(id)
    }

    pub(crate) fn atom(
        &mut self,
        defined: FormulaId,
        holds: FormulaId,
        reason: Reason,
    ) -> Result<ReadingId, FormalError> {
        self.add(Reading::Atom {
            defined,
            holds,
            reason,
        })
    }

    /// The reading that is undetermined in every case.
    pub(crate) fn never(&mut self, reason: Reason) -> Result<ReadingId, FormalError> {
        let no = self.pool.constant(false)?;
        self.atom(no, no, reason)
    }

    pub(crate) fn constant(&mut self, value: bool) -> Result<ReadingId, FormalError> {
        let yes = self.pool.constant(true)?;
        let v = self.pool.constant(value)?;
        self.atom(yes, v, Reason::Invalid)
    }

    pub(crate) fn not(&mut self, a: ReadingId) -> Result<ReadingId, FormalError> {
        if let Some(Reading::Not(inner)) = self.readings.get(a.index()) {
            return Ok(*inner);
        }
        self.add(Reading::Not(a))
    }

    /// Left-to-right conjunction (`and`) or disjunction; nested ones of the
    /// same kind are flattened, which the left-to-right rule permits.
    pub(crate) fn sequence(
        &mut self,
        items: &[ReadingId],
        and: bool,
    ) -> Result<ReadingId, FormalError> {
        let mut flat = Vec::with_capacity(items.len());
        for id in items {
            match (self.readings.get(id.index()), and) {
                (Some(Reading::And(inner)), true) | (Some(Reading::Or(inner)), false) => {
                    flat.extend(inner.iter().copied());
                }
                _ => flat.push(*id),
            }
        }
        match flat.len() {
            0 => self.constant(and),
            1 => Ok(flat[0]),
            _ => self.add(if and {
                Reading::And(flat)
            } else {
                Reading::Or(flat)
            }),
        }
    }
}
