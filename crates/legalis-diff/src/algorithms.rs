//! Advanced diff algorithms for statute comparison.
//!
//! This module implements sophisticated diff algorithms including:
//! - Myers diff algorithm
//! - Patience diff algorithm
//! - Histogram diff algorithm
//!
//! These algorithms provide more precise and intuitive diffs than simple
//! element-by-element comparison.
//!
//! # Example
//!
//! ```
//! use legalis_core::{Condition, ComparisonOp};
//! use legalis_diff::algorithms::{myers_diff, patience_diff, diff_conditions_myers};
//!
//! let old = vec![1, 2, 3, 4];
//! let new = vec![1, 3, 4, 5];
//!
//! // Use Myers algorithm
//! let myers_result = myers_diff(&old, &new);
//! assert!(myers_result.edit_distance > 0);
//!
//! // Use Patience algorithm
//! let patience_result = patience_diff(&old, &new);
//! assert!(patience_result.edit_distance > 0);
//!
//! // Apply to statute conditions
//! let old_conds = vec![Condition::Age {
//!     operator: ComparisonOp::GreaterOrEqual,
//!     value: 18,
//! }];
//! let new_conds = vec![Condition::Age {
//!     operator: ComparisonOp::GreaterOrEqual,
//!     value: 21,
//! }];
//!
//! let diff = diff_conditions_myers(&old_conds, &new_conds);
//! assert!(diff.edit_distance > 0);
//! ```

use crate::alignment::{class_number, longest_common_subsequence};
use legalis_core::Condition;
use std::collections::HashMap;

/// Represents a diff operation in the edit script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffOp<T> {
    /// Item is present in both sequences (no change).
    Keep(T),
    /// Item was removed from the old sequence.
    Delete(T),
    /// Item was added to the new sequence.
    Insert(T),
}

/// Result of a diff algorithm.
#[derive(Debug, Clone)]
pub struct DiffResult<T> {
    /// The edit script.
    pub ops: Vec<DiffOp<T>>,
    /// Edit distance (number of insertions + deletions).
    pub edit_distance: usize,
}

/// Computes the diff using the Myers algorithm.
///
/// The Myers algorithm is a classic diff algorithm that finds the shortest
/// edit script (minimum number of insertions and deletions) to transform
/// one sequence into another.
pub fn myers_diff<T: Clone + PartialEq>(old: &[T], new: &[T]) -> DiffResult<T> {
    let n = old.len();
    let m = new.len();
    let max_d = n + m;
    if max_d == 0 {
        return DiffResult {
            ops: Vec::new(),
            edit_distance: 0,
        };
    }

    let mut v: Vec<isize> = vec![0; 2 * max_d + 1];
    let mut trace: Vec<Vec<isize>> = Vec::new();

    for d in 0..=max_d {
        trace.push(v.clone());

        for k in (-(d as isize)..=(d as isize)).step_by(2) {
            let k_idx = (k + max_d as isize) as usize;
            let k_minus_idx = (k - 1 + max_d as isize) as usize;
            let k_plus_idx = (k + 1 + max_d as isize) as usize;

            let mut x = if k == -(d as isize) || (k != d as isize && v[k_minus_idx] < v[k_plus_idx])
            {
                v[k_plus_idx]
            } else {
                v[k_minus_idx] + 1
            };

            let mut y = x - k;

            while x < n as isize && y < m as isize && old[x as usize] == new[y as usize] {
                x += 1;
                y += 1;
            }

            v[k_idx] = x;

            if x >= n as isize && y >= m as isize {
                return backtrack_myers(&trace, old, new, d);
            }
        }
    }

    // Fallback (should not reach here)
    DiffResult {
        ops: Vec::new(),
        edit_distance: max_d,
    }
}

