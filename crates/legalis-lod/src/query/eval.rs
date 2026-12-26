//! Evaluation of graph patterns.
//!
//! Every pattern is evaluated under an *outer* row, the solution an `EXISTS`
//! substitutes into its pattern (elsewhere it is empty). Each row a pattern
//! returns extends the outer row; that is the invariant the operators below
//! keep, and it lets the indexes be probed with the substituted values.

use super::budget::{Budget, Cache, length};
use super::graph::{Dataset, Graph, Id, Interner, UNBOUND};
use super::value::{Arithmetic, Number, total_order};
use super::{QueryError, QueryOptions, QueryResults, Solutions, to_triple, to_value};
use crate::geometry::Shape;
use legalis_core::sim_rng::SimRng;
use oxixml_iri::Iri;
use oxixml_model::{BlankNode, Literal, NamedNode, NamedOrBlankNode, Term, Triple, vocab::xsd};
use oxixml_sparql_syntax::Query;
use oxixml_sparql_syntax::algebra::{
    AggregateExpression, Expression, GraphPattern, OrderExpression, PropertyPathExpression,
    QueryDataset,
};
use oxixml_sparql_syntax::term::{GroundTerm, NamedNodePattern, TermPattern, TriplePattern};
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::rc::Rc;

/// The values of all variables of the query, by slot.
pub(super) type Row = Box<[Id]>;

/// Why an expression has no value.
pub(super) enum NoValue {
    /// A SPARQL error: the filter fails, the variable stays unbound.
    Error,
    /// The query cannot be answered.
    Fatal(QueryError),
}

impl From<QueryError> for NoValue {
    fn from(error: QueryError) -> Self {
        Self::Fatal(error)
    }
}

pub(super) struct Evaluation<'q> {
    dataset: &'q Dataset,
    pub(super) options: &'q QueryOptions,
    pub(super) base: Option<Iri<String>>,
    named: BTreeMap<Id, &'q Graph>,
    slots: HashMap<String, usize>,
    /// Terms the query introduces.
    extra: RefCell<Interner>,
    pub(super) budget: Budget<'q>,
    blanks: Cell<u64>,
    pub(super) random: RefCell<Option<SimRng>>,
    pub(super) regexes: RefCell<Cache<(String, String), Option<Rc<regex::Regex>>>>,
    pub(super) shapes: RefCell<Cache<String, Option<Rc<Shape>>>>,
}

pub(super) fn run(
    dataset: &Dataset,
    query: &Query,
    options: &QueryOptions,
) -> Result<QueryResults, QueryError> {
    let (from, pattern, base) = match query {
        Query::Select(q) => (&q.dataset, &q.pattern, &q.base_iri),
        Query::Construct(q) => (&q.dataset, &q.pattern, &q.base_iri),
        Query::Describe(q) => (&q.dataset, &q.pattern, &q.base_iri),
        Query::Ask(q) => (&q.dataset, &q.pattern, &q.base_iri),
    };
    let mut slots = HashMap::new();
    collect_slots(pattern, &mut slots);
    if let Query::Construct(q) = query {
        for triple in &q.template {
            collect_triple(triple, &mut slots);
        }
    }
    let merged = from.as_ref().map(|from| merge(dataset, from)).transpose()?;
    let default = merged.as_ref().unwrap_or(&dataset.default);
    let named = match from {
        None => dataset.named.iter().map(|(id, g)| (*id, g)).collect(),
        Some(from) => named_graphs(dataset, from)?,
    };
    let evaluation = Evaluation {
        dataset,
        options,
        base: base
            .as_ref()
            .and_then(|base| Iri::parse(base.as_str().to_string()).ok()),
        named,
        extra: RefCell::new(Interner::default()),
        budget: Budget::new(&options.limits),
        blanks: Cell::new(0),
        random: RefCell::new(options.seed.map(SimRng::seed_from_u64)),
        regexes: RefCell::new(Cache::new()),
        shapes: RefCell::new(Cache::new()),
        slots,
    };
    let start = vec![UNBOUND; evaluation.slots.len()].into_boxed_slice();
    let rows = evaluation.pattern(pattern, default, &start)?;
    match query {
        Query::Ask(_) => Ok(QueryResults::Boolean(!rows.is_empty())),
        Query::Select(_) => evaluation.solutions(pattern, &rows),
        Query::Construct(q) => evaluation.construct(&q.template, &rows),
        Query::Describe(_) => evaluation.describe(pattern, default, &rows),
    }
}

fn unknown_graph(name: &NamedNode) -> QueryError {
    QueryError::UnknownGraph(name.as_str().to_string())
}

fn graph_id(dataset: &Dataset, name: &NamedNode) -> Result<Id, QueryError> {
    dataset
        .terms
        .id(&name.clone().into())
        .filter(|id| dataset.named.contains_key(id))
        .ok_or_else(|| unknown_graph(name))
}

/// The default graph of `FROM` clauses: the merge of the graphs named.
fn merge(dataset: &Dataset, from: &QueryDataset) -> Result<Graph, QueryError> {
    let mut merged = Graph::default();
    for name in &from.default {
        let id = graph_id(dataset, name)?;
        if let Some(graph) = dataset.named.get(&id) {
            for statement in graph.matching(None, None, None) {
                merged.insert(statement);
            }
        }
    }
    Ok(merged)
}

fn named_graphs<'d>(
    dataset: &'d Dataset,
    from: &QueryDataset,
) -> Result<BTreeMap<Id, &'d Graph>, QueryError> {
    let mut named = BTreeMap::new();
    for name in from.named.iter().flatten() {
        let id = graph_id(dataset, name)?;
        if let Some(graph) = dataset.named.get(&id) {
            named.insert(id, graph);
        }
    }
    Ok(named)
}

