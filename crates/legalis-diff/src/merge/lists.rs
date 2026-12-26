//! Three-way merge of a list, element by element.

use super::{ConflictType, Merger, Versions};
use crate::DiffResult;
use crate::alignment::{Edit, Pairing, classes_of, edits};
use crate::merge::ConflictResolution;
use std::collections::HashMap;
use std::fmt::Debug;

/// An element across the versions: its position in the base, or a number
/// above those for an element that a side added.
type Tag = usize;

/// How one side relates to the base.
struct Side {
    /// For every element of the base, its position in the side.
    fate: Vec<Option<usize>>,
    /// For every element of the side, its position in the base.
    origin: Vec<Option<usize>>,
}

impl Side {
    fn new<T: PartialEq + Debug>(base: &[T], side: &[T], pairing: &Pairing<'_, T>) -> Self {
        let mut fate = vec![None; base.len()];
        let mut origin = vec![None; side.len()];
        let mut base_kept = vec![true; base.len()];
        let mut side_kept = vec![true; side.len()];
        for edit in edits(base, side, &classes_of(base, side), pairing) {
            match edit {
                Edit::Added(j) => side_kept[j] = false,
                Edit::Removed(i) => base_kept[i] = false,
                Edit::Modified(i, j) | Edit::Moved(i, j) => {
                    base_kept[i] = false;
                    side_kept[j] = false;
                    fate[i] = Some(j);
                    origin[j] = Some(i);
                }
            }
        }
        // What no edit mentions was kept, in the same order.
        let kept = |flags: Vec<bool>| (0..flags.len()).filter(move |&at| flags[at]);
        for (i, j) in kept(base_kept).zip(kept(side_kept)) {
            fate[i] = Some(j);
            origin[j] = Some(i);
        }
        Self { fate, origin }
    }

    fn added(&self) -> Vec<usize> {
        (0..self.origin.len())
            .filter(|&j| self.origin[j].is_none())
            .collect()
    }
}

/// How the elements of a list are recognised and named.
pub(super) struct ListRules<'a, T> {
    pub(super) pairing: Pairing<'a, T>,
    /// Two different elements with the same text that were added on either
    /// side are rival versions of one element.
    pub(super) rival: fn(&T) -> String,
    /// Name of one element, for example "Precondition".
    pub(super) name: &'a str,
}

