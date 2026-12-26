//! What two versions of the same statutes have in common, and what not.
//!
//! Statutes are matched by their id. Conditions are compared by what they
//! say: `a AND b` is the same as the two preconditions `a` and `b`, the order
//! of the operands of AND and OR does not matter, double negations are
//! removed. Everything else has to be equal; no solver is asked whether two
//! different conditions happen to be equivalent.

use crate::condition_expr::excerpt;
use legalis_core::{Condition, Statute};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

/// Which statute of one version is which of the other.
#[derive(Debug, Default)]
pub(crate) struct Alignment {
    /// Indices into the first and the second version.
    pub(crate) pairs: Vec<(usize, usize)>,
    pub(crate) removed: Vec<usize>,
    pub(crate) added: Vec<usize>,
}

/// An id without the differences of spelling that formats make
/// (`Art_1`, `art-1`).
fn plain_id(id: &str) -> String {
    let letters = id.chars().filter(|c| c.is_alphanumeric());
    letters.flat_map(char::to_lowercase).collect()
}

/// Pairs the open statutes that have the same `key`, in their order.
fn pair_by<K: Eq + std::hash::Hash>(
    versions: [&[Statute]; 2],
    open: &mut [BTreeSet<usize>; 2],
    pairs: &mut Vec<(usize, usize)>,
    key: impl Fn(&Statute) -> Option<K>,
) {
    let [before, after] = versions;
    let mut waiting: HashMap<K, VecDeque<usize>> = HashMap::new();
    for &n in &open[1] {
        if let Some(key) = after.get(n).and_then(&key) {
            waiting.entry(key).or_default().push_back(n);
        }
    }
    for n in open[0].clone() {
        let Some(key) = before.get(n).and_then(&key) else {
            continue;
        };
        if let Some(m) = waiting.get_mut(&key).and_then(VecDeque::pop_front) {
            pairs.push((n, m));
            open[0].remove(&n);
            open[1].remove(&m);
        }
    }
}

/// Matches statutes by id, then by the id in another spelling. Formats that
/// have no ids give new ones: what is left is matched by title, by the
/// description of the effect and by a condition.
pub(crate) fn align(before: &[Statute], after: &[Statute]) -> Alignment {
    let versions = [before, after];
    let mut open = versions.map(|v| (0..v.len()).collect::<BTreeSet<_>>());
    let mut pairs = Vec::new();
    let text = |text: &str| Some(text.trim().to_lowercase()).filter(|t| !t.is_empty());
    pair_by(versions, &mut open, &mut pairs, |s| Some(s.id.clone()));
    pair_by(versions, &mut open, &mut pairs, |s| {
        Some(plain_id(&s.id)).filter(|id| !id.is_empty())
    });
    pair_by(versions, &mut open, &mut pairs, |s| text(&s.title));
    pair_by(versions, &mut open, &mut pairs, |s| {
        text(&s.effect.description)
    });
    pair_by(versions, &mut open, &mut pairs, |s| {
        conjuncts(&s.preconditions).into_keys().next()
    });
    pairs.sort_unstable();
    let [removed, added] = open.map(|left| left.into_iter().collect());
    Alignment {
        pairs,
        removed,
        added,
    }
}

/// A text that is equal for conditions that say the same.
fn canonical(condition: &Condition) -> String {
    let (word, mut operands) = match condition {
        Condition::And(..) => ("all", operands(condition)),
        Condition::Or(..) => ("any", operands(condition)),
        Condition::Not(inner) => return format!("not({})", canonical(inner)),
        atom => return format!("{atom:?}"),
    };
    operands.sort_unstable();
    operands.dedup();
    format!("{word}({})", operands.join(", "))
}

/// The operands of a chain of the same operator.
fn operands(condition: &Condition) -> Vec<String> {
    let is_and = matches!(condition, Condition::And(..));
    let mut open = vec![condition];
    let mut operands = Vec::new();
    while let Some(next) = open.pop() {
        match (next, is_and) {
            (Condition::And(a, b), true) | (Condition::Or(a, b), false) => {
                open.extend([&**a, &**b])
            }
            (other, _) => operands.push(canonical(other)),
        }
    }
    operands
}

