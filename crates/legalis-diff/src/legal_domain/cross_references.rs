//! Which statutes refer to a statute.

use super::{Citation, citations, texts};
use legalis_core::Statute;
use serde::{Deserialize, Serialize};

/// What is being referred to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrossReferenceTarget {
    /// The id of the statute.
    pub statute_id: String,
    /// Citations under which the changed provisions are known, for example
    /// `26 U.S.C. § 501` or `Article 5`.
    pub sections: Vec<String>,
}

/// A statute that refers to a target, and by what.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrossReference {
    /// The statute that refers.
    pub statute_id: String,
    /// The references, as written, sorted: the target's id or a citation.
    pub references: Vec<String>,
}

/// Whether `text` names `id` as a whole: not as a part of a longer
/// identifier.
pub(super) fn names(text: &str, id: &str) -> bool {
    if id.is_empty() {
        return false;
    }
    let part = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
    text.match_indices(id).any(|(at, found)| {
        let before = &text[..at];
        let after = &text[at + found.len()..];
        let continues = |mut chars: std::str::Chars<'_>, mut next: Option<char>| {
            // A dot belongs to the identifier only when more of it follows.
            if next == Some('.') {
                next = chars.next();
            }
            next.is_some_and(part)
        };
        let mut left = before.chars();
        let first_left = left.next_back();
        let left_continues = match first_left {
            Some('.') => left.next_back().is_some_and(part),
            other => other.is_some_and(part),
        };
        let mut right = after.chars();
        let first_right = right.next();
        !left_continues && !continues(right, first_right)
    })
}

/// Searches whole statutes for references to the target: its id (in any text
/// or among the derivation sources) and citations of its sections. A citation
/// refers to a section when the titles agree and one contains the other
/// (`§ 501` and `§ 501(c)` do, `§ 5011` and `Article 501` do not). A citation
/// without a title, such as `§ 501` alone, is taken to mean a section of the
/// statute in which it stands, unless the same text names the target's id. The
/// statute with the
/// target's own id is left out. The answer is in the order of `statutes`.
///
/// ```
/// use legalis_core::{Effect, EffectType, Statute};
/// use legalis_diff::legal_domain::{CrossReferenceTarget, find_cross_references};
///
/// let other = Statute::new("b", "See § 501(c) of law-a", Effect::new(EffectType::Grant, "x"));
/// let target = CrossReferenceTarget {
///     statute_id: "law-a".into(),
///     sections: vec!["§ 501".into()],
/// };
/// let found = find_cross_references(&target, &[other]);
/// assert_eq!(found[0].references, ["law-a", "§ 501(c)"]);
/// ```
#[must_use]
pub fn find_cross_references(
    target: &CrossReferenceTarget,
    statutes: &[Statute],
) -> Vec<CrossReference> {
    let wanted: Vec<Citation> = target
        .sections
        .iter()
        .flat_map(|s| citations::find(s))
        .collect();
    statutes
        .iter()
        .filter(|statute| statute.id != target.statute_id)
        .filter_map(|statute| {
            let mut references = std::collections::BTreeSet::new();
            for located in texts::statute_texts(statute) {
                let named = names(&located.text, &target.statute_id);
                if named {
                    references.insert(target.statute_id.clone());
                }
                for citation in citations::find(&located.text) {
                    // `§ 5` alone means a section of the citing statute.
                    if (named || citation.title.is_some())
                        && wanted.iter().any(|w| citations::overlaps(w, &citation))
                    {
                        references.insert(citation.full_text);
                    }
                }
            }
            (!references.is_empty()).then(|| CrossReference {
                statute_id: statute.id.clone(),
                references: references.into_iter().collect(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{citations, names};

    #[test]
    fn ids_and_sections_are_whole() {
        assert!(names("subject to law-1.", "law-1"));
        assert!(names("law-1, amended", "law-1"));
        for other in ["law-12", "bylaw-1", "law-1.2", "x.law-1", "law-1_a"] {
            assert!(!names(other, "law-1"), "{other}");
        }
        let one = |text: &str| citations::find(text).remove(0);
        let section = one("26 U.S.C. § 501");
        assert!(citations::overlaps(&section, &one("26 U.S.C. § 501(c)(3)")));
        assert!(!citations::overlaps(&section, &one("26 U.S.C. § 5011")));
        assert!(!citations::overlaps(&section, &one("42 U.S.C. § 501")));
        assert!(!citations::overlaps(&section, &one("§ 501")));
    }

    #[test]
    fn every_form_is_found() {
        let text = "26 U.S.C. § 501(c), 40 C.F.R. 60.1, Pub. L. No. 117-58, \
                    Brown v. Board, 民法第1条の2第3項, Art. 5, section 7 and § 9.";
        let found: Vec<_> = citations::find(text)
            .into_iter()
            .map(|c| c.full_text)
            .collect();
        assert_eq!(
            found,
            [
                "26 U.S.C. § 501(c)",
                "40 C.F.R. 60.1",
                "Pub. L. No. 117-58",
                "Brown v. Board",
                "第1条の2第3項",
                "Art. 5",
                "section 7",
                "§ 9",
            ]
        );
    }
}