fn collect_term(term: &TermPattern, slots: &mut HashMap<String, usize>) {
    if let Some(name) = slot_name(term) {
        add_slot(name, slots);
    }
}

fn add_slot(name: String, slots: &mut HashMap<String, usize>) {
    let next = slots.len();
    slots.entry(name).or_insert(next);
}

/// Variables are kept under their name and blank nodes, which are variables
/// that cannot be selected, under `_:label`.
fn slot_name(term: &TermPattern) -> Option<String> {
    match term {
        TermPattern::Variable(v) => Some(v.as_str().to_string()),
        TermPattern::BlankNode(b) => Some(b.to_string()),
        _ => None,
    }
}

fn collect_name(name: &NamedNodePattern, slots: &mut HashMap<String, usize>) {
    if let NamedNodePattern::Variable(v) = name {
        add_slot(v.as_str().to_string(), slots);
    }
}

fn collect_triple(triple: &TriplePattern, slots: &mut HashMap<String, usize>) {
    collect_term(&triple.subject, slots);
    collect_name(&triple.predicate, slots);
    collect_term(&triple.object, slots);
}

fn collect_expression(expression: &Expression, slots: &mut HashMap<String, usize>) {
    match expression {
        Expression::NamedNode(_) | Expression::Literal(_) => {}
        Expression::Variable(v) | Expression::Bound(v) => {
            add_slot(v.as_str().to_string(), slots);
        }
        Expression::Or(a, b) | Expression::And(a, b) => {
            collect_expression(a, slots);
            collect_expression(b, slots);
        }
        Expression::In(a, list) => {
            collect_expression(a, slots);
            for item in list {
                collect_expression(item, slots);
            }
        }
        Expression::Exists(pattern) => collect_slots(pattern, slots),
        Expression::If(a, b, c) => {
            collect_expression(a, slots);
            collect_expression(b, slots);
            collect_expression(c, slots);
        }
        Expression::Coalesce(list) | Expression::FunctionCall(_, list) => {
            for item in list {
                collect_expression(item, slots);
            }
        }
    }
}

fn collect_slots(pattern: &GraphPattern, slots: &mut HashMap<String, usize>) {
    match pattern {
        GraphPattern::Bgp { patterns } => {
            for triple in patterns {
                collect_triple(triple, slots);
            }
        }
        GraphPattern::Path {
            subject, object, ..
        } => {
            collect_term(subject, slots);
            collect_term(object, slots);
        }
        GraphPattern::Join { left, right }
        | GraphPattern::Union { left, right }
        | GraphPattern::Minus { left, right } => {
            collect_slots(left, slots);
            collect_slots(right, slots);
        }
        GraphPattern::LeftJoin {
            left,
            right,
            expression,
        } => {
            collect_slots(left, slots);
            collect_slots(right, slots);
            if let Some(expression) = expression {
                collect_expression(expression, slots);
            }
        }
        GraphPattern::Filter { expr, inner } => {
            collect_slots(inner, slots);
            collect_expression(expr, slots);
        }
        GraphPattern::Graph { name, inner } | GraphPattern::Service { name, inner, .. } => {
            collect_name(name, slots);
            collect_slots(inner, slots);
        }
        GraphPattern::Extend {
            inner,
            variable,
            expression,
        } => {
            collect_slots(inner, slots);
            add_slot(variable.as_str().to_string(), slots);
            collect_expression(expression, slots);
        }
        GraphPattern::Values { variables, .. } => {
            for v in variables {
                add_slot(v.as_str().to_string(), slots);
            }
        }
        GraphPattern::OrderBy { inner, expression } => {
            collect_slots(inner, slots);
            for order in expression {
                let (OrderExpression::Asc(e) | OrderExpression::Desc(e)) = order;
                collect_expression(e, slots);
            }
        }
        GraphPattern::Project { inner, variables } => {
            collect_slots(inner, slots);
            for v in variables {
                add_slot(v.as_str().to_string(), slots);
            }
        }
        GraphPattern::Distinct { inner }
        | GraphPattern::Reduced { inner }
        | GraphPattern::Slice { inner, .. } => collect_slots(inner, slots),
        GraphPattern::Group {
            inner,
            variables,
            aggregates,
        } => {
            collect_slots(inner, slots);
            for v in variables {
                add_slot(v.as_str().to_string(), slots);
            }
            for (v, aggregate) in aggregates {
                add_slot(v.as_str().to_string(), slots);
                if let AggregateExpression::FunctionCall { expr, .. } = aggregate {
                    collect_expression(expr, slots);
                }
            }
        }
    }
}

/// A position of a pattern: a fixed term or a slot.
#[derive(Clone, Copy)]
enum Position {
    Term(Id),
    Slot(usize),
}

impl Position {
    fn value(self, row: &Row) -> Option<Id> {
        match self {
            Self::Term(id) => Some(id),
            Self::Slot(slot) => row.get(slot).copied().filter(|id| *id != UNBOUND),
        }
    }

    /// Binds the position to `id`; `false` when it already has another
    /// value.
    fn bind(self, row: &mut Row, id: Id) -> bool {
        match self {
            Self::Term(own) => own == id,
            Self::Slot(slot) => match row.get_mut(slot) {
                Some(value) if *value == UNBOUND => {
                    *value = id;
                    true
                }
                Some(value) => *value == id,
                None => false,
            },
        }
    }
}

/// The union of two solutions, if they agree.
fn joined(left: &Row, right: &Row) -> Option<Row> {
    let mut row = left.clone();
    for (value, other) in row.iter_mut().zip(right.iter()) {
        if *value == UNBOUND {
            *value = *other;
        } else if *other != UNBOUND && *other != *value {
            return None;
        }
    }
    Some(row)
}

/// Rows by the values of the slots that are bound in every row of both
/// sides.
struct HashIndex<'r> {
    key: Vec<usize>,
    rows: HashMap<Vec<Id>, Vec<&'r Row>>,
}