fn backtrack_myers<T: Clone + PartialEq>(
    trace: &[Vec<isize>],
    old: &[T],
    new: &[T],
    d: usize,
) -> DiffResult<T> {
    let mut ops = Vec::new();
    let mut x = old.len() as isize;
    let mut y = new.len() as isize;
    let max_d = old.len() + new.len();

    for (depth, v) in trace.iter().enumerate().take(d + 1).rev() {
        let k = x - y;
        let _k_idx = (k + max_d as isize) as usize;
        let k_minus_idx = (k - 1 + max_d as isize) as usize;
        let k_plus_idx = (k + 1 + max_d as isize) as usize;

        let prev_k = if k == -(depth as isize)
            || (k != depth as isize
                && k_minus_idx < v.len()
                && k_plus_idx < v.len()
                && v[k_minus_idx] < v[k_plus_idx])
        {
            k + 1
        } else {
            k - 1
        };

        let prev_k_idx = (prev_k + max_d as isize) as usize;
        let prev_x = if prev_k_idx < v.len() {
            v[prev_k_idx]
        } else {
            0
        };
        let prev_y = prev_x - prev_k;

        while x > prev_x && y > prev_y {
            ops.push(DiffOp::Keep(old[(x - 1) as usize].clone()));
            x -= 1;
            y -= 1;
        }

        if depth > 0 {
            if x == prev_x {
                ops.push(DiffOp::Insert(new[(y - 1) as usize].clone()));
                y -= 1;
            } else {
                ops.push(DiffOp::Delete(old[(x - 1) as usize].clone()));
                x -= 1;
            }
        }
    }

    ops.reverse();
    let edit_distance = ops
        .iter()
        .filter(|op| !matches!(op, DiffOp::Keep(_)))
        .count();

    DiffResult { ops, edit_distance }
}

/// Computes the diff using the Patience algorithm (B. Cohen, as in
/// `git diff --patience`).
///
/// The common head and tail of the lists are matched first. In what is left,
/// the elements that occur exactly once in each list are the candidate
/// anchors; a longest increasing subsequence of their positions (patience
/// sorting, O(k log k)) is kept, and the regions between the anchors are
/// treated in the same way. A region without such an element gets the shortest
/// edit script.
///
/// Elements only need `PartialEq`, so numbering them takes
/// O((n + m) * distinct) comparisons.
pub fn patience_diff<T: Clone + PartialEq>(old: &[T], new: &[T]) -> DiffResult<T> {
    let (a, b) = number(old, new);
    script(old, new, &patience_matches(&a, &b))
}

/// Computes the diff using the Histogram algorithm (`git diff --histogram`,
/// introduced in JGit's `HistogramDiff`).
///
/// In each region the run of common elements that contains the element with
/// the fewest occurrences in the old region (longer runs preferred) is matched
/// and the regions on both sides are treated in the same way. Elements that
/// occur more than 64 times are not used as anchors; a region whose common
/// elements are all that frequent gets the shortest edit script.
///
/// ```
/// use legalis_diff::algorithms::histogram_diff;
///
/// let result = histogram_diff(&["a", "b", "c"], &["a", "x", "c"]);
/// assert_eq!(result.edit_distance, 2);
/// ```
pub fn histogram_diff<T: Clone + PartialEq>(old: &[T], new: &[T]) -> DiffResult<T> {
    let (a, b) = number(old, new);
    script(old, new, &histogram_matches(&a, &b))
}

/// Longest run of occurrences an element may have to anchor a histogram diff.
const MAX_CHAIN: usize = 64;
/// Largest `n + m` for which the trace of Myers is kept in memory; longer
/// regions use the linear-space search of [`crate::alignment`], which gives a
/// shortest edit script as well.
const MAX_MYERS: usize = 4096;

