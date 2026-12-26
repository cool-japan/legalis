//! Facts that meet a rule, and facts that miss one condition of it, found by
//! evaluating the rule itself.

use std::collections::BTreeMap;

use num_bigint::BigInt;

use super::subject::Rule;
use crate::evm::keccak;
use crate::solidity::ast::{Expr, ExprKind};
use crate::solidity::scope::number;

/// The first second of 2100: later than the present, for rules that have no
/// end.
const LATER: u64 = 4_102_444_800;
/// Most assignments that the search looks at.
const MAX_STEPS: usize = 200_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Value {
    Number(BigInt),
    Flag(bool),
    Text(String),
}

/// One case: a value for every fact, and the time of the block, where the
/// rule asks for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Example {
    pub(super) values: Vec<Value>,
    pub(super) time: Option<BigInt>,
}

struct Evaluator<'a> {
    names: BTreeMap<&'a str, usize>,
    case: &'a Example,
}

impl Evaluator<'_> {
    /// `None` where the contract refuses (an overflow), and for what this
    /// evaluator does not know.
    fn value(&self, e: &Expr) -> Option<Value> {
        let e = e.bare();
        match &e.kind {
            ExprKind::Name(name) if name == "true" || name == "True" => Some(Value::Flag(true)),
            ExprKind::Name(name) if name == "false" || name == "False" => Some(Value::Flag(false)),
            ExprKind::Name(name) => self
                .case
                .values
                .get(*self.names.get(name.as_str())?)
                .cloned(),
            ExprKind::Number(digits, unit) => number(digits, unit.as_deref()).map(Value::Number),
            ExprKind::Member(of, member) if of.name() == Some("block") && member == "timestamp" => {
                self.case.time.clone().map(Value::Number)
            }
            ExprKind::Prefix(operator, of) if operator == "!" => Some(Value::Flag(!self.flag(of)?)),
            ExprKind::Conditional(test, yes, no) => {
                self.value(if self.flag(test)? { yes } else { no })
            }
            ExprKind::Call(of, arguments, None) => {
                let first = self.value(arguments.first()?)?;
                match (of.name()?, first, arguments.len()) {
                    ("keccak256", Value::Text(text), 1) => Some(Value::Number(
                        BigInt::from_bytes_be(num_bigint::Sign::Plus, &keccak(text.as_bytes())),
                    )),
                    ("bytes", text @ Value::Text(_), 1) => Some(text),
                    ("uint256", number @ Value::Number(_), 1) => Some(number),
                    // Vyper: `convert(flag, uint256)`.
                    ("convert", Value::Flag(flag), 2) => {
                        Some(Value::Number(BigInt::from(u8::from(flag))))
                    }
                    _ => None,
                }
            }
            ExprKind::Binary(first, rest) => {
                let mut left = self.value(first);
                for (operator, right) in rest {
                    left = Some(self.binary(left?, operator, right)?);
                }
                left
            }
            _ => None,
        }
    }

    fn binary(&self, left: Value, operator: &str, right: &Expr) -> Option<Value> {
        match (operator, &left) {
            ("&&", Value::Flag(false)) => return Some(Value::Flag(false)),
            ("||", Value::Flag(true)) => return Some(Value::Flag(true)),
            _ => {}
        }
        let right = self.value(right)?;
        Some(match (left, operator, right) {
            (Value::Flag(_), "&&" | "||", Value::Flag(b)) => Value::Flag(b),
            (a, "==", b) => Value::Flag(a == b),
            (a, "!=", b) => Value::Flag(a != b),
            (Value::Number(a), operator, Value::Number(b)) => match operator {
                "<" => Value::Flag(a < b),
                "<=" => Value::Flag(a <= b),
                ">" => Value::Flag(a > b),
                ">=" => Value::Flag(a >= b),
                _ => {
                    let result = match operator {
                        "+" => a + b,
                        "-" => a - b,
                        "*" => a * b,
                        _ => return None,
                    };
                    let fits = result >= BigInt::from(0) && result.bits() <= 256;
                    fits.then_some(Value::Number(result))?
                }
            },
            _ => return None,
        })
    }

    fn flag(&self, e: &Expr) -> Option<bool> {
        match self.value(e)? {
            Value::Flag(flag) => Some(flag),
            _ => None,
        }
    }
}

/// Whether each of the `conditions` holds for a case of `rule`.
fn met(rule: &Rule, conditions: &[&Expr], case: &Example) -> Vec<bool> {
    let evaluator = Evaluator {
        names: rule
            .facts
            .iter()
            .enumerate()
            .map(|(at, (name, _))| (name.as_str(), at))
            .collect(),
        case,
    };
    conditions
        .iter()
        .map(|c| evaluator.flag(c) == Some(true))
        .collect()
}

/// Whether a contract with `rule` accepts a case.
pub(super) fn holds(rule: &Rule, case: &Example) -> bool {
    met(rule, &rule.parts(), case).iter().all(|met| *met)
}

/// How many conditions are missed and how far the numbers moved; and the picks.
type Miss = ((usize, BigInt), Vec<usize>);

/// The search for cases of one rule.
pub(super) struct Examples<'a> {
    rule: &'a Rule,
    conditions: Vec<&'a Expr>,
    /// What to try for each fact, and last for the time.
    choices: Vec<Vec<Value>>,
}

