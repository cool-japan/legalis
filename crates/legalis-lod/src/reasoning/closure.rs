//! Everything that follows from a graph: facts are taken one by one, and
//! each rule with a premise that matches the fact is joined with the facts
//! already known, until nothing new comes.

use super::datatypes::Value;
use super::rules::{self, Pattern, Rule, Slot};
use super::terms::{Id, Terms};
use super::{Contradiction, Explanation};
use crate::{LodError, LodResult, RdfValue, Triple};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};

/// The rules over lists, which are made here.
#[cfg(test)]
pub(super) const LIST_RULES: [&str; 12] = [
    "eq-diff2", "eq-diff3", "prp-spo2", "prp-adp", "prp-key", "cls-int1", "cls-int2", "cls-uni",
    "cls-oo", "cax-adc", "scm-int", "scm-uni",
];

/// Most members of a list all of which are premises of one rule.
const MAX_PREMISES: usize = 256;
/// Most lists that one node with several `rdf:first` or `rdf:rest` stands
/// for.
const MAX_LISTS: usize = 64;
/// Most comparisons of a premise with a fact.
const MAX_STEPS: u64 = 500_000_000;
/// Most contradictions and steps of an explanation that are listed.
const MAX_LISTED: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Why {
    Given,
    /// Holds without a graph.
    Axiom,
    Rule(Cow<'static, str>),
}

#[derive(Debug)]
struct Fact {
    triple: [Id; 3],
    why: Why,
    /// The facts it follows from.
    sources: Vec<u32>,
}

/// The predicates and classes that have a meaning in this file.
#[derive(Debug, Clone, Copy)]
struct Names {
    kind: Id,
    first: Id,
    rest: Id,
    nil: Id,
    same: Id,
    sub_class: Id,
    equal_class: Id,
    sub_property: Id,
    equal_property: Id,
    thing: Id,
    nothing: Id,
    intersection: Id,
    union: Id,
    one_of: Id,
    chain: Id,
    key: Id,
    members: Id,
    distinct_members: Id,
    all_different: Id,
    all_disjoint_classes: Id,
    all_disjoint_properties: Id,
    max_cardinality: Id,
    max_qualified: Id,
}

impl Names {
    fn new(terms: &mut Terms) -> Self {
        let mut name = |text: &str| terms.name(text);
        Self {
            kind: name("rdf:type"),
            first: name("rdf:first"),
            rest: name("rdf:rest"),
            nil: name("rdf:nil"),
            same: name("owl:sameAs"),
            sub_class: name("rdfs:subClassOf"),
            equal_class: name("owl:equivalentClass"),
            sub_property: name("rdfs:subPropertyOf"),
            equal_property: name("owl:equivalentProperty"),
            thing: name("owl:Thing"),
            nothing: name("owl:Nothing"),
            intersection: name("owl:intersectionOf"),
            union: name("owl:unionOf"),
            one_of: name("owl:oneOf"),
            chain: name("owl:propertyChainAxiom"),
            key: name("owl:hasKey"),
            members: name("owl:members"),
            distinct_members: name("owl:distinctMembers"),
            all_different: name("owl:AllDifferent"),
            all_disjoint_classes: name("owl:AllDisjointClasses"),
            all_disjoint_properties: name("owl:AllDisjointProperties"),
            max_cardinality: name("owl:maxCardinality"),
            max_qualified: name("owl:maxQualifiedCardinality"),
        }
    }
}

/// How much work is done before giving up.
#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    pub(super) rounds: usize,
    pub(super) triples: usize,
}

#[derive(Debug)]
pub(super) struct Closure {
    pub(super) terms: Terms,
    names: Names,
    limits: Limits,
    rounds: usize,
    steps: u64,
    facts: Vec<Fact>,
    /// How many facts follow from the axioms alone.
    axioms: usize,
    /// How many facts all rules have seen.
    done: usize,
    index: HashMap<[Id; 3], u32>,
    by_subject: HashMap<Id, Vec<u32>>,
    by_predicate: HashMap<Id, Vec<u32>>,
    by_object: HashMap<Id, Vec<u32>>,
    by_subject_predicate: HashMap<(Id, Id), Vec<u32>>,
    by_predicate_object: HashMap<(Id, Id), Vec<u32>>,
    rules: Vec<Rule>,
    known_rules: HashSet<Rule>,
    /// The premises, by their predicate; `None` for a variable one.
    triggers: HashMap<Option<Id>, Vec<(usize, usize)>>,
    /// The literals of the graph.
    literals: Vec<Id>,
    known_literals: HashSet<Id>,
    datatypes: HashMap<Id, String>,
}

