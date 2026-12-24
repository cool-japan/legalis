//! Shared by the tests of proof-carrying statutes: statutes, cases, the
//! kernel check of a generated script, and the evaluator as the arbiter of
//! what a case shows.

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::Arc;

use legalis_core::formal::lean::{LeanModule, LeanOptions, ProfileLimits, emit};
use legalis_core::formal::proof::{Claim, ProofScript, Prover, Role};
use legalis_core::formal::{
    self, Assignment, Certificate, FormalSpec, Statement, StatuteRef, from_context, lower,
    to_context,
};
use legalis_core::{
    AttributeBasedContext, ComparisonOp, Condition, Effect, EffectType, NaiveDate, Statute,
    StatuteException,
};
use legalis_formal::lean::{CheckError, CheckOptions, CheckReport, Expected, WorkerGauge, check};
use proptest::prelude::*;

/// Statutes, their specification and the Lean module emitted from it.
pub struct World {
    pub statutes: Vec<Statute>,
    pub spec: FormalSpec,
    pub module: LeanModule,
}

/// The largest limits the profile allows.
pub fn roomy() -> ProfileLimits {
    ProfileLimits::default()
        .with_operators(4096)
        .with_nesting(1024)
}

/// The world of `statutes`, or `None` when the emitter refuses them (it
/// says why; nothing is approximated).
pub fn try_world(statutes: Vec<Statute>, options: &LeanOptions) -> Option<World> {
    let spec = lower(&statutes).ok()?.into_spec();
    let module = emit(&spec, options).ok()?;
    Some(World {
        statutes,
        spec,
        module,
    })
}

pub fn world(statutes: Vec<Statute>) -> World {
    try_world(statutes, &LeanOptions::new()).expect("the statutes lower and emit")
}

impl World {
    pub fn prover(&self) -> Prover<'_> {
        Prover::new(&self.spec, &self.module).expect("the module is the text of the specification")
    }

    /// The case with these attributes (`age`, `income` and `current_date`
    /// are read by the accessors of the same names).
    pub fn case(&self, attributes: &[(&str, &str)]) -> Assignment {
        let attributes: HashMap<String, String> = attributes
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        from_context(&self.spec, &AttributeBasedContext::new(attributes)).expect("a case")
    }

    pub fn reference(&self, index: usize) -> StatuteRef {
        StatuteRef::of(&self.statutes[index]).expect("digest")
    }

    /// What the ordinary evaluator says about `statement` on `case` - the
    /// arbiter that knows nothing of the formal reading. `None` when the
    /// case cannot be handed to it: the assignment describes no context
    /// (it violates a domain formula, or no attribute text was found), or
    /// the specification has abstractions the evaluator cannot be told
    /// about.
    pub fn evaluator_says(&self, statement: &Statement, case: &Assignment) -> Option<bool> {
        if !self.spec.abstractions().is_empty() {
            return None;
        }
        let context = to_context(&self.spec, case).ok()?;
        let certificate = Certificate::from_replay(
            statement.clone(),
            formal::Verdict::Holds,
            &self.statutes,
            context,
        )
        .ok()?;
        Some(certificate.verdict() == formal::Verdict::Holds)
    }

    /// Every statement about some case that can be made of these statutes.
    pub fn statements(&self) -> Vec<Statement> {
        let mut out = Vec::new();
        for (i, statute) in self.statutes.iter().enumerate() {
            let reference = self.reference(i);
            out.push(Statement::CanApply {
                statute: reference.clone(),
            });
            out.push(Statement::CanFailToApply {
                statute: reference.clone(),
            });
            for precondition in 0..statute.preconditions.len() {
                out.push(Statement::ElementNecessary {
                    statute: reference.clone(),
                    precondition: precondition as u32,
                });
            }
            let mut ids: Vec<&str> = statute.exceptions.iter().map(|e| e.id.as_str()).collect();
            ids.dedup();
            for id in ids {
                out.push(Statement::ExceptionDefeats {
                    statute: reference.clone(),
                    exception: id.to_string(),
                });
            }
            for j in i + 1..self.statutes.len() {
                out.push(Statement::OppositeEffectsOverlap {
                    first: reference.clone(),
                    second: self.reference(j),
                });
                out.push(Statement::AmendmentDiffers {
                    before: reference.clone(),
                    after: self.reference(j),
                });
            }
        }
        out
    }
}

pub fn options(limits: ProfileLimits) -> CheckOptions {
    CheckOptions::new()
        .with_gauge(Arc::new(WorkerGauge::new()))
        .with_limits(limits)
}

/// The declaration of a theorem, as the scripts write it.
pub fn declaration(name: &str, statement: &str, proof: &str) -> String {
    format!("theorem {name} : {statement} :=\n  {proof}\n\n")
}

