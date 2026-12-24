//! Lowering: from statutes to their formal reading.
//!
//! [`lower`] is total and honest. Every [`Condition`] variant and every
//! field of it is read; nothing is read as "true" for want of a better
//! idea and nothing is dropped. A construct is read in one of three ways:
//!
//! * **exactly**, as a reading over facts that says what the evaluator
//!   says in every case;
//! * as **never evaluable**, when the evaluator reports an error in every
//!   case (weights that are not finite, a regular expression that does not
//!   compile, a node beyond the nesting limit) - also exact;
//! * as an **abstraction**: two free propositions whose identity is the
//!   digest of the whole condition, with a diagnostic naming the construct.
//!
//! The table of what is read how is in the documentation of
//! [`crate::formal`].
//!
//! ```
//! use legalis_core::formal::{lower, DiagnosticKind};
//! use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
//!
//! let statute = Statute::new("s", "t", Effect::new(EffectType::Grant, "g"))
//!     .with_precondition(Condition::calculation("income * 0.2", ComparisonOp::GreaterThan, 5000.0))
//!     .with_precondition(Condition::temporal(100.0, 0, 0.05, ComparisonOp::GreaterThan, 150.0));
//! let lowered = lower(&[statute]).unwrap();
//! // The calculation is exact; compound growth goes through the
//! // platform's `powf` and is abstracted, with a diagnostic.
//! assert_eq!(lowered.spec().abstractions().len(), 1);
//! assert_eq!(lowered.diagnostics()[0].kind(), DiagnosticKind::Abstracted);
//! assert_eq!(lowered.diagnostics()[0].construct(), "Temporal");
//! ```

use std::collections::{BTreeMap, BTreeSet};

use super::error::{FormalError, malformed};
use super::exact::{self, SumPlan};
use super::fact::{CellTest, FactId, INTEGER_ATTRIBUTE_BOUND, Origin, day_number};
use super::formula::{Cmp, FormulaId, FormulaPool};
use super::number::{Int, Real};
use super::reading::{Reading, ReadingId, Reason};
use super::spec::{
    Abstraction, AbstractionKind, Assumption, Builder, Diagnostic, DiagnosticKind, DomainFormula,
    EffectSpec, ExceptionSpec, FORMAL_VERSION, FormalSpec, Lowered, Standing, StatuteMeta,
    StatuteSpec,
};
use crate::simple_eval::{
    probabilistic_holds, validate_composite, validate_fuzzy_points, validate_probabilistic,
};
use crate::{ComparisonOp, Condition, MAX_CONDITION_DEPTH, Statute, StatuteConflictAnalyzer};

/// The description of the marker that stands for an operand beyond the
/// nesting limit inside the stored condition of an abstraction.
pub(crate) const BEYOND_LIMIT: &str = "<nested beyond the limit>";

/// Reads `statutes` formally.
///
/// The result holds one [`StatuteSpec`] for each statute, in order, and
/// the diagnostics. See the module documentation for what "reads" means.
///
/// # Errors
///
/// [`FormalError::LimitExceeded`] when the statutes need more nodes than
/// a specification holds, [`FormalError::Digest`] when a digest cannot be
/// computed. No error is ever replaced by a weaker reading.
pub fn lower(statutes: &[Statute]) -> Result<Lowered, FormalError> {
    // First pass: which texts, tests and integer attributes occur.
    let mut discovery = Lowering::new(Builder::new(Default::default()), true);
    for s in statutes {
        discovery.statute(s)?;
    }
    // Second pass: the tables are fixed, the readings are built.
    let mut lowering = Lowering::new(discovery.tables()?, false);
    let mut specs = Vec::with_capacity(statutes.len());
    for s in statutes {
        specs.push(lowering.statute(s)?);
    }
    lowering.finish(specs)
}

/// The quantity a floating-point test is about.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Quantity {
    Attribute(String),
    Formula(String),
}

pub(crate) fn cmp_of(op: ComparisonOp) -> Cmp {
    match op {
        ComparisonOp::Equal => Cmp::Eq,
        ComparisonOp::NotEqual => Cmp::Ne,
        ComparisonOp::GreaterThan => Cmp::Gt,
        ComparisonOp::GreaterOrEqual => Cmp::Ge,
        ComparisonOp::LessThan => Cmp::Lt,
        ComparisonOp::LessOrEqual => Cmp::Le,
    }
}

/// "The sum of `terms` lies in one of the flagged cells", for cells given
/// by their inclusive bounds within `[min, max]`. Neighbouring flagged
/// cells are joined and bounds at `min` and `max` are left out, so equal
/// sets give equal formulas.
pub(crate) fn set_formula(
    pool: &mut FormulaPool,
    terms: &[(FactId, Int)],
    cells: &[(i128, i128)],
    (min, max): (i128, i128),
    flags: &[bool],
) -> Result<FormulaId, FormalError> {
    let mut runs: Vec<(i128, i128)> = Vec::new();
    let mut open: Option<(i128, i128)> = None;
    for ((lo, hi), flag) in cells.iter().zip(flags) {
        if lo > hi {
            continue;
        }
        match (*flag, open) {
            (true, Some((start, _))) => open = Some((start, *hi)),
            (true, None) => open = Some((*lo, *hi)),
            (false, Some(run)) => {
                runs.push(run);
                open = None;
            }
            (false, None) => {}
        }
    }
    runs.extend(open);
    let mut parts = Vec::with_capacity(runs.len());
    for (lo, hi) in runs {
        let mut sides = Vec::with_capacity(2);
        if lo > min {
            sides.push(pool.linear(terms, Cmp::Ge, Int::new(lo))?);
        }
        if hi < max {
            sides.push(pool.linear(terms, Cmp::Le, Int::new(hi))?);
        }
        parts.push(pool.and(&sides)?);
    }
    pool.or(&parts)
}

