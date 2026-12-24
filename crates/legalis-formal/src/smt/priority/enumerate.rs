//! The cross check: the same optimisation by enumerating every set of
//! kept rules. Independent of the solver; used only on small groups.

use super::stratified::Component;

/// What enumeration finds: the best number of kept rules per stratum, and
/// for each rule whether every best set keeps it (`Some(true)`), drops it
/// (`Some(false)`) or neither (`None`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Exhausted {
    pub(crate) best: Vec<usize>,
    pub(crate) forced: Vec<Option<bool>>,
}

/// Enumerates every set of rules of `component`. `None` if it has more
/// than `limit` rules (or more than fit in a mask).
pub(crate) fn exhaust(component: &Component, limit: usize) -> Option<Exhausted> {
    let n = component.rules;
    if n > limit || n >= 31 {
        return None;
    }
    let mut adjacent = vec![0u32; n];
    for (a, b) in &component.edges {
        let (Some(_), Some(_)) = (adjacent.get(*a), adjacent.get(*b)) else {
            return None;
        };
        if let Some(m) = adjacent.get_mut(*a) {
            *m |= 1 << *b;
        }
        if let Some(m) = adjacent.get_mut(*b) {
            *m |= 1 << *a;
        }
    }
    let strata: Vec<u32> = component
        .strata
        .iter()
        .map(|s| s.iter().fold(0u32, |m, r| m | (1 << *r)))
        .collect();
    let mut best: Option<Vec<usize>> = None;
    let mut always = 0u32;
    let mut ever = 0u32;
    for mask in 0u32..(1u32 << n) {
        let independent = adjacent
            .iter()
            .enumerate()
            .all(|(v, adj)| mask & (1 << v) == 0 || adj & mask == 0);
        if !independent {
            continue;
        }
        let counts: Vec<usize> = strata
            .iter()
            .map(|s| (s & mask).count_ones() as usize)
            .collect();
        match &best {
            Some(b) if counts < *b => {}
            Some(b) if counts == *b => {
                always &= mask;
                ever |= mask;
            }
            _ => {
                best = Some(counts);
                always = mask;
                ever = mask;
            }
        }
    }
    let best = best?;
    let forced = (0..n)
        .map(|v| {
            let bit = 1u32 << v;
            if always & bit != 0 {
                Some(true)
            } else if ever & bit == 0 {
                Some(false)
            } else {
                None
            }
        })
        .collect();
    Some(Exhausted { best, forced })
}