/// The conditions that all have to hold, by their canonical text.
pub(crate) fn conjuncts(preconditions: &[Condition]) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    for condition in preconditions {
        // Deeper than any evaluator goes; not worth a stack overflow.
        if condition.check_nesting().is_err() {
            found.insert(format!("{condition:?}"), condition.to_string());
            continue;
        }
        let normal = condition.clone().normalize();
        let mut open = vec![&normal];
        while let Some(next) = open.pop() {
            if let Condition::And(a, b) = next {
                open.extend([&**a, &**b]);
            } else {
                found.insert(canonical(next), next.to_string());
            }
        }
    }
    found
}

/// What a difference is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Aspect {
    /// What the statute says: to whom it applies, when, and with which
    /// effect.
    Semantic,
    /// Where it comes from.
    Metadata,
    /// What it is called.
    Naming,
}

/// A field that is not the same in both versions; `None` where it is absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Difference {
    pub(crate) aspect: Aspect,
    pub(crate) field: String,
    pub(crate) before: Option<String>,
    pub(crate) after: Option<String>,
}

impl std::fmt::Display for Difference {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let shown = |value: &Option<String>| match value {
            Some(value) => format!("'{}'", excerpt(value)),
            None => "nothing".to_string(),
        };
        let (before, after) = (shown(&self.before), shown(&self.after));
        write!(f, "{} changed: {before} -> {after}", self.field)
    }
}

/// How many fields were compared and how many of them are equal.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Tally {
    pub(crate) equal: usize,
    pub(crate) total: usize,
}

impl Tally {
    /// The equal part; everything when there was nothing to compare.
    pub(crate) fn score(self) -> f64 {
        if self.total == 0 {
            1.0
        } else {
            self.equal as f64 / self.total as f64
        }
    }

    fn add(&mut self, other: Self) {
        self.equal += other.equal;
        self.total += other.total;
    }
}

/// The comparison of a statute, or of several.
#[derive(Debug, Default)]
pub(crate) struct Comparison {
    pub(crate) semantic: Tally,
    pub(crate) metadata: Tally,
    pub(crate) naming: Tally,
    pub(crate) differences: Vec<Difference>,
}

impl Comparison {
    fn field(
        &mut self,
        aspect: Aspect,
        field: impl Into<String>,
        before: Option<String>,
        after: Option<String>,
    ) {
        let tally = match aspect {
            Aspect::Semantic => &mut self.semantic,
            Aspect::Metadata => &mut self.metadata,
            Aspect::Naming => &mut self.naming,
        };
        // What neither version has is no field.
        if before.is_none() && after.is_none() {
            return;
        }
        tally.total += 1;
        if before == after {
            tally.equal += 1;
        } else {
            self.differences.push(Difference {
                aspect,
                field: field.into(),
                before,
                after,
            });
        }
    }

    /// Entries with a key; one that is missing on a side is a difference.
    /// Those that are on one side only are shown as changes of each other.
    fn entries(
        &mut self,
        field: &str,
        mut before: BTreeMap<String, String>,
        mut after: BTreeMap<String, String>,
    ) {
        let common: Vec<String> = before
            .keys()
            .filter(|key| after.contains_key(*key))
            .cloned()
            .collect();
        for key in common {
            before.remove(&key);
            after.remove(&key);
            self.semantic.add(Tally { equal: 1, total: 1 });
        }
        let mut before = before.into_values();
        let mut after = after.into_values();
        loop {
            let (old, new) = (before.next(), after.next());
            if old.is_none() && new.is_none() {
                return;
            }
            // Two canonical texts that differ can look the same.
            if old == new {
                self.semantic.total += 1;
                self.differences.push(Difference {
                    aspect: Aspect::Semantic,
                    field: field.to_string(),
                    before: old,
                    after: new.map(|text| format!("{text} (another condition)")),
                });
            } else {
                self.field(Aspect::Semantic, field, old, new);
            }
        }
    }
}

fn list(values: &[String]) -> Option<String> {
    let mut values = values.to_vec();
    values.sort_unstable();
    (!values.is_empty()).then(|| values.join(", "))
}

