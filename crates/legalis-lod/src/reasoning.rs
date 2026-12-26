//! Reasoning over RDF graphs: the rules of the profile OWL 2 RL, and
//! conclusions about statutes.
//!
//! # OWL 2 RL
//!
//! All rules of *OWL 2 Web Ontology Language Profiles (Second Edition)*,
//! section 4.3, tables 4 to 9, are applied to the graph and to what follows
//! from it, until nothing new follows. The ontology is part of the graph:
//! an `owl:inverseOf` or a `rdfs:subClassOf` counts for every triple in it.
//! Beyond that it is known that `skos:related` is symmetric (SKOS, S23) and
//! that `geo:sfWithin` and its inverse `geo:sfContains` are transitive, by
//! which a court district lies in the state of its city.
//!
//! These conclusions are drawn but not returned, as they say nothing:
//! that something is the same as, or below, itself; that it is an
//! `owl:Thing`; that `owl:Nothing` is below it; what holds for the built-in
//! vocabulary alone; and triples that RDF cannot express, such as the type
//! of a literal.
//!
//! A prefixed name and its full IRI are the same term. It is returned as it
//! was written first in the graph, and one that is not in the graph with
//! its usual prefix, as `owl:sameAs`.
//!
//! # Statutes
//!
//! - A statute without an `eli:jurisdiction` gets that of the nearest
//!   statutes it refers to (`legalis:references`, `dcterms:references`).
//! - A resource without an `eli:in_force` gets one when its dates are clear.
//!   It begins with `eli:first_date_entry_in_force`, or for a
//!   `legalis:Statute` with `eli:date_document`, and ends after
//!   `legalis:expiryDate` or `eli:date_no_longer_in_force`: both name the last
//!   day in force (so the ELI ontology defines the latter). A missing end
//!   counts as none. The day is that of the clock, or of
//!   [`ReasoningEngine::as_of`].
//!
//! Both are assumptions about what a graph leaves out, not entailments of
//! OWL. That a place lies in another one never gives a statute the
//! jurisdiction of either.

mod closure;
mod datatypes;
mod legal;
mod rules;
mod terms;
#[cfg(test)]
mod tests;

use crate::{LodResult, Triple};
use chrono::NaiveDate;
use closure::{Closure, Limits};
use legalis_core::clock::{Clock, SystemClock};
use std::sync::Arc;

/// Draws conclusions from RDF triples.
///
/// ```
/// use legalis_lod::reasoning::ReasoningEngine;
/// use legalis_lod::{RdfFormat, RdfValue, rdf_io};
///
/// let graph = rdf_io::parse(
///     RdfFormat::Turtle,
///     "@prefix : <https://law.example/> .
///      @prefix owl: <http://www.w3.org/2002/07/owl#> .
///      :amends owl:inverseOf :amendedBy .
///      :act2 :amends :act1 .",
///     None,
/// )?;
/// let inferred = ReasoningEngine::new().reason(&graph)?;
/// assert!(inferred.iter().any(|t| t.predicate == "https://law.example/amendedBy"
///     && t.object == RdfValue::Uri("https://law.example/act2".into())));
/// # Ok::<(), legalis_lod::LodError>(())
/// ```
#[derive(Debug)]
pub struct ReasoningEngine {
    /// The rules that were added
    rules: Vec<Box<dyn InferenceRule>>,
    limits: Limits,
    clock: Arc<dyn Clock>,
    day: Option<NaiveDate>,
}

impl Default for ReasoningEngine {
    fn default() -> Self {
        Self::new()
    }
}

/// What follows from a graph.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Inference {
    /// The new triples.
    pub inferred: Vec<Triple>,
    /// Where the graph contradicts itself; at most 1000 are listed. From a
    /// contradiction everything follows in logic, so do not rely on the
    /// inferred triples when there is one.
    pub contradictions: Vec<Contradiction>,
}

/// Facts that cannot all be true.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Contradiction {
    /// The name of the rule in *OWL 2 Profiles*.
    pub rule: String,
    /// The facts, given or inferred.
    pub triples: Vec<String>,
}

impl ReasoningEngine {
    /// An engine with the rules of this [module](self).
    pub fn new() -> Self {
        Self {
            rules: Vec::new(),
            limits: Limits {
                rounds: 10_000,
                triples: 1_000_000,
            },
            clock: Arc::new(SystemClock),
            day: None,
        }
    }

    /// Adds an inference rule to the engine.
    pub fn add_rule(&mut self, rule: Box<dyn InferenceRule>) {
        self.rules.push(rule);
    }

