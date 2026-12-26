//! Pairs of elements of two streams.

use super::window::{Place, Timeline, instant};
use super::{StreamElement, TimeWindow};
use crate::rdf_io::PrefixMap;
use crate::{LodError, LodResult, Namespaces, RdfValue, Triple};
use std::collections::VecDeque;

/// A part of a statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Position {
    Subject,
    Predicate,
    Object,
}

impl Position {
    fn parse(text: &str) -> LodResult<Self> {
        let name = text.trim();
        match name.strip_prefix('?').unwrap_or(name) {
            "subject" | "s" => Ok(Self::Subject),
            "predicate" | "p" => Ok(Self::Predicate),
            "object" | "o" => Ok(Self::Object),
            _ => Err(LodError::SerializationError(format!(
                "a stream cannot be joined on {text:?}: expected subject, predicate or object"
            ))),
        }
    }

    fn of(self, triple: &Triple) -> RdfValue {
        let node = |text: &String| match text.strip_prefix("_:") {
            Some(label) => RdfValue::BlankNode(label.to_string()),
            None => RdfValue::Uri(text.clone()),
        };
        match self {
            Self::Subject => node(&triple.subject),
            Self::Predicate => node(&triple.predicate),
            Self::Object => match &triple.object {
                RdfValue::Uri(text) => node(text),
                other => other.clone(),
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Side {
    Left,
    Right,
}

/// An element with its time and the term it is joined on.
#[derive(Debug, Clone)]
struct Kept {
    at: i128,
    term: String,
    element: StreamElement,
}

/// Stream join operator for combining multiple streams.
///
/// Two elements form a pair when they are in the same window (see the
/// [module documentation](super)) and have the same term at the position of
/// the key. Prefixed names and full IRIs are the same term when they name the
/// same resource by the standard prefixes. Each pair is returned once, when
/// its second element arrives, and that element comes first in it.
pub struct StreamJoin {
    left_buffer: VecDeque<Kept>,
    right_buffer: VecDeque<Kept>,
    /// The positions to compare; `None` when the key or the window is none.
    key: Option<(Position, Position)>,
    timeline: Timeline,
    prefixes: Option<PrefixMap>,
    late: u64,
}

impl StreamJoin {
    fn with(key: Option<(Position, Position)>, window: TimeWindow) -> Self {
        Self {
            left_buffer: VecDeque::new(),
            right_buffer: VecDeque::new(),
            key,
            timeline: Timeline::new(window),
            prefixes: PrefixMap::new(&Namespaces::default()).ok(),
            late: 0,
        }
    }

    /// Creates a new stream join. The key is `subject`, `predicate` or
    /// `object`, or two of them for the left and the right stream, as in
    /// `object=subject`.
    ///
    /// # Errors
    ///
    /// When the key is none of these, or a tumbling window has no size.
    pub fn try_new(join_key: &str, window: TimeWindow) -> LodResult<Self> {
        let (left, right) = join_key.split_once('=').unwrap_or((join_key, join_key));
        let key = (Position::parse(left)?, Position::parse(right)?);
        Timeline::new(window).check()?;
        Ok(Self::with(Some(key), window))
    }

    /// Creates a new stream join; one with a key or window that
    /// [`Self::try_new`] refuses never finds a pair.
    #[deprecated(
        since = "0.1.7",
        note = "a wrong key is not reported; use `StreamJoin::try_new`"
    )]
    pub fn new(join_key: impl Into<String>, window: TimeWindow) -> Self {
        Self::try_new(&join_key.into(), window).unwrap_or_else(|_| Self::with(None, window))
    }

    /// Processes an element from the left stream and returns the pairs it
    /// forms, itself first.
    pub fn process_left(&mut self, element: StreamElement) -> Vec<(StreamElement, StreamElement)> {
        self.process(Side::Left, element)
    }

    /// Processes an element from the right stream and returns the pairs it
    /// forms, itself first.
    pub fn process_right(&mut self, element: StreamElement) -> Vec<(StreamElement, StreamElement)> {
        self.process(Side::Right, element)
    }

    /// How many elements were left out because their window was over.
    #[must_use]
    pub fn late_elements(&self) -> u64 {
        self.late
    }

    fn process(
        &mut self,
        side: Side,
        element: StreamElement,
    ) -> Vec<(StreamElement, StreamElement)> {
        let Some((left, right)) = self.key else {
            return Vec::new();
        };
        let at = instant(&element.timestamp);
        match self.timeline.place(at) {
            Place::Late => {
                self.late += 1;
                return Vec::new();
            }
            Place::Next => {
                self.left_buffer.clear();
                self.right_buffer.clear();
            }
            Place::Open => {}
        }
        self.timeline.enter(at);
        for buffer in [&mut self.left_buffer, &mut self.right_buffer] {
            buffer.retain(|kept| self.timeline.contains(kept.at));
        }
        let (position, own, other) = match side {
            Side::Left => (left, &mut self.left_buffer, &self.right_buffer),
            Side::Right => (right, &mut self.right_buffer, &self.left_buffer),
        };
        let value = position.of(&element.triple);
        // Text that is no RDF term is still equal to itself.
        let term = self
            .prefixes
            .as_ref()
            .and_then(|prefixes| prefixes.term(&value).ok())
            .map_or_else(|| format!("{value:?}"), |term| term.to_string());
        let pairs = other
            .iter()
            .filter(|kept| kept.term == term)
            .map(|kept| (element.clone(), kept.element.clone()))
            .collect();
        own.push_back(Kept { at, term, element });
        pairs
    }

    #[cfg(test)]
    pub(super) fn sizes(&self) -> (usize, usize) {
        (self.left_buffer.len(), self.right_buffer.len())
    }
}
