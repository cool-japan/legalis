//! A grammar of legal citations.
//!
//! [`scan`] finds, in a text, the citation forms below and reports each
//! with its byte span and its parts. It does not know any statute: linking
//! a citation to a registered statute or case is the job of
//! `ReferenceResolver`.
//!
//! | Form | Example | Kind |
//! |---|---|---|
//! | section / article | `Section 5(2)(a)`, `§ 552`, `Art. 17`, `article 6` | [`CitationKind::Section`] |
//! | United States Code | `5 U.S.C. § 552`, `42 USC 1983` | [`CitationKind::UsCode`] |
//! | EU instrument | `Regulation (EU) 2016/679`, `Directive 95/46/EC` | [`CitationKind::EuInstrument`] |
//! | case | `Brown v. Board of Education, 347 U.S. 483 (1954)` | [`CitationKind::Case`] |
//! | Japanese article | `第709条`, `第七百九条`, `第90条の2第1項` | [`CitationKind::JapaneseArticle`] |
//!
//! Section numbers keep their sub-parts: `5(2)(a)` stays `5(2)(a)`. A
//! Japanese article `第90条の2第1項` becomes the section `90-2(1)`.
//!
//! Case names are two runs of capitalised words around `v.`; a leading
//! signal ("See", "Cf.", "In", ...) is not part of the name, and a party
//! name ends at a word that ends with a full stop unless it is one of the
//! usual abbreviations (`Inc.`, `Co.`, `No.`, ...).

use super::numerals::parse_japanese_number;
use regex::Regex;
use std::sync::OnceLock;

/// What a citation cites.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CitationKind {
    /// A section or article of some instrument named elsewhere (or of the
    /// document itself).
    Section,
    /// A provision of the United States Code.
    UsCode,
    /// A regulation, directive or decision of the European Union.
    EuInstrument,
    /// A court decision.
    Case,
    /// A numbered article of a Japanese law (第N条).
    JapaneseArticle,
}

/// A citation found in a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Citation {
    pub(crate) kind: CitationKind,
    /// Byte offset of the first character.
    pub(crate) start: usize,
    /// Byte offset after the last character.
    pub(crate) end: usize,
    /// The provision cited: `5(2)(a)`, `552`, `90-2(1)`.
    pub(crate) section: Option<String>,
    /// The code the provision belongs to ("5 U.S.C." for a US Code
    /// citation; the instrument for an EU citation).
    pub(crate) code: Option<String>,
    /// The case name (`Brown v. Board of Education`) of a case citation.
    pub(crate) name: Option<String>,
    /// The reporter citation of a case (`347 U.S. 483`).
    pub(crate) reporter: Option<String>,
}

/// The key under which codes and reporter citations are compared:
/// alphanumeric characters only, upper-cased ("5 U.S.C." and "5 USC" meet).
pub(crate) fn code_key(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_uppercase)
        .collect()
}

/// A compiled pattern; compiling a literal pattern cannot fail, and the
/// unit tests compile every one of them.
pub(crate) fn pattern(
    cell: &'static OnceLock<Option<Regex>>,
    source: &str,
) -> Option<&'static Regex> {
    cell.get_or_init(|| Regex::new(source).ok()).as_ref()
}

pub(crate) const NUM: &str = r"\d+(?:\.\d+)?[A-Za-z]?(?:\([0-9A-Za-z]+\))*";
pub(crate) const UNIT: &str =
    r"(?i:(?:\b(?:sections?|articles?)\s+|\b(?:secs?|arts?|ss?)\.\s*|§§?\s*))";
const JP_N: &str = r"[0-9０-９〇一二三四五六七八九十百千]+";

fn section_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(&CELL, &format!("{UNIT}({NUM})"))
}

fn us_code_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(
        &CELL,
        r"\b(\d{1,3})\s+U\.?\s?S\.?\s?C\.?(?:A\.?)?\s*(?:§§?\s*)?(\d+[A-Za-z0-9]*(?:-[A-Za-z0-9]+)*(?:\([0-9A-Za-z]+\))*)",
    )
}

