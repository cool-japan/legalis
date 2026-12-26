//! SPARQL queries over the latest part of a stream of statements.
//!
//! A [`StreamingSparqlProcessor`] keeps the statements of one window of time
//! and answers its queries over them with the engine of [`crate::query`]:
//! joins, filters, aggregates and all else that engine has. A [`StreamJoin`]
//! pairs the elements of two streams.
//!
//! # Windows
//!
//! Windows follow the timestamps of the elements; the clock of the machine is
//! not read. The windows of a stream do not overlap, except sliding ones:
//!
//! | window | its elements |
//! |---|---|
//! | sliding | those at most `seconds` older than the latest one |
//! | tumbling | those between two multiples of `seconds`, counted from 1970-01-01T00:00:00Z; the end is not included |
//! | session | those that follow one another with at most `gap_seconds` between them |
//!
//! Elements may arrive out of order as long as their window is open. One
//! that belongs to a window that is over is *late*: it is left out and
//! counted ([`StreamingSparqlProcessor::late_elements`]).
//!
//! ```
//! use legalis_lod::streaming_sparql::{StreamElement, StreamingSparqlProcessor, TimeWindow};
//! use legalis_lod::{RdfValue, Triple};
//!
//! let mut stream = StreamingSparqlProcessor::new(TimeWindow::tumbling(60));
//! stream.add_query("SELECT ?act (COUNT(?old) AS ?n) { ?act eli:amends ?old } GROUP BY ?act")?;
//! let time = chrono::DateTime::from_timestamp(1_767_225_600, 0).unwrap_or_default();
//! let amends = Triple {
//!     subject: "https://example.org/act/2".into(),
//!     predicate: "eli:amends".into(),
//!     object: RdfValue::Uri("https://example.org/act/1".into()),
//! };
//! let results = stream.process(StreamElement::with_timestamp(amends, time))?;
//! assert_eq!(results[0].bindings["n"], "1");
//! # Ok::<(), legalis_lod::LodError>(())
//! ```

mod join;
#[cfg(test)]
mod tests;
mod window;

pub use join::StreamJoin;
pub use window::Window;

use crate::query::{self, Dataset, QueryLimits, QueryOptions, QueryResults};
use crate::rdf_io::PrefixMap;
use crate::{LodError, LodResult, Namespaces, RdfValue, Triple};
use oxixml_model::Triple as Statement;
use oxixml_sparql_syntax::Query;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use window::{Place, Timeline, instant};

/// Time window for stream processing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimeWindow {
    /// Sliding window in seconds
    Sliding { seconds: u64 },
    /// Tumbling window in seconds
    Tumbling { seconds: u64 },
    /// Session window with gap in seconds
    Session { gap_seconds: u64 },
}

impl TimeWindow {
    /// Creates a sliding window.
    pub fn sliding(seconds: u64) -> Self {
        Self::Sliding { seconds }
    }

    /// Creates a tumbling window.
    pub fn tumbling(seconds: u64) -> Self {
        Self::Tumbling { seconds }
    }

    /// Creates a session window.
    pub fn session(gap_seconds: u64) -> Self {
        Self::Session { gap_seconds }
    }

    /// Returns the window size in seconds.
    pub fn size(&self) -> u64 {
        match self {
            Self::Sliding { seconds } | Self::Tumbling { seconds } => *seconds,
            Self::Session { gap_seconds } => *gap_seconds,
        }
    }
}

/// Stream element with timestamp.
#[derive(Debug, Clone)]
pub struct StreamElement {
    /// RDF triple
    pub triple: Triple,
    /// Timestamp
    pub timestamp: chrono::DateTime<chrono::Utc>,
    /// A label of the caller. Windows follow from the timestamp alone.
    pub window_id: Option<String>,
}

impl StreamElement {
    /// Creates a new stream element.
    pub fn new(triple: Triple) -> Self {
        Self {
            triple,
            timestamp: chrono::Utc::now(),
            window_id: None,
        }
    }

    /// Creates a stream element with a specific timestamp.
    pub fn with_timestamp(triple: Triple, timestamp: chrono::DateTime<chrono::Utc>) -> Self {
        Self {
            triple,
            timestamp,
            window_id: None,
        }
    }

    /// Sets the window ID.
    pub fn with_window_id(mut self, window_id: impl Into<String>) -> Self {
        self.window_id = Some(window_id.into());
        self
    }
}

/// One query over a window.
struct StreamQuery {
    text: String,
    parsed: LodResult<Query>,
}