/// The cells of an integer quantity cut at `thresholds` (ascending).
pub(crate) fn integer_cells(thresholds: &[i128], range: i128) -> Vec<(i128, i128)> {
    let mut cells = Vec::with_capacity(thresholds.len() + 1);
    let mut lo = -range;
    for t in thresholds {
        cells.push((lo, t - 1));
        lo = *t;
    }
    cells.push((lo, range));
    cells
}

/// A declared fact, copied out of the schema: id, origin, name, symbols
/// and cuts.
type Declared = (FactId, Origin, String, Vec<String>, Vec<Real>);

/// A copy of `c` in which every part the evaluator can only answer with
/// an error for its depth is replaced by a marker it also answers with an
/// error: operands beyond the nesting limit, and compound conditions at
/// the limit (they evaluate an operand beyond it before anything else).
/// The copy is therefore never nested deeper than the limit, and the
/// recursion is bounded by the limit itself.
fn prune(c: &Condition, depth: usize) -> Condition {
    if depth > MAX_CONDITION_DEPTH
        || (depth == MAX_CONDITION_DEPTH && crate::nesting::has_operands(c))
    {
        return Condition::Custom {
            description: BEYOND_LIMIT.to_string(),
        };
    }
    let next = depth + 1;
    match c {
        Condition::And(l, r) => Condition::And(Box::new(prune(l, next)), Box::new(prune(r, next))),
        Condition::Or(l, r) => Condition::Or(Box::new(prune(l, next)), Box::new(prune(r, next))),
        Condition::Not(x) => Condition::Not(Box::new(prune(x, next))),
        Condition::Probabilistic {
            condition,
            probability,
            threshold,
        } => Condition::Probabilistic {
            condition: Box::new(prune(condition, next)),
            probability: *probability,
            threshold: *threshold,
        },
        Condition::Composite {
            conditions,
            threshold,
        } => Condition::Composite {
            conditions: conditions
                .iter()
                .map(|(w, x)| (*w, Box::new(prune(x, next))))
                .collect(),
            threshold: *threshold,
        },
        leaf => leaf.clone(),
    }
}