/// What a checker is told to expect for `script`: the statements that
/// carry the claim are taken from the claim (the trusted derivation), the
/// statements of lemmas from the script.
pub fn expected(
    module: &LeanModule,
    claim: &Claim,
    case: Option<&Assignment>,
    script: &ProofScript,
) -> Expected {
    let mut expected = Expected::from_module(module);
    for theorem in script.theorems() {
        let statement = match theorem.role() {
            Role::Instance => claim
                .instance_statement(case.expect("an instance theorem has a case"))
                .expect("the case has literals"),
            Role::Existential | Role::Universal => claim.closed_statement().to_string(),
            _ => theorem.statement().to_string(),
        };
        expected = expected.with_theorem(theorem.name(), &statement);
    }
    expected
}

/// Runs the kernel check on the module followed by `theorems`; an error
/// when the source is refused before any elaboration.
pub fn try_run(
    module: &LeanModule,
    theorems: &str,
    expected: &Expected,
    limits: ProfileLimits,
) -> Result<CheckReport, CheckError> {
    check(&module.with_theorems(theorems), expected, &options(limits))
}

/// Runs the kernel check on the module followed by `theorems`.
pub fn run(
    module: &LeanModule,
    theorems: &str,
    expected: &Expected,
    limits: ProfileLimits,
) -> CheckReport {
    try_run(module, theorems, expected, limits).expect("the check runs to a report")
}

/// The kernel check of `script` against the statements of `claim`; an
/// error when the checker refuses the source or an expected statement
/// before any proof is looked at (a lemma that names a definition the
/// module does not have, for one).
pub fn try_check_script(
    module: &LeanModule,
    claim: &Claim,
    case: Option<&Assignment>,
    script: &ProofScript,
    limits: ProfileLimits,
) -> Result<CheckReport, CheckError> {
    try_run(
        module,
        &script.text(),
        &expected(module, claim, case, script),
        limits,
    )
}

/// The kernel check of `script` against the statements of `claim`.
pub fn check_script(
    module: &LeanModule,
    claim: &Claim,
    case: Option<&Assignment>,
    script: &ProofScript,
    limits: ProfileLimits,
) -> CheckReport {
    try_check_script(module, claim, case, script, limits).expect("the check runs to a report")
}

/// Whether the report counts as a proof of the claim of `script`: every
/// declaration is accepted, every theorem is proved, nothing rests on an
/// axiom that is not trusted.
pub fn accepted(report: &CheckReport, script: &ProofScript) -> bool {
    report.all_proved()
        && report.problems().is_empty()
        && script.theorems().all(|t| {
            report.is_proved(t.qualified_name())
                && report
                    .outcome(t.qualified_name())
                    .is_some_and(|o| !o.axioms().iter().any(|a| a == "sorryAx"))
        })
}

// ---------------------------------------------------------------------
// The two statutes every obligation kind is shown on.

pub fn benefit(id: &str, age: u32) -> Statute {
    Statute::new(id, "受給資格", Effect::new(EffectType::Grant, "benefit"))
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, age))
        .with_precondition(Condition::has_attribute("resident"))
        .with_exception(StatuteException::new(
            "high-income",
            "所得が5,000,000を超える",
            Condition::income(ComparisonOp::GreaterThan, 5_000_000),
        ))
}

/// A statute that takes the benefit away from those under sanction.
pub fn revocation() -> Statute {
    Statute::new(
        "sanction",
        "受給資格の取消し",
        Effect::new(EffectType::Revoke, "benefit"),
    )
    .with_precondition(Condition::has_attribute("sanctioned"))
}

/// Civil Code article 709, with article 720 (self-defence) as exception.
pub fn minpo_709() -> Statute {
    let yes = |k: &str| Condition::attribute_equals(k, "true");
    Statute::new(
        "minpo-709",
        "民法第709条 不法行為による損害賠償 / Article 709: Tort Liability",
        Effect::new(
            EffectType::Obligation,
            "損害賠償責任 (Liability for Damages)",
        ),
    )
    .with_jurisdiction("JP")
    .with_precondition(Condition::Or(
        Box::new(yes("intent")),
        Box::new(yes("negligence")),
    ))
    .with_precondition(yes("infringement"))
    .with_precondition(yes("causation"))
    .with_precondition(yes("damages_exist"))
    .with_exception(StatuteException::new(
        "minpo-720",
        "民法第720条 正当防衛 (self-defence)",
        yes("self_defense"),
    ))
}

// ---------------------------------------------------------------------
// Generated statutes and cases.

const KEYS: &[&str] = &["resident", "status", "k1", "k2"];
const VALUES: &[&str] = &["true", "yes", "a", "17", ""];
const AGES: &[u32] = &[0, 1, 17, 18, 19, 65, u32::MAX - 1, u32::MAX];
const INCOMES: &[u64] = &[0, 1, 4999, 5000, 5001, u64::MAX];
const DATES: &[(i32, u32, u32)] = &[(1999, 12, 31), (2020, 1, 1), (2024, 2, 29), (2030, 6, 15)];

