//! What changed between two versions of a statute.
//!
//! [`diff_statutes`] (also [`crate::Statute::amendment_diff`]) compares every
//! field of [`Statute`] and reports each change as an [`AmendmentChange`]:
//!
//! * **Lists of conditions and exceptions** are aligned with a longest
//!   common subsequence of equal entries (Hunt and McIlroy, *An Algorithm
//!   for Differential File Comparison*, Bell Labs CSTR 41, 1976), so an
//!   entry that is still there is never reported, even when entries before
//!   it were inserted or removed. Between two consecutive common entries,
//!   the removed and the added entries are paired in order as
//!   [`ListEdit::Modified`] when they are about **the same subject**:
//!   - conditions: the same condition kind about the same thing: `Age`
//!     with `Age`, `Income` with `Income`, `ResidencyDuration` with
//!     `ResidencyDuration`, `DateRange` with `DateRange`, attribute
//!     conditions (`HasAttribute`, `AttributeEquals`, `Pattern`,
//!     `SetMembership`) of the same kind and attribute key, `Duration` of
//!     the same unit, `Percentage` of the same context, `Geographic` of the
//!     same region type, `EntityRelationship` of the same relationship
//!     type, `Calculation` with the same formula, `Threshold` over the same
//!     attributes. Compound conditions (`And`, `Or`, `Not`, `Composite`,
//!     ...) and `Custom` have no subject and are reported as removed and
//!     added;
//!   - exceptions: the same exception id.
//!
//!   Every other removed or added entry is reported as such.
//! * **Effect**: type, description and each parameter separately.
//! * **Scalars**: id, title, discretion, period of validity, version,
//!   jurisdiction; `derives_from` and `applies_to` as sets of ids.
//!
//! [`crate::Statute::diff`] (0.1.6) reports the same comparison in its
//! coarser [`crate::StatuteChange`] form.

use crate::{Condition, Statute, StatuteException, TemporalValidity};

/// Above this many cells (`old.len() * new.len()`), lists are aligned by
/// their common prefix and suffix only. The result is still a correct edit
/// script, but not necessarily the shortest one.
pub const MAX_LCS_CELLS: usize = 4_000_000;

/// One edit in a list (preconditions or exceptions).
#[derive(Debug, Clone, PartialEq)]
pub enum ListEdit<T> {
    /// An entry of the new version that the old one does not have.
    Added {
        /// Position in the new list.
        new_index: usize,
        /// The entry.
        item: T,
    },
    /// An entry of the old version that the new one does not have.
    Removed {
        /// Position in the old list.
        old_index: usize,
        /// The entry.
        item: T,
    },
    /// An entry that was changed in place (same subject, other content).
    Modified {
        /// Position in the old list.
        old_index: usize,
        /// Position in the new list.
        new_index: usize,
        /// The old entry.
        old: T,
        /// The new entry.
        new: T,
    },
}

/// One change between two versions of a statute.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum AmendmentChange {
    /// The id changed.
    Id {
        /// Old id.
        old: String,
        /// New id.
        new: String,
    },
    /// The title changed.
    Title {
        /// Old title.
        old: String,
        /// New title.
        new: String,
    },
    /// The effect type changed.
    EffectType {
        /// Old type.
        old: crate::EffectType,
        /// New type.
        new: crate::EffectType,
    },
    /// The effect description changed.
    EffectDescription {
        /// Old description.
        old: String,
        /// New description.
        new: String,
    },
    /// An effect parameter was added, removed or changed (`None` = absent).
    EffectParameter {
        /// The parameter name.
        key: String,
        /// Old value.
        old: Option<String>,
        /// New value.
        new: Option<String>,
    },
    /// A precondition was added, removed or modified.
    Precondition(ListEdit<Condition>),
    /// An exception was added, removed or modified.
    Exception(ListEdit<StatuteException>),
    /// The discretionary logic changed.
    Discretion {
        /// Old text.
        old: Option<String>,
        /// New text.
        new: Option<String>,
    },
    /// The period of validity (or its enactment / amendment time) changed.
    TemporalValidity {
        /// Old value.
        old: TemporalValidity,
        /// New value.
        new: TemporalValidity,
    },
    /// The version number changed.
    Version {
        /// Old version.
        old: u32,
        /// New version.
        new: u32,
    },
    /// The jurisdiction changed.
    Jurisdiction {
        /// Old jurisdiction.
        old: Option<String>,
        /// New jurisdiction.
        new: Option<String>,
    },
    /// A statute id was added to `derives_from`.
    DerivesFromAdded(String),
    /// A statute id was removed from `derives_from`.
    DerivesFromRemoved(String),
    /// An entity type was added to `applies_to`.
    AppliesToAdded(String),
    /// An entity type was removed from `applies_to`.
    AppliesToRemoved(String),
}

