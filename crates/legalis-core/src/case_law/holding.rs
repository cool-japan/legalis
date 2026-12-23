//! Polarity analysis of holdings, used to detect conflicting precedents.
//!
//! A holding is split into clauses at punctuation and at contrast words
//! ("but", "however", "although", "whereas", "except"). Every clause gets
//!
//! * a **polarity**: the parity of the negations in it. Negations are the
//!   cue words `not`, `no`, `never`, `cannot`, `neither`, `nor`, `without`,
//!   `non`, `none`, `nothing`, any contraction ending in `n't`, and the
//!   words of [`NEGATIVE_WORDS`] (`invalid`, `unlawful`, `prohibited`, ...),
//!   which stand for a negated positive word. Matching is on whole words,
//!   so `notice` and `note` are not negations. Two negations cancel
//!   ("not unlawful" is positive);
//! * a **content set**: its remaining words, without stop words and
//!   negation cues, with the negative words replaced by their positive
//!   counterpart and a light plural / past-tense stemming.
//!
//! Two clauses conflict when their polarities differ and their content
//! sets say the same thing: at least 60 % of the smaller set is shared
//! and, unless the smaller set has a single word, at least two words are.
//!
//! This is a lexical analysis of English text: it knows nothing about
//! scope of negation inside a clause ("not only ... but also"), about
//! antonyms outside [`NEGATIVE_WORDS`], or about other languages. A
//! precedent database that needs exact conflict detection should record
//! its holdings as structured outcomes.

use std::collections::BTreeSet;

/// Words that are a negation of a positive word, and that word.
pub(crate) const NEGATIVE_WORDS: &[(&str, &str)] = &[
    ("invalid", "valid"),
    ("unlawful", "lawful"),
    ("illegal", "legal"),
    ("unenforceable", "enforceable"),
    ("inadmissible", "admissible"),
    ("unconstitutional", "constitutional"),
    ("unpatentable", "patentable"),
    ("unreasonable", "reasonable"),
    ("impermissible", "permissible"),
    ("prohibited", "permitted"),
    ("forbidden", "permitted"),
    ("unprotected", "protected"),
    ("ineligible", "eligible"),
    ("inapplicable", "applicable"),
    ("ineffective", "effective"),
    ("incompetent", "competent"),
    ("insufficient", "sufficient"),
    ("inadequate", "adequate"),
    ("unauthorized", "authorized"),
    ("unauthorised", "authorised"),
    ("innocent", "guilty"),
    ("unjustified", "justified"),
    ("unjust", "just"),
    ("void", "valid"),
    ("irrelevant", "relevant"),
    ("immune", "liable"),
    ("exempt", "liable"),
    ("unfair", "fair"),
    ("improper", "proper"),
    ("unnecessary", "necessary"),
    ("unacceptable", "acceptable"),
    ("dismissed", "upheld"),
    ("denied", "granted"),
    ("rejected", "accepted"),
];

const NEGATION_CUES: &[&str] = &[
    "not", "no", "never", "cannot", "neither", "nor", "without", "non", "none", "nothing",
];

const CLAUSE_BREAKS: &[&str] = &[
    "but", "however", "although", "though", "whereas", "while", "except", "yet",
];

const STOP_WORDS: &[&str] = &[
    "the", "and", "are", "was", "were", "been", "being", "that", "this", "these", "those", "for",
    "with", "from", "has", "have", "had", "does", "did", "doing", "its", "their", "his", "her",
    "may", "can", "shall", "will", "must", "should", "would", "could", "might", "also", "any",
    "all", "such", "than", "then", "there", "which", "who", "whom", "when", "where", "held",
    "hold", "holds", "court", "found", "find", "finds", "ruled", "rule", "rules", "into", "onto",
    "upon", "under", "over", "case", "where", "whether", "because", "since", "thus", "hence",
];

/// One clause of a holding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Clause {
    /// True when the clause has an odd number of negations.
    pub(crate) negative: bool,
    /// The meaningful words of the clause.
    pub(crate) content: BTreeSet<String>,
}

/// Light stemming: plural `s` / `ies`, past tense `ed`, `ing`, then a
/// trailing `e` is dropped so that "damage" and "damages", "require" and
/// "required" meet.
fn stem(word: &str) -> String {
    let mut base = word;
    let owned;
    if let Some(prefix) = word.strip_suffix("ies").filter(|p| p.len() >= 3) {
        owned = format!("{prefix}y");
        base = &owned;
    } else {
        for suffix in ["ing", "ed", "s"] {
            if let Some(prefix) = word.strip_suffix(suffix) {
                let long_enough = if suffix == "s" {
                    prefix.len() >= 3 && !prefix.ends_with('s')
                } else {
                    prefix.len() >= 4
                };
                if long_enough {
                    base = prefix;
                    break;
                }
            }
        }
    }
    base.strip_suffix('e').unwrap_or(base).to_string()
}

fn is_break(c: char) -> bool {
    matches!(c, ',' | ';' | ':' | '.' | '!' | '?' | '(' | ')')
}