/// The query that is answered when none was added.
const EVERY_STATEMENT: &str =
    "SELECT ?subject ?predicate ?object WHERE { ?subject ?predicate ?object }";

/// Reads a query, a predicate or a graph pattern, see
/// [`StreamingSparqlProcessor::add_query`].
fn read_query(text: &str, prefixes: &PrefixMap) -> LodResult<Query> {
    let mut options = QueryOptions::new();
    for (name, iri) in prefixes.iter() {
        options = options.with_prefix(name, iri);
    }
    let text = text.trim();
    if text.is_empty() {
        return Err(LodError::SerializationError("an empty query".to_string()));
    }
    let word: String = text
        .chars()
        .take_while(char::is_ascii_alphabetic)
        .collect::<String>()
        .to_ascii_uppercase();
    let is_query = matches!(
        word.as_str(),
        "SELECT" | "ASK" | "CONSTRUCT" | "DESCRIBE" | "PREFIX" | "BASE"
    ) && !text[word.len()..].starts_with(':');
    if is_query || text.starts_with('#') {
        return Ok(query::parse(text, &options)?);
    }
    if !text.contains(char::is_whitespace) && !text.starts_with(['?', '$', '{']) {
        let name = text
            .strip_prefix('<')
            .and_then(|rest| rest.strip_suffix('>'))
            .unwrap_or(text);
        let predicate = prefixes.expand_absolute(name)?;
        let query = format!(
            "SELECT ?subject ?predicate ?object WHERE {{ \
             VALUES ?predicate {{ {predicate} }} ?subject ?predicate ?object }}"
        );
        return Ok(query::parse(&query, &options)?);
    }
    let query = format!("SELECT * WHERE {{\n{text}\n}}");
    Ok(query::parse(&query, &options)?)
}

/// What a window contains.
#[derive(Default)]
struct Content {
    /// In the order of time.
    elements: VecDeque<(i128, Statement)>,
    /// How many elements state a statement.
    counts: HashMap<Statement, usize>,
    dataset: Dataset,
}

impl Content {
    fn insert(&mut self, at: i128, statement: Statement) -> LodResult<()> {
        let count = self.counts.entry(statement.clone()).or_insert(0);
        if *count == 0 {
            self.dataset.insert(None, &statement)?;
        }
        *count += 1;
        let after = self.elements.partition_point(|(other, _)| *other <= at);
        self.elements.insert(after, (at, statement));
        Ok(())
    }

    /// Takes out the oldest element.
    fn pop(&mut self) -> Option<i128> {
        let (at, statement) = self.elements.pop_front()?;
        match self.counts.get_mut(&statement) {
            Some(count) if *count > 1 => *count -= 1,
            _ => {
                self.counts.remove(&statement);
                self.dataset.remove(&statement);
            }
        }
        Some(at)
    }

    /// Forgets the terms of removed statements when they are the majority.
    fn compact(&mut self) -> LodResult<()> {
        if self.dataset.terms_known() > 1024 + 6 * self.counts.len() {
            let mut dataset = Dataset::default();
            for statement in self.counts.keys() {
                dataset.insert(None, statement)?;
            }
            self.dataset = dataset;
        }
        Ok(())
    }
}

/// The answer to one query over one window.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct WindowAnswer {
    /// The number of the query, as [`StreamingSparqlProcessor::add_query`]
    /// returned it. Without any query the statements of the window are the
    /// answer to number 0.
    pub query: usize,
    /// The window.
    pub window: Window,
    /// The time the answer is about, which is also what `NOW()` returns: of
    /// the latest element of the window, or the end of a window that is over.
    pub time: chrono::DateTime<chrono::Utc>,
    /// Whether all elements of the window were considered. `false` when some
    /// did not fit in the buffer.
    pub complete: bool,
    /// The answer.
    pub results: QueryResults,
}

/// Answers SPARQL queries over the current window of a stream.
///
/// After every element each query is answered over all of the open window, so
/// the last answer about a tumbling or session window is its final one. With
/// [`Self::report_on_close`] only that one is reported. A window is a set of
/// statements: one that is repeated counts once.
pub struct StreamingSparqlProcessor {
    timeline: Timeline,
    queries: Vec<StreamQuery>,
    namespaces: Namespaces,
    /// Those of `namespaces`, made when they are first needed.
    prefixes: Option<PrefixMap>,
    limits: QueryLimits,
    content: Content,
    max_buffer_size: usize,
    on_close: bool,
    /// Time of the latest element or announcement.
    latest: Option<(i128, chrono::DateTime<chrono::Utc>)>,
    late: u64,
    dropped: u64,
    /// Time of the latest element that did not fit in the buffer.
    dropped_at: Option<i128>,
}