fn eu_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(
        &CELL,
        r"\b(?:Regulation|Directive|Decision)\s*(?:\((?:EU|EC|EEC)\)\s*)?(?:No\.?\s*)?\d{1,4}/\d{1,4}(?:/(?:EU|EC|EEC))?",
    )
}

fn japanese_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(
        &CELL,
        &format!(r"第({JP_N})条((?:の{JP_N})*)(?:第({JP_N})項)?(?:第({JP_N})号)?"),
    )
}

const REPORTER: &str = r"(?:U\.S\.|S\.\s?Ct\.|L\.\s?Ed\.\s?2d|F\.\s?(?:2d|3d|4th)|F\.\s?Supp\.(?:\s?[23]d)?|N\.Y\.(?:[23]d)?|Cal\.(?:[2-5]th|[23]d)?|Cal\.\s?Rptr\.(?:\s?[23]d)?|A\.[23]d|P\.[23]d|N\.E\.[23]d|N\.W\.[23]d|S\.E\.[23]d|S\.W\.[23]d|So\.\s?[23]d|Eng\.\s?Rep\.|App\.\s?Cas\.|W\.L\.R\.|All\s?E\.R\.|Q\.B\.|K\.B\.|Ch\.|A\.C\.)";

fn case_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    let party = r"[A-Z][\w.'&\-]*(?:\s+(?:(?:of|the|for|and|de|&)\s+)*[A-Z][\w.'&\-]*)*";
    pattern(
        &CELL,
        &format!(
            r"({party})\s+v\.?\s+({party})(?:,\s*(\d{{1,4}}\s+{REPORTER}\s+\d{{1,5}})(?:\s*\([^()]{{0,40}}\d{{4}}\))?)?"
        ),
    )
}

/// Reporter citations on their own (`347 U.S. 483`).
fn reporter_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(
        &CELL,
        &format!(r"\b(\d{{1,4}}\s+{REPORTER}\s+\d{{1,5}})\b(?:\s*\([^()]{{0,40}}\d{{4}}\))?"),
    )
}

/// Every pattern, for the test that compiles them all.
#[cfg(test)]
pub(crate) fn all_patterns_compile() -> bool {
    [
        section_re(),
        us_code_re(),
        eu_re(),
        japanese_re(),
        case_re(),
        reporter_re(),
    ]
    .iter()
    .all(Option::is_some)
}

const SIGNALS: &[&str] = &[
    "See",
    "Also",
    "Cf.",
    "Cf",
    "Compare",
    "But",
    "Accord",
    "Contra",
    "In",
    "Under",
    "The",
    "Per",
    "And",
    "Following",
    "Citing",
    "Held",
    "Overruling",
    "Rejecting",
    "Applying",
    "Of",
    "As",
    "By",
    "Both",
    "Whether",
    "If",
    "When",
    "Because",
    "Since",
    "After",
    "Before",
    "Cited",
    "Cases",
    "Case",
    "Then",
];

const ABBREVIATIONS: &[&str] = &[
    "Inc.", "Co.", "Corp.", "Ltd.", "No.", "Bros.", "St.", "Mr.", "Mrs.", "Ms.", "Dr.", "Jr.",
    "Sr.", "Ass'n", "Dep't", "Univ.", "Assn.", "L.L.C.", "U.S.", "N.Y.", "Cal.", "Mass.",
];

/// Bytes of `party` to keep: the party ends after the first word that ends
/// with a full stop and is not a known abbreviation.
fn party_end(party: &str) -> usize {
    let mut offset = 0usize;
    for word in party.split_inclusive(char::is_whitespace) {
        let trimmed = word.trim_end();
        let consumed = offset + trimmed.len();
        if trimmed.ends_with('.') && !ABBREVIATIONS.contains(&trimmed) && trimmed.len() > 1 {
            // Keep the word without its full stop.
            return consumed - 1;
        }
        offset += word.len();
    }
    party.len()
}