fn stopped(why: &str) -> LodError {
    LodError::SerializationError(format!("reasoning stopped before it was complete: {why}"))
}

/// Sets the variables of a pattern so that it matches the triple, noting
/// which were set. The caller takes them back.
fn matches(
    pattern: &Pattern,
    triple: [Id; 3],
    binding: &mut [Option<Id>],
    set: &mut Vec<usize>,
) -> bool {
    pattern.iter().zip(triple).all(|(slot, id)| match slot {
        Slot::Term(term) => *term == id,
        Slot::Variable(n) => match binding.get_mut(usize::from(*n)) {
            Some(Some(bound)) => *bound == id,
            Some(free) => {
                *free = Some(id);
                set.push(usize::from(*n));
                true
            }
            None => false,
        },
    })
}

fn fill(pattern: &Pattern, binding: &[Option<Id>]) -> Option<[Id; 3]> {
    let slot = |slot: Slot| match slot {
        Slot::Term(id) => Some(id),
        Slot::Variable(n) => *binding.get(usize::from(n))?,
    };
    Some([slot(pattern[0])?, slot(pattern[1])?, slot(pattern[2])?])
}

/// A search for facts that match all premises of a rule.
struct Join<'a> {
    closure: &'a Closure,
    rule: &'a Rule,
    binding: Vec<Option<Id>>,
    /// The fact of every premise that has one.
    sources: Vec<Option<u32>>,
    steps: u64,
}

impl Join<'_> {
    /// Calls `found` for every match in which `fact` is that of the premise
    /// `seed`, until it returns `false`.
    fn run(
        closure: &Closure,
        rule: &Rule,
        seed: usize,
        fact: u32,
        found: &mut dyn FnMut(&[Option<Id>], Vec<u32>) -> bool,
    ) -> u64 {
        let mut join = Join {
            closure,
            rule,
            binding: vec![None; rule.variables],
            sources: vec![None; rule.premises.len()],
            steps: 1,
        };
        join.try_fact(seed, fact, found);
        join.steps
    }

    fn try_fact(
        &mut self,
        premise: usize,
        fact: u32,
        found: &mut dyn FnMut(&[Option<Id>], Vec<u32>) -> bool,
    ) -> bool {
        self.steps += 1;
        let (Some(pattern), Some(known)) = (
            self.rule.premises.get(premise),
            self.closure.facts.get(fact as usize),
        ) else {
            return true;
        };
        let mut set = Vec::new();
        let mut go_on = true;
        if matches(pattern, known.triple, &mut self.binding, &mut set) {
            self.sources[premise] = Some(fact);
            go_on = self.next(found);
            self.sources[premise] = None;
        }
        for variable in set {
            self.binding[variable] = None;
        }
        go_on
    }

    fn next(&mut self, found: &mut dyn FnMut(&[Option<Id>], Vec<u32>) -> bool) -> bool {
        let closure = self.closure;
        // The open premise with the fewest candidates.
        let best = self
            .rule
            .premises
            .iter()
            .enumerate()
            .filter(|(n, _)| self.sources[*n].is_none())
            .map(|(n, pattern)| (n, closure.candidates(pattern, &self.binding)))
            .min_by_key(|(_, candidates)| candidates.map_or(usize::MAX, <[u32]>::len));
        self.steps += self.rule.premises.len() as u64;
        let Some((premise, candidates)) = best else {
            return found(
                &self.binding,
                self.sources.iter().copied().flatten().collect(),
            );
        };
        let mut go_on = |fact| self.steps <= MAX_STEPS && self.try_fact(premise, fact, found);
        match candidates {
            Some(facts) => facts.iter().all(|fact| go_on(*fact)),
            None => (0..closure.facts.len()).all(|fact| u32::try_from(fact).is_ok_and(&mut go_on)),
        }
    }
}