impl<'r> HashIndex<'r> {
    fn new(probe: &[Row], build: &'r [Row]) -> Self {
        let width = probe.first().map_or(0, |row| row.len());
        let always = |rows: &[Row], slot: usize| rows.iter().all(|row| row[slot] != UNBOUND);
        let key: Vec<usize> = (0..width)
            .filter(|slot| always(probe, *slot) && always(build, *slot))
            .collect();
        let mut rows: HashMap<Vec<Id>, Vec<&Row>> = HashMap::new();
        for row in build {
            rows.entry(Self::key(&key, row)).or_default().push(row);
        }
        Self { key, rows }
    }

    fn key(slots: &[usize], row: &Row) -> Vec<Id> {
        slots.iter().map(|slot| row[*slot]).collect()
    }

    fn candidates(&self, row: &Row) -> &[&'r Row] {
        self.rows
            .get(&Self::key(&self.key, row))
            .map_or(&[], Vec::as_slice)
    }
}

/// So many variables fit in one solution of [`super::QueryLimits`].
const MAX_WIDTH: usize = 64;

type Rows = Result<Vec<Row>, QueryError>;

impl<'q> Evaluation<'q> {
    pub(super) fn step(&self) -> Result<(), QueryError> {
        self.budget.steps(1)
    }

    fn push(&self, rows: &mut Vec<Row>, row: Row) -> Result<(), QueryError> {
        self.step()?;
        // A solution of many variables counts as several.
        let limit = self.options.limits.max_solutions;
        if rows.len() >= limit / row.len().div_ceil(MAX_WIDTH).max(1) {
            return Err(QueryError::Limit(format!("more than {limit} solutions")));
        }
        rows.push(row);
        Ok(())
    }

    pub(super) fn id(&self, term: &Term) -> Result<Id, QueryError> {
        if let Some(id) = self.dataset.terms.id(term) {
            return Ok(id);
        }
        let mut extra = self.extra.borrow_mut();
        if extra.id(term).is_none() {
            self.budget.keep(length(term))?;
        }
        extra
            .intern(term, self.dataset.terms.len())
            .ok_or_else(|| QueryError::Limit("too many terms".to_string()))
    }

    /// The term of a number, looked up without copying it.
    fn find<'t>(&'t self, extra: &'t Interner, id: Id) -> Option<&'t Term> {
        if id == UNBOUND {
            return None;
        }
        let index = usize::try_from(id).ok()?;
        let own = self.dataset.terms.len();
        if index < own {
            self.dataset.terms.term(index)
        } else {
            extra.term(index - own)
        }
    }

    /// A copy of a term for the expression being evaluated.
    pub(super) fn value(&self, id: Id) -> Result<Option<Term>, QueryError> {
        let extra = self.extra.borrow();
        self.find(&extra, id)
            .map(|term| {
                self.budget.make(length(term))?;
                Ok(term.clone())
            })
            .transpose()
    }

    /// A copy of a term for the answer.
    fn answer(&self, id: Id) -> Result<Option<Term>, QueryError> {
        let extra = self.extra.borrow();
        self.find(&extra, id)
            .map(|term| {
                self.budget.copy(length(term))?;
                Ok(term.clone())
            })
            .transpose()
    }

    /// The value of an expression as a term of the query, `None` for an
    /// error.
    fn number(
        &self,
        expression: &Expression,
        row: &Row,
        graph: &Graph,
    ) -> Result<Option<Id>, QueryError> {
        if let Expression::Variable(variable) = expression {
            let id = row[self.slot(variable.as_str())?];
            return Ok((id != UNBOUND).then_some(id));
        }
        self.budget
            .expression(|| match self.expression(expression, row, graph) {
                Ok(term) => self.id(&term).map(Some),
                Err(NoValue::Error) => Ok(None),
                Err(NoValue::Fatal(e)) => Err(e),
            })
    }

    pub(super) fn slot(&self, name: &str) -> Result<usize, QueryError> {
        self.slots
            .get(name)
            .copied()
            .ok_or_else(|| QueryError::Unsupported(format!("the variable ?{name} here")))
    }

    pub(super) fn fresh_blank(&self) -> Result<Term, QueryError> {
        loop {
            let number = self.blanks.get();
            self.blanks.set(number + 1);
            let blank = BlankNode::new(format!("q{number}"))
                .map_err(|e| QueryError::Result(e.to_string()))?
                .into();
            if self.dataset.terms.id(&blank).is_none() {
                return Ok(blank);
            }
        }
    }

    fn position(&self, term: &TermPattern) -> Result<Position, QueryError> {
        #[allow(unreachable_patterns)]
        match term {
            TermPattern::NamedNode(node) => Ok(Position::Term(self.id(&node.clone().into())?)),
            TermPattern::Literal(literal) => Ok(Position::Term(self.id(&literal.clone().into())?)),
            TermPattern::Variable(v) => Ok(Position::Slot(self.slot(v.as_str())?)),
            TermPattern::BlankNode(b) => Ok(Position::Slot(self.slot(&b.to_string())?)),
            _ => Err(QueryError::Unsupported("RDF 1.2 triple terms".to_string())),
        }
    }

    fn name_position(&self, name: &NamedNodePattern) -> Result<Position, QueryError> {
        match name {
            NamedNodePattern::NamedNode(node) => Ok(Position::Term(self.id(&node.clone().into())?)),
            NamedNodePattern::Variable(v) => Ok(Position::Slot(self.slot(v.as_str())?)),
        }
    }