/// Numbers two lists so that equal elements have equal numbers.
fn number<T: PartialEq>(old: &[T], new: &[T]) -> (Vec<u32>, Vec<u32>) {
    let mut representatives: Vec<&T> = Vec::new();
    let mut numbers: Vec<u32> = old
        .iter()
        .chain(new)
        .map(|item| {
            let found = representatives.iter().position(|seen| *seen == item);
            let at = found.unwrap_or_else(|| {
                representatives.push(item);
                representatives.len() - 1
            });
            class_number(at)
        })
        .collect();
    let new_numbers = numbers.split_off(old.len());
    (numbers, new_numbers)
}

/// The edit script that keeps exactly the matched positions.
fn script<T: Clone>(old: &[T], new: &[T], matches: &[(usize, usize)]) -> DiffResult<T> {
    let mut ops = Vec::with_capacity(old.len() + new.len() - matches.len());
    let (mut i, mut j) = (0, 0);
    let end = (old.len(), new.len());
    for &(x, y) in matches.iter().chain(std::iter::once(&end)) {
        ops.extend(old[i..x].iter().cloned().map(DiffOp::Delete));
        ops.extend(new[j..y].iter().cloned().map(DiffOp::Insert));
        if x < old.len() {
            ops.push(DiffOp::Keep(old[x].clone()));
        }
        (i, j) = (x + 1, y + 1);
    }
    let edit_distance = old.len() + new.len() - 2 * matches.len();
    DiffResult { ops, edit_distance }
}

/// The positions kept by an edit script.
pub(crate) fn matches_of<T>(ops: &[DiffOp<T>]) -> Vec<(usize, usize)> {
    let (mut i, mut j) = (0, 0);
    let mut matches = Vec::new();
    for op in ops {
        match op {
            DiffOp::Keep(_) => {
                matches.push((i, j));
                i += 1;
                j += 1;
            }
            DiffOp::Delete(_) => i += 1,
            DiffOp::Insert(_) => j += 1,
        }
    }
    matches
}

/// The positions a shortest edit script keeps.
pub(crate) fn myers_matches(a: &[u32], b: &[u32]) -> Vec<(usize, usize)> {
    if a.len() + b.len() <= MAX_MYERS {
        matches_of(&myers_diff(a, b).ops)
    } else {
        longest_common_subsequence(a, b)
    }
}

/// Positions in both lists: `a_start..a_end` and `b_start..b_end`.
#[derive(Clone, Copy)]
struct Region {
    a_start: usize,
    a_end: usize,
    b_start: usize,
    b_end: usize,
}

impl Region {
    fn whole(a: &[u32], b: &[u32]) -> Self {
        Self {
            a_start: 0,
            a_end: a.len(),
            b_start: 0,
            b_end: b.len(),
        }
    }

    /// Matches the common head and tail and returns what is left.
    fn trim(mut self, a: &[u32], b: &[u32], out: &mut Vec<(usize, usize)>) -> Self {
        while self.a_start < self.a_end
            && self.b_start < self.b_end
            && a[self.a_start] == b[self.b_start]
        {
            out.push((self.a_start, self.b_start));
            self.a_start += 1;
            self.b_start += 1;
        }
        while self.a_start < self.a_end
            && self.b_start < self.b_end
            && a[self.a_end - 1] == b[self.b_end - 1]
        {
            self.a_end -= 1;
            self.b_end -= 1;
            out.push((self.a_end, self.b_end));
        }
        self
    }

    fn is_one_sided(self) -> bool {
        self.a_start == self.a_end || self.b_start == self.b_end
    }

    fn fall_back(self, a: &[u32], b: &[u32], out: &mut Vec<(usize, usize)>) {
        let found = myers_matches(&a[self.a_start..self.a_end], &b[self.b_start..self.b_end]);
        out.extend(
            found
                .into_iter()
                .map(|(i, j)| (i + self.a_start, j + self.b_start)),
        );
    }
}