/// Removes leading signal words from the first party; returns the byte
/// offset where the name starts within `party`.
fn skip_signals(party: &str) -> usize {
    let mut offset = 0usize;
    for word in party.split_inclusive(char::is_whitespace) {
        let trimmed = word.trim_end();
        if SIGNALS.contains(&trimmed) {
            offset += word.len();
        } else {
            break;
        }
    }
    offset
}

fn kind_order(kind: CitationKind) -> u8 {
    match kind {
        CitationKind::Case => 0,
        CitationKind::UsCode => 1,
        CitationKind::EuInstrument => 2,
        CitationKind::JapaneseArticle => 3,
        CitationKind::Section => 4,
    }
}

/// Finds all citations of the grammar in `text`, sorted by start and, at
/// equal start, longest first. Citations may overlap (a section number
/// inside a case name is found twice); callers choose.
pub(crate) fn scan(text: &str) -> Vec<Citation> {
    let mut out = Vec::new();

    if let Some(re) = us_code_re() {
        for cap in re.captures_iter(text) {
            let (Some(whole), Some(title), Some(sec)) = (cap.get(0), cap.get(1), cap.get(2)) else {
                continue;
            };
            out.push(Citation {
                kind: CitationKind::UsCode,
                start: whole.start(),
                end: whole.end(),
                section: Some(sec.as_str().to_string()),
                code: Some(format!("{} U.S.C.", title.as_str())),
                name: None,
                reporter: None,
            });
        }
    }
    if let Some(re) = eu_re() {
        for m in re.find_iter(text) {
            out.push(Citation {
                kind: CitationKind::EuInstrument,
                start: m.start(),
                end: m.end(),
                section: None,
                code: Some(m.as_str().to_string()),
                name: None,
                reporter: None,
            });
        }
    }
    if let Some(re) = japanese_re() {
        for cap in re.captures_iter(text) {
            let Some(whole) = cap.get(0) else { continue };
            let Some(article) = cap.get(1).and_then(|m| parse_japanese_number(m.as_str())) else {
                continue;
            };
            let mut section = article.to_string();
            if let Some(branches) = cap.get(2) {
                for part in branches.as_str().split('の').filter(|p| !p.is_empty()) {
                    let Some(n) = parse_japanese_number(part) else {
                        continue;
                    };
                    section.push('-');
                    section.push_str(&n.to_string());
                }
            }
            if let Some(para) = cap.get(3).and_then(|m| parse_japanese_number(m.as_str())) {
                section.push_str(&format!("({para})"));
            }
            out.push(Citation {
                kind: CitationKind::JapaneseArticle,
                start: whole.start(),
                end: whole.end(),
                section: Some(section),
                code: None,
                name: None,
                reporter: None,
            });
        }
    }
    if let Some(re) = section_re() {
        for cap in re.captures_iter(text) {
            let (Some(whole), Some(num)) = (cap.get(0), cap.get(1)) else {
                continue;
            };
            out.push(Citation {
                kind: CitationKind::Section,
                start: whole.start(),
                end: whole.end(),
                section: Some(num.as_str().to_string()),
                code: None,
                name: None,
                reporter: None,
            });
        }
    }
    if let Some(re) = case_re() {
        for cap in re.captures_iter(text) {
            let (Some(whole), Some(left), Some(right)) = (cap.get(0), cap.get(1), cap.get(2))
            else {
                continue;
            };
            let skip = skip_signals(left.as_str());
            let left_name = &left.as_str()[skip..];
            if left_name.is_empty() {
                continue;
            }
            let start = left.start() + skip;
            let right_len = party_end(right.as_str());
            let truncated = right_len < right.as_str().len();
            let right_name = &right.as_str()[..right_len];
            let (end, reporter) = if truncated {
                (right.start() + right_len, None)
            } else {
                (whole.end(), cap.get(3).map(|m| m.as_str().to_string()))
            };
            out.push(Citation {
                kind: CitationKind::Case,
                start,
                end,
                section: None,
                code: None,
                name: Some(format!("{left_name} v. {right_name}")),
                reporter,
            });
        }
    }
    if let Some(re) = reporter_re() {
        for cap in re.captures_iter(text) {
            let (Some(whole), Some(rep)) = (cap.get(0), cap.get(1)) else {
                continue;
            };
            // Part of a case citation already found.
            if out.iter().any(|c| {
                c.kind == CitationKind::Case && c.start <= whole.start() && whole.end() <= c.end
            }) {
                continue;
            }
            out.push(Citation {
                kind: CitationKind::Case,
                start: whole.start(),
                end: whole.end(),
                section: None,
                code: None,
                name: None,
                reporter: Some(rep.as_str().to_string()),
            });
        }
    }
    out.sort_by(|a, b| {
        (a.start, std::cmp::Reverse(a.end), kind_order(a.kind)).cmp(&(
            b.start,
            std::cmp::Reverse(b.end),
            kind_order(b.kind),
        ))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn only(text: &str, kind: CitationKind) -> Vec<Citation> {
        scan(text).into_iter().filter(|c| c.kind == kind).collect()
    }

    #[test]
    fn patterns_compile() {
        assert!(all_patterns_compile());
    }

    #[test]
    fn us_code() {
        let text = "as required by 5 U.S.C. § 552(a)(1) and 42 USC 1983.";
        let found = only(text, CitationKind::UsCode);
        assert_eq!(found.len(), 2);
        assert_eq!(&text[found[0].start..found[0].end], "5 U.S.C. § 552(a)(1)");
        assert_eq!(found[0].code.as_deref(), Some("5 U.S.C."));
        assert_eq!(found[0].section.as_deref(), Some("552(a)(1)"));
        assert_eq!(found[1].code.as_deref(), Some("42 U.S.C."));
        assert_eq!(found[1].section.as_deref(), Some("1983"));
        assert_eq!(code_key("5 U.S.C."), code_key("5 USC"));
    }

    #[test]
    fn sections() {
        let text = "Section 5(2)(a), § 12A and Art. 17; article 6.";
        let nums: Vec<String> = only(text, CitationKind::Section)
            .into_iter()
            .filter_map(|c| c.section)
            .collect();
        assert_eq!(nums, vec!["5(2)(a)", "12A", "17", "6"]);
        // No match inside a word.
        assert!(only("The Persection 5 and Particle 3", CitationKind::Section).is_empty());
    }

    #[test]
    fn eu_instruments() {
        let text = "Regulation (EU) 2016/679 and Directive 95/46/EC apply.";
        let found = only(text, CitationKind::EuInstrument);
        let texts: Vec<&str> = found.iter().map(|c| &text[c.start..c.end]).collect();
        assert_eq!(
            texts,
            vec!["Regulation (EU) 2016/679", "Directive 95/46/EC"]
        );
    }

    #[test]
    fn japanese_articles() {
        let text = "第709条、第七百九条、第90条の2第1項、第三条の二の三第二項第四号";
        let nums: Vec<String> = only(text, CitationKind::JapaneseArticle)
            .into_iter()
            .filter_map(|c| c.section)
            .collect();
        assert_eq!(nums, vec!["709", "709", "90-2(1)", "3-2-3(2)"]);
    }

    #[test]
    fn cases() {
        let text = "See Brown v. Board of Education, 347 U.S. 483 (1954). Then Smith v. Jones Inc., and also Doe v. Roe. The court";
        let found = only(text, CitationKind::Case);
        let names: Vec<(Option<&str>, Option<&str>)> = found
            .iter()
            .map(|c| (c.name.as_deref(), c.reporter.as_deref()))
            .collect();
        assert_eq!(
            names,
            vec![
                (Some("Brown v. Board of Education"), Some("347 U.S. 483")),
                (Some("Smith v. Jones Inc."), None),
                (Some("Doe v. Roe"), None),
            ]
        );
        assert_eq!(
            &text[found[0].start..found[0].end],
            "Brown v. Board of Education, 347 U.S. 483 (1954)"
        );
        assert_eq!(&text[found[2].start..found[2].end], "Doe v. Roe");
    }

    #[test]
    fn bare_reporter_citation() {
        let found = only("compare 410 U.S. 113 with it", CitationKind::Case);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].reporter.as_deref(), Some("410 U.S. 113"));
        assert_eq!(found[0].name, None);
    }
}