/// Merges element by element. An element that only one side added, removed,
/// modified or moved follows that side; a conflict is reported for an element
/// that
///
/// - both sides modified differently, or one removed and the other modified,
/// - both sides added in rival versions,
/// - stands in one version only, when there is no base,
///
/// and once for the whole list when both sides ordered it differently.
pub(super) fn merge_list<T: Clone + PartialEq + Debug>(
    merger: &mut Merger<'_>,
    versions: Versions<'_, [T]>,
    rules: &ListRules<'_, T>,
) -> DiffResult<Vec<T>> {
    let Versions { base, ours, theirs } = versions;
    let has_base = base.is_some();
    let base = base.unwrap_or(&[]);
    if ours == theirs || (has_base && theirs == base) {
        return Ok(ours.to_vec());
    }
    if has_base && ours == base {
        return Ok(theirs.to_vec());
    }
    let name = rules.name;
    let our_side = Side::new(base, ours, &rules.pairing);
    let their_side = Side::new(base, theirs, &rules.pairing);
    let mut outcome: HashMap<Tag, Vec<T>> = HashMap::new();

    for (i, original) in base.iter().enumerate() {
        let our = our_side.fate[i].map(|j| &ours[j]);
        let their = their_side.fate[i].map(|j| &theirs[j]);
        let values = match (our, their) {
            (None, None) => Vec::new(),
            (Some(a), Some(b)) if a == b || b == original => vec![a.clone()],
            (Some(a), Some(b)) if a == original => vec![b.clone()],
            (Some(a), Some(b)) => {
                let what = format!("{name} {} was modified differently in both branches", i + 1);
                let kind = ConflictType::PreconditionConflict { index: i };
                select(merger.conflict(kind, what, true)?, Some(a), Some(b))
            }
            (one, other) => {
                if one.or(other) == Some(original) {
                    Vec::new()
                } else {
                    let (removed, modified) = if one.is_none() {
                        ("ours", "theirs")
                    } else {
                        ("theirs", "ours")
                    };
                    let what = format!(
                        "{name} {} was removed in {removed} and modified in {modified}",
                        i + 1
                    );
                    let kind = ConflictType::PreconditionConflict { index: i };
                    select(merger.conflict(kind, what, true)?, one, other)
                }
            }
        };
        outcome.insert(i, values);
    }

    // Additions. An element that both sides added gets one tag.
    let our_tag = |j: usize| base.len() + j;
    let their_tag = |k: usize| base.len() + ours.len() + k;
    let mut their_partner: HashMap<usize, usize> = HashMap::new();
    let mut free = their_side.added();
    let mut rivals = Vec::new();
    for j in our_side.added() {
        if let Some(at) = free.iter().position(|&k| theirs[k] == ours[j]) {
            their_partner.insert(free.remove(at), j);
            outcome.insert(our_tag(j), vec![ours[j].clone()]);
        } else {
            rivals.push(j);
        }
    }
    for j in rivals {
        let key = (rules.rival)(&ours[j]);
        let values = if let Some(at) = free.iter().position(|&k| (rules.rival)(&theirs[k]) == key) {
            let k = free.remove(at);
            their_partner.insert(k, j);
            let what = format!(
                "{name} {} of ours and {} of theirs are different versions of one element",
                j + 1,
                k + 1
            );
            let kind = ConflictType::PreconditionAddModifyConflict;
            let resolution = merger.conflict(kind, what, true)?;
            select(resolution, Some(&ours[j]), Some(&theirs[k]))
        } else if has_base {
            vec![ours[j].clone()]
        } else {
            let what = format!("{name} {} exists only in ours", j + 1);
            let kind = ConflictType::PreconditionAddModifyConflict;
            select(merger.conflict(kind, what, true)?, Some(&ours[j]), None)
        };
        outcome.insert(our_tag(j), values);
    }
    for k in free {
        let values = if has_base {
            vec![theirs[k].clone()]
        } else {
            let what = format!("{name} {} exists only in theirs", k + 1);
            let kind = ConflictType::PreconditionAddModifyConflict;
            select(merger.conflict(kind, what, true)?, None, Some(&theirs[k]))
        };
        outcome.insert(their_tag(k), values);
    }

    let our_order: Vec<Tag> = (0..ours.len())
        .map(|j| our_side.origin[j].unwrap_or_else(|| our_tag(j)))
        .collect();
    let their_order: Vec<Tag> = (0..theirs.len())
        .map(|k| {
            their_side.origin[k].unwrap_or_else(|| {
                their_partner
                    .get(&k)
                    .map_or_else(|| their_tag(k), |&j| our_tag(j))
            })
        })
        .collect();
    let theirs_leads = order(merger, name, has_base, base.len(), &our_order, &their_order)?;
    let (lead, other) = if theirs_leads {
        (their_order, our_order)
    } else {
        (our_order, their_order)
    };
    Ok(assemble(&lead, &other, &mut outcome))
}

/// The elements a resolution keeps. Without a decision, ours stays.
fn select<T: Clone>(
    resolution: ConflictResolution,
    ours: Option<&T>,
    theirs: Option<&T>,
) -> Vec<T> {
    match resolution {
        ConflictResolution::UsedOurs | ConflictResolution::Unresolved => {
            ours.into_iter().cloned().collect()
        }
        ConflictResolution::UsedTheirs => theirs.into_iter().cloned().collect(),
        ConflictResolution::Combined => ours.into_iter().chain(theirs).cloned().collect(),
    }
}