pub(crate) fn exceptions(statute: &Statute) -> BTreeMap<String, String> {
    let text = |e: &legalis_core::StatuteException| {
        let when: Vec<String> = conjuncts(std::slice::from_ref(&e.condition))
            .into_keys()
            .collect();
        let key = format!("{} | {} | {}", e.id, e.description, when.join(", "));
        (key, format!("{}: {}", e.description, e.condition))
    };
    statute.exceptions.iter().map(text).collect()
}

/// Compares every field of two versions of a statute.
pub(crate) fn compare(before: &Statute, after: &Statute) -> Comparison {
    use Aspect::{Metadata, Naming, Semantic};
    let mut result = Comparison::default();
    let mut field = |aspect, name: &str, get: &dyn Fn(&Statute) -> Option<String>| {
        result.field(aspect, name, get(before), get(after));
    };
    field(Naming, "id", &|s| Some(s.id.clone()));
    field(Naming, "title", &|s| Some(s.title.clone()));
    field(Metadata, "jurisdiction", &|s| {
        Some(s.jurisdiction.clone().unwrap_or_default())
    });
    field(Metadata, "version", &|s| Some(s.version.to_string()));
    field(Metadata, "derives_from", &|s| list(&s.derives_from));
    let time = |at: Option<chrono::DateTime<chrono::Utc>>| at.map(|at| at.to_rfc3339());
    field(Metadata, "enacted_at", &|s| {
        time(s.temporal_validity.enacted_at)
    });
    field(Metadata, "amended_at", &|s| {
        time(s.temporal_validity.amended_at)
    });
    field(Semantic, "effect.type", &|s| {
        Some(format!("{:?}", s.effect.effect_type))
    });
    field(Semantic, "effect.description", &|s| {
        Some(s.effect.description.clone())
    });
    field(Semantic, "discretion", &|s| s.discretion_logic.clone());
    field(Semantic, "applies_to", &|s| list(&s.applies_to));
    field(Semantic, "effective_date", &|s| {
        s.temporal_validity.effective_date.map(|d| d.to_string())
    });
    field(Semantic, "expiry_date", &|s| {
        s.temporal_validity.expiry_date.map(|d| d.to_string())
    });
    let names: BTreeSet<&String> = [before, after]
        .into_iter()
        .flat_map(|s| s.effect.parameters.keys())
        .collect();
    for name in names {
        field(Semantic, &format!("effect.parameters.{name}"), &|s| {
            s.effect.parameters.get(name).cloned()
        });
    }
    result.entries(
        "precondition",
        conjuncts(&before.preconditions),
        conjuncts(&after.preconditions),
    );
    result.entries("exception", exceptions(before), exceptions(after));
    result
}

/// How many fields of `statute` can be compared; all of them are lost when
/// it has no counterpart.
pub(crate) fn alone(statute: &Statute) -> Comparison {
    let mut result = compare(statute, statute);
    for tally in [
        &mut result.semantic,
        &mut result.metadata,
        &mut result.naming,
    ] {
        tally.equal = 0;
    }
    result
}

impl Comparison {
    /// Adds the counts of `other`.
    pub(crate) fn count(&mut self, other: &Self) {
        self.semantic.add(other.semantic);
        self.metadata.add(other.metadata);
        self.naming.add(other.naming);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, Effect, EffectType, StatuteException};

    fn statute(id: &str, preconditions: Vec<Condition>) -> Statute {
        let mut statute = Statute::new(id, id, Effect::new(EffectType::Grant, "aid"));
        statute.preconditions = preconditions;
        statute
    }

    fn flag(name: &str) -> Condition {
        Condition::has_attribute(name)
    }

    fn and(a: Condition, b: Condition) -> Condition {
        Condition::And(Box::new(a), Box::new(b))
    }

    fn or(a: Condition, b: Condition) -> Condition {
        Condition::Or(Box::new(a), Box::new(b))
    }

    fn not(a: Condition) -> Condition {
        Condition::Not(Box::new(a))
    }

    fn same(a: Vec<Condition>, b: Vec<Condition>) -> bool {
        compare(&statute("s", a), &statute("s", b))
            .differences
            .is_empty()
    }