/// The positions the Patience algorithm keeps.
pub(crate) fn patience_matches(a: &[u32], b: &[u32]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut work = vec![Region::whole(a, b)];
    while let Some(region) = work.pop() {
        let region = region.trim(a, b, &mut out);
        if region.is_one_sided() {
            continue;
        }
        let common = find_unique_common(
            &a[region.a_start..region.a_end],
            &b[region.b_start..region.b_end],
        );
        let anchors = longest_increasing_subsequence(&common);
        if anchors.is_empty() {
            region.fall_back(a, b, &mut out);
            continue;
        }
        let mut next = region;
        for (i, j) in anchors {
            let (i, j) = (i + region.a_start, j + region.b_start);
            out.push((i, j));
            work.push(Region {
                a_end: i,
                b_end: j,
                ..next
            });
            next.a_start = i + 1;
            next.b_start = j + 1;
        }
        work.push(next);
    }
    out.sort_unstable();
    out
}

/// The positions the Histogram algorithm keeps.
pub(crate) fn histogram_matches(a: &[u32], b: &[u32]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut work = vec![Region::whole(a, b)];
    while let Some(region) = work.pop() {
        let region = region.trim(a, b, &mut out);
        if region.is_one_sided() {
            continue;
        }
        let mut occurrences: HashMap<u32, Vec<usize>> = HashMap::new();
        for (i, class) in a.iter().enumerate().take(region.a_end).skip(region.a_start) {
            occurrences.entry(*class).or_default().push(i);
        }
        let count = |class: u32| occurrences.get(&class).map_or(0, Vec::len);
        // (start in a, start in b, length)
        let mut best = (0, 0, 0);
        let mut best_count = MAX_CHAIN + 1;
        let mut shared = false;
        let mut j = region.b_start;
        while j < region.b_end {
            let mut next = j + 1;
            let Some(positions) = occurrences.get(&b[j]) else {
                j = next;
                continue;
            };
            shared = true;
            if positions.len() <= best_count.min(MAX_CHAIN) {
                for &i in positions {
                    let (mut x, mut y) = (i, j);
                    while x > region.a_start && y > region.b_start && a[x - 1] == b[y - 1] {
                        x -= 1;
                        y -= 1;
                    }
                    let (mut end_x, mut end_y) = (i + 1, j + 1);
                    while end_x < region.a_end && end_y < region.b_end && a[end_x] == b[end_y] {
                        end_x += 1;
                        end_y += 1;
                    }
                    let rarest = a[x..end_x].iter().map(|&c| count(c)).min().unwrap_or(0);
                    next = next.max(end_y);
                    if best.2 < end_x - x || rarest < best_count {
                        best = (x, y, end_x - x);
                        best_count = rarest;
                    }
                }
            }
            j = next;
        }
        let (x, y, length) = best;
        if length == 0 {
            if shared {
                region.fall_back(a, b, &mut out);
            }
            continue;
        }
        out.extend((0..length).map(|k| (x + k, y + k)));
        work.push(Region {
            a_end: x,
            b_end: y,
            ..region
        });
        work.push(Region {
            a_start: x + length,
            b_start: y + length,
            ..region
        });
    }
    out.sort_unstable();
    out
}

/// The pairs of positions of the elements that occur exactly once in `old` and
/// exactly once in `new`, in the order of `old`.
fn find_unique_common(old: &[u32], new: &[u32]) -> Vec<(usize, usize)> {
    // (occurrences, last position)
    let mut in_new: HashMap<u32, (usize, usize)> = HashMap::new();
    for (j, class) in new.iter().enumerate() {
        let entry = in_new.entry(*class).or_default();
        *entry = (entry.0 + 1, j);
    }
    let mut in_old: HashMap<u32, usize> = HashMap::new();
    for class in old {
        *in_old.entry(*class).or_default() += 1;
    }
    old.iter()
        .enumerate()
        .filter(|(_, class)| in_old.get(class) == Some(&1))
        .filter_map(|(i, class)| match in_new.get(class) {
            Some(&(1, j)) => Some((i, j)),
            _ => None,
        })
        .collect()
}

