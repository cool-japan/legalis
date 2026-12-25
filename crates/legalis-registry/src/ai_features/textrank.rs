//! Extractive summarisation with TextRank.
//!
//! Source: R. Mihalcea and P. Tarau, "TextRank: Bringing Order into Texts",
//! EMNLP 2004, section 4 (sentence extraction). Every sentence is a vertex;
//! the weight of the edge between two sentences is their content overlap
//!
//! ```text
//! sim(Si, Sj) = |{w : w in Si and w in Sj}| / (ln|Si| + ln|Sj|)
//! ```
//!
//! (|S| counts the words of S; the overlap counts distinct shared words).
//! The paper leaves the case `ln|Si| + ln|Sj| = 0` (two one-word sentences)
//! open; here the similarity is then the overlap itself (0 or 1). Scores
//! are the weighted PageRank fixpoint of equation (2) of the paper,
//!
//! ```text
//! WS(Vi) = (1 - d) + d * sum_{j in In(Vi)} w_ji / (sum_{k in Out(Vj)} w_jk) * WS(Vj)
//! ```
//!
//! with d = 0.85, iterated from all ones until no score changes by more
//! than [`CONVERGENCE`] (the paper's threshold 0.0001) or [`MAX_ITERATIONS`]
//! rounds have run.

use std::collections::HashSet;

/// Damping factor (the paper's d).
pub const DAMPING: f64 = 0.85;

/// Convergence threshold of the iteration (the paper's 0.0001).
pub const CONVERGENCE: f64 = 1e-4;

/// Upper bound of iterations.
pub const MAX_ITERATIONS: usize = 200;

/// The similarity of two tokenised sentences (see the module documentation).
#[must_use]
pub fn sentence_similarity(a: &[String], b: &[String]) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let set_a: HashSet<&String> = a.iter().collect();
    let set_b: HashSet<&String> = b.iter().collect();
    let overlap = set_a.intersection(&set_b).count() as f64;
    if overlap == 0.0 {
        return 0.0;
    }
    let denominator = (a.len() as f64).ln() + (b.len() as f64).ln();
    if denominator <= 0.0 {
        overlap
    } else {
        overlap / denominator
    }
}

/// TextRank scores of `sentences` (one per sentence, in input order).
#[must_use]
pub fn textrank_scores(sentences: &[Vec<String>]) -> Vec<f64> {
    let n = sentences.len();
    let mut weights = vec![vec![0.0; n]; n];
    for i in 0..n {
        for j in (i + 1)..n {
            let w = sentence_similarity(&sentences[i], &sentences[j]);
            weights[i][j] = w;
            weights[j][i] = w;
        }
    }
    let out_sums: Vec<f64> = weights.iter().map(|row| row.iter().sum()).collect();
    let mut scores = vec![1.0; n];
    for _ in 0..MAX_ITERATIONS {
        let mut next = vec![1.0 - DAMPING; n];
        for (i, slot) in next.iter_mut().enumerate() {
            let mut sum = 0.0;
            for j in 0..n {
                if weights[j][i] > 0.0 && out_sums[j] > 0.0 {
                    sum += weights[j][i] / out_sums[j] * scores[j];
                }
            }
            *slot += DAMPING * sum;
        }
        let change = next
            .iter()
            .zip(&scores)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f64::max);
        scores = next;
        if change <= CONVERGENCE {
            break;
        }
    }
    scores
}

/// The indexes of the `count` best-scored sentences, in input order. Ties
/// go to the earlier sentence.
#[must_use]
pub fn top_sentences(scores: &[f64], count: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..scores.len()).collect();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]).then(a.cmp(&b)));
    order.truncate(count);
    order.sort_unstable();
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn similarity_follows_the_paper() {
        // 2 shared words; ln 4 + ln 3.
        let a = tokens("tax credit for parents");
        let b = tokens("parents tax relief");
        let expected = 2.0 / (4f64.ln() + 3f64.ln());
        assert!((sentence_similarity(&a, &b) - expected).abs() < 1e-12);
        assert_eq!(sentence_similarity(&tokens("tax"), &tokens("tax")), 1.0);
        assert_eq!(sentence_similarity(&a, &tokens("unrelated words")), 0.0);
    }

    #[test]
    fn scores_match_an_independent_computation() {
        // Values computed independently with python3 (numpy-free power
        // iteration of the paper's equation (2), d = 0.85, threshold 1e-4,
        // same similarity) for these four sentences.
        let sentences = vec![
            tokens("parents receive a monthly child benefit"),
            tokens("the child benefit is paid monthly to parents"),
            tokens("the benefit ends when the child turns eighteen"),
            tokens("appeals go to the social court"),
        ];
        let scores = textrank_scores(&sentences);
        let expected = [0.997_397_7, 1.443_949_8, 0.984_953_7, 0.573_698_9];
        for (got, want) in scores.iter().zip(expected) {
            assert!((got - want).abs() < 1e-6, "{scores:?}");
        }
        assert_eq!(top_sentences(&scores, 2), vec![0, 1]);
    }

    #[test]
    fn edge_cases() {
        assert!(textrank_scores(&[]).is_empty());
        assert_eq!(textrank_scores(&[tokens("alone")]), vec![1.0 - DAMPING]);
        assert_eq!(top_sentences(&[0.5, 0.5, 0.9], 2), vec![0, 2]);
    }
}