fn pick<T: Clone + std::fmt::Debug + 'static>(items: &'static [T]) -> impl Strategy<Value = T> {
    (0..items.len()).prop_map(move |i| items[i].clone())
}

fn op() -> impl Strategy<Value = ComparisonOp> {
    pick(&[
        ComparisonOp::Equal,
        ComparisonOp::NotEqual,
        ComparisonOp::GreaterThan,
        ComparisonOp::GreaterOrEqual,
        ComparisonOp::LessThan,
        ComparisonOp::LessOrEqual,
    ])
}

fn date() -> impl Strategy<Value = NaiveDate> {
    pick(DATES).prop_map(|(y, m, d)| NaiveDate::from_ymd_opt(y, m, d).expect("a date"))
}

fn leaf() -> BoxedStrategy<Condition> {
    prop_oneof![
        4 => (op(), pick(AGES)).prop_map(|(o, v)| Condition::age(o, v)),
        3 => (op(), pick(INCOMES)).prop_map(|(o, v)| Condition::income(o, v)),
        3 => pick(KEYS).prop_map(Condition::has_attribute),
        3 => (pick(KEYS), pick(VALUES)).prop_map(|(k, v)| Condition::attribute_equals(k, v)),
        1 => (op(), pick(&[0u32, 6, 12])).prop_map(|(operator, months)| {
            Condition::ResidencyDuration { operator, months }
        }),
        1 => (proptest::option::of(date()), proptest::option::of(date()))
            .prop_map(|(start, end)| Condition::DateRange { start, end }),
        1 => (pick(KEYS), any::<bool>()).prop_map(|(attribute, negated)| {
            Condition::SetMembership {
                attribute: attribute.to_string(),
                values: vec!["a".to_string(), "yes".to_string()],
                negated,
            }
        }),
        1 => Just(Condition::Custom {
            description: "good cause".to_string(),
        }),
    ]
    .boxed()
}

pub fn condition() -> BoxedStrategy<Condition> {
    leaf()
        .prop_recursive(3, 12, 2, |inner| {
            prop_oneof![
                (inner.clone(), inner.clone())
                    .prop_map(|(a, b)| Condition::And(Box::new(a), Box::new(b))),
                (inner.clone(), inner.clone())
                    .prop_map(|(a, b)| Condition::Or(Box::new(a), Box::new(b))),
                inner.prop_map(|a| Condition::Not(Box::new(a))),
            ]
        })
        .boxed()
}

/// A statute with up to three elements and two exceptions; its effect
/// grants or revokes the same thing, so that two of them can conflict.
pub fn statute(id: &'static str) -> impl Strategy<Value = Statute> {
    (
        proptest::collection::vec(condition(), 0..4),
        proptest::collection::vec(condition(), 0..3),
        proptest::option::weighted(0.2, date()),
        any::<bool>(),
        any::<bool>(),
    )
        .prop_map(move |(pre, exc, effective, revoke, same_id)| {
            let kind = if revoke {
                EffectType::Revoke
            } else {
                EffectType::Grant
            };
            let mut s = Statute::new(id, "generated", Effect::new(kind, "benefit"));
            s.preconditions = pre;
            s.exceptions = exc
                .into_iter()
                .enumerate()
                .map(|(i, condition)| StatuteException {
                    // Two exceptions may share an id: the statement names
                    // the id, not the position.
                    id: if same_id {
                        "e".to_string()
                    } else {
                        format!("e{i}")
                    },
                    description: "generated".to_string(),
                    condition,
                })
                .collect();
            s.temporal_validity.effective_date = effective;
            s
        })
}

fn number() -> impl Strategy<Value = &'static str> {
    pick(&[
        "0",
        "1",
        "16",
        "17",
        "18",
        "19",
        "20",
        "64",
        "65",
        "66",
        "4999",
        "5000",
        "5001",
        "4294967294",
        "4294967295",
        "18446744073709551615",
        "x",
    ])
}

/// The attributes of a case: ages and incomes on and next to the
/// thresholds the statutes use, attributes present, absent and unparsable.
pub fn attributes() -> impl Strategy<Value = HashMap<String, String>> {
    (
        proptest::option::weighted(0.9, number()),
        proptest::option::weighted(0.8, number()),
        proptest::option::weighted(
            0.7,
            pick(&[
                "1999-12-31",
                "2020-01-01",
                "2024-02-29",
                "2030-06-15",
                "2031-01-01",
            ]),
        ),
        proptest::collection::vec((pick(KEYS), pick(VALUES)), 0..5),
    )
        .prop_map(|(age, income, today, rest)| {
            let mut out: HashMap<String, String> = rest
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            if let Some(age) = age {
                out.insert("age".to_string(), age.to_string());
            }
            if let Some(income) = income {
                out.insert("income".to_string(), income.to_string());
            }
            if let Some(today) = today {
                out.insert("current_date".to_string(), today.to_string());
            }
            out
        })
}