    /// Sets the maximum number of reasoning iterations (10000 by default).
    /// When it is not enough, [`Self::reason`] fails.
    pub fn set_max_iterations(&mut self, max_iterations: usize) {
        self.limits.rounds = max_iterations;
    }

    /// Sets how many triples there may be, the given ones included (one
    /// million by default). When it is not enough, [`Self::reason`] fails.
    pub fn set_max_triples(&mut self, max_triples: usize) {
        self.limits.triples = max_triples;
    }

    /// Takes the day on which statutes are in force from this clock.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Decides which statutes are in force on this day, not today.
    #[must_use]
    pub fn as_of(mut self, day: NaiveDate) -> Self {
        self.day = Some(day);
        self
    }

    fn close(&self, triples: &[Triple]) -> LodResult<Closure> {
        let mut closure = Closure::new(self.limits)?;
        for triple in triples {
            closure.give(triple)?;
        }
        self.saturate(&mut closure, triples)?;
        legal::conclude(&mut closure, self.day.unwrap_or_else(|| self.clock.today()))?;
        self.saturate(&mut closure, triples)?;
        Ok(closure)
    }

    fn saturate(&self, closure: &mut Closure, triples: &[Triple]) -> LodResult<()> {
        loop {
            closure.run()?;
            if self.rules.is_empty() {
                return Ok(());
            }
            let inferred = closure.inferred();
            let mut grew = false;
            for rule in &self.rules {
                for triple in rule.apply(triples, &inferred)? {
                    grew |= closure.conclude(&triple, rule.name(), Vec::new())?;
                }
            }
            if !grew {
                return Ok(());
            }
        }
    }

    /// The triples that follow from a graph and are not in it.
    ///
    /// Whether the graph contradicts itself is told by [`Self::infer`].
    ///
    /// # Errors
    ///
    /// When a limit is reached before everything was inferred, or an added
    /// rule fails.
    pub fn reason(&self, triples: &[Triple]) -> LodResult<Vec<Triple>> {
        Ok(self.close(triples)?.inferred())
    }

    /// What follows from a graph, and where it contradicts itself.
    ///
    /// # Errors
    ///
    /// As [`Self::reason`].
    pub fn infer(&self, triples: &[Triple]) -> LodResult<Inference> {
        let mut closure = self.close(triples)?;
        Ok(Inference {
            inferred: closure.inferred(),
            contradictions: closure.contradictions()?,
        })
    }

    /// Applies reasoning and returns all triples (original + inferred).
    ///
    /// # Errors
    ///
    /// As [`Self::reason`].
    pub fn reason_all(&self, triples: &[Triple]) -> LodResult<Vec<Triple>> {
        let mut all = triples.to_vec();
        let inferred = self.reason(triples)?;
        all.extend(inferred);
        Ok(all)
    }

    /// The steps by which a triple follows from a graph, the last one first.
    ///
    /// Empty when the triple is in the graph, does not follow from it, or
    /// when [`Self::reason`] fails for the graph.
    pub fn explain(&self, triple: &Triple, original_triples: &[Triple]) -> Vec<Explanation> {
        let Ok(closure) = self.close(original_triples) else {
            return Vec::new();
        };
        let mut steps = closure.explain(triple);
        // An added rule knows more about its own step.
        if let Some(step) = steps.first_mut()
            && let Some(rule) = self.rules.iter().find(|rule| rule.name() == step.rule_name)
            && let Some(own) = rule.explain(triple, original_triples)
        {
            *step = own;
        }
        steps
    }
}

/// One step that led to an inferred triple.
#[derive(Debug, Clone)]
pub struct Explanation {
    /// The rule: its name in *OWL 2 Profiles*, `axiom`, or that of a legal
    /// rule or of one that was added
    pub rule_name: String,
    /// Description of how the inference was made
    pub description: String,
    /// Source triples that led to the inference
    pub source_triples: Vec<String>,
}

/// A rule of your own, for [`ReasoningEngine::add_rule`].
pub trait InferenceRule: std::fmt::Debug {
    /// The triples that follow from the graph and from what was inferred so
    /// far. It is called again until nothing new follows.
    fn apply(&self, triples: &[Triple], inferred: &[Triple]) -> LodResult<Vec<Triple>>;

    /// Explains how a triple was inferred (if applicable).
    fn explain(&self, triple: &Triple, original_triples: &[Triple]) -> Option<Explanation>;

    /// Returns the name of the rule.
    fn name(&self) -> &str;
}