impl Closure {
    pub(super) fn new(limits: Limits) -> LodResult<Self> {
        let mut terms = Terms::new()?;
        let names = Names::new(&mut terms);
        let rules = rules::standard(&mut terms)?;
        let axioms = rules::axioms(&mut terms)?;
        let datatypes = super::datatypes::all()
            .map(|iri| (terms.name(&iri), iri))
            .collect();
        let mut closure = Self {
            terms,
            names,
            limits,
            rounds: 0,
            steps: 0,
            facts: Vec::new(),
            axioms: 0,
            done: 0,
            index: HashMap::new(),
            by_subject: HashMap::new(),
            by_predicate: HashMap::new(),
            by_object: HashMap::new(),
            by_subject_predicate: HashMap::new(),
            by_predicate_object: HashMap::new(),
            rules: Vec::new(),
            known_rules: HashSet::new(),
            triggers: HashMap::new(),
            literals: Vec::new(),
            known_literals: HashSet::new(),
            datatypes,
        };
        for rule in rules {
            closure.add_rule(rule)?;
        }
        for triple in axioms {
            closure.insert(triple, Why::Axiom, Vec::new())?;
        }
        closure.run()?;
        closure.axioms = closure.facts.len();
        // The axioms count as nobody's work.
        closure.rounds = 0;
        Ok(closure)
    }

    fn insert(&mut self, triple: [Id; 3], why: Why, sources: Vec<u32>) -> LodResult<bool> {
        if let Some(known) = self.index.get(&triple) {
            if why == Why::Given
                && let Some(fact) = self.facts.get_mut(*known as usize)
            {
                fact.why = why;
                fact.sources = sources;
            }
            return Ok(false);
        }
        let inferred = self.facts.len().saturating_sub(self.axioms);
        if inferred >= self.limits.triples {
            return Err(stopped(&format!(
                "there are more than {} triples",
                self.limits.triples
            )));
        }
        let fact = u32::try_from(self.facts.len()).map_err(|_| stopped("too many triples"))?;
        let [s, p, o] = triple;
        self.index.insert(triple, fact);
        self.by_subject.entry(s).or_default().push(fact);
        self.by_predicate.entry(p).or_default().push(fact);
        self.by_object.entry(o).or_default().push(fact);
        self.by_subject_predicate
            .entry((s, p))
            .or_default()
            .push(fact);
        self.by_predicate_object
            .entry((p, o))
            .or_default()
            .push(fact);
        self.facts.push(Fact {
            triple,
            why,
            sources,
        });
        Ok(true)
    }

    fn admit(&mut self, triple: &Triple, why: Why, sources: Vec<u32>) -> LodResult<bool> {
        let ids = self.terms.triple(triple);
        if self.terms.count() == Id::MAX {
            return Err(stopped("too many terms"));
        }
        if self.terms.is_literal(ids[2]) && self.known_literals.insert(ids[2]) {
            self.literals.push(ids[2]);
        }
        self.insert(ids, why, sources)
    }

    /// Takes over a triple of the graph.
    pub(super) fn give(&mut self, triple: &Triple) -> LodResult<()> {
        self.admit(triple, Why::Given, Vec::new()).map(|_| ())
    }

    /// Adds what a rule outside of this file concluded; whether it is new.
    pub(super) fn conclude(
        &mut self,
        triple: &Triple,
        rule: &str,
        sources: Vec<u32>,
    ) -> LodResult<bool> {
        self.admit(triple, Why::Rule(Cow::Owned(rule.to_string())), sources)
    }

    fn list(map: Option<&Vec<u32>>) -> &[u32] {
        map.map_or(&[], Vec::as_slice)
    }

    /// The facts that may match a pattern; every other fact does not. All
    /// facts may match one of three free variables: `None`.
    fn candidates(&self, pattern: &Pattern, binding: &[Option<Id>]) -> Option<&[u32]> {
        let bound = |slot: Slot| match slot {
            Slot::Term(id) => Some(id),
            Slot::Variable(n) => binding.get(usize::from(n)).copied().flatten(),
        };
        Some(match pattern.map(bound) {
            [Some(s), Some(p), Some(o)] => {
                self.index.get(&[s, p, o]).map_or(&[], std::slice::from_ref)
            }
            [Some(s), Some(p), None] => Self::list(self.by_subject_predicate.get(&(s, p))),
            [None, Some(p), Some(o)] => Self::list(self.by_predicate_object.get(&(p, o))),
            [None, Some(p), None] => Self::list(self.by_predicate.get(&p)),
            [Some(s), None, _] => Self::list(self.by_subject.get(&s)),
            [None, None, Some(o)] => Self::list(self.by_object.get(&o)),
            [None, None, None] => return None,
        })
    }

