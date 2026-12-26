//! Updating a diff when the statutes change a little: the changes of a field
//! whose old and new values are what they were at the previous update are
//! taken from it.

use crate::{Change, DiffResult, ImpactAssessment, StatuteDiff};
use legalis_core::{Effect, Statute};
use std::collections::VecDeque;
use std::ops::Range;

/// The fields of a statute that are compared on their own, in the order in
/// which [`crate::diff`] reports them.
#[derive(Debug, Clone, Copy)]
enum Group {
    Title,
    Preconditions,
    Exceptions,
    Effect,
    Discretion,
    Validity,
    Version,
    Jurisdiction,
    DerivesFrom,
    AppliesTo,
}

const GROUPS: [Group; 10] = [
    Group::Title,
    Group::Preconditions,
    Group::Exceptions,
    Group::Effect,
    Group::Discretion,
    Group::Validity,
    Group::Version,
    Group::Jurisdiction,
    Group::DerivesFrom,
    Group::AppliesTo,
];

impl Group {
    fn same(self, a: &Statute, b: &Statute) -> bool {
        match self {
            Self::Title => a.title == b.title,
            Self::Preconditions => a.preconditions == b.preconditions,
            Self::Exceptions => a.exceptions == b.exceptions,
            Self::Effect => a.effect == b.effect,
            Self::Discretion => a.discretion_logic == b.discretion_logic,
            Self::Validity => a.temporal_validity == b.temporal_validity,
            Self::Version => a.version == b.version,
            Self::Jurisdiction => a.jurisdiction == b.jurisdiction,
            Self::DerivesFrom => a.derives_from == b.derives_from,
            Self::AppliesTo => a.applies_to == b.applies_to,
        }
    }

    /// A statute that has only this field of `statute`.
    fn project(self, statute: &Statute) -> Statute {
        let mut only = Statute::new(statute.id.clone(), "", Effect::grant(""));
        match self {
            Self::Title => only.title.clone_from(&statute.title),
            Self::Preconditions => only.preconditions.clone_from(&statute.preconditions),
            Self::Exceptions => only.exceptions.clone_from(&statute.exceptions),
            Self::Effect => only.effect = statute.effect.clone(),
            Self::Discretion => only.discretion_logic.clone_from(&statute.discretion_logic),
            Self::Validity => only.temporal_validity = statute.temporal_validity.clone(),
            Self::Version => only.version = statute.version,
            Self::Jurisdiction => only.jurisdiction.clone_from(&statute.jurisdiction),
            Self::DerivesFrom => only.derives_from.clone_from(&statute.derives_from),
            Self::AppliesTo => only.applies_to.clone_from(&statute.applies_to),
        }
        only
    }
}

/// What the previous update compared and found.
struct Previous {
    old: Statute,
    new: Statute,
    diff: StatuteDiff,
    /// Where the changes of each group stand in `diff.changes`.
    ranges: Vec<Range<usize>>,
}

/// Incremental differ that can update existing diffs efficiently.
pub struct IncrementalUpdater {
    previous: Option<Box<Previous>>,
    /// Changes of the latest update that the one before did not have.
    change_queue: VecDeque<Change>,
    compared: usize,
}

impl Default for IncrementalUpdater {
    fn default() -> Self {
        Self::new()
    }
}

impl IncrementalUpdater {
    /// Creates a new incremental updater.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::streaming::IncrementalUpdater;
    ///
    /// let updater = IncrementalUpdater::new();
    /// assert!(!updater.has_previous_diff());
    /// ```
    pub fn new() -> Self {
        Self {
            previous: None,
            change_queue: VecDeque::new(),
            compared: 0,
        }
    }

    /// Checks if there is a previous diff stored.
    pub fn has_previous_diff(&self) -> bool {
        self.previous.is_some()
    }

    /// The number of changes waiting in [`IncrementalUpdater::take_queued_changes`].
    pub fn queued_changes(&self) -> usize {
        self.change_queue.len()
    }

    /// Takes the changes that the latest update had and the one before it did
    /// not (all of them for the first update).
    pub fn take_queued_changes(&mut self) -> Vec<Change> {
        self.change_queue.drain(..).collect()
    }

    /// The number of fields that have been compared since this updater was
    /// created (a full diff compares ten).
    #[must_use]
    pub fn fields_compared(&self) -> usize {
        self.compared
    }

    /// The diff of the two statutes, equal to [`crate::diff`]. A field whose
    /// old and new values are both those of the previous update is not
    /// compared again. The updater keeps a copy of both statutes.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_diff::streaming::IncrementalUpdater;
    ///
    /// let mut updater = IncrementalUpdater::new();
    ///
    /// let v1 = Statute::new("law", "Version 1", Effect::new(EffectType::Grant, "Benefit"));
    /// let v2 = Statute::new("law", "Version 2", Effect::new(EffectType::Grant, "Benefit"));
    ///
    /// let diff = updater.update(&v1, &v2).unwrap();
    /// assert_eq!(diff.statute_id, "law");
    /// assert_eq!(updater.fields_compared(), 10);
    ///
    /// updater.update(&v1, &v2).unwrap();
    /// assert_eq!(updater.fields_compared(), 10);
    /// ```
    ///
    /// # Errors
    ///
    /// [`crate::DiffError::IdMismatch`] for statutes with different ids.
    pub fn update(&mut self, old: &Statute, new: &Statute) -> DiffResult<StatuteDiff> {
        super::same_id(old, new)?;
        let previous = self.previous.as_deref().filter(|p| p.old.id == old.id);
        let mut changes = Vec::new();
        let mut ranges = Vec::with_capacity(GROUPS.len());
        for (at, group) in GROUPS.into_iter().enumerate() {
            let start = changes.len();
            match previous.filter(|p| group.same(&p.old, old) && group.same(&p.new, new)) {
                Some(p) => changes.extend_from_slice(&p.diff.changes[p.ranges[at].clone()]),
                None => {
                    self.compared += 1;
                    changes.extend(
                        crate::diff_with(&group.project(old), &group.project(new), None).changes,
                    );
                }
            }
            ranges.push(start..changes.len());
        }
        let mut impact = ImpactAssessment::default();
        for change in &changes {
            crate::fields::rate_change(change, &mut impact);
        }
        let diff = StatuteDiff {
            statute_id: old.id.clone(),
            version_info: crate::version_info(old, new),
            changes,
            impact,
        };
        let key = |change: &Change| format!("{change:?}");
        let mut known = std::collections::HashMap::<String, usize>::new();
        for change in previous.iter().flat_map(|p| &p.diff.changes) {
            *known.entry(key(change)).or_default() += 1;
        }
        self.change_queue = diff
            .changes
            .iter()
            .filter(|change| match known.get_mut(&key(change)) {
                Some(left) if *left > 0 => {
                    *left -= 1;
                    false
                }
                _ => true,
            })
            .cloned()
            .collect();
        self.previous = Some(Box::new(Previous {
            old: old.clone(),
            new: new.clone(),
            diff: diff.clone(),
            ranges,
        }));
        Ok(diff)
    }

    /// Clears the previous diff state.
    pub fn clear(&mut self) {
        self.previous = None;
        self.change_queue.clear();
    }

    /// Gets a reference to the previous diff, if any.
    pub fn previous_diff(&self) -> Option<&StatuteDiff> {
        self.previous.as_ref().map(|p| &p.diff)
    }
}
