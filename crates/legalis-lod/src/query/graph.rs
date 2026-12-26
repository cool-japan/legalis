//! Terms as numbers, and graphs as three sorted indexes.

use crate::types::{LodError, LodResult};
use oxixml_model::{NamedOrBlankNode, Term, Triple};
use std::collections::{BTreeSet, HashMap};

/// The number of a term.
pub(super) type Id = u32;
/// No value.
pub(super) const UNBOUND: Id = Id::MAX;

/// Terms and their numbers.
#[derive(Debug, Clone, Default)]
pub(super) struct Interner {
    ids: HashMap<Term, Id>,
    terms: Vec<Term>,
}

impl Interner {
    pub(super) fn len(&self) -> usize {
        self.terms.len()
    }

    pub(super) fn id(&self, term: &Term) -> Option<Id> {
        self.ids.get(term).copied()
    }

    pub(super) fn term(&self, index: usize) -> Option<&Term> {
        self.terms.get(index)
    }

    /// The position of a term, added when new. `offset` is what the numbers
    /// of this interner start from; `None` when they are used up.
    pub(super) fn intern(&mut self, term: &Term, offset: usize) -> Option<Id> {
        if let Some(id) = self.id(term) {
            return Some(id);
        }
        let id = Id::try_from(offset + self.terms.len())
            .ok()
            .filter(|id| *id != UNBOUND)?;
        self.terms.push(term.clone());
        self.ids.insert(term.clone(), id);
        Some(id)
    }
}

/// The statements of one graph under three orders.
#[derive(Debug, Clone, Default)]
pub(super) struct Graph {
    spo: BTreeSet<[Id; 3]>,
    pos: BTreeSet<[Id; 3]>,
    osp: BTreeSet<[Id; 3]>,
}

impl Graph {
    pub(super) fn insert(&mut self, [s, p, o]: [Id; 3]) {
        if self.spo.insert([s, p, o]) {
            self.pos.insert([p, o, s]);
            self.osp.insert([o, s, p]);
        }
    }

    pub(super) fn remove(&mut self, [s, p, o]: [Id; 3]) {
        if self.spo.remove(&[s, p, o]) {
            self.pos.remove(&[p, o, s]);
            self.osp.remove(&[o, s, p]);
        }
    }

    /// The statements that match, as subject, predicate, object.
    pub(super) fn matching(
        &self,
        s: Option<Id>,
        p: Option<Id>,
        o: Option<Id>,
    ) -> Box<dyn Iterator<Item = [Id; 3]> + '_> {
        fn range<'a>(
            index: &'a BTreeSet<[Id; 3]>,
            prefix: &[Id],
        ) -> impl Iterator<Item = [Id; 3]> + 'a {
            let mut low = [0; 3];
            let mut high = [Id::MAX; 3];
            for (i, id) in prefix.iter().enumerate().take(3) {
                low[i] = *id;
                high[i] = *id;
            }
            index.range(low..=high).copied()
        }
        match (s, p, o) {
            (Some(s), Some(p), Some(o)) => Box::new(range(&self.spo, &[s, p, o])),
            (Some(s), Some(p), None) => Box::new(range(&self.spo, &[s, p])),
            (Some(s), None, None) => Box::new(range(&self.spo, &[s])),
            (None, None, None) => Box::new(range(&self.spo, &[])),
            (None, Some(p), Some(o)) => {
                Box::new(range(&self.pos, &[p, o]).map(|[p, o, s]| [s, p, o]))
            }
            (None, Some(p), None) => Box::new(range(&self.pos, &[p]).map(|[p, o, s]| [s, p, o])),
            (Some(s), None, Some(o)) => {
                Box::new(range(&self.osp, &[o, s]).map(|[o, s, p]| [s, p, o]))
            }
            (None, None, Some(o)) => Box::new(range(&self.osp, &[o]).map(|[o, s, p]| [s, p, o])),
        }
    }

    pub(super) fn len(&self) -> usize {
        self.spo.len()
    }

    /// Every subject and object, in order.
    pub(super) fn nodes(&self) -> BTreeSet<Id> {
        self.spo.iter().flat_map(|[s, _, o]| [*s, *o]).collect()
    }
}

/// An in-memory RDF dataset to query: a default graph and named graphs.
///
/// ```
/// use legalis_lod::query::{Dataset, QueryResults};
/// use legalis_lod::{Namespaces, RdfValue, Triple};
///
/// let dataset = Dataset::from_triples(
///     &[Triple {
///         subject: "https://example.org/statute/1".into(),
///         predicate: "eli:title".into(),
///         object: RdfValue::string("Civil Code"),
///     }],
///     &Namespaces::default(),
/// )?;
/// let answer = dataset.query("ASK { ?statute eli:title \"Civil Code\" }")?;
/// assert_eq!(answer, QueryResults::Boolean(true));
/// # Ok::<(), legalis_lod::LodError>(())
/// ```
#[derive(Debug, Clone, Default)]
pub struct Dataset {
    pub(super) terms: Interner,
    pub(super) default: Graph,
    /// By the number of the name, in order.
    pub(super) named: std::collections::BTreeMap<Id, Graph>,
}

impl Dataset {
    /// The number of statements in all graphs.
    #[must_use]
    pub fn len(&self) -> usize {
        self.default.len() + self.named.values().map(Graph::len).sum::<usize>()
    }

    /// Whether there is no statement.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Takes a statement out of the default graph. Its terms keep their
    /// numbers, see [`Self::terms_known`].
    pub(crate) fn remove(&mut self, triple: &Triple) {
        let statement = (
            self.terms.id(&triple.subject.clone().into()),
            self.terms.id(&triple.predicate.clone().into()),
            self.terms.id(&triple.object),
        );
        if let (Some(s), Some(p), Some(o)) = statement {
            self.default.remove([s, p, o]);
        }
    }

    /// The number of terms, those of removed statements included.
    pub(crate) fn terms_known(&self) -> usize {
        self.terms.len()
    }

    pub(crate) fn insert(
        &mut self,
        graph: Option<NamedOrBlankNode>,
        triple: &Triple,
    ) -> LodResult<()> {
        let mut id = |term: Term| {
            self.terms
                .intern(&term, 0)
                .ok_or_else(|| LodError::SerializationError("too many terms".to_string()))
        };
        let statement = [
            id(triple.subject.clone().into())?,
            id(triple.predicate.clone().into())?,
            id(triple.object.clone())?,
        ];
        match graph {
            None => self.default.insert(statement),
            Some(name) => {
                let name = id(name.into())?;
                self.named.entry(name).or_default().insert(statement);
            }
        }
        Ok(())
    }
}