/// A longest subsequence of `pairs` (given in the order of their first
/// component) that increases in the second, by patience sorting.
fn longest_increasing_subsequence(pairs: &[(usize, usize)]) -> Vec<(usize, usize)> {
    // `tops[k]` is the pair ending the best subsequence of length k + 1.
    let mut tops: Vec<usize> = Vec::new();
    let mut previous: Vec<Option<usize>> = Vec::with_capacity(pairs.len());
    for (at, &(_, j)) in pairs.iter().enumerate() {
        let pile = tops.partition_point(|&top| pairs[top].1 < j);
        previous.push(pile.checked_sub(1).map(|below| tops[below]));
        if pile == tops.len() {
            tops.push(at);
        } else {
            tops[pile] = at;
        }
    }
    let mut result = Vec::with_capacity(tops.len());
    let mut next = tops.last().copied();
    while let Some(at) = next {
        result.push(pairs[at]);
        next = previous[at];
    }
    result.reverse();
    result
}

/// Computes diff for statute preconditions using Myers algorithm.
pub fn diff_conditions_myers(old: &[Condition], new: &[Condition]) -> DiffResult<Condition> {
    myers_diff(old, new)
}

/// Computes diff for statute preconditions using Patience algorithm.
pub fn diff_conditions_patience(old: &[Condition], new: &[Condition]) -> DiffResult<Condition> {
    patience_diff(old, new)
}