impl StreamingSparqlProcessor {
    /// Creates a new streaming processor.
    pub fn new(window: TimeWindow) -> Self {
        Self {
            timeline: Timeline::new(window),
            queries: Vec::new(),
            namespaces: Namespaces::default(),
            prefixes: None,
            limits: QueryLimits::default(),
            content: Content::default(),
            max_buffer_size: 10000,
            on_close: false,
            latest: None,
            late: 0,
            dropped: 0,
            dropped_at: None,
        }
    }

    fn prefixes(&mut self) -> LodResult<&PrefixMap> {
        let prefixes = match self.prefixes.take() {
            Some(prefixes) => prefixes,
            None => PrefixMap::new(&self.namespaces)?,
        };
        Ok(self.prefixes.insert(prefixes))
    }

    /// Adds a query and returns its number. The text is one of:
    ///
    /// - a SPARQL query of any form;
    /// - a graph pattern such as `?act eli:amends ?old`, answered as `SELECT
    ///   *` would be;
    /// - a single predicate, as an IRI or prefixed name, whose statements are
    ///   answered with the variables `subject`, `predicate` and `object`.
    ///
    /// # Errors
    ///
    /// When the text is none of these.
    pub fn add_query(&mut self, query: impl Into<String>) -> LodResult<usize> {
        let text = query.into();
        let parsed = read_query(&text, self.prefixes()?)?;
        self.queries.push(StreamQuery {
            text,
            parsed: Ok(parsed),
        });
        Ok(self.queries.len() - 1)
    }

    /// Adds a query as [`Self::add_query`] does. One that cannot be read
    /// makes every later element an error.
    pub fn add_pattern(&mut self, pattern: impl Into<String>) {
        let text = pattern.into();
        let parsed = self
            .prefixes()
            .and_then(|prefixes| read_query(&text, prefixes));
        self.queries.push(StreamQuery { text, parsed });
    }

    /// Sets the largest number of elements that are kept. When a window has
    /// more, the oldest are left out of its answers; see
    /// [`WindowAnswer::complete`] and [`Self::dropped_elements`].
    pub fn with_max_buffer_size(mut self, size: usize) -> Self {
        self.max_buffer_size = size;
        self
    }

    /// Sets the base IRI and further prefixes, for elements and queries
    /// alike.
    ///
    /// # Errors
    ///
    /// When a namespace is not valid, a query that was added cannot be read
    /// with these, or there are elements already.
    pub fn with_namespaces(mut self, namespaces: Namespaces) -> LodResult<Self> {
        if self.latest.is_some() {
            return Err(LodError::SerializationError(
                "namespaces have to be set before the first element".to_string(),
            ));
        }
        let prefixes = PrefixMap::new(&namespaces)?;
        for query in &mut self.queries {
            query.parsed = Ok(read_query(&query.text, &prefixes)?);
        }
        self.prefixes = Some(prefixes);
        self.namespaces = namespaces;
        Ok(self)
    }