    /// The facts that may match the first premise of a rule. That names its
    /// predicate in every rule.
    fn first_candidates(&self, rule: &Rule) -> &[u32] {
        let free = vec![None; rule.variables];
        rule.premises
            .first()
            .and_then(|first| self.candidates(first, &free))
            .unwrap_or_default()
    }

    fn add_rule(&mut self, rule: Rule) -> LodResult<()> {
        if !self.known_rules.insert(rule.clone()) {
            return Ok(());
        }
        let number = self.rules.len();
        for (place, premise) in rule.premises.iter().enumerate() {
            let predicate = match premise[1] {
                Slot::Term(id) => Some(id),
                Slot::Variable(_) => None,
            };
            self.triggers
                .entry(predicate)
                .or_default()
                .push((number, place));
        }
        // The facts that the other rules have seen already.
        let seen: Vec<_> = self
            .first_candidates(&rule)
            .iter()
            .copied()
            .filter(|fact| (*fact as usize) < self.done)
            .collect();
        self.rules.push(rule);
        for fact in seen {
            self.apply(number, 0, fact)?;
        }
        Ok(())
    }

    fn apply(&mut self, rule: usize, premise: usize, fact: u32) -> LodResult<()> {
        let Some(rule) = self.rules.get(rule) else {
            return Ok(());
        };
        let mut new: Vec<([Id; 3], Vec<u32>)> = Vec::new();
        let steps = Join::run(self, rule, premise, fact, &mut |binding, sources| {
            for conclusion in &rule.conclusions {
                if let Some(triple) = fill(conclusion, binding)
                    && !self.index.contains_key(&triple)
                {
                    new.push((triple, sources.clone()));
                }
            }
            new.len() <= self.limits.triples
        });
        self.steps += steps;
        if self.steps > MAX_STEPS {
            return Err(stopped("it takes too many steps"));
        }
        let name = rule.name;
        for (triple, sources) in new {
            self.insert(triple, Why::Rule(Cow::Borrowed(name)), sources)?;
        }
        Ok(())
    }

    fn count_round(&mut self) -> LodResult<()> {
        if self.rounds >= self.limits.rounds {
            return Err(stopped(&format!(
                "there were {} iterations",
                self.limits.rounds
            )));
        }
        self.rounds += 1;
        Ok(())
    }

    /// Applies all rules until nothing new follows.
    pub(super) fn run(&mut self) -> LodResult<()> {
        self.add_datatypes()?;
        loop {
            while self.done < self.facts.len() {
                self.count_round()?;
                let end = self.facts.len();
                for fact in self.done..end {
                    let Some(predicate) = self.facts.get(fact).map(|fact| fact.triple[1]) else {
                        break;
                    };
                    let triggered: Vec<_> = [Some(predicate), None]
                        .iter()
                        .filter_map(|key| self.triggers.get(key))
                        .flatten()
                        .copied()
                        .collect();
                    let fact = u32::try_from(fact).map_err(|_| stopped("too many triples"))?;
                    for (rule, premise) in triggered {
                        self.apply(rule, premise, fact)?;
                    }
                }
                self.done = end;
            }
            let rules = self.rules.len();
            self.add_list_rules()?;
            if self.rules.len() == rules && self.done == self.facts.len() {
                return Ok(());
            }
        }
    }