/// Computes diff for statute preconditions using the Histogram algorithm.
pub fn diff_conditions_histogram(old: &[Condition], new: &[Condition]) -> DiffResult<Condition> {
    histogram_diff(old, new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_myers_diff_simple() {
        let old = vec![1, 2, 3];
        let new = vec![1, 3, 4];

        let result = myers_diff(&old, &new);

        assert!(result.edit_distance > 0);
    }

    #[test]
    fn test_myers_diff_identical() {
        let seq = vec![1, 2, 3];
        let result = myers_diff(&seq, &seq);

        assert_eq!(result.edit_distance, 0);
        assert_eq!(result.ops.len(), 3);
    }

    #[test]
    fn test_myers_diff_empty() {
        let old: Vec<i32> = vec![];
        let new = vec![1, 2, 3];

        let result = myers_diff(&old, &new);
        assert_eq!(result.edit_distance, 3);
    }

    #[test]
    fn test_patience_diff_simple() {
        let old = vec![1, 2, 3];
        let new = vec![1, 3, 4];

        let result = patience_diff(&old, &new);
        assert!(result.edit_distance > 0);
    }

    #[test]
    fn test_patience_diff_identical() {
        let seq = vec![1, 2, 3];
        let result = patience_diff(&seq, &seq);

        assert_eq!(result.edit_distance, 0);
    }

    #[test]
    fn test_patience_diff_empty() {
        let old: Vec<i32> = vec![];
        let new = vec![1, 2, 3];

        let result = patience_diff(&old, &new);
        assert_eq!(result.edit_distance, 3);
    }

    #[test]
    fn test_find_unique_common() {
        let old = vec![1, 2, 3, 4];
        let new = vec![2, 3, 4, 5];

        let common = find_unique_common(&old, &new);
        assert!(!common.is_empty());
    }

    #[test]
    fn test_lis_basic() {
        let pairs = vec![(0, 0), (1, 1), (2, 2)];
        let lis = longest_increasing_subsequence(&pairs);

        assert_eq!(lis.len(), 3);
    }

    #[test]
    fn test_lis_empty() {
        let pairs: Vec<(usize, usize)> = vec![];
        let lis = longest_increasing_subsequence(&pairs);

        assert!(lis.is_empty());
    }

    #[test]
    fn test_diff_ops_keep() {
        let old = vec![1, 2, 3];
        let new = vec![1, 2, 3];

        let result = myers_diff(&old, &new);
        let keep_count = result
            .ops
            .iter()
            .filter(|op| matches!(op, DiffOp::Keep(_)))
            .count();

        assert_eq!(keep_count, 3);
    }

    #[test]
    fn test_condition_diff_myers() {
        use legalis_core::{ComparisonOp, Condition};

        let old = vec![
            Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: 18,
            },
            Condition::Income {
                operator: ComparisonOp::LessOrEqual,
                value: 3_000_000,
            },
        ];

        let new = vec![
            Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: 21,
            },
            Condition::Income {
                operator: ComparisonOp::LessOrEqual,
                value: 3_000_000,
            },
        ];

        let result = diff_conditions_myers(&old, &new);
        assert!(result.edit_distance > 0);
    }

    /// Length of a longest common subsequence by the textbook table.
    fn lcs_length(a: &[u8], b: &[u8]) -> usize {
        let mut row = vec![0; b.len() + 1];
        for x in a {
            let mut diagonal = 0;
            for (j, y) in b.iter().enumerate() {
                let above = row[j + 1];
                row[j + 1] = if x == y {
                    diagonal + 1
                } else {
                    above.max(row[j])
                };
                diagonal = above;
            }
        }
        row[b.len()]
    }

    fn check(a: &[u8], b: &[u8], result: &DiffResult<u8>) {
        let (mut old, mut new, mut edits) = (Vec::new(), Vec::new(), 0);
        for op in &result.ops {
            match op {
                DiffOp::Keep(x) => {
                    old.push(*x);
                    new.push(*x);
                }
                DiffOp::Delete(x) => {
                    old.push(*x);
                    edits += 1;
                }
                DiffOp::Insert(x) => {
                    new.push(*x);
                    edits += 1;
                }
            }
        }
        assert_eq!((old.as_slice(), new.as_slice()), (a, b));
        assert_eq!(edits, result.edit_distance);
    }

    proptest::proptest! {
        #[test]
        fn every_script_rebuilds_both_lists(
            a in proptest::collection::vec(0u8..6, 0..40),
            b in proptest::collection::vec(0u8..6, 0..40),
        ) {
            let shortest = a.len() + b.len() - 2 * lcs_length(&a, &b);
            let myers = myers_diff(&a, &b);
            check(&a, &b, &myers);
            assert_eq!(myers.edit_distance, shortest);
            for other in [patience_diff(&a, &b), histogram_diff(&a, &b)] {
                check(&a, &b, &other);
                assert!(other.edit_distance >= shortest);
            }
        }
    }

    #[test]
    fn histogram_anchors_on_the_rarest_element() {
        // "f" occurs once, "{" three times: "f" is kept although matching the
        // braces would keep more.
        let old = ["f", "{", "{", "{"];
        let new = ["{", "{", "{", "f"];
        assert_eq!(histogram_diff(&old, &new).edit_distance, 6);
        // More than 64 occurrences on every common element: shortest script.
        let many = [1u8; 100];
        let mut other = [1u8; 101];
        other[50] = 2;
        other[0] = 3;
        other[100] = 4;
        let shortest = many.len() + other.len() - 2 * lcs_length(&many, &other);
        assert_eq!(histogram_diff(&many, &other).edit_distance, shortest);
    }

    #[test]
    fn a_long_list_of_distinct_elements_keeps_the_common_ones() {
        let old: Vec<u32> = (0..6000).collect();
        let new: Vec<u32> = (1..6001).collect();
        for result in [patience_diff(&old, &new), histogram_diff(&old, &new)] {
            assert_eq!(result.edit_distance, 2);
        }
    }

    #[test]
    fn test_condition_diff_patience() {
        use legalis_core::{ComparisonOp, Condition};

        let old = vec![Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        }];

        let new = vec![Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        }];

        let result = diff_conditions_patience(&old, &new);
        assert_eq!(result.edit_distance, 0);
    }
}
