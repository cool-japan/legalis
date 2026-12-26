//! Alignment of two lists by a longest common subsequence, and the edits that
//! follow from it.
//!
//! The preconditions and the exceptions of a statute are compared with this
//! module, so that an element inserted at the front is one addition and not a
//! modification of everything behind it.
//!
//! The alignment works on equality classes: every element of both lists has a
//! number, and two elements have the same number exactly when they are equal.
//! The numbers come from [`classes_of`] or from a
//! [`crate::compute::ComputeBackend`]; everything after them is the same code,
//! so where they were computed cannot change a result.

use std::collections::{HashMap, VecDeque};
use std::fmt::Debug;
use std::hash::{DefaultHasher, Hash, Hasher};

/// Up to this many matching pairs the alignment uses the algorithm of Hunt
/// and Szymanski, whose memory grows with that number; above it, the
/// linear-space algorithm of Hirschberg.
const MAX_MATCHES: usize = 1 << 21;
/// Largest table (in cells) that the recursion of Hirschberg ends in.
const MAX_TABLE: usize = 1 << 20;

/// One difference between two lists. `usize` values are positions in the old
/// and in the new list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Edit {
    /// The element at this new position was added.
    Added(usize),
    /// The element at this old position was removed.
    Removed(usize),
    /// The element at the old position became the one at the new position.
    Modified(usize, usize),
    /// The same element stands at another place relative to its neighbours.
    Moved(usize, usize),
}

/// Numbers the elements of `old` followed by those of `new`: the number of an
/// element is the position of the first element equal to it.
///
/// Elements are looked up by a hash of their `Debug` text and compared with
/// `==`, so an element that is not equal to itself (it contains a NaN) is in
/// a class of its own.
pub(crate) fn classes_of<T: PartialEq + Debug>(old: &[T], new: &[T]) -> Vec<u32> {
    let items: Vec<&T> = old.iter().chain(new).collect();
    let mut seen: HashMap<u64, Vec<usize>> = HashMap::with_capacity(items.len());
    let mut classes = Vec::with_capacity(items.len());
    for (position, item) in items.iter().enumerate() {
        // Only a bucket number within this call: never stored or compared
        // across runs.
        let mut hasher = DefaultHasher::new();
        format!("{item:?}").hash(&mut hasher);
        let bucket = seen.entry(hasher.finish()).or_default();
        let first = bucket.iter().copied().find(|&at| items[at] == *item);
        if first.is_none() {
            bucket.push(position);
        }
        classes.push(class_number(first.unwrap_or(position)));
    }
    classes
}

/// A position as a class number. A list of more than `u32::MAX` elements does
/// not fit into memory with its elements, so the saturation is never reached.
pub(crate) fn class_number(position: usize) -> u32 {
    u32::try_from(position).unwrap_or(u32::MAX)
}