    /// Sets the bounds of the work one evaluation may cause.
    #[must_use]
    pub fn with_query_limits(mut self, limits: QueryLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Reports only windows that are over, once each. That is noticed with
    /// the first element of the next window, [`Self::advance_to`] or
    /// [`Self::finish`].
    ///
    /// # Errors
    ///
    /// For a sliding window, which is never over.
    pub fn report_on_close(mut self) -> LodResult<Self> {
        if matches!(self.timeline.window(), TimeWindow::Sliding { .. }) {
            return Err(LodError::unsupported(
                "reporting the end of a sliding window, which has none",
            ));
        }
        self.on_close = true;
        Ok(self)
    }

    /// Takes up an element and returns the answers over the open window as
    /// plain texts, one result for each solution. A `CONSTRUCT` or
    /// `DESCRIBE` query gives one with `subject`, `predicate` and `object`
    /// for each statement; an `ASK` query gives one without bindings when
    /// the answer is yes. [`Self::push`] returns typed values, and tells the
    /// answers of several queries apart.
    ///
    /// # Errors
    ///
    /// As [`Self::push`].
    pub fn process(&mut self, element: StreamElement) -> LodResult<Vec<StreamResult>> {
        Ok(self.push(element)?.iter().flat_map(plain).collect())
    }

    /// Takes up an element and returns the answers: over the open window,
    /// one for each query, or with [`Self::report_on_close`] over the window
    /// that is over with this element. A late element gives none.
    ///
    /// # Errors
    ///
    /// When the triple is not valid RDF, a query of [`Self::add_pattern`]
    /// could not be read or the window has no size, the element is not taken
    /// up. When a query exceeds a limit or needs what the engine does not
    /// have, it is, and the answers are lost.
    pub fn push(&mut self, element: StreamElement) -> LodResult<Vec<WindowAnswer>> {
        self.timeline.check()?;
        for query in &self.queries {
            if let Err(error) = &query.parsed {
                return Err(LodError::SerializationError(format!(
                    "the query {:?} cannot be answered: {error}",
                    query.text
                )));
            }
        }
        let statement = self.prefixes()?.to_model(&element.triple)?;
        let at = instant(&element.timestamp);
        let over = match self.timeline.place(at) {
            Place::Late => {
                self.late += 1;
                return Ok(Vec::new());
            }
            Place::Next => self.close(),
            Place::Open => Ok(Vec::new()),
        };
        self.note_time(at, element.timestamp);
        self.timeline.enter(at);
        self.content.insert(at, statement)?;
        self.evict()?;
        while self.content.elements.len() > self.max_buffer_size {
            self.dropped += 1;
            self.dropped_at = self.dropped_at.max(self.content.pop());
        }
        if self.on_close {
            over
        } else {
            self.answers(None)
        }
    }

    /// Tells the stream that it has reached a time although no element came.
    /// Returns the answers about the window that is over by then with
    /// [`Self::report_on_close`], and those over what is left of a sliding
    /// window when elements have gone.
    ///
    /// # Errors
    ///
    /// When a query cannot be answered; the time is reached nevertheless.
    pub fn advance_to(
        &mut self,
        time: chrono::DateTime<chrono::Utc>,
    ) -> LodResult<Vec<WindowAnswer>> {
        self.timeline.check()?;
        let at = instant(&time);
        let over = if self.timeline.is_over(at) {
            self.close()
        } else {
            Ok(Vec::new())
        };
        self.timeline.reach(at);
        self.note_time(at, time);
        if self.evict()? {
            return self.answers(None);
        }
        over
    }

    /// Ends the open window and returns the answers about it with
    /// [`Self::report_on_close`]. Its elements are forgotten.
    ///
    /// # Errors
    ///
    /// When a query cannot be answered; the window is over nevertheless.
    pub fn finish(&mut self) -> LodResult<Vec<WindowAnswer>> {
        self.close()
    }

    fn note_time(&mut self, at: i128, time: chrono::DateTime<chrono::Utc>) {
        if self.latest.is_none_or(|(latest, _)| latest < at) {
            self.latest = Some((at, time));
        }
    }

    /// Ends the open window. The answers are those to report.
    fn close(&mut self) -> LodResult<Vec<WindowAnswer>> {
        let answers = match self.timeline.current() {
            Some(window) if self.on_close => self.answers(Some(window.end)),
            _ => Ok(Vec::new()),
        };
        self.timeline.close();
        self.content = Content::default();
        self.dropped_at = None;
        answers
    }

    /// Takes out what the window no longer contains; whether there was any.
    fn evict(&mut self) -> LodResult<bool> {
        let mut gone = false;
        while let Some((at, _)) = self.content.elements.front()
            && !self.timeline.contains(*at)
        {
            self.content.pop();
            gone = true;
        }
        self.content.compact()?;
        Ok(gone)
    }

    /// Answers every query over the open window.
    fn answers(&self, time: Option<chrono::DateTime<chrono::Utc>>) -> LodResult<Vec<WindowAnswer>> {
        let (Some(window), Some((_, latest))) = (self.timeline.current(), self.latest) else {
            return Ok(Vec::new());
        };
        let time = time.unwrap_or(latest);
        let options = QueryOptions::new()
            .with_limits(self.limits.clone())
            .with_now(time);
        let complete = !self.dropped_at.is_some_and(|at| self.timeline.contains(at));
        let answer = |(query, results): (usize, QueryResults)| WindowAnswer {
            query,
            window: window.clone(),
            time,
            complete,
            results,
        };
        if self.queries.is_empty() {
            let results = self.content.dataset.query_with(EVERY_STATEMENT, &options)?;
            return Ok(vec![answer((0, results))]);
        }
        self.queries
            .iter()
            .enumerate()
            .map(|(number, query)| {
                let parsed = query
                    .parsed
                    .as_ref()
                    .map_err(|e| LodError::SerializationError(e.to_string()))?;
                Ok(answer((
                    number,
                    self.content.dataset.run(parsed, &options)?,
                )))
            })
            .collect()
    }

    /// Returns the current buffer size.
    pub fn buffer_size(&self) -> usize {
        self.content.elements.len()
    }

    /// How many elements were left out because their window was over.
    #[must_use]
    pub fn late_elements(&self) -> u64 {
        self.late
    }

    /// How many elements were left out because the buffer was full.
    #[must_use]
    pub fn dropped_elements(&self) -> u64 {
        self.dropped
    }

    /// The open window; `None` when there is none.
    #[must_use]
    pub fn current_window(&self) -> Option<Window> {
        self.timeline.current()
    }
}

/// The text of a value: an IRI, `_:label` or the text of a literal.
fn text(value: &RdfValue) -> String {
    match value {
        RdfValue::Uri(text) | RdfValue::Literal(text, _) | RdfValue::TypedLiteral(text, _) => {
            text.clone()
        }
        RdfValue::BlankNode(label) => format!("_:{label}"),
    }
}

fn plain(answer: &WindowAnswer) -> Vec<StreamResult> {
    let bindings: Vec<HashMap<String, String>> = match &answer.results {
        QueryResults::Solutions(solutions) => solutions
            .rows
            .iter()
            .map(|row| {
                let values = solutions.variables.iter().zip(row);
                values
                    .filter_map(|(name, value)| Some((name.clone(), text(value.as_ref()?))))
                    .collect()
            })
            .collect(),
        QueryResults::Boolean(true) => vec![HashMap::new()],
        QueryResults::Boolean(false) => Vec::new(),
        QueryResults::Graph(triples) => triples
            .iter()
            .map(|t| {
                HashMap::from([
                    ("subject".to_string(), t.subject.clone()),
                    ("predicate".to_string(), t.predicate.clone()),
                    ("object".to_string(), text(&t.object)),
                ])
            })
            .collect(),
    };
    bindings
        .into_iter()
        .map(|bindings| StreamResult {
            bindings,
            timestamp: answer.time,
            window_id: Some(answer.window.id.clone()),
        })
        .collect()
}

/// Result from streaming query evaluation.
#[derive(Debug, Clone)]
pub struct StreamResult {
    /// Variable bindings
    pub bindings: HashMap<String, String>,
    /// Result timestamp
    pub timestamp: chrono::DateTime<chrono::Utc>,
    /// The window, as [`Window::id`] names it
    pub window_id: Option<String>,
}

/// Stream aggregator for computing aggregates over streams.
pub struct StreamAggregator {
    /// Aggregation function
    function: AggregateFunction,
    /// Current aggregated value
    value: f64,
    /// Count of processed elements
    count: usize,
}

impl StreamAggregator {
    /// Creates a new stream aggregator.
    pub fn new(function: AggregateFunction) -> Self {
        Self {
            function,
            value: 0.0,
            count: 0,
        }
    }

