//! Sentence alignment by sentence lengths.
//!
//! W. A. Gale and K. W. Church, "A Program for Aligning Sentences in
//! Bilingual Corpora", Computational Linguistics 19(1), 1993: a dynamic
//! program over beads of one or two sentences on each side, with the cost
//! `-ln(P(bead) * P(delta))`, the bead priors of their Table 5 and, as in the
//! program printed in their appendix,
//! `delta = (c * l1 - l2) / sqrt(s2 * (l1 + l2 / c) / 2)` with `s2 = 6.8`,
//! lengths counted in characters.

use crate::special::two_sided_normal;

const S2: f64 = 6.8;
/// The beads: (sentences of the reference, sentences of the translation,
/// prior probability). The priors of 1-0 / 0-1 and 2-1 / 1-2 are stated in
/// the paper for both members of the pair together.
const BEADS: [(usize, usize, f64); 6] = [
    (1, 1, 0.89),
    (1, 0, 0.0099),
    (0, 1, 0.0099),
    (2, 1, 0.089),
    (1, 2, 0.089),
    (2, 2, 0.011),
];
/// Largest dynamic-programming table (product of the sentence counts).
pub(crate) const MAX_CELLS: usize = 4_000_000;

/// One bead of an alignment.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Bead {
    pub(crate) reference: std::ops::Range<usize>,
    pub(crate) translation: std::ops::Range<usize>,
    /// The probability that a translation differs in length at least this much
    /// from what is expected; 0 for a sentence without a counterpart.
    pub(crate) probability: f64,
}

/// Probability of a length difference for a bead of `l1` and `l2` characters.
fn length_probability(l1: usize, l2: usize, ratio: f64) -> f64 {
    if l1 == 0 && l2 == 0 {
        return 1.0;
    }
    let (l1, l2) = (l1 as f64, l2 as f64);
    let mean = (l1 + l2 / ratio) / 2.0;
    two_sided_normal((ratio * l1 - l2) / (S2 * mean).sqrt())
}

/// Aligns two lists of sentence lengths. `ratio` is the expected number of
/// characters of the translation for one of the reference; it must be finite
/// and positive. `None` when the table would be larger than [`MAX_CELLS`].
pub(crate) fn align(reference: &[usize], translation: &[usize], ratio: f64) -> Option<Vec<Bead>> {
    let (n, m) = (reference.len(), translation.len());
    if (n + 1).checked_mul(m + 1)? > MAX_CELLS {
        return None;
    }
    let width = m + 1;
    let mut cost = vec![f64::INFINITY; (n + 1) * width];
    let mut back = vec![0u8; (n + 1) * width];
    cost[0] = 0.0;
    for i in 0..=n {
        for j in 0..=m {
            for (kind, &(di, dj, prior)) in (0u8..).zip(BEADS.iter()) {
                if i < di || j < dj {
                    continue;
                }
                let l1: usize = reference[i - di..i].iter().sum();
                let l2: usize = translation[j - dj..j].iter().sum();
                // Bounded away from zero so that a path always has a cost.
                let probability = length_probability(l1, l2, ratio).max(1e-300);
                let total = cost[(i - di) * width + j - dj] - prior.ln() - probability.ln();
                if total < cost[i * width + j] {
                    cost[i * width + j] = total;
                    back[i * width + j] = kind;
                }
            }
        }
    }
    let (mut i, mut j) = (n, m);
    let mut beads = Vec::new();
    while i > 0 || j > 0 {
        let (di, dj, _) = BEADS[usize::from(back[i * width + j])];
        let probability = if di == 0 || dj == 0 {
            0.0
        } else {
            let l1: usize = reference[i - di..i].iter().sum();
            let l2: usize = translation[j - dj..j].iter().sum();
            length_probability(l1, l2, ratio)
        };
        beads.push(Bead {
            reference: i - di..i,
            translation: j - dj..j,
            probability,
        });
        i -= di;
        j -= dj;
    }
    beads.reverse();
    Some(beads)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(beads: &[Bead]) -> Vec<(usize, usize)> {
        beads
            .iter()
            .map(|b| (b.reference.len(), b.translation.len()))
            .collect()
    }

    #[test]
    fn merged_and_missing_sentences_are_found() {
        // The second and third reference sentences were translated as one.
        let beads = align(&[40, 30, 35, 90], &[42, 63, 88], 1.0).expect("small");
        assert_eq!(shape(&beads), [(1, 1), (2, 1), (1, 1)]);
        // Sentences without a counterpart are unlikely in this model (their
        // length counts against them as well), and have no probability.
        let beads = align(&[], &[20, 30], 1.0).expect("small");
        assert_eq!(shape(&beads), [(0, 1), (0, 1)]);
        assert_eq!(beads[1].probability, 0.0);
        assert!(align(&[], &[], 1.0).expect("empty").is_empty());
    }

    #[test]
    fn the_probability_is_the_two_sided_normal_tail() {
        // delta = (60 - 80) / sqrt(6.8 * 70) = -0.916698...;
        // Python: math.erfc(abs(delta) / math.sqrt(2)) = 0.3593006539...
        let delta: f64 = (60.0 - 80.0) / (6.8_f64 * 70.0).sqrt();
        assert!((delta + 0.916_698_497_03).abs() < 1e-8);
        let got = length_probability(60, 80, 1.0);
        assert!((got - 0.359_300_653_9).abs() < 1e-9, "{got}");
    }
}
