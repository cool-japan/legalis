//! What a query may hold in memory besides its solutions.
//!
//! The steps of a query bound its time and the number of its solutions, but
//! not the length of a text: every `CONCAT(?x, ?x)` doubles one. So each text
//! is charged here *before* it is made.

use super::{QueryError, QueryLimits};
use oxixml_model::{Term, vocab::xsd};
use std::borrow::Borrow;
use std::cell::Cell;
use std::collections::HashMap;
use std::hash::Hash;

/// So many bytes of text cost one step.
const BYTES_PER_STEP: usize = 1024;

/// The bytes a term holds.
pub(super) fn length(term: &Term) -> usize {
    #[allow(unreachable_patterns)]
    match term {
        Term::NamedNode(node) => node.as_str().len(),
        Term::BlankNode(node) => node.as_str().len(),
        Term::Literal(literal) => {
            let datatype = literal.datatype();
            let datatype = if literal.language().is_some() || datatype == xsd::STRING {
                0
            } else {
                datatype.as_str().len()
            };
            literal.value().len() + literal.language().map_or(0, str::len) + datatype
        }
        other => other.to_string().len(),
    }
}

/// What has been used of the limits.
pub(super) struct Budget<'q> {
    limits: &'q QueryLimits,
    steps: Cell<u64>,
    /// Bytes copied since the last step they cost.
    copied: Cell<usize>,
    /// Text that stays until the query ends or [`Self::release`].
    kept: Cell<usize>,
    /// Text made by the expression being evaluated.
    made: Cell<usize>,
    result: Cell<usize>,
}

impl<'q> Budget<'q> {
    pub(super) fn new(limits: &'q QueryLimits) -> Self {
        Self {
            limits,
            steps: Cell::new(0),
            copied: Cell::new(0),
            kept: Cell::new(0),
            made: Cell::new(0),
            result: Cell::new(0),
        }
    }

    pub(super) fn steps(&self, count: u64) -> Result<(), QueryError> {
        let steps = self.steps.get().saturating_add(count);
        self.steps.set(steps);
        if steps > self.limits.max_steps {
            return Err(QueryError::Limit(format!(
                "more than {} steps",
                self.limits.max_steps
            )));
        }
        Ok(())
    }

    /// The work of copying a text.
    pub(super) fn copy(&self, bytes: usize) -> Result<(), QueryError> {
        let copied = self.copied.get().saturating_add(bytes);
        self.copied.set(copied % BYTES_PER_STEP);
        self.steps(u64::try_from(copied / BYTES_PER_STEP).unwrap_or(u64::MAX))
    }

    fn take(&self, from: &Cell<usize>, bytes: usize) -> Result<(), QueryError> {
        self.copy(bytes)?;
        let total = self
            .kept
            .get()
            .saturating_add(self.made.get())
            .saturating_add(bytes);
        if total > self.limits.max_text_bytes {
            return Err(QueryError::Limit(format!(
                "more than {} bytes of text",
                self.limits.max_text_bytes
            )));
        }
        from.set(from.get().saturating_add(bytes));
        Ok(())
    }

    /// Allows for text of the expression being evaluated.
    pub(super) fn make(&self, bytes: usize) -> Result<(), QueryError> {
        self.take(&self.made, bytes)
    }

    /// Allows for text that outlives an expression.
    pub(super) fn keep(&self, bytes: usize) -> Result<(), QueryError> {
        self.take(&self.kept, bytes)
    }

    /// Gives back what [`Self::keep`] took.
    pub(super) fn release(&self, bytes: usize) {
        self.kept.set(self.kept.get().saturating_sub(bytes));
    }

    /// Evaluates one expression, whose text is gone afterwards.
    pub(super) fn expression<T>(&self, evaluate: impl FnOnce() -> T) -> T {
        let before = self.made.get();
        let value = evaluate();
        self.made.set(before);
        value
    }

    /// Allows for one value of the answer.
    pub(super) fn answer(&self, bytes: usize) -> Result<(), QueryError> {
        self.copy(bytes)?;
        let result = self
            .result
            .get()
            .saturating_add(bytes)
            .saturating_add(size_of::<crate::RdfValue>());
        self.result.set(result);
        if result > self.limits.max_result_bytes {
            return Err(QueryError::Limit(format!(
                "an answer of more than {} bytes",
                self.limits.max_result_bytes
            )));
        }
        Ok(())
    }
}

/// Values that are costly to make, as many as fit.
pub(super) struct Cache<K, V> {
    values: HashMap<K, V>,
    size: usize,
}

/// The most that a cache holds.
const CACHE_BYTES: usize = 32 << 20;

impl<K: Hash + Eq, V: Clone> Cache<K, V> {
    pub(super) fn new() -> Self {
        Self {
            values: HashMap::new(),
            size: 0,
        }
    }

    pub(super) fn get<Q: Hash + Eq + ?Sized>(&self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
    {
        self.values.get(key).cloned()
    }

    /// Adds a value of about `size` bytes; when there is no more room, all
    /// others are dropped.
    pub(super) fn insert(&mut self, key: K, value: V, size: usize) {
        if size > CACHE_BYTES {
            return;
        }
        if self.size + size > CACHE_BYTES {
            self.values.clear();
            self.size = 0;
        }
        self.size += size;
        self.values.insert(key, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cache_does_not_grow_without_limit() {
        let mut cache = Cache::new();
        for i in 0..100usize {
            cache.insert(i, i, CACHE_BYTES / 10);
            assert_eq!(cache.get(&i), Some(i));
            assert!(cache.values.len() <= 10);
        }
        cache.insert(1000, 1000, CACHE_BYTES + 1);
        assert_eq!(cache.get(&1000), None);
    }

    #[test]
    fn text_of_an_expression_is_given_back() {
        let mut limits = QueryLimits::default();
        limits.max_text_bytes = 10;
        let budget = Budget::new(&limits);
        budget.keep(4).unwrap();
        for _ in 0..3 {
            budget.expression(|| {
                budget.make(6).unwrap();
                assert!(budget.make(1).is_err());
            });
        }
        assert!(budget.keep(7).is_err());
        budget.release(4);
        budget.keep(10).unwrap();
    }
}