/// A small deterministic generator for the choices a test makes itself.
pub struct Dice(pub u64);

impl Dice {
    pub fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % sides.max(1) as u64) as usize
    }
}

/// Cases next to `base`: one fact flipped, one number moved by one, one
/// number put on or next to a constant the specification compares with.
pub fn near_misses(
    spec: &FormalSpec,
    base: &Assignment,
    dice: &mut Dice,
    count: usize,
) -> Vec<Assignment> {
    use legalis_core::formal::{Formula, Int, Value};
    let mut constants: Vec<i128> = Vec::new();
    for node in spec.formulas().nodes() {
        if let Formula::Linear { bound, .. } = node {
            constants.extend([bound.get() - 1, bound.get(), bound.get() + 1]);
        }
    }
    let facts = spec.schema().facts();
    let mut out = Vec::new();
    if facts.is_empty() {
        return out;
    }
    for _ in 0..count {
        let mut values = base.values().to_vec();
        let at = dice.roll(values.len());
        values[at] = match values[at] {
            Value::Bool(b) => Value::Bool(!b),
            Value::Int(n) => {
                let moved = match dice.roll(4) {
                    0 => n.get() + 1,
                    1 => n.get() - 1,
                    _ if !constants.is_empty() => constants[dice.roll(constants.len())],
                    _ => n.get() + 1,
                };
                // One step outside the range is a near miss as well.
                let (low, high) = (facts[at].lower().get(), facts[at].upper().get());
                Value::Int(Int::new(moved.clamp(low - 1, high + 1)))
            }
            other => other,
        };
        out.push(Assignment::new(values));
    }
    out
}

/// The statute with one comparison changed: the operator swapped for
/// another, or the threshold moved by one. `None` when it compares
/// nothing.
pub fn miscompared(statute: &Statute, dice: &mut Dice) -> Option<Statute> {
    fn count(c: &Condition) -> usize {
        match c {
            Condition::Age { .. } | Condition::Income { .. } => 1,
            Condition::And(a, b) | Condition::Or(a, b) => count(a) + count(b),
            Condition::Not(a) => count(a),
            _ => 0,
        }
    }
    fn swapped(operator: ComparisonOp, how: usize) -> ComparisonOp {
        use ComparisonOp::{Equal, GreaterOrEqual, GreaterThan, LessOrEqual, LessThan, NotEqual};
        match (operator, how % 2) {
            (GreaterOrEqual, 0) => GreaterThan,
            (GreaterOrEqual, _) => LessOrEqual,
            (GreaterThan, 0) => GreaterOrEqual,
            (GreaterThan, _) => LessThan,
            (LessOrEqual, 0) => LessThan,
            (LessOrEqual, _) => GreaterOrEqual,
            (LessThan, 0) => LessOrEqual,
            (LessThan, _) => GreaterThan,
            (Equal, _) => NotEqual,
            (NotEqual, _) => Equal,
        }
    }
    fn change(c: &mut Condition, target: &mut usize, how: usize) {
        match c {
            Condition::Age { operator, value } => {
                if *target == 0 {
                    match how % 4 {
                        0 | 1 => *operator = swapped(*operator, how),
                        2 => *value = value.saturating_add(1),
                        _ => *value = value.saturating_sub(1),
                    }
                }
                *target = target.wrapping_sub(1);
            }
            Condition::Income { operator, value } => {
                if *target == 0 {
                    match how % 4 {
                        0 | 1 => *operator = swapped(*operator, how),
                        2 => *value = value.saturating_add(1),
                        _ => *value = value.saturating_sub(1),
                    }
                }
                *target = target.wrapping_sub(1);
            }
            Condition::And(a, b) | Condition::Or(a, b) => {
                change(a, target, how);
                change(b, target, how);
            }
            Condition::Not(a) => change(a, target, how),
            _ => {}
        }
    }
    let total: usize = statute.preconditions.iter().map(count).sum::<usize>()
        + statute
            .exceptions
            .iter()
            .map(|e| count(&e.condition))
            .sum::<usize>();
    if total == 0 {
        return None;
    }
    let mut target = dice.roll(total);
    let how = dice.roll(8);
    let mut out = statute.clone();
    for c in &mut out.preconditions {
        change(c, &mut target, how);
    }
    for e in &mut out.exceptions {
        change(&mut e.condition, &mut target, how);
    }
    let digest = |s: &Statute| StatuteRef::of(s).ok().map(|r| r.digest().to_string());
    (digest(&out) != digest(statute)).then_some(out)
}