    /// `dt-type2` for the datatypes that the graph speaks of, and `dt-eq`.
    /// Literals of other datatypes have no value here.
    fn add_datatypes(&mut self) -> LodResult<()> {
        let mut of_value: HashMap<&Value, Id> = HashMap::new();
        let mut same = Vec::new();
        for literal in &self.literals {
            if let Some(value) = self.terms.literal_value(*literal)
                && *value != Value::IllTyped
                && let Some(other) = of_value.insert(value, *literal)
            {
                same.push([other, self.names.same, *literal]);
            }
        }
        let used: Vec<_> = self
            .datatypes
            .iter()
            .filter(|(id, _)| {
                let given = |facts: Option<&Vec<u32>>| {
                    Self::list(facts)
                        .iter()
                        .any(|fact| (*fact as usize) >= self.axioms.max(1))
                };
                self.axioms > 0 && (given(self.by_subject.get(id)) || given(self.by_object.get(id)))
            })
            .collect();
        let mut typed = Vec::new();
        for literal in &self.literals {
            if let Some(value) = self.terms.literal_value(*literal) {
                for (id, iri) in &used {
                    if value.is_in(iri) {
                        typed.push([*literal, self.names.kind, **id]);
                    }
                }
            }
        }
        // The rules name one way of writing the numbers 0 and 1.
        let limits = [self.names.max_cardinality, self.names.max_qualified];
        let mut counted = Vec::new();
        for predicate in limits {
            for fact in Self::list(self.by_predicate.get(&predicate)) {
                if let Some([x, _, n]) = self.facts.get(*fact as usize).map(|fact| fact.triple) {
                    counted.push((*fact, x, predicate, n));
                }
            }
        }
        for triple in same {
            self.insert(triple, Why::Rule("dt-eq".into()), Vec::new())?;
        }
        for triple in typed {
            self.insert(triple, Why::Rule("dt-type2".into()), Vec::new())?;
        }
        for (fact, x, predicate, n) in counted {
            for text in ["0", "1"] {
                let number = self.terms.value(&RdfValue::TypedLiteral(
                    text.to_string(),
                    "xsd:nonNegativeInteger".to_string(),
                ));
                if self.terms.literal_value(n) == self.terms.literal_value(number) {
                    self.insert(
                        [x, predicate, number],
                        Why::Rule("dt-eq".into()),
                        vec![fact],
                    )?;
                }
            }
        }
        Ok(())
    }

    /// The objects of a subject and predicate, with the facts that say so.
    pub(super) fn objects(&self, subject: Id, predicate: Id) -> impl Iterator<Item = (Id, u32)> {
        Self::list(self.by_subject_predicate.get(&(subject, predicate)))
            .iter()
            .filter_map(|fact| Some((self.facts.get(*fact as usize)?.triple[2], *fact)))
    }

    /// The subjects and objects of a predicate, with the facts.
    pub(super) fn pairs(&self, predicate: Id) -> impl Iterator<Item = (Id, Id, u32)> {
        Self::list(self.by_predicate.get(&predicate))
            .iter()
            .filter_map(|fact| {
                let [s, _, o] = self.facts.get(*fact as usize)?.triple;
                Some((s, o, *fact))
            })
    }

    /// The objects, without those that are the same as an earlier one.
    fn distinct(&self, subject: Id, predicate: Id) -> Vec<Id> {
        let mut found: Vec<Id> = Vec::new();
        for (object, _) in self.objects(subject, predicate) {
            if !found.iter().any(|known| {
                *known == object || self.index.contains_key(&[*known, self.names.same, object])
            }) {
                found.push(object);
            }
        }
        found
    }

    /// The members of the list at `head`; a node with several members or
    /// rests that are not the same stands for several lists. What has no
    /// end is no list.
    fn lists(&self, head: Id) -> LodResult<Vec<Vec<Id>>> {
        let mut complete = Vec::new();
        let mut open = vec![(head, Vec::new(), HashSet::new())];
        while let Some((node, members, mut seen)) = open.pop() {
            if node == self.names.nil {
                complete.push(members);
                if complete.len() > MAX_LISTS {
                    return Err(stopped("an RDF list branches too often"));
                }
                continue;
            }
            if !seen.insert(node) {
                continue;
            }
            let (firsts, rests) = (
                self.distinct(node, self.names.first),
                self.distinct(node, self.names.rest),
            );
            if let ([first], [rest]) = (firsts.as_slice(), rests.as_slice()) {
                let mut members: Vec<Id> = members;
                members.push(*first);
                open.push((*rest, members, seen));
                continue;
            }
            for first in &firsts {
                for rest in &rests {
                    let mut members = members.clone();
                    members.push(*first);
                    open.push((*rest, members, seen.clone()));
                    if open.len() > MAX_LISTS {
                        return Err(stopped("an RDF list branches too often"));
                    }
                }
            }
        }
        Ok(complete)
    }

