//! Labelled fields of a source document (`jurisdiction: JP`,
//! `"effective_date": "2030-01-01"`) and the statutes that they are about.

use crate::condition_expr::excerpt;
use legalis_core::Statute;

/// The start of a provision of a text.
const HEADING: &str = r#"(?im)^[ \t#*]*(?:((?:part|chapter|section|sec\.|article|art\.|rule|clause|paragraph|scope|agreement|statute|provision|§+)[ \t]*[^\s:;,(){}\[\]"']+)|\d+[.)][ \t]|\([a-z0-9]{1,4}\)[ \t])"#;

/// The values of one field.
#[derive(Debug, Default)]
pub(crate) struct Labelled {
    /// The value for each statute.
    pub(crate) values: Vec<Option<String>>,
    /// The labels that are about no statute that is known.
    pub(crate) notes: Vec<String>,
}

fn plain(text: &str) -> String {
    let letters = text.chars().filter(|c| c.is_alphanumeric());
    letters.flat_map(char::to_lowercase).collect()
}

/// Finds the fields that `pattern` describes in `source` and gives each to
/// the statutes that it is about: a field in the section of a statute to that
/// one, a field before the first provision to all. A field in a section that
/// is none of `statutes` is only noted.
pub(crate) fn labelled(source: &str, pattern: &str, statutes: &[Statute]) -> Labelled {
    let mut found = Labelled {
        values: vec![None; statutes.len()],
        notes: Vec::new(),
    };
    let Ok(pattern) = regex_lite::Regex::new(pattern) else {
        return found;
    };
    let labels: Vec<(usize, &str)> = pattern
        .captures_iter(source)
        .filter_map(|c| c.get(1).or_else(|| c.get(2)))
        .map(|m| (m.start(), m.as_str().trim()))
        .filter(|(_, value)| !value.is_empty())
        .collect();
    let Some(&(_, first)) = labels.first() else {
        return found;
    };
    let start = source.trim_start();
    let places = if start.starts_with(['{', '[']) {
        Places::Json(Containers::of(source, statutes))
    } else if start.starts_with('<') {
        Places::Xml(statutes.iter().map(|s| identifier(source, &s.id)).collect())
    } else {
        Places::Text(sections(source, statutes))
    };
    let agreed = labels.iter().all(|(_, value)| *value == first);
    // What the head says is for all that say nothing else.
    let mut general: Option<&str> = None;
    for &(at, value) in &labels {
        let about = match (&places, statutes.len()) {
            // Several documents of one statute do not exist.
            (Places::Text(sections), 1) if sections.len() <= 1 && agreed => About::All,
            (Places::Xml(_), 1) if agreed => About::All,
            (places, _) => places.about(source, at, agreed),
        };
        match about {
            About::All => {
                general.get_or_insert(value);
            }
            About::These(places) if !places.is_empty() => {
                for place in places {
                    if let Some(slot) = found.values.get_mut(place) {
                        slot.get_or_insert_with(|| value.to_string());
                    }
                }
            }
            About::These(_) => found.notes.push(format!(
                "the source has the value '{}' in a place that belongs to no statute",
                excerpt(value)
            )),
        }
    }
    for slot in &mut found.values {
        if slot.is_none() {
            *slot = general.map(str::to_string);
        }
    }
    found
}

enum About {
    All,
    These(Vec<usize>),
}

enum Places {
    /// The sections of a text, and the statute of each.
    Text(Vec<(usize, Option<usize>)>),
    Json(Containers),
    /// Where the id of each statute is.
    Xml(Vec<Option<usize>>),
}

impl Places {
    fn about(&self, source: &str, at: usize, agreed: bool) -> About {
        match self {
            Self::Text(sections) => {
                let own = sections.iter().rev().find(|(start, _)| *start <= at);
                match own {
                    Some((_, statute)) => About::These(statute.iter().copied().collect()),
                    // Without headings only the lines above the first
                    // sentence are a head.
                    None if sections.is_empty()
                        && source.get(..at).unwrap_or_default().contains(". ") =>
                    {
                        About::These(Vec::new())
                    }
                    None => About::All,
                }
            }
            Self::Json(containers) => containers.about(at),
            // The elements are not read here: one value above everything is
            // that of the document.
            Self::Xml(ids) if agreed && ids.iter().flatten().all(|&id| at < id) => About::All,
            Self::Xml(_) => About::These(Vec::new()),
        }
    }
}

/// The headings in `source`, each with the statute that has its name as id
/// or title.
fn sections(source: &str, statutes: &[Statute]) -> Vec<(usize, Option<usize>)> {
    let Ok(heading) = regex_lite::Regex::new(HEADING) else {
        return Vec::new();
    };
    let names: Vec<[String; 2]> = statutes
        .iter()
        .map(|s| [plain(&s.id), plain(&s.title)])
        .collect();
    let mut taken = vec![false; statutes.len()];
    let captures = heading.captures_iter(source);
    let sections = captures.filter_map(|c| {
        let start = c.get(0)?.start();
        let line = source.get(start..)?.lines().next().unwrap_or_default();
        // `Article 1`, and for `scope Name` also `Name`.
        let whole = plain(c.get(1).map_or("", |m| m.as_str()));
        let name = c.get(1).and_then(|m| m.as_str().split_whitespace().last());
        let name = plain(name.unwrap_or_default());
        let is_number = name.chars().all(char::is_numeric);
        let line = plain(line);
        let own = names.iter().position(|[id, title]| {
            (!whole.is_empty() && *id == whole)
                || (!is_number && *id == name)
                || (!title.is_empty() && *title == line)
        });
        let own = own.filter(|&n| {
            taken
                .get_mut(n)
                .is_some_and(|t| !std::mem::replace(t, true))
        });
        Some((start, own))
    });
    sections.collect()
}

