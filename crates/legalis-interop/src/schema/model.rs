//! Content models as automata that can be walked side by side.

use oxixml_schema::Schema;
use oxixml_schema::automaton::{ContentModel, LeafTerm};
use oxixml_schema::components::{ComplexTypeInfo, ContentType, MaxOccurs, Particle, Term};

/// The library counts bounded repetitions exactly up to these numbers.
const MAX_REPEAT: u32 = 512;
const MAX_POSITIONS: u64 = 20_000;

/// A place in a content model: what was read so far.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(in crate::schema) enum State {
    /// The positions that may have been read last; none at the start.
    Positions(Vec<usize>),
    /// How often each member of an `xs:all` group was read.
    Counts(Vec<u32>),
}

/// The children that a complex type allows.
pub(in crate::schema) struct Model<'a> {
    model: &'a ContentModel,
    /// Whether the automaton allows more repetitions than the schema.
    pub(in crate::schema) approximate: bool,
}

const EMPTY: ContentModel = ContentModel::Empty;

impl<'a> Model<'a> {
    pub(in crate::schema) fn of(info: &'a ComplexTypeInfo) -> Self {
        let particle = match &info.content {
            ContentType::ElementOnly(particle) | ContentType::Mixed(particle) => Some(particle),
            ContentType::Empty | ContentType::Simple(_) => None,
        };
        let model = match (&info.content_model, particle) {
            (Some(model), Some(_)) => model,
            _ => &EMPTY,
        };
        let size = particle.map_or(Some(0), |p| positions(p));
        Self {
            model,
            approximate: size.is_none_or(|size| size > MAX_POSITIONS)
                || (particle.is_some() && info.content_model.is_none()),
        }
    }

    pub(in crate::schema) fn start(&self) -> State {
        match self.model {
            ContentModel::All(all) => State::Counts(vec![0; all.items.len()]),
            ContentModel::Empty | ContentModel::Fsm(_) => State::Positions(Vec::new()),
        }
    }

    /// Whether the children may end here.
    pub(in crate::schema) fn accepts(&self, state: &State) -> bool {
        match (self.model, state) {
            (ContentModel::Empty, _) => true,
            (ContentModel::Fsm(fsm), State::Positions(at)) => {
                if at.is_empty() {
                    fsm.nullable
                } else {
                    at.iter().any(|&p| fsm.last.get(p) == Some(&true))
                }
            }
            (ContentModel::All(all), State::Counts(counts)) => {
                (all.emptiable && counts.iter().all(|&n| n == 0))
                    || all
                        .items
                        .iter()
                        .zip(counts)
                        .all(|(item, &n)| n >= item.min_occurs)
            }
            _ => false,
        }
    }

    /// What may come next, and where that leads.
    pub(in crate::schema) fn moves(&self, state: &State) -> Vec<(&'a LeafTerm, State)> {
        match (self.model, state) {
            (ContentModel::Fsm(fsm), State::Positions(at)) => {
                let mut next: Vec<usize> = if at.is_empty() {
                    fsm.first.clone()
                } else {
                    let follow = at.iter().filter_map(|&p| fsm.follow.get(p));
                    follow.flatten().copied().collect()
                };
                next.sort_unstable();
                next.dedup();
                let step = |p: usize| Some((fsm.positions.get(p)?, State::Positions(vec![p])));
                next.into_iter().filter_map(step).collect()
            }
            (ContentModel::All(all), State::Counts(counts)) => {
                let step = |(n, item): (usize, &'a oxixml_schema::automaton::AllItem)| {
                    let count = *counts.get(n)?;
                    let next = match item.max_occurs {
                        MaxOccurs::Bounded(max) if count >= max => return None,
                        MaxOccurs::Bounded(_) => count + 1,
                        // More than the minimum need not be counted.
                        MaxOccurs::Unbounded => (count + 1).min(item.min_occurs.max(1)),
                    };
                    let mut counts = counts.clone();
                    *counts.get_mut(n)? = next;
                    Some((&item.term, State::Counts(counts)))
                };
                all.items.iter().enumerate().filter_map(step).collect()
            }
            _ => Vec::new(),
        }
    }

    /// What may come next, for a message.
    pub(in crate::schema) fn expected(&self, schema: &Schema, state: &State) -> String {
        let mut names: Vec<String> = Vec::new();
        for (leaf, _) in self.moves(state) {
            let name = match leaf {
                LeafTerm::Element(id) => {
                    format!("'{}'", schema.element_declaration(*id).name.local_name())
                }
                LeafTerm::Wildcard(_) => "another element".to_string(),
            };
            if !names.contains(&name) {
                names.push(name);
            }
        }
        if names.is_empty() {
            return "no more elements".to_string();
        }
        names.join(" or ")
    }

    /// The state after an element with this name; `None` when it is not
    /// allowed here.
    pub(in crate::schema) fn read(
        &self,
        schema: &Schema,
        state: &State,
        namespace: Option<&str>,
        local: &str,
    ) -> Option<State> {
        let known = schema.find_element(namespace, local).is_some();
        let matches = |leaf: &LeafTerm| match leaf {
            LeafTerm::Element(id) => {
                let members = schema.element_declaration(*id).substitutable_by.iter();
                std::iter::once(id).chain(members).any(|&id| {
                    let name = &schema.element_declaration(id).name;
                    name.namespace() == namespace && name.local_name() == local
                })
            }
            LeafTerm::Wildcard(wildcard) => wildcard.matches(namespace, local, known),
        };
        let moves = self.moves(state).into_iter();
        Self::join(
            moves
                .filter(|(leaf, _)| matches(leaf))
                .map(|(_, next)| next)
                .collect(),
        )
    }

    /// One state for the ways in which the same child can be read. There
    /// are several only when copies of one particle can match it.
    pub(in crate::schema) fn join(states: Vec<State>) -> Option<State> {
        let mut all = Vec::new();
        for state in states {
            match state {
                State::Positions(at) => all.extend(at),
                counts @ State::Counts(_) => return Some(counts),
            }
        }
        all.sort_unstable();
        all.dedup();
        (!all.is_empty()).then_some(State::Positions(all))
    }
}

/// How many positions an exact automaton of `particle` has; `None` when a
/// repetition is too long for one.
fn positions(particle: &Particle) -> Option<u64> {
    let one = match &particle.term {
        Term::Element(_) | Term::Wildcard(_) => 1,
        Term::Group(group) => group
            .particles
            .iter()
            .try_fold(0_u64, |sum, p| Some(sum.saturating_add(positions(p)?)))?,
    };
    let copies = match particle.max_occurs {
        MaxOccurs::Bounded(max) => max,
        MaxOccurs::Unbounded => particle.min_occurs.max(1),
    };
    (copies <= MAX_REPEAT).then(|| one.saturating_mul(u64::from(copies)))
}