    pub(super) fn pattern(&self, pattern: &GraphPattern, graph: &Graph, outer: &Row) -> Rows {
        self.step()?;
        match pattern {
            GraphPattern::Bgp { patterns } => self.basic(patterns, graph, outer),
            GraphPattern::Path {
                subject,
                path,
                object,
            } => self.path_pattern(subject, path, object, graph, outer),
            GraphPattern::Join { left, right } => {
                let left = self.pattern(left, graph, outer)?;
                if left.is_empty() {
                    return Ok(left);
                }
                let right = self.pattern(right, graph, outer)?;
                self.join(&left, &right)
            }
            GraphPattern::LeftJoin {
                left,
                right,
                expression,
            } => {
                let left = self.pattern(left, graph, outer)?;
                if left.is_empty() {
                    return Ok(left);
                }
                let right = self.pattern(right, graph, outer)?;
                self.left_join(left, &right, expression.as_ref(), graph)
            }
            GraphPattern::Filter { expr, inner } => {
                let mut rows = Vec::new();
                for row in self.pattern(inner, graph, outer)? {
                    if self.holds(expr, &row, graph)? {
                        self.push(&mut rows, row)?;
                    }
                }
                Ok(rows)
            }
            GraphPattern::Union { left, right } => {
                let mut rows = self.pattern(left, graph, outer)?;
                for row in self.pattern(right, graph, outer)? {
                    self.push(&mut rows, row)?;
                }
                Ok(rows)
            }
            GraphPattern::Minus { left, right } => {
                let left = self.pattern(left, graph, outer)?;
                let right = self.pattern(right, graph, outer)?;
                self.minus(left, &right, outer)
            }
            GraphPattern::Graph { name, inner } => self.graph(name, inner, outer),
            GraphPattern::Service { .. } => Err(QueryError::Unsupported(
                "SERVICE: this engine opens no connections".to_string(),
            )),
            GraphPattern::Extend {
                inner,
                variable,
                expression,
            } => self.extend(inner, variable.as_str(), expression, graph, outer),
            GraphPattern::Values {
                variables,
                bindings,
            } => self.values(variables, bindings, outer),
            GraphPattern::OrderBy { inner, expression } => {
                let rows = self.pattern(inner, graph, outer)?;
                self.order(rows, expression, graph)
            }
            GraphPattern::Project { inner, variables } => {
                self.project(inner, variables, graph, outer)
            }
            GraphPattern::Distinct { inner } => {
                let mut seen = HashSet::new();
                let mut rows = self.pattern(inner, graph, outer)?;
                rows.retain(|row| seen.insert(row.clone()));
                Ok(rows)
            }
            GraphPattern::Reduced { inner } => self.pattern(inner, graph, outer),
            GraphPattern::Slice {
                inner,
                start,
                length,
            } => {
                let rows = self.pattern(inner, graph, outer)?;
                Ok(rows
                    .into_iter()
                    .skip(*start)
                    .take(length.unwrap_or(usize::MAX))
                    .collect())
            }
            GraphPattern::Group {
                inner,
                variables,
                aggregates,
            } => self.group(inner, variables, aggregates, graph, outer),
        }
    }

    #[inline(never)]
    fn basic(&self, patterns: &[TriplePattern], graph: &Graph, outer: &Row) -> Rows {
        let mut pending = Vec::with_capacity(patterns.len());
        for triple in patterns {
            pending.push([
                self.position(&triple.subject)?,
                self.name_position(&triple.predicate)?,
                self.position(&triple.object)?,
            ]);
        }
        let mut known: HashSet<usize> = (0..outer.len())
            .filter(|slot| outer[*slot] != UNBOUND)
            .collect();
        let mut rows = vec![outer.clone()];
        while !pending.is_empty() && !rows.is_empty() {
            // Next the pattern with the most fixed positions, the subject
            // and object counting more than the predicate.
            let fixed = |positions: &[Position; 3]| -> usize {
                positions
                    .iter()
                    .zip([4, 1, 3])
                    .filter(|(position, _)| match position {
                        Position::Term(_) => true,
                        Position::Slot(slot) => known.contains(slot),
                    })
                    .map(|(_, weight)| weight)
                    .sum()
            };
            let best = (0..pending.len())
                .rev()
                .max_by_key(|i| fixed(&pending[*i]))
                .unwrap_or(0);
            let positions = pending.remove(best);
            let mut next = Vec::new();
            for row in &rows {
                let [s, p, o] = positions.map(|position| position.value(row));
                self.step()?;
                for statement in graph.matching(s, p, o) {
                    self.step()?;
                    let mut extended = row.clone();
                    if positions
                        .iter()
                        .zip(statement)
                        .all(|(position, id)| position.bind(&mut extended, id))
                    {
                        self.push(&mut next, extended)?;
                    }
                }
            }
            for position in positions {
                if let Position::Slot(slot) = position {
                    known.insert(slot);
                }
            }
            rows = next;
        }
        Ok(rows)
    }

    #[inline(never)]
    fn path_pattern(
        &self,
        subject: &TermPattern,
        path: &PropertyPathExpression,
        object: &TermPattern,
        graph: &Graph,
        outer: &Row,
    ) -> Rows {
        let (subject, object) = (self.position(subject)?, self.position(object)?);
        let mut rows = Vec::new();
        for (from, to) in self.path(subject.value(outer), path, object.value(outer), graph)? {
            let mut row = outer.clone();
            if subject.bind(&mut row, from) && object.bind(&mut row, to) {
                self.push(&mut rows, row)?;
            }
        }
        Ok(rows)
    }