/// Whether the result follows the order of theirs.
fn order(
    merger: &mut Merger<'_>,
    name: &str,
    has_base: bool,
    base_len: usize,
    ours: &[Tag],
    theirs: &[Tag],
) -> DiffResult<bool> {
    let shared = |list: &[Tag], other: &[Tag]| -> Vec<Tag> {
        let other: std::collections::HashSet<Tag> = other.iter().copied().collect();
        list.iter()
            .copied()
            .filter(|tag| other.contains(tag))
            .collect()
    };
    let (our_shared, their_shared) = (shared(ours, theirs), shared(theirs, ours));
    if our_shared == their_shared {
        return Ok(false);
    }
    if has_base {
        let unmoved = |list: &[Tag]| list.iter().filter(|&&tag| tag < base_len).is_sorted();
        if unmoved(&their_shared) {
            return Ok(false);
        }
        if unmoved(&our_shared) {
            return Ok(true);
        }
    }
    let what = format!("{name} order differs between the branches");
    let resolution = merger.conflict(ConflictType::IncompatibleChanges, what, false)?;
    Ok(matches!(resolution, ConflictResolution::UsedTheirs))
}

/// The elements of `lead` in its order; an element of `other` that `lead`
/// does not have goes behind the element it stands behind in `other`, and
/// behind what `lead` has of its own there.
fn assemble<T>(lead: &[Tag], other: &[Tag], outcome: &mut HashMap<Tag, Vec<T>>) -> Vec<T> {
    let place: HashMap<Tag, usize> = lead
        .iter()
        .enumerate()
        .map(|(at, &tag)| (tag, at))
        .collect();
    let in_other: std::collections::HashSet<Tag> = other.iter().copied().collect();
    let mut behind: Vec<Vec<Tag>> = vec![Vec::new(); lead.len() + 1];
    let mut slot = 0;
    for tag in other {
        if let Some(&at) = place.get(tag) {
            slot = at + 1;
            continue;
        }
        while lead.get(slot).is_some_and(|own| !in_other.contains(own)) {
            slot += 1;
        }
        behind[slot].push(*tag);
    }
    let mut result = Vec::new();
    let mut emit = |tag: Tag| result.extend(outcome.remove(&tag).unwrap_or_default());
    for (at, tags) in behind.into_iter().enumerate() {
        tags.into_iter().for_each(&mut emit);
        if let Some(&tag) = lead.get(at) {
            emit(tag);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merge::MergeStrategy;
    use proptest::prelude::*;

    const RULES: ListRules<'static, u32> = ListRules {
        pairing: Pairing {
            same_item: &[|value| (value / 10).to_string()],
            same_place_only: true,
        },
        rival: |value| (value / 10).to_string(),
        name: "Element",
    };

    fn merge(
        base: Option<&[u32]>,
        ours: &[u32],
        theirs: &[u32],
        strategy: MergeStrategy,
    ) -> (Vec<u32>, usize) {
        let mut choose = crate::merge::by_strategy(strategy);
        let mut merger = Merger::new(&mut choose);
        let merged = merge_list(&mut merger, Versions { base, ours, theirs }, &RULES)
            .expect("a strategy never fails");
        (merged, merger.conflicts.len())
    }

    #[test]
    fn independent_edits_are_combined_without_a_conflict() {
        let base = [10, 20, 30];
        let strict = MergeStrategy::Strict;
        // Ours removes 10 and adds 40; theirs modifies 30 and adds 50.
        assert_eq!(
            merge(Some(&base), &[20, 30, 40], &[10, 20, 31, 50], strict),
            (vec![20, 31, 40, 50], 0)
        );
        // Theirs moves 30 to the front, ours adds in the middle.
        assert_eq!(
            merge(Some(&base), &[10, 40, 20, 30], &[30, 10, 20], strict),
            (vec![30, 10, 40, 20], 0)
        );
        // The same addition on both sides is one addition.
        assert_eq!(
            merge(Some(&base), &[10, 20, 30, 40], &[40, 10, 20, 30], strict),
            (vec![10, 20, 30, 40], 0)
        );
    }

    #[test]
    fn rival_edits_are_conflicts() {
        let base = [10, 20];
        for (strategy, both_modified, removed_and_modified) in [
            (MergeStrategy::Ours, vec![11, 20], vec![20]),
            (MergeStrategy::Strict, vec![11, 20], vec![20]),
            (MergeStrategy::Theirs, vec![12, 20], vec![12, 20]),
            (MergeStrategy::Union, vec![11, 12, 20], vec![12, 20]),
        ] {
            assert_eq!(
                merge(Some(&base), &[11, 20], &[12, 20], strategy),
                (both_modified, 1)
            );
            assert_eq!(
                merge(Some(&base), &[20], &[12, 20], strategy),
                (removed_and_modified, 1)
            );
        }
        // 31 and 32 are versions of one new element.
        assert_eq!(
            merge(
                Some(&base),
                &[10, 20, 31],
                &[10, 20, 32],
                MergeStrategy::Theirs
            ),
            (vec![10, 20, 32], 1)
        );
    }

    #[test]
    fn two_different_orders_are_a_conflict() {
        let (base, ours, theirs) = ([10, 20, 30], [20, 10, 30], [10, 30, 20]);
        assert_eq!(
            merge(Some(&base), &ours, &theirs, MergeStrategy::Theirs),
            (theirs.to_vec(), 1)
        );
        assert_eq!(
            merge(None, &ours, &theirs, MergeStrategy::Ours),
            (ours.to_vec(), 1)
        );
    }

    fn list() -> impl Strategy<Value = Vec<u32>> {
        prop::collection::vec(0u32..60, 0..12)
    }

    proptest! {
        #[test]
        fn an_unchanged_side_never_matters(base in list(), changed in list()) {
            for strategy in [MergeStrategy::Ours, MergeStrategy::Theirs, MergeStrategy::Strict] {
                prop_assert_eq!(
                    merge(Some(&base), &changed, &base, strategy), (changed.clone(), 0));
                prop_assert_eq!(
                    merge(Some(&base), &base, &changed, strategy), (changed.clone(), 0));
                prop_assert_eq!(
                    merge(Some(&base), &changed, &changed, strategy), (changed.clone(), 0));
            }
        }

        #[test]
        fn swapping_the_sides_swaps_the_strategy(
            base in list(), ours in list(), theirs in list(),
        ) {
            let sorted = |(mut values, conflicts): (Vec<u32>, usize)| {
                values.sort_unstable();
                (values, conflicts)
            };
            let one = merge(Some(&base), &ours, &theirs, MergeStrategy::Ours);
            let other = merge(Some(&base), &theirs, &ours, MergeStrategy::Theirs);
            // Rival additions are paired first with first from the side that
            // comes first, so only the conflict-free part is symmetric when
            // several rivals of one element exist.
            if one.1 == 0 || other.1 == 0 {
                prop_assert_eq!(sorted(one), sorted(other));
            }
        }

        #[test]
        fn nothing_is_invented(base in list(), ours in list(), theirs in list()) {
            let (merged, _) = merge(Some(&base), &ours, &theirs, MergeStrategy::Union);
            for value in &merged {
                prop_assert!(ours.contains(value) || theirs.contains(value));
            }
            let all = merge(None, &ours, &theirs, MergeStrategy::Union).0;
            for value in ours.iter().chain(&theirs) {
                prop_assert!(all.contains(value));
            }
        }

        #[test]
        fn without_a_base_one_side_can_be_taken_whole(ours in list(), theirs in list()) {
            prop_assert_eq!(merge(None, &ours, &theirs, MergeStrategy::Ours).0, ours.clone());
            prop_assert_eq!(merge(None, &ours, &theirs, MergeStrategy::Strict).0, ours.clone());
            prop_assert_eq!(merge(None, &ours, &theirs, MergeStrategy::Theirs).0, theirs);
        }
    }
}
