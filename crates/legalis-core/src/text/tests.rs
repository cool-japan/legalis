//! Expected values were computed independently with Python 3.14 (Unicode
//! 16.0.0): the matching keys with `unicodedata.normalize` and
//! `str.casefold` as
//! `NFKC(NFKD(NFKD(NFD(x).casefold()).casefold()))`, the BM25 and TF-IDF
//! scores with a direct transcription of the formulas in
//! [`super::ranking`] over `str.split()` tokens and character bigrams.

use proptest::prelude::*;

use super::distance::*;
use super::normalize::*;
use super::ranking::{Bm25Index, TfIdfIndex};
use super::tokenize::{CharNgramTokenizer, Tokenizer, WordTokenizer};
use crate::numeric::approx_eq;

#[test]
fn matching_keys_agree_with_python() {
    let cases = [
        ("Straße", "strasse"),
        ("ＡＢＣ１２３", "abc123"),
        ("ｶﾞｲﾄﾞﾗｲﾝ", "ガイドライン"),
        ("①", "1"),
        ("ﬁ", "fi"),
        ("ΣΑΣ", "σασ"),
        ("İ", "i\u{307}"),
        ("Ⅻ", "xii"),
        ("㍻", "平成"),
        ("ＤＳＧＶＯ\u{3000}Ａｒｔ．６", "dsgvo art.6"),
    ];
    for (input, expected) in cases {
        assert_eq!(matching_key(input), expected, "{input}");
    }
    assert_eq!(case_fold("Straße"), "strasse");
    assert_ne!("Straße".to_lowercase(), "strasse");
}

#[test]
fn width_and_kana_folding() {
    assert_eq!(fold_width("ｶﾞｲﾄﾞﾗｲﾝ"), "ガイドライン");
    assert_eq!(fold_width("ＡＢＣ　１２３"), "ABC 123");
    // fold_width leaves other compatibility characters alone.
    assert_eq!(fold_width("①㍻"), "①㍻");
    assert_eq!(katakana_to_hiragana("ガイドライン"), "がいどらいん");
    assert_eq!(hiragana_to_katakana("がいどらいん"), "ガイドライン");
    assert_eq!(katakana_to_hiragana("ヽヾー"), "ゝゞー");
    let options = NormalizationOptions {
        kana: KanaFolding::ToHiragana,
        ..NormalizationOptions::default()
    };
    assert_eq!(
        normalize("  ｺﾝﾌﾟﾗｲｱﾝｽ\t  Policy ", &options),
        "こんぷらいあんす policy"
    );
    assert_eq!(normalize("Ａ  b", &NormalizationOptions::none()), "Ａ  b");
}

/// The Levenshtein copy in legalis-sg (`ip/types.rs`) sized its matrix by
/// byte length and iterated over `char`s, so it read an unfilled cell for
/// non-ASCII input.
fn byte_length_levenshtein(s1: &str, s2: &str) -> usize {
    let (len1, len2) = (s1.len(), s2.len());
    let mut matrix = vec![vec![0usize; len2 + 1]; len1 + 1];
    for (i, row) in matrix.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in matrix[0].iter_mut().enumerate() {
        *cell = j;
    }
    for (i, c1) in s1.chars().enumerate() {
        for (j, c2) in s2.chars().enumerate() {
            let cost = usize::from(c1 != c2);
            matrix[i + 1][j + 1] = (matrix[i][j + 1] + 1)
                .min(matrix[i + 1][j] + 1)
                .min(matrix[i][j] + cost);
        }
    }
    matrix[len1][len2]
}

#[test]
fn distances_count_characters_not_bytes() {
    assert_ne!(byte_length_levenshtein("café", "cafe"), 1);
    assert_eq!(char_levenshtein("café", "cafe"), 1);
    assert_eq!(char_levenshtein("kitten", "sitting"), 3);
    assert_eq!(grapheme_levenshtein("個人情報", "個人番号"), 2);
    // "が" as か + U+3099 is two chars but one grapheme cluster.
    let decomposed = "\u{304B}\u{3099}";
    assert_eq!(char_levenshtein(decomposed, "か"), 1);
    assert_eq!(grapheme_levenshtein(decomposed, "か"), 1);
    assert_eq!(grapheme_levenshtein(&format!("{decomposed}く"), "かく"), 1);
    assert_eq!(char_levenshtein(&format!("{decomposed}く"), "かく"), 1);
    assert_eq!(osa_distance(&['a', 'b', 'c'], &['a', 'c', 'b']), 1);
    assert_eq!(levenshtein(&['a', 'b', 'c'], &['a', 'c', 'b']), 2);
    assert_eq!(grapheme_osa_distance("ca", "abc"), 3);
    assert!(approx_eq(char_similarity("", ""), 1.0));
    assert!(approx_eq(char_similarity("abcd", "abce"), 0.75));
    assert!(approx_eq(grapheme_similarity("abc", ""), 0.0));
}