    #[test]
    fn what_says_the_same_is_the_same() {
        let (a, b, c) = (flag("a"), flag("b"), flag("c"));
        let list = vec![a.clone(), b.clone(), c.clone()];
        assert!(same(
            list.clone(),
            vec![and(c.clone(), and(b.clone(), a.clone()))]
        ));
        assert!(same(
            vec![or(a.clone(), b.clone())],
            vec![or(b.clone(), a.clone())]
        ));
        assert!(same(vec![not(not(a.clone()))], vec![a.clone()]));
        assert!(same(
            vec![not(or(a.clone(), b.clone()))],
            vec![not(a.clone()), not(b.clone())]
        ));
        // And nothing else.
        assert!(!same(list, vec![a.clone(), b.clone()]));
        assert!(!same(
            vec![or(a.clone(), b.clone())],
            vec![and(a.clone(), b.clone())]
        ));
        assert!(!same(vec![not(a.clone())], vec![a.clone()]));
        assert!(!same(
            vec![or(a.clone(), and(b.clone(), c.clone()))],
            vec![and(or(a, b), c)]
        ));
        let age = |op, value| vec![Condition::age(op, value)];
        assert!(!same(
            age(ComparisonOp::GreaterOrEqual, 18),
            age(ComparisonOp::GreaterThan, 18)
        ));
    }

    #[test]
    fn every_field_counts() {
        let original = statute("s", vec![flag("a")]);
        type Change = (&'static str, Aspect, fn(&mut Statute));
        let change: Vec<Change> = vec![
            ("id", Aspect::Naming, |s| s.id = "t".into()),
            ("title", Aspect::Naming, |s| s.title = "t".into()),
            ("jurisdiction", Aspect::Metadata, |s| {
                s.jurisdiction = Some("JP".into());
            }),
            ("version", Aspect::Metadata, |s| s.version = 2),
            ("derives_from", Aspect::Metadata, |s| {
                s.derives_from.push("x".into());
            }),
            ("effect.type", Aspect::Semantic, |s| {
                s.effect.effect_type = EffectType::Prohibition;
            }),
            ("effect.description", Aspect::Semantic, |s| {
                s.effect.description.push('!');
            }),
            ("effect.parameters.x", Aspect::Semantic, |s| {
                s.effect.parameters.insert("x".into(), "1".into());
            }),
            ("discretion", Aspect::Semantic, |s| {
                s.discretion_logic = Some("may".into());
            }),
            ("applies_to", Aspect::Semantic, |s| {
                s.applies_to.push("firm".into());
            }),
            ("effective_date", Aspect::Semantic, |s| {
                s.temporal_validity.effective_date = "2026-01-01".parse().ok();
            }),
            ("expiry_date", Aspect::Semantic, |s| {
                s.temporal_validity.expiry_date = "2026-01-01".parse().ok();
            }),
            ("precondition", Aspect::Semantic, |s| {
                s.preconditions.clear()
            }),
            ("exception", Aspect::Semantic, |s| {
                s.exceptions.push(StatuteException {
                    id: "e".into(),
                    description: "minors".into(),
                    condition: Condition::has_attribute("minor"),
                });
            }),
        ];
        for (field, aspect, change) in change {
            let mut changed = original.clone();
            change(&mut changed);
            for (a, b) in [(&original, &changed), (&changed, &original)] {
                let found = compare(a, b);
                assert_eq!(found.differences.len(), 1, "{field}");
                assert_eq!(found.differences[0].field, field);
                assert_eq!(found.differences[0].aspect, aspect);
                let tally = match aspect {
                    Aspect::Semantic => found.semantic,
                    Aspect::Metadata => found.metadata,
                    Aspect::Naming => found.naming,
                };
                assert_eq!(tally.equal + 1, tally.total, "{field}");
            }
        }
    }

    #[test]
    fn statutes_find_their_counterpart() {
        let named = |id: &str, title: &str| {
            let mut s = statute(id, Vec::new());
            s.title = title.into();
            s.effect.description = format!("effect of {title}");
            s
        };
        let before = [
            named("Art_1", "One"),
            named("x", "Two"),
            named("x", "Three"),
            named("gone", "Four"),
        ];
        let after = [
            named("x", "Two"),
            named("rule_7", "Three"),
            named("art-1", "One"),
            named("new", "Five"),
        ];
        let found = align(&before, &after);
        assert_eq!(found.pairs, [(0, 2), (1, 0), (2, 1)]);
        assert_eq!((found.removed, found.added), (vec![3], vec![3]));
    }
}