    fn add_list_rules(&mut self) -> LodResult<()> {
        let names = self.names;
        let term = Slot::Term;
        let x = Slot::Variable(0);
        let mut rules: Vec<Rule> = Vec::new();
        for predicate in [
            names.intersection,
            names.union,
            names.one_of,
            names.chain,
            names.key,
        ] {
            let heads: Vec<_> = self.pairs(predicate).collect();
            for (subject, head, _) in heads {
                let axiom = [term(subject), term(predicate), term(head)];
                let class = [x, term(names.kind), term(subject)];
                for members in self.lists(head)? {
                    if members.is_empty() {
                        continue;
                    }
                    let is = |member: &Id| [x, term(names.kind), term(*member)];
                    let below = |a: Id, b: Id| [term(a), term(names.sub_class), term(b)];
                    let mut rule = |name, premises: Vec<Pattern>, conclusions, variables| {
                        let premises = std::iter::once(axiom).chain(premises).collect();
                        rules.push(Rule {
                            name,
                            premises,
                            conclusions,
                            variables,
                        });
                    };
                    let long = || stopped("a class, chain or key has too many members");
                    if predicate == names.union {
                        for member in &members {
                            rule("cls-uni", vec![is(member)], vec![class], 1);
                        }
                        let below = members.iter().map(|m| below(*m, subject)).collect();
                        rule("scm-uni", Vec::new(), below, 0);
                    } else if predicate == names.one_of {
                        let typed = members
                            .iter()
                            .map(|m| [term(*m), term(names.kind), term(subject)])
                            .collect();
                        rule("cls-oo", Vec::new(), typed, 0);
                    } else if members.len() > MAX_PREMISES {
                        return Err(long());
                    } else if predicate == names.intersection {
                        rule("cls-int1", members.iter().map(is).collect(), vec![class], 1);
                        rule("cls-int2", vec![class], members.iter().map(is).collect(), 1);
                        let below = members.iter().map(|m| below(subject, *m)).collect();
                        rule("scm-int", Vec::new(), below, 0);
                    } else if predicate == names.chain {
                        let mut premises = Vec::new();
                        let mut end = 0u16;
                        for member in &members {
                            premises.push([
                                Slot::Variable(end),
                                term(*member),
                                Slot::Variable(end + 1),
                            ]);
                            end += 1;
                        }
                        let whole = [x, term(subject), Slot::Variable(end)];
                        rule("prp-spo2", premises, vec![whole], usize::from(end) + 1);
                    } else {
                        let y = Slot::Variable(1);
                        let mut premises = vec![class, [y, term(names.kind), term(subject)]];
                        let mut last = 1u16;
                        for member in &members {
                            last += 1;
                            let z = Slot::Variable(last);
                            premises.push([x, term(*member), z]);
                            premises.push([y, term(*member), z]);
                        }
                        let same = [x, term(names.same), y];
                        rule("prp-key", premises, vec![same], usize::from(last) + 1);
                    }
                }
            }
        }
        for rule in rules {
            self.add_rule(rule)?;
        }
        Ok(())
    }

    /// Whether a fact is worth telling: it is new, can be written in RDF,
    /// and says more than that something is itself, a thing, or contains
    /// nothing.
    fn is_told(&self, place: usize, fact: &Fact) -> bool {
        let [s, p, o] = fact.triple;
        let names = &self.names;
        let reflexive = [
            names.same,
            names.sub_class,
            names.equal_class,
            names.sub_property,
            names.equal_property,
        ];
        place >= self.axioms
            && matches!(fact.why, Why::Rule(_))
            && !(s == o && reflexive.contains(&p))
            && !(p == names.sub_class && (o == names.thing || s == names.nothing))
            && !(p == names.kind && o == names.thing)
            && (!self.terms.is_literal(o) || self.known_literals.contains(&o))
    }

    /// What was inferred, in the order in which it was found.
    pub(super) fn inferred(&self) -> Vec<Triple> {
        self.facts
            .iter()
            .enumerate()
            .filter(|(place, fact)| self.is_told(*place, fact))
            .filter_map(|(_, fact)| self.terms.written(fact.triple))
            .collect()
    }

    /// The steps that lead to a triple, itself first; empty when the triple
    /// does not follow or was given.
    pub(super) fn explain(&self, triple: &Triple) -> Vec<Explanation> {
        let mut steps = Vec::new();
        let mut seen = HashSet::new();
        let mut open: VecDeque<u32> = self
            .terms
            .find(triple)
            .and_then(|ids| self.index.get(&ids).copied())
            .into_iter()
            .collect();
        while let Some(number) = open.pop_front() {
            if !seen.insert(number) || steps.len() >= MAX_LISTED {
                continue;
            }
            let Some(fact) = self.facts.get(number as usize) else {
                continue;
            };
            let name = match &fact.why {
                Why::Given => continue,
                Why::Axiom => "axiom",
                Why::Rule(name) => name,
            };
            steps.push(Explanation {
                rule_name: name.to_string(),
                description: format!("{} by {name}", self.terms.describe(fact.triple)),
                source_triples: self.describe(&fact.sources),
            });
            open.extend(&fact.sources);
        }
        steps
    }

