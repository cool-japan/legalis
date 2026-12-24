//! The order of the three principles between two statutes, and the strata
//! of a group of conflicting statutes.

use legalis_core::formal::Standing;

use super::answer::{Precedence, Principle, SpecificityRelation};
use super::options::SpecificityMode;

/// How `a` and `b` compare: lex superior first, then lex specialis, then
/// lex posterior; the first that tells them apart decides. `derived` is
/// the derived specificity in that mode (asked only for the same rank).
pub(crate) fn precedence(
    (a, sa): (usize, &Standing),
    (b, sb): (usize, &Standing),
    mode: SpecificityMode,
    derived: Option<&SpecificityRelation>,
) -> Precedence {
    let prevails = |winner: usize, principle: Principle| Precedence::Prevails {
        winner,
        loser: if winner == a { b } else { a },
        principle,
    };
    if sa.rank() != sb.rank() {
        return prevails(
            if sa.rank() > sb.rank() { a } else { b },
            Principle::Superior,
        );
    }
    let specificity = match mode {
        SpecificityMode::Derived => match derived {
            Some(SpecificityRelation::MoreSpecific { narrower, .. }) => {
                return prevails(*narrower, Principle::Specialis);
            }
            Some(SpecificityRelation::Equivalent) => "they apply in exactly the same cases",
            Some(SpecificityRelation::Incomparable) => {
                "neither applies only within the other (each applies in a case where the other does not)"
            }
            Some(SpecificityRelation::Undecided { .. }) | None => {
                "their derived specificity was not decided"
            }
        },
        _ => {
            if sa.specificity() != sb.specificity() {
                return prevails(
                    if sa.specificity() > sb.specificity() {
                        a
                    } else {
                        b
                    },
                    Principle::Specialis,
                );
            }
            "they have the same number of conditions"
        }
    };
    let posterior = match (sa.effective_day(), sb.effective_day()) {
        (Some(da), Some(db)) if da != db => {
            return prevails(if da > db { a } else { b }, Principle::Posterior);
        }
        (Some(_), Some(_)) => "they take effect on the same day",
        _ => "the day one of them takes effect is not recorded",
    };
    Precedence::Tied {
        reason: format!("the same rank; {specificity}; {posterior}"),
    }
}

/// A conflicting pair in local numbering, with the winner and the
/// principle when one prevails.
pub(crate) type Pair = (usize, usize, Option<(usize, Principle)>);

fn find(parent: &mut [usize], mut x: usize) -> usize {
    // Iterative, with path halving: no recursion over the group.
    while let Some(&p) = parent.get(x) {
        if p == x {
            break;
        }
        let grand = parent.get(p).copied().unwrap_or(p);
        if let Some(slot) = parent.get_mut(x) {
            *slot = grand;
        }
        x = grand;
    }
    x
}

/// The strata of a group of `rules` statutes (local numbering) given the
/// precedence of every conflicting pair: tied statutes share a stratum,
/// a statute that prevails is in a higher stratum than the one that
/// yields, and each stratum is as high as the order allows. `Err` names
/// why no such strata exist.
/// `ids` are the statute positions of the local rules, for the message.
pub(crate) fn strata(ids: &[usize], pairs: &[Pair]) -> Result<Vec<Vec<usize>>, String> {
    let rules = ids.len();
    let id = |r: usize| ids.get(r).copied().unwrap_or(r);
    let mut parent: Vec<usize> = (0..rules).collect();
    for (a, b, decided) in pairs {
        if decided.is_none() {
            let (ra, rb) = (find(&mut parent, *a), find(&mut parent, *b));
            if let Some(slot) = parent.get_mut(ra) {
                *slot = rb;
            }
        }
    }
    let class: Vec<usize> = (0..rules).map(|r| find(&mut parent, r)).collect();
    let of = |r: usize| class.get(r).copied().unwrap_or(r);
    // Edges between classes: winner above loser.
    let mut out_edges: Vec<Vec<usize>> = vec![Vec::new(); rules];
    let mut indegree = vec![0usize; rules];
    for (a, b, decided) in pairs {
        let Some((winner, principle)) = decided else {
            continue;
        };
        let loser = if winner == a { *b } else { *a };
        let (cw, cl) = (of(*winner), of(loser));
        if cw == cl {
            return Err(format!(
                "statute {} prevails over statute {} by {principle}, \
                 but a chain of ties joins them",
                id(*winner),
                id(loser)
            ));
        }
        if let Some(list) = out_edges.get_mut(cw) {
            list.push(cl);
        }
        if let Some(d) = indegree.get_mut(cl) {
            *d += 1;
        }
    }
    // Longest-path layering of the classes (Kahn).
    let roots: Vec<usize> = (0..rules).filter(|r| of(*r) == *r).collect();
    let mut layer = vec![0usize; rules];
    let mut queue: Vec<usize> = roots
        .iter()
        .copied()
        .filter(|c| indegree.get(*c) == Some(&0))
        .collect();
    let mut done = 0usize;
    while let Some(c) = queue.pop() {
        done += 1;
        let here = layer.get(c).copied().unwrap_or(0);
        let next = out_edges.get(c).cloned().unwrap_or_default();
        for d in next {
            if let Some(l) = layer.get_mut(d) {
                *l = (*l).max(here + 1);
            }
            if let Some(n) = indegree.get_mut(d) {
                *n -= 1;
                if *n == 0 {
                    queue.push(d);
                }
            }
        }
    }
    if done != roots.len() {
        return Err("the priorities among these rules go round in a circle".to_string());
    }
    let height = (0..rules)
        .map(|r| layer.get(of(r)).copied().unwrap_or(0))
        .max()
        .map_or(0, |h| h + 1);
    let mut out: Vec<Vec<usize>> = vec![Vec::new(); height];
    for r in 0..rules {
        let l = layer.get(of(r)).copied().unwrap_or(0);
        if let Some(s) = out.get_mut(l) {
            s.push(r);
        }
    }
    Ok(out)
}
