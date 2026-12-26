//! Finding citations in text.
//!
//! One regular expression with an alternative per form, so that a citation is
//! taken once: `26 U.S.C. § 501` is one citation of the United States Code and
//! not also a `§ 501`. Recognized: U.S. Code, Code of Federal Regulations,
//! public laws, cases (`Name v. Name`), Japanese `第N条` (with `の`, `項`,
//! `号`), `Article N` and `Section N` / `§ N`. Other forms are not found.

use super::{Citation, CitationType};
use regex::Regex;
use std::sync::LazyLock;

/// A number with optional letter, decimal parts and parenthesized parts.
const NUMBER: &str = r"\d+[A-Za-z]?(?:\.\d+)*(?:\([0-9A-Za-z]+\))*";
/// Arabic or kanji digits.
const JA: &str = "[0-9０-９〇一二三四五六七八九十百千]+";

static GRAMMAR: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    let usc = format!(
        r"\b(?P<usct>\d+)\s+U\.?\s?S\.?\s?C\.?(?:A\.)?\s*(?P<uscs>(?:§§?\s*|[Ss]ec(?:tion|\.)\s+)?{NUMBER})"
    );
    let cfr =
        format!(r"\b(?P<cfrt>\d+)\s+C\.?\s?F\.?\s?R\.?\s*(?P<cfrs>(?:§§?\s*|[Pp]art\s+)?{NUMBER})");
    let public = r"\bPub(?:\.|lic)\s*L(?:\.|aw)\s*(?:No\.\s*)?\d+[-–]\d+";
    let case = r"\b[A-Z][\w'-]*(?:\s+[A-Z][\w'-]*)*\s+v\.\s+[A-Z][\w'-]*(?:\s+[A-Z][\w'-]*)*";
    let japanese = format!("第{JA}条(?:の{JA})*(?:第{JA}項)?(?:第{JA}号)?");
    let article = format!(r"\b(?:Article|Art\.)\s+{NUMBER}");
    let section = format!(r"(?:§§?\s*|\b(?:[Ss]ection|[Ss]ec\.)\s+){NUMBER}");
    Regex::new(&format!(
        "(?P<usc>{usc})|(?P<cfr>{cfr})|(?P<public>{public})|(?P<case>{case})|(?P<ja>{japanese})|(?P<article>{article})|(?P<section>{section})"
    ))
});

/// The citations in a text, in the order in which they stand. Empty when
/// there are none.
pub(super) fn find(text: &str) -> Vec<Citation> {
    let Ok(grammar) = GRAMMAR.as_ref() else {
        return Vec::new();
    };
    grammar
        .captures_iter(text)
        .filter_map(|captures| {
            let whole = captures.get(0)?.as_str().to_string();
            let named = |name: &str| captures.name(name).map(|m| m.as_str().to_string());
            let (citation_type, title, section) = if captures.name("usc").is_some() {
                let title = named("usct").map(|t| format!("{t} U.S.C."));
                (CitationType::USCode, title, named("uscs"))
            } else if captures.name("cfr").is_some() {
                let title = named("cfrt").map(|t| format!("{t} C.F.R."));
                (CitationType::CFR, title, named("cfrs"))
            } else if captures.name("public").is_some() {
                (CitationType::PublicLaw, Some(whole.clone()), None)
            } else if captures.name("case").is_some() {
                (CitationType::Case, Some(whole.clone()), None)
            } else {
                (CitationType::Internal, None, Some(whole.clone()))
            };
            Some(Citation {
                full_text: whole,
                title,
                section,
                citation_type,
            })
        })
        .collect()
}

/// The section number of a citation and its parts: `§ 501(c)(3)` is
/// `("501", ["c", "3"])`, `第1条の2第3項` is `("第1条の2", ["第3項"])`.
pub(super) fn section_path(section: &str) -> Option<(String, Vec<String>)> {
    if section.starts_with('第') {
        // The second `第`, if any, begins the paragraph or item.
        let cut = section
            .char_indices()
            .skip(1)
            .find(|(_, c)| *c == '第')
            .map_or(section.len(), |(at, _)| at);
        let (number, mut rest) = section.split_at(cut);
        let mut parts = Vec::new();
        while !rest.is_empty() {
            let end = rest.find(['項', '号'])?;
            let (part, tail) = rest.split_at(end + '項'.len_utf8());
            parts.push(part.to_string());
            rest = tail;
        }
        return Some((number.to_string(), parts));
    }
    let digits = section.find(|c: char| c.is_ascii_digit())?;
    let mut parts = section[digits..].split('(');
    let number = parts.next()?.trim().to_string();
    let inner = parts
        .map(|part| part.trim_end_matches(')').to_string())
        .collect();
    Some((number, inner))
}

/// Whether an untitled citation is of an article rather than a section.
fn is_article(citation: &Citation) -> bool {
    citation.title.is_none() && citation.full_text.starts_with("Art")
}

/// Whether two citations name the same provision or one that contains the
/// other: the titles agree (both absent counts) and the parts of one are a
/// beginning of the parts of the other.
pub(super) fn overlaps(a: &Citation, b: &Citation) -> bool {
    let (Some(x), Some(y)) = (&a.section, &b.section) else {
        return a.full_text == b.full_text;
    };
    let (Some((n, p)), Some((m, q))) = (section_path(x), section_path(y)) else {
        return false;
    };
    a.title == b.title
        && is_article(a) == is_article(b)
        && n == m
        && p.iter().zip(&q).all(|(s, t)| s == t)
}