/// A longest common subsequence as pairs of positions, increasing in both.
pub(crate) fn longest_common_subsequence(old: &[u32], new: &[u32]) -> Vec<(usize, usize)> {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let (old_rest, new_rest) = (&old[prefix..], &new[prefix..]);
    let suffix = old_rest
        .iter()
        .rev()
        .zip(new_rest.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let old_middle = &old_rest[..old_rest.len() - suffix];
    let new_middle = &new_rest[..new_rest.len() - suffix];

    let mut pairs: Vec<(usize, usize)> = (0..prefix).map(|i| (i, i)).collect();
    let mut positions: HashMap<u32, Vec<usize>> = HashMap::new();
    for (j, class) in new_middle.iter().enumerate() {
        positions.entry(*class).or_default().push(j);
    }
    let matches = old_middle.iter().fold(0usize, |sum, class| {
        sum.saturating_add(positions.get(class).map_or(0, Vec::len))
    });
    let mut middle = Vec::new();
    if matches <= MAX_MATCHES {
        hunt_szymanski(old_middle, &positions, &mut middle);
    } else {
        hirschberg(old_middle, new_middle, 0, 0, &mut middle);
    }
    pairs.extend(middle.into_iter().map(|(i, j)| (i + prefix, j + prefix)));
    pairs.extend(
        (0..suffix)
            .rev()
            .map(|k| (old.len() - 1 - k, new.len() - 1 - k)),
    );
    pairs
}

/// Hunt and Szymanski (1977).
fn hunt_szymanski(
    old: &[u32],
    positions: &HashMap<u32, Vec<usize>>,
    out: &mut Vec<(usize, usize)>,
) {
    // `ends[k]` is the smallest new position that ends a common subsequence
    // of length k + 1; `last[k]` is the node of that subsequence.
    let mut ends: Vec<usize> = Vec::new();
    let mut last: Vec<usize> = Vec::new();
    let mut nodes: Vec<(usize, usize, Option<usize>)> = Vec::new();
    for (i, class) in old.iter().enumerate() {
        for &j in positions.get(class).into_iter().flatten().rev() {
            let k = ends.partition_point(|&end| end < j);
            if ends.get(k) == Some(&j) {
                continue;
            }
            nodes.push((i, j, k.checked_sub(1).map(|before| last[before])));
            let node = nodes.len() - 1;
            if k == ends.len() {
                ends.push(j);
                last.push(node);
            } else {
                ends[k] = j;
                last[k] = node;
            }
        }
    }
    let start = out.len();
    let mut next = last.last().copied();
    while let Some(node) = next {
        let (i, j, before) = nodes[node];
        out.push((i, j));
        next = before;
    }
    out[start..].reverse();
}

/// Hirschberg (1975): linear space, recursion depth logarithmic in the length
/// of `old`.
fn hirschberg(
    old: &[u32],
    new: &[u32],
    old_at: usize,
    new_at: usize,
    out: &mut Vec<(usize, usize)>,
) {
    if old.is_empty() || new.is_empty() {
        return;
    }
    if old.len() == 1 {
        if let Some(j) = new.iter().position(|class| *class == old[0]) {
            out.push((old_at, new_at + j));
        }
        return;
    }
    if old.len().saturating_mul(new.len()) <= MAX_TABLE {
        table(old, new, old_at, new_at, out);
        return;
    }
    let half = old.len() / 2;
    let upper = last_row(old[..half].iter(), new.iter(), new.len());
    let lower = last_row(old[half..].iter().rev(), new.iter().rev(), new.len());
    let mut split = 0;
    let mut best = 0;
    for j in 0..=new.len() {
        let length = upper[j] + lower[new.len() - j];
        if length > best {
            best = length;
            split = j;
        }
    }
    hirschberg(&old[..half], &new[..split], old_at, new_at, out);
    hirschberg(
        &old[half..],
        &new[split..],
        old_at + half,
        new_at + split,
        out,
    );
}

fn last_row<'a>(
    old: impl Iterator<Item = &'a u32>,
    new: impl Iterator<Item = &'a u32> + Clone,
    width: usize,
) -> Vec<usize> {
    let mut row = vec![0usize; width + 1];
    for a in old {
        let mut diagonal = 0;
        for (j, b) in new.clone().enumerate() {
            let above = row[j + 1];
            row[j + 1] = if a == b {
                diagonal + 1
            } else {
                above.max(row[j])
            };
            diagonal = above;
        }
    }
    row
}