    /// The pairs a path connects, with the ends given fixed.
    fn path(
        &self,
        from: Option<Id>,
        path: &PropertyPathExpression,
        to: Option<Id>,
        graph: &Graph,
    ) -> Result<Vec<(Id, Id)>, QueryError> {
        self.step()?;
        let mut pairs = Vec::new();
        match path {
            PropertyPathExpression::NamedNode(node) => {
                let predicate = self.id(&node.clone().into())?;
                for [s, _, o] in graph.matching(from, Some(predicate), to) {
                    self.step()?;
                    pairs.push((s, o));
                }
            }
            PropertyPathExpression::NegatedPropertySet(names) => {
                let mut excluded = HashSet::new();
                for name in names {
                    excluded.insert(self.id(&name.clone().into())?);
                }
                for [s, p, o] in graph.matching(from, None, to) {
                    self.step()?;
                    if !excluded.contains(&p) {
                        pairs.push((s, o));
                    }
                }
            }
            PropertyPathExpression::Reverse(inner) => {
                let reversed = self.path(to, inner, from, graph)?;
                pairs.extend(reversed.into_iter().map(|(s, o)| (o, s)));
            }
            PropertyPathExpression::Alternative(a, b) => {
                pairs = self.path(from, a, to, graph)?;
                pairs.extend(self.path(from, b, to, graph)?);
            }
            PropertyPathExpression::Sequence(a, b) => {
                if from.is_none() && to.is_some() {
                    for (middle, end) in self.path(None, b, to, graph)? {
                        for (start, _) in self.path(None, a, Some(middle), graph)? {
                            self.grow(&mut pairs, (start, end))?;
                        }
                    }
                } else {
                    for (start, middle) in self.path(from, a, None, graph)? {
                        for (_, end) in self.path(Some(middle), b, to, graph)? {
                            self.grow(&mut pairs, (start, end))?;
                        }
                    }
                }
            }
            PropertyPathExpression::ZeroOrOne(inner) => {
                let mut seen: BTreeSet<(Id, Id)> =
                    self.path(from, inner, to, graph)?.into_iter().collect();
                seen.extend(self.zero_length(from, to, graph));
                pairs.extend(seen);
            }
            PropertyPathExpression::ZeroOrMore(inner) => {
                pairs = self.closure(from, inner, to, graph, true)?;
            }
            PropertyPathExpression::OneOrMore(inner) => {
                pairs = self.closure(from, inner, to, graph, false)?;
            }
        }
        Ok(pairs)
    }

    fn grow(&self, pairs: &mut Vec<(Id, Id)>, pair: (Id, Id)) -> Result<(), QueryError> {
        self.step()?;
        if pairs.len() >= self.options.limits.max_solutions {
            return Err(QueryError::Limit("too many path solutions".to_string()));
        }
        pairs.push(pair);
        Ok(())
    }

    /// Every term is connected to itself by a path of length zero.
    fn zero_length(&self, from: Option<Id>, to: Option<Id>, graph: &Graph) -> Vec<(Id, Id)> {
        match (from, to) {
            (Some(from), Some(to)) if from != to => Vec::new(),
            (Some(id), _) | (None, Some(id)) => vec![(id, id)],
            (None, None) => graph.nodes().into_iter().map(|id| (id, id)).collect(),
        }
    }

    fn closure(
        &self,
        from: Option<Id>,
        path: &PropertyPathExpression,
        to: Option<Id>,
        graph: &Graph,
        zero: bool,
    ) -> Result<Vec<(Id, Id)>, QueryError> {
        let backwards = from.is_none() && to.is_some();
        let starts: Vec<Id> = match (from, to) {
            (Some(id), _) | (None, Some(id)) => vec![id],
            (None, None) => graph.nodes().into_iter().collect(),
        };
        let mut pairs = Vec::new();
        for start in starts {
            let mut reached = BTreeSet::new();
            if zero {
                reached.insert(start);
            }
            let mut pending = VecDeque::from([start]);
            while let Some(node) = pending.pop_front() {
                let next: Vec<Id> = if backwards {
                    let found = self.path(None, path, Some(node), graph)?;
                    found.into_iter().map(|(s, _)| s).collect()
                } else {
                    let found = self.path(Some(node), path, None, graph)?;
                    found.into_iter().map(|(_, o)| o).collect()
                };
                for id in next {
                    self.step()?;
                    if reached.insert(id) {
                        pending.push_back(id);
                    }
                }
            }
            for end in reached {
                if backwards {
                    self.grow(&mut pairs, (end, start))?;
                } else if to.is_none_or(|to| to == end) {
                    self.grow(&mut pairs, (start, end))?;
                }
            }
        }
        Ok(pairs)
    }

    fn join(&self, left: &[Row], right: &[Row]) -> Rows {
        let index = HashIndex::new(left, right);
        let mut rows = Vec::new();
        for row in left {
            for other in index.candidates(row) {
                self.step()?;
                if let Some(row) = joined(row, other) {
                    self.push(&mut rows, row)?;
                }
            }
        }
        Ok(rows)
    }

    #[inline(never)]
    fn left_join(
        &self,
        left: Vec<Row>,
        right: &[Row],
        condition: Option<&Expression>,
        graph: &Graph,
    ) -> Rows {
        let index = HashIndex::new(&left, right);
        let mut rows = Vec::new();
        for row in &left {
            let mut matched = false;
            for other in index.candidates(row) {
                self.step()?;
                let Some(both) = joined(row, other) else {
                    continue;
                };
                if let Some(condition) = condition
                    && !self.holds(condition, &both, graph)?
                {
                    continue;
                }
                matched = true;
                self.push(&mut rows, both)?;
            }
            if !matched {
                self.push(&mut rows, row.clone())?;
            }
        }
        Ok(rows)
    }

    #[inline(never)]
    fn minus(&self, left: Vec<Row>, right: &[Row], outer: &Row) -> Rows {
        let index = HashIndex::new(&left, right);
        let mut rows = Vec::new();
        for row in &left {
            let mut removed = false;
            for other in index.candidates(row) {
                self.step()?;
                // Substituted values are no longer variables.
                let share = (0..row.len()).any(|slot| {
                    outer[slot] == UNBOUND && row[slot] != UNBOUND && other[slot] != UNBOUND
                });
                if share && joined(row, other).is_some() {
                    removed = true;
                    break;
                }
            }
            if !removed {
                self.push(&mut rows, row.clone())?;
            }
        }
        Ok(rows)
    }