    /// Processes a new value.
    pub fn process(&mut self, value: f64) {
        match self.function {
            AggregateFunction::Sum => {
                self.value += value;
                self.count += 1;
            }
            AggregateFunction::Count => self.count += 1,
            AggregateFunction::Average => {
                self.value = (self.value * self.count as f64 + value) / (self.count + 1) as f64;
                self.count += 1;
            }
            AggregateFunction::Min => {
                if self.count == 0 || value < self.value {
                    self.value = value;
                }
                self.count += 1;
            }
            AggregateFunction::Max => {
                if self.count == 0 || value > self.value {
                    self.value = value;
                }
                self.count += 1;
            }
        }
    }

    /// Returns the current aggregate value; `None` for the average, minimum
    /// and maximum of nothing.
    #[must_use]
    pub fn value(&self) -> Option<f64> {
        let of_nothing = matches!(
            self.function,
            AggregateFunction::Sum | AggregateFunction::Count
        );
        (self.count > 0 || of_nothing).then(|| self.get_value())
    }

    /// Returns the current aggregate value. It is 0 before the first value,
    /// also where that is no answer; see [`Self::value`].
    pub fn get_value(&self) -> f64 {
        match self.function {
            AggregateFunction::Count => self.count as f64,
            _ => self.value,
        }
    }

    /// Resets the aggregator.
    pub fn reset(&mut self) {
        self.value = 0.0;
        self.count = 0;
    }
}

/// Aggregate function for stream processing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggregateFunction {
    Sum,
    Count,
    Average,
    Min,
    Max,
}