/// All changes from one version of a statute to another.
#[derive(Debug, Clone, PartialEq)]
pub struct StatuteAmendment {
    /// The id of the old version.
    pub statute_id: String,
    /// The changes, in field order (see [`AmendmentChange`]).
    pub changes: Vec<AmendmentChange>,
}

impl StatuteAmendment {
    /// Whether the two versions are equal.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// The precondition edits.
    pub fn precondition_edits(&self) -> impl Iterator<Item = &ListEdit<Condition>> {
        self.changes.iter().filter_map(|c| match c {
            AmendmentChange::Precondition(e) => Some(e),
            _ => None,
        })
    }

    /// The exception edits.
    pub fn exception_edits(&self) -> impl Iterator<Item = &ListEdit<StatuteException>> {
        self.changes.iter().filter_map(|c| match c {
            AmendmentChange::Exception(e) => Some(e),
            _ => None,
        })
    }
}

/// The subject of a condition, for pairing modifications (see the module
/// documentation). `None`: never paired.
fn condition_subject(c: &Condition) -> Option<String> {
    Some(match c {
        Condition::Age { .. } => "age".to_string(),
        Condition::Income { .. } => "income".to_string(),
        Condition::ResidencyDuration { .. } => "residency".to_string(),
        Condition::DateRange { .. } => "date".to_string(),
        Condition::HasAttribute { key } => format!("has:{key}"),
        Condition::AttributeEquals { key, .. } => format!("eq:{key}"),
        Condition::Pattern { attribute, .. } => format!("pattern:{attribute}"),
        Condition::SetMembership { attribute, .. } => format!("set:{attribute}"),
        Condition::Duration { unit, .. } => format!("duration:{unit:?}"),
        Condition::Percentage { context, .. } => format!("percentage:{context}"),
        Condition::Geographic { region_type, .. } => format!("region:{region_type:?}"),
        Condition::EntityRelationship {
            relationship_type, ..
        } => format!("relationship:{relationship_type:?}"),
        Condition::Calculation { formula, .. } => format!("calc:{formula}"),
        Condition::Threshold { attributes, .. } => {
            let names: Vec<&str> = attributes.iter().map(|(name, _)| name.as_str()).collect();
            format!("threshold:{}", names.join("\u{1f}"))
        }
        _ => return None,
    })
}

fn exception_subject(e: &StatuteException) -> Option<String> {
    Some(e.id.clone())
}