fn table(old: &[u32], new: &[u32], old_at: usize, new_at: usize, out: &mut Vec<(usize, usize)>) {
    let width = new.len() + 1;
    // `lengths[i * width + j]`: longest common subsequence of old[i..], new[j..].
    let mut lengths = vec![0u32; (old.len() + 1) * width];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            lengths[i * width + j] = if old[i] == new[j] {
                lengths[(i + 1) * width + j + 1] + 1
            } else {
                lengths[(i + 1) * width + j].max(lengths[i * width + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < old.len() && j < new.len() {
        if old[i] == new[j] {
            out.push((old_at + i, new_at + j));
            i += 1;
            j += 1;
        } else if lengths[(i + 1) * width + j] >= lengths[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
}

/// For each element of `new` the position of the same element in `old`: first
/// along a longest common subsequence, then anywhere, because the order of
/// conditions that all have to hold means nothing.
pub(crate) fn origins<T: PartialEq + Debug>(old: &[T], new: &[T]) -> Vec<Option<usize>> {
    let classes = classes_of(old, new);
    let (before, after) = classes.split_at(old.len());
    let mut origin = vec![None; new.len()];
    let mut used = vec![false; old.len()];
    for (i, j) in longest_common_subsequence(before, after) {
        origin[j] = Some(i);
        used[i] = true;
    }
    for (j, class) in after.iter().enumerate() {
        if origin[j].is_none() {
            origin[j] = (0..old.len()).find(|&i| !used[i] && before[i] == *class);
            if let Some(i) = origin[j] {
                used[i] = true;
            }
        }
    }
    origin
}

/// How the elements that have no equal counterpart are paired into
/// modifications.
pub(crate) struct Pairing<'a, T> {
    /// Rules in order of preference: two elements belong together when a rule
    /// gives the same text for both.
    pub(crate) same_item: &'a [fn(&T) -> String],
    /// Whether two elements belong together only between the same unchanged
    /// neighbours (`false` when the rule is an identity, such as an id).
    pub(crate) same_place_only: bool,
}

/// The differences between two lists, in the order of the new list.
///
/// `classes` numbers the elements of `old` followed by those of `new` (see
/// [`classes_of`]).
pub(crate) fn edits<T: PartialEq>(
    old: &[T],
    new: &[T],
    classes: &[u32],
    pairing: &Pairing<'_, T>,
) -> Vec<Edit> {
    let (old_classes, new_classes) = classes.split_at(old.len().min(classes.len()));
    let pairs = longest_common_subsequence(old_classes, new_classes);
    edits_from(old, new, classes, &pairs, pairing)
}

/// [`edits`] for the kept positions of any alignment: pairs of equal elements,
/// increasing in both lists.
pub(crate) fn edits_from<T: PartialEq>(
    old: &[T],
    new: &[T],
    classes: &[u32],
    pairs: &[(usize, usize)],
    pairing: &Pairing<'_, T>,
) -> Vec<Edit> {
    let (old_classes, new_classes) = classes.split_at(old.len().min(classes.len()));
    // (position, gap): the gap is the number of kept elements before it.
    let mut removed = unmatched(old.len(), pairs.iter().map(|pair| pair.0));
    let mut added = unmatched(new.len(), pairs.iter().map(|pair| pair.1));
    let mut found: Vec<(usize, u8, Edit)> = Vec::new();

    pair_up(
        &mut removed,
        &mut added,
        |&(i, _)| old_classes[i],
        |&(j, _)| new_classes[j],
        |(i, _), (j, gap)| found.push((gap, 1, Edit::Moved(i, j))),
    );
    for rule in pairing.same_item {
        let place = |gap: usize| if pairing.same_place_only { gap } else { 0 };
        pair_up(
            &mut removed,
            &mut added,
            |&(i, gap)| (place(gap), rule(&old[i])),
            |&(j, gap)| (place(gap), rule(&new[j])),
            |(i, _), (j, gap)| {
                if old[i] != new[j] {
                    found.push((gap, 0, Edit::Modified(i, j)));
                }
            },
        );
    }
    found.extend(removed.iter().map(|&(i, gap)| (gap, 2, Edit::Removed(i))));
    found.extend(added.iter().map(|&(j, gap)| (gap, 3, Edit::Added(j))));
    // Stable: elements of one kind in one gap keep their order.
    found.sort_by_key(|&(gap, rank, _)| (gap, rank));
    found.into_iter().map(|(_, _, edit)| edit).collect()
}

fn unmatched(len: usize, matched: impl Iterator<Item = usize>) -> Vec<(usize, usize)> {
    let mut matched = matched.peekable();
    let mut gap = 0;
    let mut rest = Vec::new();
    for position in 0..len {
        if matched.peek() == Some(&position) {
            matched.next();
            gap += 1;
        } else {
            rest.push((position, gap));
        }
    }
    rest
}

/// Takes out of both lists the elements with equal keys, first with first.
fn pair_up<K: Eq + Hash>(
    removed: &mut Vec<(usize, usize)>,
    added: &mut Vec<(usize, usize)>,
    old_key: impl Fn(&(usize, usize)) -> K,
    new_key: impl Fn(&(usize, usize)) -> K,
    mut pair: impl FnMut((usize, usize), (usize, usize)),
) {
    if removed.is_empty() || added.is_empty() {
        return;
    }
    let mut waiting: HashMap<K, VecDeque<(usize, usize)>> = HashMap::new();
    for item in removed.iter() {
        waiting.entry(old_key(item)).or_default().push_back(*item);
    }
    let mut taken = std::collections::HashSet::new();
    added.retain(|item| {
        let Some(partner) = waiting
            .get_mut(&new_key(item))
            .and_then(VecDeque::pop_front)
        else {
            return true;
        };
        taken.insert(partner.0);
        pair(partner, *item);
        false
    });
    removed.retain(|item| !taken.contains(&item.0));
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn naive_length(old: &[u32], new: &[u32]) -> usize {
        last_row(old.iter(), new.iter(), new.len())[new.len()]
    }

    fn check(old: &[u32], new: &[u32], pairs: &[(usize, usize)]) {
        assert!(pairs.iter().all(|&(i, j)| old[i] == new[j]));
        assert!(pairs.windows(2).all(|w| w[0].0 < w[1].0 && w[0].1 < w[1].1));
        assert_eq!(pairs.len(), naive_length(old, new));
    }

    const BY_TENS: Pairing<'static, u32> = Pairing {
        same_item: &[|value| (value / 10).to_string()],
        same_place_only: true,
    };

    fn edits_of(old: &[u32], new: &[u32]) -> Vec<Edit> {
        edits(old, new, &classes_of(old, new), &BY_TENS)
    }

    #[test]
    fn edits_of_simple_lists() {
        assert_eq!(edits_of(&[10, 20], &[30, 10, 20]), [Edit::Added(0)]);
        assert_eq!(edits_of(&[30, 10, 20], &[10, 20]), [Edit::Removed(0)]);
        assert_eq!(edits_of(&[10, 20], &[11, 20]), [Edit::Modified(0, 0)]);
        assert_eq!(
            edits_of(&[10, 20], &[20, 10]).len(),
            1,
            "a swap is one move"
        );
        assert_eq!(
            edits_of(&[10, 50], &[20, 11, 50]),
            [Edit::Modified(0, 1), Edit::Added(0)]
        );
        assert_eq!(edits_of(&[10], &[20]), [Edit::Removed(0), Edit::Added(0)]);
    }

    #[test]
    fn many_equal_elements_stay_within_memory() {
        // 3000 x 3000 equal elements are more matches than MAX_MATCHES.
        let mut old = vec![1u32; 3000];
        let mut new = vec![1u32; 2900];
        old[0] = 2;
        new[2899] = 3;
        let pairs = longest_common_subsequence(&old, &new);
        check(&old, &new, &pairs);
    }

    #[test]
    fn a_long_list_of_distinct_elements_is_fast() {
        let old: Vec<u32> = (0..100_000).collect();
        let new: Vec<u32> = (0..100_000)
            .map(|i| if i % 3 == 0 { i + 200_000 } else { i })
            .collect();
        assert_eq!(longest_common_subsequence(&old, &new).len(), 66_666);
    }

    proptest! {
        #[test]
        fn every_algorithm_finds_a_longest_subsequence(
            old in prop::collection::vec(0u32..6, 0..40),
            new in prop::collection::vec(0u32..6, 0..40),
        ) {
            check(&old, &new, &longest_common_subsequence(&old, &new));
            let mut pairs = Vec::new();
            table(&old, &new, 0, 0, &mut pairs);
            check(&old, &new, &pairs);
        }

        #[test]
        fn edits_turn_the_old_list_into_the_new_one(
            old in prop::collection::vec(0u32..40, 0..30),
            new in prop::collection::vec(0u32..40, 0..30),
        ) {
            let mut kept: Vec<Option<u32>> = old.iter().copied().map(Some).collect();
            let mut result: Vec<Option<u32>> = vec![None; new.len()];
            for edit in edits_of(&old, &new) {
                match edit {
                    Edit::Added(j) => result[j] = Some(new[j]),
                    Edit::Removed(i) => kept[i] = None,
                    Edit::Modified(i, j) => {
                        prop_assert_eq!(old[i] / 10, new[j] / 10);
                        kept[i] = None;
                        result[j] = Some(new[j]);
                    }
                    Edit::Moved(i, j) => {
                        prop_assert_eq!(old[i], new[j]);
                        kept[i] = None;
                        result[j] = Some(old[i]);
                    }
                }
            }
            // What was not edited keeps its order and fills the free places.
            let mut rest = kept.into_iter().flatten();
            for slot in result.iter_mut().filter(|slot| slot.is_none()) {
                *slot = rest.next();
            }
            prop_assert_eq!(rest.next(), None);
            let result: Vec<u32> = result.into_iter().flatten().collect();
            prop_assert_eq!(result, new);
        }
    }
}