    #[inline(never)]
    fn graph(&self, name: &NamedNodePattern, inner: &GraphPattern, outer: &Row) -> Rows {
        let position = self.name_position(name)?;
        let wanted = position.value(outer);
        let mut rows = Vec::new();
        for (id, graph) in &self.named {
            if wanted.is_some_and(|wanted| wanted != *id) {
                continue;
            }
            for mut row in self.pattern(inner, graph, outer)? {
                if position.bind(&mut row, *id) {
                    self.push(&mut rows, row)?;
                }
            }
        }
        Ok(rows)
    }

    #[inline(never)]
    fn extend(
        &self,
        inner: &GraphPattern,
        variable: &str,
        expression: &Expression,
        graph: &Graph,
        outer: &Row,
    ) -> Rows {
        let position = Position::Slot(self.slot(variable)?);
        let mut rows = Vec::new();
        for mut row in self.pattern(inner, graph, outer)? {
            let keep = match self.number(expression, &row, graph)? {
                Some(id) => position.bind(&mut row, id),
                None => true,
            };
            if keep {
                self.push(&mut rows, row)?;
            }
        }
        Ok(rows)
    }

    #[inline(never)]
    fn values(
        &self,
        variables: &[oxixml_sparql_syntax::term::Variable],
        bindings: &[Vec<Option<GroundTerm>>],
        outer: &Row,
    ) -> Rows {
        let mut rows = Vec::new();
        for binding in bindings {
            let mut row = outer.clone();
            let mut fits = true;
            for (variable, value) in variables.iter().zip(binding) {
                #[allow(unreachable_patterns)]
                let term: Term = match value {
                    None => continue,
                    Some(GroundTerm::NamedNode(node)) => node.clone().into(),
                    Some(GroundTerm::Literal(literal)) => literal.clone().into(),
                    Some(_) => {
                        return Err(QueryError::Unsupported("RDF 1.2 triple terms".to_string()));
                    }
                };
                let position = Position::Slot(self.slot(variable.as_str())?);
                fits &= position.bind(&mut row, self.id(&term)?);
            }
            if fits {
                self.push(&mut rows, row)?;
            }
        }
        Ok(rows)
    }

    #[inline(never)]
    fn order(&self, rows: Vec<Row>, by: &[OrderExpression], graph: &Graph) -> Rows {
        let mut keyed = Vec::with_capacity(rows.len());
        for row in rows {
            let mut keys = Vec::with_capacity(by.len());
            for order in by {
                let (OrderExpression::Asc(e) | OrderExpression::Desc(e)) = order;
                keys.push(self.number(e, &row, graph)?.unwrap_or(UNBOUND));
            }
            keyed.push((keys, row));
        }
        let extra = self.extra.borrow();
        keyed.sort_by(|(a, _), (b, _)| {
            by.iter()
                .zip(a.iter().zip(b))
                .map(|(order, (a, b))| {
                    let ordering = total_order(self.find(&extra, *a), self.find(&extra, *b));
                    match order {
                        OrderExpression::Asc(_) => ordering,
                        OrderExpression::Desc(_) => ordering.reverse(),
                    }
                })
                .find(|ordering| ordering.is_ne())
                .unwrap_or(Ordering::Equal)
        });
        Ok(keyed.into_iter().map(|(_, row)| row).collect())
    }

    /// Only the variables a sub-query projects are those of the pattern
    /// around it, so only they carry over in both directions.
    #[inline(never)]
    fn project(
        &self,
        inner: &GraphPattern,
        variables: &[oxixml_sparql_syntax::term::Variable],
        graph: &Graph,
        outer: &Row,
    ) -> Rows {
        let mut visible = vec![UNBOUND; outer.len()].into_boxed_slice();
        let mut kept = Vec::with_capacity(variables.len());
        for variable in variables {
            let slot = self.slot(variable.as_str())?;
            visible[slot] = outer[slot];
            kept.push(slot);
        }
        let mut rows = self.pattern(inner, graph, &visible)?;
        for row in &mut rows {
            let mut projected = outer.clone();
            for slot in &kept {
                projected[*slot] = row[*slot];
            }
            *row = projected;
        }
        Ok(rows)
    }

    #[inline(never)]
    fn group(
        &self,
        inner: &GraphPattern,
        variables: &[oxixml_sparql_syntax::term::Variable],
        aggregates: &[(oxixml_sparql_syntax::term::Variable, AggregateExpression)],
        graph: &Graph,
        outer: &Row,
    ) -> Rows {
        let mut keys = Vec::with_capacity(variables.len());
        for variable in variables {
            keys.push(self.slot(variable.as_str())?);
        }
        let mut order: Vec<Vec<Id>> = Vec::new();
        let mut members: HashMap<Vec<Id>, Vec<Row>> = HashMap::new();
        if variables.is_empty() {
            order.push(Vec::new());
            members.insert(Vec::new(), Vec::new());
        }
        for row in self.pattern(inner, graph, outer)? {
            let key = HashIndex::key(&keys, &row);
            members
                .entry(key.clone())
                .or_insert_with(|| {
                    order.push(key);
                    Vec::new()
                })
                .push(row);
        }
        let mut rows = Vec::new();
        for key in order {
            let group = members.remove(&key).unwrap_or_default();
            let mut row = outer.clone();
            let mut fits = true;
            for (slot, id) in keys.iter().zip(key) {
                if id != UNBOUND {
                    fits &= Position::Slot(*slot).bind(&mut row, id);
                }
            }
            for (variable, aggregate) in aggregates {
                if let Some(term) = self.aggregate(aggregate, &group, graph)? {
                    let position = Position::Slot(self.slot(variable.as_str())?);
                    fits &= position.bind(&mut row, self.id(&term)?);
                }
            }
            if fits {
                self.push(&mut rows, row)?;
            }
        }
        Ok(rows)
    }