enum Step<'a> {
    Visit(&'a Condition, usize),
    Build(&'a Condition),
}

struct Lowering {
    b: Builder,
    discover: bool,
    symbols: BTreeMap<String, BTreeSet<String>>,
    tests: BTreeMap<Quantity, Vec<CellTest>>,
    integer_keys: BTreeSet<String>,
    abstractions: BTreeMap<String, Abstraction>,
    diagnostics: Vec<Diagnostic>,
    statute: String,
    element: String,
}

impl Lowering {
    fn new(b: Builder, discover: bool) -> Self {
        Self {
            b,
            discover,
            symbols: BTreeMap::new(),
            tests: BTreeMap::new(),
            integer_keys: BTreeSet::new(),
            abstractions: BTreeMap::new(),
            diagnostics: Vec::new(),
            statute: String::new(),
            element: String::new(),
        }
    }

    /// The builder of the second pass: the symbol tables, cell facts and
    /// integer attributes found by the first.
    fn tables(self) -> Result<Builder, FormalError> {
        let mut b = Builder::new(Default::default());
        for (key, texts) in self.symbols {
            let id = b.schema.declare(Origin::AttributeSymbol { key });
            if let Some(f) = b.schema.fact_mut(id) {
                f.set_symbols(texts.into_iter().collect());
            }
        }
        for key in &self.integer_keys {
            b.schema.declare(Origin::NumberInteger { key: key.clone() });
        }
        for (quantity, mut tests) in self.tests {
            let origin = match quantity {
                Quantity::Attribute(key) if self.integer_keys.contains(&key) => continue,
                Quantity::Attribute(key) => Origin::NumberCell { key },
                Quantity::Formula(formula) => Origin::FormulaCell { formula },
            };
            tests.sort_by_cached_key(|t| format!("{t:?}"));
            tests.dedup();
            let mut cuts: Vec<Real> = Vec::new();
            for t in &tests {
                let found = exact::cuts_of(t)
                    .ok_or_else(|| malformed("a test without cuts was registered"))?;
                cuts.extend(found.into_iter().map(Real::new));
            }
            cuts.sort();
            cuts.dedup_by(|a, b| a.get() == b.get());
            if cuts.is_empty() {
                continue;
            }
            let id = b.schema.declare(origin);
            if let Some(f) = b.schema.fact_mut(id) {
                f.set_cells(cuts, tests);
            }
        }
        Ok(b)
    }

    fn prop(&mut self, origin: Origin) -> Result<FormulaId, FormalError> {
        let fact = self.b.schema.declare(origin);
        self.b.pool.prop(fact)
    }

    fn note(&mut self, kind: DiagnosticKind, construct: &str, message: String) {
        if !self.discover {
            self.diagnostics.push(Diagnostic {
                kind,
                statute: self.statute.clone(),
                element: self.element.clone(),
                construct: construct.to_string(),
                message,
            });
        }
    }

    /// The reading "undetermined in every case", with its diagnostic.
    fn never(
        &mut self,
        reason: Reason,
        construct: &str,
        why: impl Into<String>,
    ) -> Result<ReadingId, FormalError> {
        self.note(
            DiagnosticKind::NeverEvaluable,
            construct,
            format!(
                "{construct}: {}; the evaluator reports an error in every case and the reading is undetermined in every case",
                why.into()
            ),
        );
        self.b.never(reason)
    }

    /// The abstraction of `c`: two free propositions named by its digest.
    fn opaque(
        &mut self,
        c: &Condition,
        depth: usize,
        kind: AbstractionKind,
        construct: &str,
        why: impl Into<String>,
    ) -> Result<ReadingId, FormalError> {
        if self.discover {
            return self.b.never(Reason::Abstraction);
        }
        let why = why.into();
        let condition = prune(c, depth);
        let id = crate::digest::condition_digest(&condition)?.to_hex();
        let decided = self.prop(Origin::AbstractionDecided { id: id.clone() })?;
        let holds = self.prop(Origin::AbstractionHolds { id: id.clone() })?;
        self.note(
            DiagnosticKind::Abstracted,
            construct,
            format!("{construct} is abstracted as {id}: {why}"),
        );
        self.abstractions.entry(id.clone()).or_insert(Abstraction {
            id,
            kind,
            construct: construct.to_string(),
            reason: why,
            condition,
        });
        self.b.atom(decided, holds, Reason::Abstraction)
    }

    /// `known` guards a comparison of the integer fact `value`.
    fn integer_leaf(
        &mut self,
        known: Origin,
        value: Origin,
        operator: ComparisonOp,
        constant: Int,
        reason: Reason,
    ) -> Result<ReadingId, FormalError> {
        let known = self.prop(known)?;
        let fact = self.b.schema.declare(value);
        let holds = self
            .b
            .pool
            .linear(&[(fact, Int::new(1))], cmp_of(operator), constant)?;
        self.b.atom(known, holds, reason)
    }

    /// The exact reading of one floating-point test on one quantity: when
    /// it has a value, and when it is true. `None` when the test has no
    /// exact reading.
    fn test(
        &mut self,
        quantity: Quantity,
        test: CellTest,
    ) -> Result<Option<(FormulaId, FormulaId)>, FormalError> {
        let Some(cuts) = exact::cuts_of(&test) else {
            return Ok(None);
        };
        if self.discover {
            self.tests.entry(quantity).or_default().push(test);
            let yes = self.b.pool.constant(true)?;
            return Ok(Some((yes, yes)));
        }
        let integer = match &quantity {
            Quantity::Attribute(key) => self
                .b
                .schema
                .find(&Origin::NumberInteger { key: key.clone() }),
            Quantity::Formula(_) => None,
        };
        let (terms, cells, range, table) = if let Some(fact) = integer {
            let cuts: Vec<Real> = cuts.into_iter().map(Real::new).collect();
            let range = INTEGER_ATTRIBUTE_BOUND;
            let thresholds: Vec<i128> = cuts
                .iter()
                .map(|c| exact::integer_threshold(c.get(), 1.0, range))
                .collect();
            (
                vec![(fact, Int::new(1))],
                integer_cells(&thresholds, range),
                (-range, range),
                exact::outcomes(&test, &cuts),
            )
        } else {
            let origin = match quantity {
                Quantity::Attribute(key) => Origin::NumberCell { key },
                Quantity::Formula(formula) => Origin::FormulaCell { formula },
            };
            let Some(fact) = self.b.schema.find(&origin) else {
                // A quantity without cuts has no cell fact: every test on it
                // has one answer for all finite values.
                if !cuts.is_empty() {
                    return Err(malformed("a cell fact was not prepared"));
                }
                let answer = exact::outcome(&test, 0.0);
                return Ok(Some((
                    self.b.pool.constant(answer != 0)?,
                    self.b.pool.constant(answer == 2)?,
                )));
            };
            let cuts = self
                .b
                .schema
                .get(fact)
                .map(|f| f.cuts().to_vec())
                .unwrap_or_default();
            let n = cuts.len() as i128;
            (
                vec![(fact, Int::new(1))],
                (0..=n).map(|i| (i, i)).collect(),
                (0, n),
                exact::outcomes(&test, &cuts),
            )
        };
        let defined: Vec<bool> = table.iter().map(|o| *o != 0).collect();
        let holds: Vec<bool> = table.iter().map(|o| *o == 2).collect();
        Ok(Some((
            set_formula(&mut self.b.pool, &terms, &cells, range, &defined)?,
            set_formula(&mut self.b.pool, &terms, &cells, range, &holds)?,
        )))
    }

    fn threshold(
        &mut self,
        c: &Condition,
        depth: usize,
        attributes: &[(String, f64)],
        operator: ComparisonOp,
        value: f64,
    ) -> Result<ReadingId, FormalError> {
        let plan = exact::sum_plan(attributes);
        if plan == SumPlan::Never {
            return self.never(Reason::Invalid, "Threshold", "a multiplier is not finite");
        }
        let compare = |m: f64| CellTest::Compare {
            multiplier: Real::new(m),
            operator,
            constant: Real::new(value),
        };
        let too_large = "the constant is 9e14 or larger in magnitude, where the tolerance of \
                         the f64 comparison spans several integers";
        let parts = match &plan {
            SumPlan::Never => None,
            SumPlan::Opaque(why) => {
                return self.opaque(c, depth, AbstractionKind::Inexpressible, "Threshold", why);
            }
            SumPlan::Constant => {
                let yes = self.b.pool.constant(true)?;
                let v = self.b.pool.constant(exact::compare_zero(operator, value))?;
                Some((yes, v))
            }
            SumPlan::Single { key, multiplier } => {
                self.test(Quantity::Attribute(key.clone()), compare(*multiplier))?
            }
            SumPlan::Exact { shift, terms } => match exact::cuts_of(&compare(1.0)) {
                None => None,
                Some(_) if self.discover => {
                    self.integer_keys
                        .extend(terms.iter().map(|(k, _)| k.clone()));
                    let yes = self.b.pool.constant(true)?;
                    Some((yes, yes))
                }
                Some(cuts) => {
                    let cuts: Vec<Real> = cuts.into_iter().map(Real::new).collect();
                    let scale = f64::from(1u32 << shift);
                    let range = terms
                        .iter()
                        .map(|(_, a)| a.abs() * INTEGER_ATTRIBUTE_BOUND)
                        .sum::<i128>();
                    let thresholds: Vec<i128> = cuts
                        .iter()
                        .map(|c| exact::integer_threshold(c.get(), scale, range))
                        .collect();
                    let linear: Vec<(FactId, Int)> = terms
                        .iter()
                        .map(|(k, a)| {
                            let fact = self
                                .b
                                .schema
                                .declare(Origin::NumberInteger { key: k.clone() });
                            (fact, Int::new(*a))
                        })
                        .collect();
                    let table = exact::outcomes(&compare(1.0), &cuts);
                    let cells = integer_cells(&thresholds, range);
                    let defined: Vec<bool> = table.iter().map(|o| *o != 0).collect();
                    let holds: Vec<bool> = table.iter().map(|o| *o == 2).collect();
                    let bounds = (-range, range);
                    Some((
                        set_formula(&mut self.b.pool, &linear, &cells, bounds, &defined)?,
                        set_formula(&mut self.b.pool, &linear, &cells, bounds, &holds)?,
                    ))
                }
            },
        };
        let Some((defined, holds)) = parts else {
            return self.opaque(
                c,
                depth,
                AbstractionKind::Inexpressible,
                "Threshold",
                too_large,
            );
        };
        let mut guards = vec![defined];
        for (key, _) in attributes {
            guards.push(self.prop(Origin::NumberKnown { key: key.clone() })?);
        }
        let defined = self.b.pool.and(&guards)?;
        self.b.atom(defined, holds, Reason::MissingAttribute)
    }

    fn leaf(&mut self, c: &Condition, depth: usize) -> Result<ReadingId, FormalError> {
        let yes = self.b.pool.constant(true)?;
        match c {
            Condition::Age { operator, value } => self.integer_leaf(
                Origin::AgeKnown,
                Origin::Age,
                *operator,
                Int::from(*value),
                Reason::MissingAttribute,
            ),
            Condition::Income { operator, value } => self.integer_leaf(
                Origin::IncomeKnown,
                Origin::Income,
                *operator,
                Int::from(*value),
                Reason::MissingAttribute,
            ),
            Condition::ResidencyDuration { operator, months } => self.integer_leaf(
                Origin::ResidencyKnown,
                Origin::ResidencyMonths,
                *operator,
                Int::from(*months),
                Reason::MissingContext,
            ),
            Condition::Duration {
                operator,
                value,
                unit,
            } => self.integer_leaf(
                Origin::DurationKnown { unit: *unit },
                Origin::Duration { unit: *unit },
                *operator,
                Int::from(*value),
                Reason::MissingContext,
            ),
            Condition::Percentage {
                operator,
                value,
                context,
            } => self.integer_leaf(
                Origin::PercentageKnown {
                    context: context.clone(),
                },
                Origin::Percentage {
                    context: context.clone(),
                },
                *operator,
                Int::from(*value),
                Reason::MissingContext,
            ),
            Condition::HasAttribute { key } => {
                let present = self.prop(Origin::AttributePresent { key: key.clone() })?;
                self.b.atom(yes, present, Reason::MissingAttribute)
            }
            Condition::AttributeEquals { key, value } => {
                if self.discover {
                    self.symbols
                        .entry(key.clone())
                        .or_default()
                        .insert(value.clone());
                    return self.b.constant(true);
                }
                let is = self.symbol(key, value)?;
                self.b.atom(yes, is, Reason::MissingAttribute)
            }
            Condition::SetMembership {
                attribute,
                values,
                negated,
            } => {
                if self.discover {
                    self.symbols
                        .entry(attribute.clone())
                        .or_default()
                        .extend(values.iter().cloned());
                    return self.b.constant(true);
                }
                let present = self.prop(Origin::AttributePresent {
                    key: attribute.clone(),
                })?;
                let mut any = Vec::with_capacity(values.len());
                for v in values {
                    any.push(self.symbol(attribute, v)?);
                }
                let member = self.b.pool.or(&any)?;
                let holds = if *negated {
                    self.b.pool.not(member)?
                } else {
                    member
                };
                self.b.atom(present, holds, Reason::MissingAttribute)
            }
            Condition::Pattern {
                attribute,
                pattern,
                negated,
            } => {
                if let Err(e) = crate::pattern::is_match(pattern, "") {
                    return self.never(
                        Reason::PatternError,
                        "Pattern",
                        format!("the regular expression does not compile ({e})"),
                    );
                }
                let present = self.prop(Origin::AttributePresent {
                    key: attribute.clone(),
                })?;
                let matches = self.prop(Origin::AttributeMatches {
                    key: attribute.clone(),
                    pattern: pattern.clone(),
                })?;
                let holds = if *negated {
                    self.b.pool.not(matches)?
                } else {
                    matches
                };
                self.b.atom(present, holds, Reason::MissingAttribute)
            }
            Condition::DateRange { start, end } => {
                let known = self.prop(Origin::DateKnown)?;
                let day = self.b.schema.declare(Origin::DateDay);
                let holds = self.b.pool.between(
                    day,
                    start.map(|d| Int::new(day_number(d))),
                    end.map(|d| Int::new(day_number(d))),
                )?;
                self.b.atom(known, holds, Reason::MissingContext)
            }
            Condition::Geographic {
                region_type,
                region_id,
            } => {
                let known = self.prop(Origin::RegionKnown {
                    region_type: *region_type,
                    region_id: region_id.clone(),
                })?;
                let inside = self.prop(Origin::RegionIn {
                    region_type: *region_type,
                    region_id: region_id.clone(),
                })?;
                self.b.atom(known, inside, Reason::MissingContext)
            }
            Condition::EntityRelationship {
                relationship_type,
                target_entity_id,
            } => {
                let known = self.prop(Origin::RelationshipKnown {
                    relationship_type: *relationship_type,
                    target: target_entity_id.clone(),
                })?;
                let holds = self.prop(Origin::RelationshipHolds {
                    relationship_type: *relationship_type,
                    target: target_entity_id.clone(),
                })?;
                self.b.atom(known, holds, Reason::MissingContext)
            }
            Condition::Calculation {
                formula,
                operator,
                value,
            } => {
                let test = CellTest::Compare {
                    multiplier: Real::new(1.0),
                    operator: *operator,
                    constant: Real::new(*value),
                };
                match self.test(Quantity::Formula(formula.clone()), test)? {
                    Some((defined, holds)) => {
                        let has_value = self.prop(Origin::FormulaDefined {
                            formula: formula.clone(),
                        })?;
                        let defined = self.b.pool.and(&[has_value, defined])?;
                        self.b.atom(defined, holds, Reason::InvalidFormula)
                    }
                    None => self.opaque(
                        c,
                        depth,
                        AbstractionKind::Inexpressible,
                        "Calculation",
                        "the constant is 9e14 or larger in magnitude, where the tolerance of \
                         the f64 comparison spans several integers",
                    ),
                }
            }
            Condition::Threshold {
                attributes,
                operator,
                value,
            } => self.threshold(c, depth, attributes, *operator, *value),
            Condition::Fuzzy {
                attribute,
                membership_points,
                min_membership,
            } => {
                if let Err(e) = validate_fuzzy_points(membership_points) {
                    return self.never(Reason::Invalid, "Fuzzy", e);
                }
                let test = CellTest::Fuzzy {
                    points: membership_points
                        .iter()
                        .map(|(x, y)| (Real::new(*x), Real::new(*y)))
                        .collect(),
                    min_membership: Real::new(*min_membership),
                };
                let (defined, holds) = self
                    .test(Quantity::Attribute(attribute.clone()), test)?
                    .ok_or_else(|| malformed("a fuzzy test always has cuts"))?;
                let known = self.prop(Origin::NumberKnown {
                    key: attribute.clone(),
                })?;
                let defined = self.b.pool.and(&[known, defined])?;
                self.b.atom(defined, holds, Reason::MissingAttribute)
            }
            Condition::Temporal {
                base_value,
                rate,
                operator,
                target_value,
                ..
            } => {
                let known = self.prop(Origin::TimestampKnown)?;
                self.b.schema.declare(Origin::Timestamp);
                // The evaluator computes base * (1 + rate).powf(years).
                // With 1 + rate == 1 that is base * 1 for every timestamp.
                #[allow(clippy::float_cmp)]
                let constant_factor = 1.0 + *rate == 1.0;
                if !constant_factor {
                    return self.opaque(
                        c,
                        depth,
                        AbstractionKind::Inexpressible,
                        "Temporal",
                        "compound growth is computed with the platform's powf, which is not \
                         specified to the last bit; the value depends on the fact timestamp",
                    );
                }
                let current = *base_value * 1.0;
                if !current.is_finite() {
                    return self.never(Reason::Invalid, "Temporal", "the base value is not finite");
                }
                let holds = self
                    .b
                    .pool
                    .constant(operator.compare_f64(current, *target_value))?;
                self.b.atom(known, holds, Reason::MissingContext)
            }
            Condition::Custom { .. } => self.opaque(
                c,
                depth,
                AbstractionKind::Discretionary,
                "Custom",
                "a matter of judgment; the evaluator never decides it",
            ),
            Condition::And(..)
            | Condition::Or(..)
            | Condition::Not(..)
            | Condition::Composite { .. }
            | Condition::Probabilistic { .. } => Err(malformed("a compound condition is no leaf")),
        }
    }

    fn symbol(&mut self, key: &str, text: &str) -> Result<FormulaId, FormalError> {
        let origin = Origin::AttributeSymbol {
            key: key.to_string(),
        };
        let fact = self.b.schema.find(&origin);
        let code = self.b.schema.symbol_code(key, text);
        match (fact, code) {
            (Some(fact), Some(code)) => self.b.pool.is_symbol(fact, code),
            _ => Err(malformed("a symbol was not prepared")),
        }
    }

    /// The reading of a condition that stands at nesting depth 0. The walk
    /// keeps its own stack; an operand beyond the nesting limit is read
    /// without being entered.
    fn condition(&mut self, root: &Condition) -> Result<ReadingId, FormalError> {
        let mut todo = vec![Step::Visit(root, 0)];
        let mut done: Vec<ReadingId> = Vec::new();
        let missing = || malformed("an operand was not read");
        while let Some(step) = todo.pop() {
            match step {
                Step::Visit(c, depth) if depth > MAX_CONDITION_DEPTH => {
                    let _ = c;
                    done.push(self.never(
                        Reason::DepthLimit,
                        "nesting",
                        format!("an operand lies deeper than {MAX_CONDITION_DEPTH} levels"),
                    )?);
                }
                Step::Visit(c, depth) => match c {
                    Condition::And(l, r) | Condition::Or(l, r) => {
                        todo.push(Step::Build(c));
                        todo.push(Step::Visit(r, depth + 1));
                        todo.push(Step::Visit(l, depth + 1));
                    }
                    Condition::Not(x) => {
                        todo.push(Step::Build(c));
                        todo.push(Step::Visit(x, depth + 1));
                    }
                    Condition::Composite {
                        conditions,
                        threshold,
                    } => {
                        let weights: Vec<f64> = conditions.iter().map(|(w, _)| *w).collect();
                        if let Err(e) = validate_composite(conditions, *threshold) {
                            done.push(self.never(Reason::Invalid, "Composite", e)?);
                        } else if exact::accepting_sets(&weights, *threshold).is_none() {
                            done.push(self.opaque(
                                c,
                                depth,
                                AbstractionKind::Inexpressible,
                                "Composite",
                                format!(
                                    "{} weighted conditions; the accepting sets are enumerated \
                                     for at most {} and only when a further true condition \
                                     never turns acceptance into rejection",
                                    conditions.len(),
                                    super::reading::MAX_WEIGHTED_OPERANDS
                                ),
                            )?);
                        } else {
                            todo.push(Step::Build(c));
                            for (_, x) in conditions.iter().rev() {
                                todo.push(Step::Visit(x, depth + 1));
                            }
                        }
                    }
                    Condition::Probabilistic {
                        condition,
                        probability,
                        threshold,
                    } => {
                        if let Err(e) = validate_probabilistic(*probability, *threshold) {
                            done.push(self.never(Reason::Invalid, "Probabilistic", e)?);
                        } else {
                            todo.push(Step::Build(c));
                            todo.push(Step::Visit(condition, depth + 1));
                        }
                    }
                    leaf => done.push(self.leaf(leaf, depth)?),
                },
                Step::Build(c) => {
                    let built = match c {
                        Condition::And(..) | Condition::Or(..) => {
                            let r = done.pop().ok_or_else(missing)?;
                            let l = done.pop().ok_or_else(missing)?;
                            self.b.sequence(&[l, r], matches!(c, Condition::And(..)))?
                        }
                        Condition::Not(_) => {
                            let x = done.pop().ok_or_else(missing)?;
                            self.b.not(x)?
                        }
                        Condition::Composite {
                            conditions,
                            threshold,
                        } => {
                            let at = done
                                .len()
                                .checked_sub(conditions.len())
                                .ok_or_else(missing)?;
                            let operands = done.split_off(at);
                            let weights: Vec<f64> = conditions.iter().map(|(w, _)| *w).collect();
                            let accepting = exact::accepting_sets(&weights, *threshold)
                                .ok_or_else(|| malformed("accepting sets vanished"))?;
                            self.b.add(Reading::Weighted {
                                operands,
                                weights: weights.into_iter().map(Real::new).collect(),
                                threshold: Real::new(*threshold),
                                accepting,
                            })?
                        }
                        Condition::Probabilistic {
                            probability,
                            threshold,
                            ..
                        } => {
                            let x = done.pop().ok_or_else(missing)?;
                            let if_true = probabilistic_holds(true, *probability, *threshold);
                            let if_false = probabilistic_holds(false, *probability, *threshold);
                            match (if_true, if_false) {
                                (true, false) => x,
                                (false, true) => self.b.not(x)?,
                                (value, _) => self.b.add(Reading::Decided { operand: x, value })?,
                            }
                        }
                        _ => return Err(malformed("a leaf was scheduled for building")),
                    };
                    done.push(built);
                }
            }
        }
        done.pop().ok_or_else(missing)
    }

    fn statute(&mut self, s: &Statute) -> Result<StatuteSpec, FormalError> {
        self.statute = s.id.clone();
        let validity = &s.temporal_validity;
        let effective_day = validity.effective_date.map(|d| Int::new(day_number(d)));
        let expiry_day = validity.expiry_date.map(|d| Int::new(day_number(d)));
        self.element = "period of validity".to_string();
        let in_force = if effective_day.is_some() || expiry_day.is_some() {
            let known = self.prop(Origin::DateKnown)?;
            let day = self.b.schema.declare(Origin::DateDay);
            let holds = self.b.pool.between(day, effective_day, expiry_day)?;
            self.b.atom(known, holds, Reason::MissingContext)?
        } else {
            self.b.constant(true)?
        };
        let mut preconditions = Vec::with_capacity(s.preconditions.len());
        for (i, c) in s.preconditions.iter().enumerate() {
            self.element = format!("precondition {i}");
            preconditions.push(self.condition(c)?);
        }
        let mut exceptions = Vec::with_capacity(s.exceptions.len());
        for e in &s.exceptions {
            self.element = format!("exception {}", e.id);
            exceptions.push(ExceptionSpec {
                id: e.id.clone(),
                description: e.description.clone(),
                reading: self.condition(&e.condition)?,
            });
        }
        let base = self.b.add(Reading::All(preconditions.clone()))?;
        let any = self
            .b
            .add(Reading::Any(exceptions.iter().map(|e| e.reading).collect()))?;
        let none = self.b.add(Reading::Not(any))?;
        let applicability = self.b.add(Reading::And(vec![in_force, base, none]))?;
        let pair = self.b.pair(applicability)?;
        let rfc3339 = |t: &chrono::DateTime<chrono::Utc>| {
            t.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
        };
        Ok(StatuteSpec {
            id: s.id.clone(),
            digest: if self.discover {
                String::new()
            } else {
                crate::digest::statute_digest(s)?.to_hex()
            },
            in_force,
            preconditions,
            base,
            exceptions,
            applicability,
            applies: pair.holds,
            does_not_apply: pair.fails,
            effect: EffectSpec {
                effect_type: s.effect.effect_type.clone(),
                description: s.effect.description.clone(),
                parameters: s
                    .effect
                    .parameters
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            },
            standing: Standing {
                rank: StatuteConflictAnalyzer::jurisdiction_level(&s.jurisdiction),
                specificity: s
                    .preconditions
                    .iter()
                    .map(|c| c.count_conditions() as u64)
                    .sum(),
                effective_day,
                enacted_at: validity.enacted_at.as_ref().map(rfc3339),
            },
            meta: StatuteMeta {
                title: s.title.clone(),
                version: s.version,
                jurisdiction: s.jurisdiction.clone(),
                discretion_logic: s.discretion_logic.clone(),
                derives_from: s.derives_from.clone(),
                applies_to: s.applies_to.clone(),
                effective_day,
                expiry_day,
                amended_at: validity.amended_at.as_ref().map(rfc3339),
            },
        })
    }

    /// The formulas every case satisfies: how the facts read from one
    /// accessor hang together.
    fn domain(&mut self) -> Result<(Vec<DomainFormula>, Vec<Assumption>), FormalError> {
        let mut domain = Vec::new();
        let mut assumptions = Vec::new();
        let facts: Vec<Declared> = self
            .b
            .schema
            .facts()
            .iter()
            .enumerate()
            .map(|(i, f)| {
                (
                    FactId(i as u32),
                    f.origin().clone(),
                    f.name().to_string(),
                    f.symbols().to_vec(),
                    f.cuts().to_vec(),
                )
            })
            .collect();
        let one = |f: FactId| [(f, Int::new(1))];
        for (id, origin, name, symbols, _) in &facts {
            let pool = &mut self.b.pool;
            if let Some(known) = origin.known().and_then(|k| self.b.schema.find(&k)) {
                let known_name = self
                    .b
                    .schema
                    .get(known)
                    .map_or("", |f| f.name())
                    .to_string();
                let unknown = {
                    let k = pool.prop(known)?;
                    pool.not(k)?
                };
                let (rest, about) = if origin.sort() == super::fact::Sort::Prop {
                    let p = pool.prop(*id)?;
                    (pool.not(p)?, format!("{name} is false unless {known_name}"))
                } else {
                    (
                        pool.linear(&one(*id), Cmp::Eq, Int::ZERO)?,
                        format!("{name} is recorded as 0 unless {known_name}"),
                    )
                };
                let formula = pool.implies(unknown, rest)?;
                domain.push(DomainFormula { formula, about });
                // An expression that matches every text matches whenever
                // there is a text.
                if let Origin::AttributeMatches { pattern, .. } = origin
                    && super::regex_text::matches_every_text(pattern)
                {
                    let present = pool.prop(known)?;
                    let matches = pool.prop(*id)?;
                    domain.push(DomainFormula {
                        formula: pool.implies(present, matches)?,
                        about: format!(
                            "{name} holds whenever {known_name}: {pattern:?} matches every text"
                        ),
                    });
                }
            }
            if let Origin::NumberInteger { key } = origin {
                assumptions.push(Assumption {
                    fact: name.clone(),
                    text: format!(
                        "whenever attribute {key:?} is a finite number it is an integer of \
                         magnitude at most {INTEGER_ATTRIBUTE_BOUND} (it takes part in a sum \
                         of several attributes, which is exact in f64 only for such values)"
                    ),
                });
            }
            // What a listed text of an attribute says about its other facts.
            let Origin::AttributeSymbol { key } = origin else {
                continue;
            };
            for (i, text) in symbols.iter().enumerate() {
                let code = (i + 1) as u32;
                let is = pool.is_symbol(*id, code)?;
                let number = text.parse::<f64>().ok().filter(|v| v.is_finite());
                let mut says = Vec::new();
                let mut excluded = false;
                for (other, o, _, _, cuts) in &facts {
                    let literal = |pool: &mut FormulaPool, truth: bool| {
                        let p = pool.prop(*other)?;
                        if truth { Ok(p) } else { pool.not(p) }
                    };
                    match o {
                        Origin::AttributeMatches { key: k, pattern } if k == key => {
                            let m = crate::pattern::is_match(pattern, text) == Ok(true);
                            says.push(literal(pool, m)?);
                        }
                        Origin::NumberKnown { key: k } if k == key => {
                            says.push(literal(pool, number.is_some())?);
                        }
                        Origin::NumberCell { key: k } if k == key => {
                            if let Some(v) = number {
                                let cell = exact::cell_of(cuts, v) as i128;
                                says.push(pool.linear(&one(*other), Cmp::Eq, Int::new(cell))?);
                            }
                        }
                        Origin::NumberInteger { key: k } if k == key => {
                            if let Some(v) = number {
                                match integer_value(v) {
                                    Some(n) => says.push(pool.linear(
                                        &one(*other),
                                        Cmp::Eq,
                                        Int::new(n),
                                    )?),
                                    None => excluded = true,
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if excluded {
                    domain.push(DomainFormula {
                        formula: pool.not(is)?,
                        about: format!(
                            "{name} is never {text:?}: that number is outside the integer \
                             domain of attribute {key:?}"
                        ),
                    });
                } else if !says.is_empty() {
                    let all = pool.and(&says)?;
                    domain.push(DomainFormula {
                        formula: pool.implies(is, all)?,
                        about: format!("what the text {text:?} of attribute {key:?} is"),
                    });
                }
            }
        }
        Ok((domain, assumptions))
    }

    fn finish(mut self, statutes: Vec<StatuteSpec>) -> Result<Lowered, FormalError> {
        let (domain, assumptions) = self.domain()?;
        for a in &assumptions {
            self.diagnostics.push(Diagnostic {
                kind: DiagnosticKind::DomainRestricted,
                statute: String::new(),
                element: String::new(),
                construct: "Threshold".to_string(),
                message: format!("{}: {}", a.fact, a.text),
            });
        }
        Ok(Lowered {
            spec: FormalSpec {
                version: FORMAL_VERSION,
                schema: self.b.schema,
                formulas: self.b.pool,
                readings: self.b.readings,
                pairs: self.b.pairs,
                statutes,
                domain,
                abstractions: self.abstractions.into_values().collect(),
                assumptions,
            },
            diagnostics: self.diagnostics,
        })
    }
}

/// Lowers single leaf conditions over the tables of an existing
/// specification: equal formulas get the ids they have there, so a
/// candidate condition is recognised by comparing ids.
pub(crate) struct LeafLowering(Lowering);

impl LeafLowering {
    pub(crate) fn new(spec: &FormalSpec) -> Self {
        let mut b = Builder::new(spec.schema.clone());
        b.pool = spec.formulas.clone();
        Self(Lowering::new(b, false))
    }

    /// The atom `c` lowers to, when it lowers to one.
    pub(crate) fn atom(&mut self, c: &Condition) -> Option<(FormulaId, FormulaId, Reason)> {
        let id = self.0.leaf(c, 0).ok()?;
        match self.0.b.readings.get(id.index())? {
            Reading::Atom {
                defined,
                holds,
                reason,
            } => Some((*defined, *holds, *reason)),
            _ => None,
        }
    }
}

/// The integer a finite `f64` is, when it is one within the integer
/// domain.
pub(crate) fn integer_value(v: f64) -> Option<i128> {
    (v.fract() == 0.0 && v.abs() <= INTEGER_ATTRIBUTE_BOUND as f64).then_some(v as i128)
}