/// Pairs of equal entries `(old_index, new_index)` in increasing order: a
/// longest common subsequence, or prefix and suffix only above
/// [`MAX_LCS_CELLS`].
fn common_entries<T: PartialEq>(old: &[T], new: &[T]) -> Vec<(usize, usize)> {
    let (n, m) = (old.len(), new.len());
    let mut prefix = 0;
    while prefix < n && prefix < m && old[prefix] == new[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < n - prefix && suffix < m - prefix && old[n - 1 - suffix] == new[m - 1 - suffix] {
        suffix += 1;
    }
    let mut pairs: Vec<(usize, usize)> = (0..prefix).map(|i| (i, i)).collect();
    let (old_mid, new_mid) = (&old[prefix..n - suffix], &new[prefix..m - suffix]);
    let (a, b) = (old_mid.len(), new_mid.len());
    if a > 0 && b > 0 && a.saturating_mul(b) <= MAX_LCS_CELLS {
        // lengths[i][j] = LCS length of old_mid[i..] and new_mid[j..].
        let width = b + 1;
        let mut lengths = vec![0u32; (a + 1) * width];
        for i in (0..a).rev() {
            for j in (0..b).rev() {
                lengths[i * width + j] = if old_mid[i] == new_mid[j] {
                    lengths[(i + 1) * width + j + 1] + 1
                } else {
                    lengths[(i + 1) * width + j].max(lengths[i * width + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a && j < b {
            if old_mid[i] == new_mid[j] {
                pairs.push((prefix + i, prefix + j));
                i += 1;
                j += 1;
            } else if lengths[(i + 1) * width + j] >= lengths[i * width + j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
    }
    pairs.extend((0..suffix).map(|k| (n - suffix + k, m - suffix + k)));
    pairs
}

/// The edit script from `old` to `new` (see the module documentation).
fn list_edits<T: PartialEq + Clone>(
    old: &[T],
    new: &[T],
    subject: fn(&T) -> Option<String>,
) -> Vec<ListEdit<T>> {
    let mut edits = Vec::new();
    let mut gap = |old_range: std::ops::Range<usize>, new_range: std::ops::Range<usize>| {
        let mut added: Vec<usize> = new_range.collect();
        for oi in old_range {
            let key = subject(&old[oi]);
            let partner = key.as_ref().and_then(|k| {
                added
                    .iter()
                    .position(|&ni| subject(&new[ni]).as_ref() == Some(k))
            });
            match partner {
                Some(pos) => {
                    let ni = added.remove(pos);
                    edits.push(ListEdit::Modified {
                        old_index: oi,
                        new_index: ni,
                        old: old[oi].clone(),
                        new: new[ni].clone(),
                    });
                }
                None => edits.push(ListEdit::Removed {
                    old_index: oi,
                    item: old[oi].clone(),
                }),
            }
        }
        for ni in added {
            edits.push(ListEdit::Added {
                new_index: ni,
                item: new[ni].clone(),
            });
        }
    };
    let (mut oi, mut ni) = (0, 0);
    for (o, n) in common_entries(old, new) {
        gap(oi..o, ni..n);
        oi = o + 1;
        ni = n + 1;
    }
    gap(oi..old.len(), ni..new.len());
    edits
}

fn set_changes(
    old: &[String],
    new: &[String],
    added: fn(String) -> AmendmentChange,
    removed: fn(String) -> AmendmentChange,
    out: &mut Vec<AmendmentChange>,
) {
    for id in old {
        if !new.contains(id) {
            out.push(removed(id.clone()));
        }
    }
    for id in new {
        if !old.contains(id) {
            out.push(added(id.clone()));
        }
    }
}

/// Compares two versions of a statute (see the [module documentation](self)).
///
/// ```
/// use legalis_core::amendment::{diff_statutes, AmendmentChange, ListEdit};
/// use legalis_core::{ComparisonOp, Condition, Effect, Statute};
///
/// let v1 = Statute::new("tax-1", "Tax Law", Effect::grant("Tax Credit"))
///     .with_precondition(Condition::income(ComparisonOp::LessThan, 50000));
/// let v2 = Statute::new("tax-1", "Tax Law", Effect::grant("Tax Credit"))
///     .with_precondition(Condition::income(ComparisonOp::LessThan, 60000));
/// let diff = diff_statutes(&v1, &v2);
/// assert_eq!(
///     diff.changes,
///     vec![AmendmentChange::Precondition(ListEdit::Modified {
///         old_index: 0,
///         new_index: 0,
///         old: Condition::income(ComparisonOp::LessThan, 50000),
///         new: Condition::income(ComparisonOp::LessThan, 60000),
///     })]
/// );
/// ```
#[must_use]
pub fn diff_statutes(old: &Statute, new: &Statute) -> StatuteAmendment {
    let mut changes = Vec::new();
    if old.id != new.id {
        changes.push(AmendmentChange::Id {
            old: old.id.clone(),
            new: new.id.clone(),
        });
    }
    if old.title != new.title {
        changes.push(AmendmentChange::Title {
            old: old.title.clone(),
            new: new.title.clone(),
        });
    }
    if old.effect.effect_type != new.effect.effect_type {
        changes.push(AmendmentChange::EffectType {
            old: old.effect.effect_type.clone(),
            new: new.effect.effect_type.clone(),
        });
    }
    if old.effect.description != new.effect.description {
        changes.push(AmendmentChange::EffectDescription {
            old: old.effect.description.clone(),
            new: new.effect.description.clone(),
        });
    }
    let mut keys: Vec<&String> = old
        .effect
        .parameters
        .keys()
        .chain(new.effect.parameters.keys())
        .collect();
    keys.sort();
    keys.dedup();
    for key in keys {
        let (o, n) = (
            old.effect.parameters.get(key),
            new.effect.parameters.get(key),
        );
        if o != n {
            changes.push(AmendmentChange::EffectParameter {
                key: key.clone(),
                old: o.cloned(),
                new: n.cloned(),
            });
        }
    }
    changes.extend(
        list_edits(&old.preconditions, &new.preconditions, condition_subject)
            .into_iter()
            .map(AmendmentChange::Precondition),
    );
    changes.extend(
        list_edits(&old.exceptions, &new.exceptions, exception_subject)
            .into_iter()
            .map(AmendmentChange::Exception),
    );
    if old.discretion_logic != new.discretion_logic {
        changes.push(AmendmentChange::Discretion {
            old: old.discretion_logic.clone(),
            new: new.discretion_logic.clone(),
        });
    }
    if old.temporal_validity != new.temporal_validity {
        changes.push(AmendmentChange::TemporalValidity {
            old: old.temporal_validity.clone(),
            new: new.temporal_validity.clone(),
        });
    }
    if old.version != new.version {
        changes.push(AmendmentChange::Version {
            old: old.version,
            new: new.version,
        });
    }
    if old.jurisdiction != new.jurisdiction {
        changes.push(AmendmentChange::Jurisdiction {
            old: old.jurisdiction.clone(),
            new: new.jurisdiction.clone(),
        });
    }
    set_changes(
        &old.derives_from,
        &new.derives_from,
        AmendmentChange::DerivesFromAdded,
        AmendmentChange::DerivesFromRemoved,
        &mut changes,
    );
    set_changes(
        &old.applies_to,
        &new.applies_to,
        AmendmentChange::AppliesToAdded,
        AmendmentChange::AppliesToRemoved,
        &mut changes,
    );
    StatuteAmendment {
        statute_id: old.id.clone(),
        changes,
    }
}

/// `(added, removed)` for [`crate::StatuteChange::PreconditionsChanged`]: a
/// modified precondition counts once as removed and once as added.
pub(crate) fn precondition_counts(old: &Statute, new: &Statute) -> (usize, usize) {
    let mut added = 0;
    let mut removed = 0;
    for edit in list_edits(&old.preconditions, &new.preconditions, condition_subject) {
        match edit {
            ListEdit::Added { .. } => added += 1,
            ListEdit::Removed { .. } => removed += 1,
            ListEdit::Modified { .. } => {
                added += 1;
                removed += 1;
            }
        }
    }
    (added, removed)
}

#[cfg(test)]
mod tests;