    /// The value of an aggregate; `None` when it is an error.
    fn aggregate(
        &self,
        aggregate: &AggregateExpression,
        rows: &[Row],
        graph: &Graph,
    ) -> Result<Option<Term>, QueryError> {
        let (name, expression, distinct, options) = match aggregate {
            AggregateExpression::CountSolutions { distinct } => {
                let n = if *distinct {
                    rows.iter().collect::<HashSet<_>>().len()
                } else {
                    rows.len()
                };
                return Ok(Fold::Count(n).finish());
            }
            AggregateExpression::FunctionCall {
                name,
                expr,
                distinct,
                scalarvals,
            } => (name, expr, *distinct, scalarvals),
        };
        let local = name
            .as_str()
            .strip_prefix("http://www.w3.org/ns/sparql#")
            .unwrap_or(name.as_str());
        let mut fold = match local {
            "agg-count" => Fold::Count(0),
            "agg-sample" => Fold::Sample(None),
            "agg-min" => Fold::Least(None),
            "agg-max" => Fold::Greatest(None),
            "agg-sum" => Fold::Sum(Number::Integer(oxixml_xsd::Integer::from(0))),
            "agg-avg" => Fold::Average(Number::Integer(oxixml_xsd::Integer::from(0)), 0),
            "agg-group-concat" => Fold::Concat {
                text: None,
                separator: options
                    .iter()
                    .find(|(key, _)| key.as_str() == "separator")
                    .map_or(" ", |(_, value)| value.as_str()),
            },
            _ => {
                return Err(QueryError::Unsupported(format!("the aggregate {name}")));
            }
        };
        // Values are folded one after the other and not collected.
        let mut seen = HashSet::new();
        let mut held = 0;
        let mut value = Some(());
        for row in rows {
            self.step()?;
            let folded = self.budget.expression(|| -> Result<Option<()>, NoValue> {
                let term = if distinct {
                    let Some(id) = self.number(expression, row, graph)? else {
                        return Err(NoValue::Error);
                    };
                    if !seen.insert(id) {
                        return Ok(Some(()));
                    }
                    self.value(id)?.ok_or(NoValue::Error)?
                } else {
                    self.expression(expression, row, graph)?
                };
                Ok(fold.add(term, &self.budget, &mut held)?)
            });
            match folded {
                Ok(Some(())) => {}
                // COUNT and SAMPLE pass over errors, the others do not.
                Err(NoValue::Error) if matches!(fold, Fold::Count(_) | Fold::Sample(_)) => {}
                Ok(None) | Err(NoValue::Error) => {
                    value = None;
                    break;
                }
                Err(NoValue::Fatal(e)) => return Err(e),
            }
        }
        self.budget.release(held);
        Ok(value.and_then(|()| fold.finish()))
    }

    /// Whether a filter holds: an error counts as no.
    fn holds(&self, expression: &Expression, row: &Row, graph: &Graph) -> Result<bool, QueryError> {
        self.step()?;
        let truth = self
            .budget
            .expression(|| self.truth(expression, row, graph));
        match truth {
            Ok(holds) => Ok(holds),
            Err(NoValue::Error) => Ok(false),
            Err(NoValue::Fatal(e)) => Err(e),
        }
    }

    fn solutions(&self, pattern: &GraphPattern, rows: &[Row]) -> Result<QueryResults, QueryError> {
        let variables = projected(pattern);
        let mut slots = Vec::with_capacity(variables.len());
        for variable in &variables {
            slots.push(self.slot(variable)?);
        }
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let extra = self.extra.borrow();
            let mut values = Vec::with_capacity(slots.len());
            for slot in &slots {
                let term = self.find(&extra, row[*slot]);
                self.budget.answer(term.map_or(0, length))?;
                values.push(term.map(to_value).transpose()?);
            }
            out.push(values);
        }
        Ok(QueryResults::Solutions(Solutions {
            variables,
            rows: out,
        }))
    }

    /// Allows for a statement of the answer.
    fn answer_triple(&self, triple: &Triple) -> Result<(), QueryError> {
        let subject = match &triple.subject {
            NamedOrBlankNode::NamedNode(node) => node.as_str().len(),
            NamedOrBlankNode::BlankNode(blank) => blank.as_str().len(),
        };
        self.budget
            .answer(subject + triple.predicate.as_str().len() + length(&triple.object))
    }

    fn construct(
        &self,
        template: &[TriplePattern],
        rows: &[Row],
    ) -> Result<QueryResults, QueryError> {
        let mut seen = HashSet::new();
        let mut triples = Vec::new();
        for row in rows {
            let mut blanks: HashMap<String, Term> = HashMap::new();
            for pattern in template {
                self.step()?;
                let mut resolve = |term: &TermPattern| -> Result<Option<Term>, QueryError> {
                    if let TermPattern::BlankNode(blank) = term {
                        // One new node for each solution.
                        if let Some(known) = blanks.get(blank.as_str()) {
                            return Ok(Some(known.clone()));
                        }
                        let fresh = self.fresh_blank()?;
                        blanks.insert(blank.as_str().to_string(), fresh.clone());
                        return Ok(Some(fresh));
                    }
                    match self.position(term)?.value(row) {
                        Some(id) => self.answer(id),
                        None => Ok(None),
                    }
                };
                let subject = resolve(&pattern.subject)?;
                let object = resolve(&pattern.object)?;
                let predicate = match self.name_position(&pattern.predicate)?.value(row) {
                    Some(id) => self.answer(id)?,
                    None => None,
                };
                // A statement that is incomplete or no RDF is left out.
                let subject: NamedOrBlankNode = match subject {
                    Some(Term::NamedNode(node)) => node.into(),
                    Some(Term::BlankNode(blank)) => blank.into(),
                    _ => continue,
                };
                let (Some(Term::NamedNode(predicate)), Some(object)) = (predicate, object) else {
                    continue;
                };
                let triple = Triple::new(subject, predicate, object);
                if !seen.contains(&triple) {
                    self.answer_triple(&triple)?;
                    triples.push(to_triple(&triple)?);
                    seen.insert(triple);
                }
            }
        }
        Ok(QueryResults::Graph(triples))
    }

    fn describe(
        &self,
        pattern: &GraphPattern,
        graph: &Graph,
        rows: &[Row],
    ) -> Result<QueryResults, QueryError> {
        let mut slots = Vec::new();
        for variable in projected(pattern) {
            slots.push(self.slot(&variable)?);
        }
        let mut described = HashSet::new();
        let mut pending: VecDeque<Id> = VecDeque::new();
        for row in rows {
            pending.extend(slots.iter().map(|slot| row[*slot]));
        }
        let mut triples = Vec::new();
        while let Some(id) = pending.pop_front() {
            if !described.insert(id) {
                continue;
            }
            for statement in graph.matching(Some(id), None, None) {
                self.step()?;
                let [s, p, o] = statement.map(|id| self.answer(id));
                let (Some(subject), Some(Term::NamedNode(predicate)), Some(object)) = (s?, p?, o?)
                else {
                    continue;
                };
                let subject: NamedOrBlankNode = match subject {
                    Term::NamedNode(node) => node.into(),
                    Term::BlankNode(blank) => blank.into(),
                    _ => continue,
                };
                if matches!(object, Term::BlankNode(_)) {
                    pending.push_back(statement[2]);
                }
                let triple = Triple::new(subject, predicate, object);
                self.answer_triple(&triple)?;
                triples.push(to_triple(&triple)?);
            }
        }
        Ok(QueryResults::Graph(triples))
    }
}