/// Splits a holding into clauses (see the module documentation).
pub(crate) fn clauses(text: &str) -> Vec<Clause> {
    let lower = text.to_lowercase();
    let mut out = Vec::new();
    let mut negations = 0usize;
    let mut content: BTreeSet<String> = BTreeSet::new();

    let mut flush = |negations: &mut usize, content: &mut BTreeSet<String>| {
        if !content.is_empty() {
            out.push(Clause {
                negative: *negations % 2 == 1,
                content: std::mem::take(content),
            });
        } else {
            content.clear();
        }
        *negations = 0;
    };

    let mut word = String::new();
    let mut words: Vec<(String, bool)> = Vec::new(); // (word, ends clause after it)
    let finish_word = |word: &mut String, words: &mut Vec<(String, bool)>, brk: bool| {
        if !word.is_empty() {
            words.push((std::mem::take(word), brk));
        } else if brk && let Some(last) = words.last_mut() {
            last.1 = true;
        }
    };
    for c in lower.chars() {
        if c.is_alphanumeric() {
            word.push(c);
        } else if c == '\'' || c == '\u{2019}' {
            // Keep apostrophes inside words ("can't"); they are dropped
            // from the token but recorded as "n't" below.
            word.push('\'');
        } else {
            let brk = is_break(c);
            finish_word(&mut word, &mut words, brk);
        }
    }
    finish_word(&mut word, &mut words, true);

    for (raw, brk) in words {
        let token = raw.trim_matches('\'');
        if token.is_empty() {
            if brk {
                flush(&mut negations, &mut content);
            }
            continue;
        }
        if CLAUSE_BREAKS.contains(&token) {
            flush(&mut negations, &mut content);
            continue;
        }
        if token.ends_with("n't") || token.ends_with("n\u{2019}t") || NEGATION_CUES.contains(&token)
        {
            negations += 1;
        } else if let Some((_, positive)) = NEGATIVE_WORDS.iter().find(|(neg, _)| *neg == token) {
            negations += 1;
            content.insert(stem(positive));
        } else if token.len() >= 3
            && !STOP_WORDS.contains(&token)
            && !token.chars().all(|c| c.is_ascii_digit())
        {
            content.insert(stem(&token.replace('\'', "")));
        }
        if brk {
            flush(&mut negations, &mut content);
        }
    }
    flush(&mut negations, &mut content);
    out
}

/// Whether two clauses say the same thing (see the module documentation).
fn same_content(a: &BTreeSet<String>, b: &BTreeSet<String>) -> bool {
    let smaller = a.len().min(b.len());
    if smaller == 0 {
        return false;
    }
    let shared = a.intersection(b).count();
    let enough_words = shared >= 2 || smaller == 1;
    enough_words && shared as f64 / smaller as f64 >= 0.6
}

/// The first pair of clauses, one from each holding, that have opposite
/// polarity and the same content.
pub(crate) fn conflicting_clauses(a: &str, b: &str) -> Option<(Clause, Clause)> {
    let ca = clauses(a);
    let cb = clauses(b);
    for x in &ca {
        for y in &cb {
            if x.negative != y.negative && same_content(&x.content, &y.content) {
                return Some((x.clone(), y.clone()));
            }
        }
    }
    None
}

/// Whether two holdings contain clauses that contradict each other.
#[cfg(test)]
pub(crate) fn holdings_conflict(a: &str, b: &str) -> bool {
    conflicting_clauses(a, b).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_word_negation() {
        // 0.1.6 matched the substring "not" in "notice".
        assert!(!holdings_conflict(
            "Notice was sufficient",
            "Service was sufficient"
        ));
        assert!(!holdings_conflict(
            "The notice was adequate",
            "Notice was adequate"
        ));
    }

    #[test]
    fn plain_negation_conflicts() {
        assert!(holdings_conflict(
            "Software is patentable",
            "Software is not patentable"
        ));
        assert!(holdings_conflict(
            "The defendant is liable for negligence",
            "The defendant was not liable for negligence"
        ));
        // "no ..." is a negation although the word "not" is absent.
        assert!(holdings_conflict(
            "There is no duty of care",
            "A duty of care is established"
        ));
        assert!(holdings_conflict(
            "The clause isn't enforceable",
            "The clause is enforceable"
        ));
    }

    #[test]
    fn negative_words_conflict_with_their_positive() {
        assert!(holdings_conflict(
            "The contract is valid",
            "The contract is invalid"
        ));
        assert!(holdings_conflict(
            "The search was lawful",
            "The search was unlawful"
        ));
    }

    #[test]
    fn double_negation_cancels() {
        assert!(!holdings_conflict(
            "The search was not unlawful",
            "The search was lawful"
        ));
        assert!(holdings_conflict(
            "The search was not unlawful",
            "The search was unlawful"
        ));
    }

    #[test]
    fn same_polarity_or_different_subject_is_no_conflict() {
        assert!(!holdings_conflict(
            "Software is not patentable",
            "Software is not patentable in this circuit"
        ));
        assert!(!holdings_conflict(
            "The statute is valid",
            "The regulation is not applicable"
        ));
        assert!(!holdings_conflict(
            "Damages are available for breach of contract",
            "Specific performance is not available for breach of services"
        ));
    }

    #[test]
    fn clauses_are_judged_separately() {
        // The first clause is positive, the second negative: only the
        // clause about the statute conflicts with a negative statute clause.
        assert!(holdings_conflict(
            "The statute is constitutional, but the regulation is not constitutional",
            "The statute is unconstitutional"
        ));
        assert!(!holdings_conflict(
            "The statute is constitutional, but the regulation is not constitutional",
            "The statute is constitutional"
        ));
    }
}