impl<'a> Examples<'a> {
    /// `None` when a fact has a type that no value can be given for.
    pub(super) fn of(rule: &'a Rule) -> Option<Self> {
        let near = |fact: &str| -> Vec<BigInt> {
            let one = BigInt::from(1);
            let mut out: Vec<BigInt> = Vec::new();
            for n in rule.numbers_of(fact) {
                for n in [n.clone(), &n + &one, n - &one] {
                    if n >= BigInt::from(0) && !out.contains(&n) {
                        out.push(n);
                    }
                }
            }
            out
        };
        let mut choices = Vec::new();
        for (name, kind) in &rule.facts {
            choices.push(match kind.as_str() {
                "bool" => vec![Value::Flag(false), Value::Flag(true)],
                "string" => {
                    let known = rule.texts_of(name).into_iter().flatten().cloned();
                    std::iter::once(String::new())
                        .chain(known)
                        .map(Value::Text)
                        .collect()
                }
                kind if kind.starts_with("uint") => {
                    let bits: u64 = kind[4..].parse().unwrap_or(256);
                    near(name)
                        .into_iter()
                        .filter(|n| n.bits() <= bits)
                        .map(Value::Number)
                        .collect()
                }
                _ => return None,
            });
        }
        if rule.uses_block() {
            // The latest first: a test chain goes forward only.
            let mut times = near("block");
            times.push(BigInt::from(LATER));
            times.sort();
            times.reverse();
            times.retain(|t| *t > BigInt::from(0));
            choices.push(times.into_iter().map(Value::Number).collect());
        }
        Some(Self {
            rule,
            conditions: rule.parts(),
            choices,
        })
    }

    fn example(&self, picks: &[usize]) -> Example {
        let mut values: Vec<Value> = picks
            .iter()
            .zip(&self.choices)
            .filter_map(|(pick, choices)| choices.get(*pick).cloned())
            .collect();
        let time = if values.len() > self.rule.facts.len() {
            match values.pop() {
                Some(Value::Number(time)) => Some(time),
                _ => None,
            }
        } else {
            None
        };
        Example { values, time }
    }

    /// Whether each condition holds.
    fn met(&self, picks: &[usize]) -> Vec<bool> {
        met(self.rule, &self.conditions, &self.example(picks))
    }

    /// Picks that meet every condition: starting from several places, one or
    /// two facts are changed as long as that meets more conditions.
    fn accepted(&self) -> Option<Vec<usize>> {
        let count = |picks: &[usize]| self.met(picks).iter().filter(|m| **m).count();
        let all = self.conditions.len();
        let mut steps = 0;
        for start in 0..64usize {
            let mut picks: Vec<usize> = self
                .choices
                .iter()
                .enumerate()
                .map(|(at, choices)| (start * (2 * at + 1)) % choices.len().max(1))
                .collect();
            let mut best = count(&picks);
            'climb: while best < all {
                for first in 0..picks.len() {
                    for second in 0..=first {
                        for a in 0..self.choices[first].len() {
                            for b in 0..self.choices[second].len() {
                                steps += 1;
                                if steps > MAX_STEPS {
                                    return None;
                                }
                                let mut next = picks.clone();
                                next[second] = b;
                                next[first] = a;
                                let now = count(&next);
                                if now > best {
                                    (picks, best) = (next, now);
                                    continue 'climb;
                                }
                                if first == second {
                                    break;
                                }
                            }
                        }
                    }
                }
                break;
            }
            if best == all {
                return Some(picks);
            }
        }
        None
    }

    /// A case that the rule accepts, and for each condition one that misses
    /// it: one fact is different, or two where one is not enough. Of several,
    /// it is the one that misses the fewest other conditions, and then the
    /// nearest. A condition that no two facts can miss is left out.
    pub(super) fn find(&self) -> Option<(Example, Vec<(usize, Example)>)> {
        let picks = self.accepted()?;
        let distance = |at: usize, pick: usize| match (
            &self.choices[at][picks[at]],
            &self.choices[at][pick],
        ) {
            (Value::Number(a), Value::Number(b)) if a < b => b - a,
            (Value::Number(a), Value::Number(b)) => a - b,
            _ => BigInt::from(0),
        };
        let singles: Vec<Vec<(usize, usize)>> = (0..picks.len())
            .flat_map(|at| (0..self.choices[at].len()).map(move |pick| vec![(at, pick)]))
            .collect();
        let mut best = self.nearest(&picks, singles.iter().cloned(), &distance);
        if best.iter().any(Option::is_none) {
            let pairs = singles
                .iter()
                .flat_map(|a| singles.iter().map(move |b| [a.clone(), b.clone()].concat()))
                .take(MAX_STEPS);
            for (found, by_two) in best.iter_mut().zip(self.nearest(&picks, pairs, &distance)) {
                if found.is_none() {
                    *found = by_two;
                }
            }
        }
        let refused = best
            .into_iter()
            .enumerate()
            .filter_map(|(condition, found)| Some((condition, self.example(&found?))))
            .collect();
        Some((self.example(&picks), refused))
    }

    /// For each condition the picks that miss it, among those that `changes`
    /// make of the accepted ones.
    fn nearest(
        &self,
        picks: &[usize],
        changes: impl Iterator<Item = Vec<(usize, usize)>>,
        distance: &impl Fn(usize, usize) -> BigInt,
    ) -> Vec<Option<Vec<usize>>> {
        let mut best: Vec<Option<Miss>> = vec![None; self.conditions.len()];
        for change in changes {
            let mut other = picks.to_vec();
            let mut far = BigInt::from(0);
            for (at, pick) in change {
                other[at] = pick;
                far += distance(at, pick);
            }
            let met = self.met(&other);
            let rank = (met.iter().filter(|m| !**m).count(), far);
            for (condition, held) in met.iter().enumerate() {
                if !held
                    && best[condition]
                        .as_ref()
                        .is_none_or(|(least, _)| rank < *least)
                {
                    best[condition] = Some((rank.clone(), other.clone()));
                }
            }
        }
        best.into_iter()
            .map(|found| found.map(|(_, picks)| picks))
            .collect()
    }
}
