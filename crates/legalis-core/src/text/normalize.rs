//! Normalisation of legal text for comparison.
//!
//! * [`nfc`], [`nfd`], [`nfkc`], [`nfkd`]: the Unicode normalisation forms
//!   of UAX #15. NFKC folds compatibility characters: full-width Latin and
//!   digits to ASCII, half-width katakana to full-width, "①" to "1", "㍻"
//!   to "平成", ligatures such as "ﬁ" to "fi".
//! * [`case_fold`]: full default case folding (Unicode Standard section
//!   3.13, `CaseFolding.txt` statuses C and F, Unicode 16): "Straße" folds
//!   to "strasse", final sigma to sigma. This is not `to_lowercase`, which
//!   keeps "ß".
//! * [`matching_key`]: the compatibility caseless matching key of the
//!   Unicode Standard, definition D146: two strings match compatibility
//!   caselessly exactly when their keys are equal.
//! * [`fold_width`]: only the width folding (Halfwidth and Fullwidth Forms
//!   block and U+3000 IDEOGRAPHIC SPACE), leaving other compatibility
//!   characters alone.
//! * [`katakana_to_hiragana`], [`hiragana_to_katakana`]: kana folding over
//!   U+3041-U+3096 / U+30A1-U+30F6 and the iteration marks U+309D-U+309E /
//!   U+30FD-U+30FE.
//! * [`collapse_whitespace`]: runs of Unicode `White_Space` become a single
//!   U+0020, trimmed at both ends.
//! * [`normalize`] combines them under [`NormalizationOptions`].

use caseless::Caseless;
use unicode_normalization::UnicodeNormalization;

/// Canonical composition (NFC).
#[must_use]
pub fn nfc(text: &str) -> String {
    text.nfc().collect()
}

/// Canonical decomposition (NFD).
#[must_use]
pub fn nfd(text: &str) -> String {
    text.nfd().collect()
}

/// Compatibility composition (NFKC).
#[must_use]
pub fn nfkc(text: &str) -> String {
    text.nfkc().collect()
}

/// Compatibility decomposition (NFKD).
#[must_use]
pub fn nfkd(text: &str) -> String {
    text.nfkd().collect()
}

/// Full default case folding (`toCasefold`).
#[must_use]
pub fn case_fold(text: &str) -> String {
    text.chars().default_case_fold().collect()
}

/// The compatibility caseless matching key (Unicode Standard D146),
/// returned in NFKC: `NFKC(toCasefold(NFKD(toCasefold(NFD(text)))))`.
#[must_use]
pub fn matching_key(text: &str) -> String {
    text.nfd()
        .default_case_fold()
        .nfkd()
        .default_case_fold()
        .nfkc()
        .collect()
}

/// The canonical caseless matching key (Unicode Standard D145), in NFC:
/// `NFC(toCasefold(NFD(text)))` (case folding without compatibility
/// folding).
#[must_use]
pub fn canonical_caseless_key(text: &str) -> String {
    text.nfd().default_case_fold().nfc().collect()
}

fn is_width_variant(c: char) -> bool {
    matches!(c, '\u{3000}' | '\u{FF01}'..='\u{FFEE}')
}

/// Full-width and half-width forms folded to their normal width: full-width
/// ASCII to ASCII, U+3000 to U+0020, half-width katakana (with their
/// voiced sound marks composed) to full-width katakana, half-width Hangul
/// and symbols to their normal forms. Other characters are unchanged.
#[must_use]
pub fn fold_width(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if !is_width_variant(c) {
            out.push(c);
            continue;
        }
        for mapped in std::iter::once(c).nfkc() {
            if matches!(mapped, '\u{3099}' | '\u{309A}')
                && let Some(previous) = out.pop()
            {
                match unicode_normalization::char::compose(previous, mapped) {
                    Some(composed) => out.push(composed),
                    None => {
                        out.push(previous);
                        out.push(mapped);
                    }
                }
            } else {
                out.push(mapped);
            }
        }
    }
    out
}

/// Katakana folded to hiragana (U+30A1-U+30F6 to U+3041-U+3096, U+30FD-U+30FE
/// to U+309D-U+309E). Katakana without a hiragana counterpart (U+30F7-U+30FA,
/// U+30FC) are unchanged.
#[must_use]
pub fn katakana_to_hiragana(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{30A1}'..='\u{30F6}' | '\u{30FD}'..='\u{30FE}' => {
                char::from_u32(u32::from(c) - 0x60).unwrap_or(c)
            }
            _ => c,
        })
        .collect()
}

/// Hiragana folded to katakana (the inverse of [`katakana_to_hiragana`]).
#[must_use]
pub fn hiragana_to_katakana(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{3041}'..='\u{3096}' | '\u{309D}'..='\u{309E}' => {
                char::from_u32(u32::from(c) + 0x60).unwrap_or(c)
            }
            _ => c,
        })
        .collect()
}

/// Runs of whitespace (Unicode `White_Space`) replaced by one U+0020,
/// trimmed at both ends.
#[must_use]
pub fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Which way kana are folded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum KanaFolding {
    /// Kana are left as they are.
    #[default]
    None,
    /// Hiragana become katakana.
    ToKatakana,
    /// Katakana become hiragana.
    ToHiragana,
}

/// What [`normalize`] does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct NormalizationOptions {
    /// Fold compatibility characters (NFKC).
    pub compatibility: bool,
    /// Fold case (full default case folding).
    pub case_fold: bool,
    /// Fold kana.
    pub kana: KanaFolding,
    /// Collapse and trim whitespace.
    pub collapse_whitespace: bool,
}

impl Default for NormalizationOptions {
    /// Compatibility caseless matching with collapsed whitespace and no
    /// kana folding.
    fn default() -> Self {
        Self {
            compatibility: true,
            case_fold: true,
            kana: KanaFolding::None,
            collapse_whitespace: true,
        }
    }
}

impl NormalizationOptions {
    /// No transformation at all.
    #[must_use]
    pub fn none() -> Self {
        Self {
            compatibility: false,
            case_fold: false,
            kana: KanaFolding::None,
            collapse_whitespace: false,
        }
    }
}

/// `text` normalised under `options`: compatibility and case folding first
/// ([`matching_key`], [`nfkc`] or [`canonical_caseless_key`]), then kana
/// folding, then whitespace.
#[must_use]
pub fn normalize(text: &str, options: &NormalizationOptions) -> String {
    let folded = match (options.compatibility, options.case_fold) {
        (true, true) => matching_key(text),
        (true, false) => nfkc(text),
        (false, true) => canonical_caseless_key(text),
        (false, false) => text.to_string(),
    };
    let kana = match options.kana {
        KanaFolding::None => folded,
        KanaFolding::ToKatakana => hiragana_to_katakana(&folded),
        KanaFolding::ToHiragana => katakana_to_hiragana(&folded),
    };
    if options.collapse_whitespace {
        collapse_whitespace(&kana)
    } else {
        kana
    }
}