/// Where the source has `id` in quotes.
fn identifier(source: &str, id: &str) -> Option<usize> {
    let quoted = [format!("\"{id}\""), format!("'{id}'")];
    quoted.iter().filter_map(|text| source.find(text)).min()
}

/// The objects and lists of a JSON text.
struct Containers {
    /// Start, end and depth.
    spans: Vec<(usize, usize, usize)>,
    ids: Vec<Option<usize>>,
}

impl Containers {
    fn of(source: &str, statutes: &[Statute]) -> Self {
        let mut spans = Vec::new();
        let mut open = Vec::new();
        let (mut quoted, mut escaped) = (false, false);
        for (at, byte) in source.bytes().enumerate() {
            match byte {
                _ if escaped => escaped = false,
                b'\\' if quoted => escaped = true,
                b'"' => quoted = !quoted,
                _ if quoted => {}
                b'{' | b'[' => open.push(at),
                b'}' | b']' => {
                    if let Some(start) = open.pop() {
                        spans.push((start, at, open.len()));
                    }
                }
                _ => {}
            }
        }
        Self {
            spans,
            ids: statutes.iter().map(|s| identifier(source, &s.id)).collect(),
        }
    }

    fn about(&self, at: usize) -> About {
        // Inner ones are closed first.
        let around = self
            .spans
            .iter()
            .find(|(from, to, _)| (*from..=*to).contains(&at));
        let Some(&(from, to, depth)) = around else {
            return About::These(Vec::new());
        };
        if depth == 0 {
            return About::All;
        }
        let within = |id: &Option<usize>| id.is_some_and(|id| (from..=to).contains(&id));
        let own: Vec<usize> = (0..self.ids.len())
            .filter(|&n| self.ids.get(n).is_some_and(within))
            .collect();
        // `"metadata": {...}` beside the provisions.
        if own.is_empty() && depth == 1 && self.ids.iter().flatten().all(|&id| at < id) {
            return About::All;
        }
        About::These(own)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{Effect, EffectType};

    const DATE: &str = r#"(?im)^[ \t]*"?effective_date"?[ \t]*:[ \t]*"?(\d{4}-\d{2}-\d{2})"#;

    fn dates(source: &str, ids: &[&str]) -> (Vec<Option<String>>, usize) {
        let statutes: Vec<Statute> = ids
            .iter()
            .map(|id| Statute::new(*id, "", Effect::new(EffectType::Grant, "x")))
            .collect();
        let found = labelled(source, DATE, &statutes);
        (found.values, found.notes.len())
    }

    fn some(date: &str) -> Option<String> {
        Some(date.to_string())
    }

    #[test]
    fn a_field_in_a_section_is_that_of_the_section() {
        let source = "Article 1\neffective_date: 2020-01-01\nA must b.\n\nArticle 2\nC must d.";
        let ids = ["article-1", "article-2"];
        assert_eq!(dates(source, &ids), (vec![some("2020-01-01"), None], 0));
        // The head speaks for all, a section for itself.
        let source = format!("effective_date: 2019-01-01\n{source}");
        let both = vec![some("2020-01-01"), some("2019-01-01")];
        assert_eq!(dates(&source, &ids), (both, 0));
        // Nobody knows article 1.
        assert_eq!(
            dates(&source, &["other", "article-2"]),
            (vec![some("2019-01-01"), some("2019-01-01")], 1)
        );
        // No headings: a head, and a line somewhere.
        let head = "effective_date: 2020-01-01\nA must b. C must d.";
        assert_eq!(
            dates(head, &["a", "b"]).0,
            [some("2020-01-01"), some("2020-01-01")]
        );
        let below = "A must b. C must d.\neffective_date: 2020-01-01\nE must f.";
        assert_eq!(dates(below, &["a", "b"]), (vec![None, None], 1));
    }

    #[test]
    fn a_field_in_an_object_is_that_of_the_object() {
        let of = |head: &str, a: &str, b: &str| {
            format!(
                "{{\n{head}\"provisions\": [\n{{\n{a}\"id\": \"a\"}},\n{{\n{b}\"id\": \"b\"}}]}}"
            )
        };
        let date = "\"effective_date\": \"2020-01-01\",\n";
        let day = || some("2020-01-01");
        assert_eq!(dates(&of(date, "", ""), &["a", "b"]).0, [day(), day()]);
        assert_eq!(dates(&of("", date, ""), &["a", "b"]).0, [day(), None]);
        assert_eq!(dates(&of("", "", date), &["a", "b"]).0, [None, day()]);
        let metadata = format!("\"metadata\": {{\n{date}\"x\": 1}},\n");
        assert_eq!(dates(&of(&metadata, "", ""), &["a", "b"]).0, [day(), day()]);
        assert_eq!(dates(&of("", date, ""), &["c", "b"]), (vec![None, None], 1));
    }
}