/// An aggregate over the values so far.
enum Fold<'o> {
    Count(usize),
    Sample(Option<Term>),
    Least(Option<Term>),
    Greatest(Option<Term>),
    Sum(Number),
    Average(Number, i64),
    Concat {
        text: Option<String>,
        separator: &'o str,
    },
}

impl Fold<'_> {
    /// Adds a value; `None` when there is no aggregate of such values. The
    /// text that is held from one value to the next is added to `held`.
    fn add(
        &mut self,
        value: Term,
        budget: &Budget<'_>,
        held: &mut usize,
    ) -> Result<Option<()>, QueryError> {
        let mut hold = |best: &mut Option<Term>| -> Result<(), QueryError> {
            let before = best.as_ref().map_or(0, length);
            budget.keep(length(&value))?;
            budget.release(before);
            *held = *held + length(&value) - before;
            *best = Some(value.clone());
            Ok(())
        };
        match self {
            Self::Count(n) => *n += 1,
            Self::Sample(sample) => {
                if sample.is_none() {
                    hold(sample)?;
                }
            }
            Self::Least(best) => {
                if best.is_none() || total_order(Some(&value), best.as_ref()).is_lt() {
                    hold(best)?;
                }
            }
            Self::Greatest(best) => {
                if best.is_none() || total_order(Some(&value), best.as_ref()).is_ge() {
                    hold(best)?;
                }
            }
            Self::Sum(sum) => {
                let added = Number::of_term(&value)
                    .and_then(|value| sum.arithmetic(Arithmetic::Add, value));
                let Some(added) = added else {
                    return Ok(None);
                };
                *sum = added;
            }
            Self::Average(sum, n) => {
                let added = Number::of_term(&value)
                    .and_then(|value| sum.arithmetic(Arithmetic::Add, value));
                let Some(added) = added else {
                    return Ok(None);
                };
                *sum = added;
                *n += 1;
            }
            Self::Concat { text, separator } => {
                let part = match &value {
                    Term::Literal(literal) => literal.value(),
                    Term::NamedNode(node) => node.as_str(),
                    _ => return Ok(None),
                };
                let between = if text.is_some() { *separator } else { "" };
                let more = part.len() + between.len();
                budget.keep(more)?;
                *held += more;
                let text = text.get_or_insert_default();
                text.push_str(between);
                text.push_str(part);
            }
        }
        Ok(Some(()))
    }

    fn finish(self) -> Option<Term> {
        let count = |n: String| Some(Literal::new_typed_literal(n, xsd::INTEGER).into());
        match self {
            Self::Count(n) => count(n.to_string()),
            Self::Sample(value) | Self::Least(value) | Self::Greatest(value) => value,
            Self::Sum(sum) => Some(sum.to_term()),
            Self::Average(_, 0) => count("0".to_string()),
            Self::Average(sum, n) => {
                let n = Number::Integer(oxixml_xsd::Integer::from(n));
                Some(sum.arithmetic(Arithmetic::Divide, n)?.to_term())
            }
            Self::Concat { text, .. } => {
                Some(Literal::new_simple_literal(text.unwrap_or_default()).into())
            }
        }
    }
}

/// The variables of the outermost projection.
fn projected(pattern: &GraphPattern) -> Vec<String> {
    let mut pattern = pattern;
    loop {
        match pattern {
            GraphPattern::Project { variables, .. } => {
                return variables.iter().map(|v| v.as_str().to_string()).collect();
            }
            GraphPattern::Distinct { inner }
            | GraphPattern::Reduced { inner }
            | GraphPattern::Slice { inner, .. }
            | GraphPattern::OrderBy { inner, .. } => pattern = inner,
            _ => return Vec::new(),
        }
    }
}