    fn describe(&self, facts: &[u32]) -> Vec<String> {
        facts
            .iter()
            .filter_map(|fact| self.facts.get(*fact as usize))
            .map(|fact| self.terms.describe(fact.triple))
            .collect()
    }

    /// The ways in which the graph contradicts itself.
    pub(super) fn contradictions(&mut self) -> LodResult<Vec<Contradiction>> {
        let mut found: Vec<(&'static str, Vec<u32>)> = Vec::new();
        let mut steps = self.steps;
        for rule in rules::contradictions(&mut self.terms)? {
            for fact in self.first_candidates(&rule) {
                steps += Join::run(self, &rule, 0, *fact, &mut |_, sources| {
                    found.push((rule.name, sources));
                    found.len() < MAX_LISTED
                });
                if steps > MAX_STEPS {
                    return Err(stopped("it takes too many steps"));
                }
                if found.len() >= MAX_LISTED {
                    break;
                }
            }
        }
        let names = self.names;
        // `dt-diff` and `dt-not-type`.
        for (a, b, fact) in self.pairs(names.same) {
            if let (Some(a), Some(b)) = (self.terms.literal_value(a), self.terms.literal_value(b))
                && a.differs_from(b)
            {
                found.push(("dt-diff", vec![fact]));
            }
        }
        for (literal, datatype, fact) in self.pairs(names.kind) {
            if let Some(value) = self.terms.literal_value(literal)
                && let Some(iri) = self.datatypes.get(&datatype)
                && !value.is_in(iri)
            {
                found.push(("dt-not-type", vec![fact]));
            }
        }
        for (name, class, predicate) in [
            ("eq-diff2", names.all_different, names.members),
            ("eq-diff3", names.all_different, names.distinct_members),
            ("cax-adc", names.all_disjoint_classes, names.members),
            ("prp-adp", names.all_disjoint_properties, names.members),
        ] {
            for (subject, head, axiom) in self.pairs(predicate) {
                if !self.index.contains_key(&[subject, names.kind, class]) {
                    continue;
                }
                for members in self.lists(head)? {
                    let set: HashSet<Id> = members.iter().copied().collect();
                    let twice = set.len() < members.len();
                    if name.starts_with("eq") {
                        if twice {
                            found.push((name, vec![axiom]));
                        }
                        for (a, b, fact) in self.pairs(names.same) {
                            if a < b && set.contains(&a) && set.contains(&b) {
                                found.push((name, vec![axiom, fact]));
                            }
                        }
                        continue;
                    }
                    // Who has two of the members, or one that is listed
                    // twice.
                    let mut owners: HashMap<(Id, Id), Vec<(Id, u32)>> = HashMap::new();
                    let classes = name == "cax-adc";
                    for member in &members {
                        if classes {
                            for fact in
                                Self::list(self.by_predicate_object.get(&(names.kind, *member)))
                            {
                                if let Some(known) = self.facts.get(*fact as usize) {
                                    let owner = (known.triple[0], names.kind);
                                    owners.entry(owner).or_default().push((*member, *fact));
                                }
                            }
                        } else {
                            for (s, o, fact) in self.pairs(*member) {
                                owners.entry((s, o)).or_default().push((*member, fact));
                            }
                        }
                    }
                    let mut clashes: Vec<_> = owners
                        .into_values()
                        .filter(|of| of.len() > 1)
                        .map(|of| {
                            let facts = of.into_iter().map(|(_, fact)| fact);
                            std::iter::once(axiom).chain(facts).collect::<Vec<_>>()
                        })
                        .collect();
                    clashes.sort_unstable();
                    found.extend(clashes.into_iter().map(|facts| (name, facts)));
                }
            }
        }
        found.truncate(MAX_LISTED);
        Ok(found
            .into_iter()
            .map(|(rule, facts)| Contradiction {
                rule: rule.to_string(),
                triples: self.describe(&facts),
            })
            .collect())
    }
}