#[test]
fn bm25_scores_agree_with_python() {
    let mut index = Bm25Index::new(WordTokenizer::default());
    index.add_document("d0", "the tenant shall pay the rent");
    index.add_document("d1", "the landlord shall repair the roof");
    index.add_document("d2", "rent is payable monthly");
    let scores = index.scores("rent payable");
    let expected = [0.447_138_587_822_970_17, 0.0, 1.616_117_640_995_654];
    assert_eq!(scores.len(), 3);
    for (got, want) in scores.iter().zip(expected) {
        assert!(approx_eq(*got, want), "{got} vs {want}");
    }
    let hits = index.search("rent payable", 10);
    let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(ids, ["d2", "d0"]);
    assert_eq!(index.search("rent payable", 1).len(), 1);
    assert!(index.search("absent", 10).is_empty());
}

#[test]
fn bm25_over_character_bigrams_agrees_with_python() {
    let mut index = Bm25Index::new(CharNgramTokenizer::bigrams());
    index.add_document("a", "個人情報の保護");
    index.add_document("b", "個人番号の利用");
    index.add_document("c", "情報公開");
    let expected = [
        1.775_563_161_893_712_2,
        0.434_457_136_277_570_8,
        0.561_960_861_054_684,
    ];
    for (got, want) in index.scores("個人情報").iter().zip(expected) {
        assert!(approx_eq(*got, want), "{got} vs {want}");
    }
    assert_eq!(
        CharNgramTokenizer::bigrams().tokenize("個人情報の保護"),
        ["個人", "人情", "情報", "報の", "の保", "保護"]
    );
}

#[test]
fn tfidf_cosine_agrees_with_python() {
    let mut index = TfIdfIndex::new(WordTokenizer::default());
    index.add_document("d0", "the tenant shall pay the rent");
    index.add_document("d1", "the landlord shall repair the roof");
    index.add_document("d2", "rent is payable monthly");
    let expected = [0.196_838_479_695_003, 0.0, 0.664_146_749_810_237_6];
    for (got, want) in index.scores("rent payable").iter().zip(expected) {
        assert!(approx_eq(*got, want), "{got} vs {want}");
    }
    assert!(approx_eq(
        index.similarity("rent payable", "RENT payable"),
        1.0
    ));
    assert_eq!(index.len(), 3);
}

#[test]
fn closures_are_tokenizers() {
    let split = |text: &str| -> Vec<String> { text.split('/').map(str::to_string).collect() };
    let mut index = Bm25Index::new(split);
    index.add_document("x", "a/b");
    assert_eq!(index.search("b", 5).len(), 1);
}

const LEGAL_SAMPLES: &[&str] = &[
    "第一条　この法律は、個人情報の適正な取扱いに関し、基本理念を定める。",
    "Art. 6 Abs. 1 lit. f DSGVO – berechtigte Interessen",
    "ｶﾞｲﾄﾞﾗｲﾝ（通則編）①",
    "The Tenant shall pay the Rent on the Quarter Days.",
];

fn mutated_sample() -> impl Strategy<Value = String> {
    (
        0..LEGAL_SAMPLES.len(),
        proptest::collection::vec((0usize..200, any::<char>(), any::<bool>()), 0..6),
    )
        .prop_map(|(index, edits)| {
            let mut chars: Vec<char> = LEGAL_SAMPLES
                .get(index)
                .copied()
                .unwrap_or("")
                .chars()
                .collect();
            for (position, c, insert) in edits {
                let at = position % (chars.len() + 1);
                if insert || at >= chars.len() {
                    chars.insert(at, c);
                } else {
                    chars.remove(at);
                }
            }
            chars.into_iter().collect()
        })
}

proptest! {
    #[test]
    fn distances_are_metrics_on_mutated_legal_text(a in mutated_sample(), b in mutated_sample(), c in mutated_sample()) {
        let ab = grapheme_levenshtein(&a, &b);
        prop_assert_eq!(ab, grapheme_levenshtein(&b, &a));
        prop_assert!(ab <= grapheme_levenshtein(&a, &c) + grapheme_levenshtein(&c, &b));
        prop_assert_eq!(grapheme_levenshtein(&a, &a), 0);
        prop_assert!(grapheme_osa_distance(&a, &b) <= ab);
        let s = grapheme_similarity(&a, &b);
        prop_assert!((0.0..=1.0).contains(&s));
        let cs = char_similarity(&a, &b);
        prop_assert!((0.0..=1.0).contains(&cs));
    }

    #[test]
    fn normalisation_and_tokenizers_never_panic(text in mutated_sample(), raw in any::<String>()) {
        for input in [text.as_str(), raw.as_str()] {
            let key = matching_key(input);
            // The key is idempotent.
            prop_assert_eq!(matching_key(&key), key.clone());
            let _ = fold_width(input);
            prop_assert_eq!(hiragana_to_katakana(&katakana_to_hiragana(&hiragana_to_katakana(input))), hiragana_to_katakana(input));
            let _ = WordTokenizer::default().tokenize(input);
            let grams = CharNgramTokenizer::bigrams().tokenize(input);
            prop_assert!(grams.iter().all(|g| !g.is_empty()));
        }
        let mut index = Bm25Index::new(CharNgramTokenizer::bigrams());
        index.add_document("t", &text);
        for score in index.scores(&raw) {
            prop_assert!(score.is_finite() && score >= 0.0);
        }
    }
}
