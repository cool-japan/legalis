//! Bounds on what a small document can become when it is read.
//!
//! Every syntax lets a document name a long text once and use it often: the
//! entities and namespaces of XML, the prefixes of Turtle, the vocabulary of
//! JSON-LD. The readers expand each use, so without a bound a few kilobytes
//! from a stranger could fill the memory. A document may grow in proportion
//! to its size, far more than prefixes need, and by a fixed amount.

use super::Quad;
use crate::types::{LodError, LodResult, RdfValue};
use oxixml_jsonld::{DEFAULT_MAX_NESTING_DEPTH, JsonValue};
use std::collections::HashMap;

/// So many bytes may come from each byte of a document.
const GROWTH: usize = 100;
/// So many bytes any document may expand to in the reader.
const EXPANSION: usize = 1 << 20;
/// So many bytes of terms any document may have.
const TERMS: usize = 64 << 20;

fn too_large(what: &str) -> LodError {
    LodError::SerializationError(format!(
        "the document expands to too much: {what} (possibly made to exhaust the memory)"
    ))
}

/// Counts the text of the terms that were read.
pub(super) struct Output {
    left: usize,
}

impl Output {
    pub(super) fn of(document: &str) -> Self {
        Self {
            left: document.len().saturating_mul(GROWTH).saturating_add(TERMS),
        }
    }

    /// Passes a statement on while there is room.
    pub(super) fn admit(&mut self, quad: Quad) -> LodResult<Quad> {
        let object = match &quad.triple.object {
            RdfValue::Uri(text) | RdfValue::BlankNode(text) => text.len(),
            RdfValue::Literal(text, language) => {
                text.len() + language.as_ref().map_or(0, String::len)
            }
            RdfValue::TypedLiteral(text, datatype) => text.len() + datatype.len(),
        };
        let size = object
            + quad.triple.subject.len()
            + quad.triple.predicate.len()
            + quad.graph.as_ref().map_or(0, String::len);
        self.left = self
            .left
            .checked_sub(size)
            .ok_or_else(|| too_large("its terms"))?;
        Ok(quad)
    }
}

/// Checks an XML document before the reader expands its entities and
/// namespaces.
///
/// An entity may stand for text and character references, as in the usual
/// `<!ENTITY owl "http://www.w3.org/2002/07/owl#">`, but not for other
/// entities: only those multiply.
///
/// # Errors
///
/// [`LodError::SerializationError`].
pub(super) fn check_xml(document: &str, base: Option<&str>) -> LodResult<()> {
    let entities = entities(document)?;
    let expanded = |text: &str| -> usize {
        let mut size = text.len();
        if !entities.is_empty() {
            for (at, _) in text.match_indices('&') {
                let name = text[at + 1..].split(';').next().unwrap_or_default();
                size = size.saturating_add(entities.get(name).copied().unwrap_or(0));
            }
        }
        size
    };
    let allowed = document
        .len()
        .saturating_mul(GROWTH)
        .saturating_add(EXPANSION);
    if expanded(document) > allowed {
        return Err(too_large("its entities"));
    }

    // The namespace of every element and attribute is expanded anew, and
    // relative addresses are joined to the base.
    let names = document
        .bytes()
        .filter(|b| matches!(b, b'<' | b'='))
        .count();
    let longest = ["xmlns", "xml:base"]
        .iter()
        .flat_map(|name| document.match_indices(name))
        .filter_map(|(at, _)| attribute_value(&document[at..]))
        .map(expanded)
        .chain(base.map(str::len))
        .max()
        .unwrap_or(0);
    if longest.saturating_mul(names) > allowed {
        return Err(too_large("its namespaces"));
    }
    Ok(())
}

/// Checks a JSON-LD document before the reader, which makes all of its terms
/// before it gives out the first, writes its names out with its contexts.
///
/// # Errors
///
/// [`LodError::SerializationError`].
pub(super) fn check_json_ld(document: &str, base: Option<&str>) -> LodResult<()> {
    // The reader reports what is no JSON.
    let Ok(value) = JsonValue::from_slice(document.as_bytes()) else {
        return Ok(());
    };
    let mut names = 0usize;
    let mut contexts = Contexts::default();
    // Values to visit, those of a context with the term they define.
    let mut pending: Vec<(&JsonValue, Option<&str>)> = vec![(&value, None)];
    while let Some((value, term)) = pending.pop() {
        match value {
            JsonValue::Array(items) => pending.extend(items.iter().map(|item| (item, term))),
            JsonValue::Object(object) => {
                names = names.saturating_add(object.len());
                for (key, value) in object.iter() {
                    let term = match (key, term) {
                        ("@context", _) => Some(""),
                        ("@id" | "@reverse" | "@type" | "@index" | "@nest", Some(term)) => {
                            Some(term)
                        }
                        (key, Some(_)) => {
                            contexts.define(key, key);
                            Some(key)
                        }
                        (_, None) => None,
                    };
                    pending.push((value, term));
                }
            }
            JsonValue::String(text) => {
                names += 1;
                if let Some(term) = term {
                    contexts.define(term, text);
                }
            }
            JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) => {}
        }
    }
    let longest = contexts.longest().saturating_add(base.map_or(0, str::len));
    let allowed = document
        .len()
        .saturating_mul(GROWTH)
        .saturating_add(EXPANSION);
    if longest.saturating_mul(names) > allowed {
        return Err(too_large("its contexts"));
    }
    Ok(())
}

/// The definitions in all contexts of a document, whatever their scope.
#[derive(Default)]
struct Contexts<'d> {
    terms: HashMap<&'d str, Vec<&'d str>>,
    /// Bytes of relative `@vocab` and `@base`, each of which is added to the
    /// one before it.
    relative: usize,
    total: usize,
}

impl<'d> Contexts<'d> {
    fn define(&mut self, term: &'d str, text: &'d str) {
        self.total = self.total.saturating_add(text.len());
        if term.is_empty() {
            // The address of another context
        } else if matches!(term, "@vocab" | "@base") && !text.contains(':') {
            self.relative = self.relative.saturating_add(text.len());
        } else {
            self.terms.entry(term).or_default().push(text);
        }
    }

    /// No name can be longer than this by more than its own length: a term
    /// may be defined with another as its prefix, and so on.
    fn longest(&self) -> usize {
        let mut lengths: HashMap<&str, usize> = HashMap::new();
        let mut waiting: HashMap<&str, usize> = HashMap::new();
        let mut users: HashMap<&str, Vec<(&str, usize)>> = HashMap::new();
        for (&term, texts) in &self.terms {
            let length = texts.iter().map(|text| text.len()).max();
            lengths.insert(term, length.unwrap_or(0));
            for text in texts {
                if let Some((prefix, rest)) = text.split_once(':')
                    && self.terms.contains_key(prefix)
                {
                    *waiting.entry(term).or_default() += 1;
                    users.entry(prefix).or_default().push((term, rest.len()));
                }
            }
        }
        // First the terms that need no other, then those that need them.
        let mut ready: Vec<&str> = self
            .terms
            .keys()
            .filter(|term| !waiting.contains_key(*term))
            .copied()
            .collect();
        let mut done = 0;
        while let Some(term) = ready.pop() {
            done += 1;
            let length = lengths.get(term).copied().unwrap_or(0);
            for &(user, rest) in users.get(term).into_iter().flatten() {
                if let Some(own) = lengths.get_mut(user) {
                    *own = length.saturating_add(rest).max(*own);
                }
                if let Some(count) = waiting.get_mut(user) {
                    *count -= 1;
                    if *count == 0 {
                        ready.push(user);
                    }
                }
            }
        }
        if done < self.terms.len() {
            // Terms that build on their own earlier meaning grow with every
            // context that applies, one for each level at most.
            return self.total.saturating_mul(DEFAULT_MAX_NESTING_DEPTH);
        }
        let of = |term: &str| lengths.get(term).copied().unwrap_or(0);
        let longest = lengths.values().copied().max().unwrap_or(0);
        longest
            .saturating_add(of("@vocab"))
            .saturating_add(of("@base"))
            .saturating_add(self.relative)
    }
}

/// The value of the attribute that `text` starts with.
fn attribute_value(text: &str) -> Option<&str> {
    let (name, rest) = text.split_once('=')?;
    if name.contains(['<', '>', '"', '\'']) {
        return None;
    }
    let rest = rest.trim_start();
    let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    rest[1..].split(quote).next()
}

/// The entities that a document declares and the bytes each stands for. The
/// declarations are taken apart as the reader does; what it refuses is left
/// to it.
fn entities(document: &str) -> LodResult<HashMap<&str, usize>> {
    let mut entities = HashMap::new();
    for input in document.split('<').skip(1) {
        let Some(input) = input.strip_prefix("!ENTITY") else {
            continue;
        };
        let input = input.trim_start();
        let input = input.strip_prefix('%').unwrap_or(input).trim_start();
        let Some((name, input)) = input.split_once(|c: char| c.is_ascii_whitespace()) else {
            continue;
        };
        // The five entities of XML itself cannot be given another meaning.
        if matches!(name, "lt" | "gt" | "amp" | "quot" | "apos") {
            continue;
        }
        let quoted = input.trim_start().strip_prefix('"');
        let Some((value, _)) = quoted.and_then(|rest| rest.split_once('"')) else {
            continue;
        };
        if value
            .match_indices('&')
            .any(|(at, _)| !is_plain_character(&value[at + 1..]))
        {
            return Err(LodError::SerializationError(format!(
                "the entity {name:?} refers to another entity, which is not supported"
            )));
        }
        let size = entities.entry(name).or_insert(0);
        *size = value.len().max(*size);
    }
    Ok(entities)
}

/// Whether `text` starts with the rest of a reference to a character other
/// than `&`, with which another reference could begin.
fn is_plain_character(text: &str) -> bool {
    let Some((number, _)) = text.strip_prefix('#').and_then(|rest| rest.split_once(';')) else {
        return false;
    };
    let code = match number.strip_prefix('x') {
        Some(digits) => u32::from_str_radix(digits, 16),
        None => number.parse(),
    };
    code.is_ok_and(|code| code != u32::from('&'))
}

#[cfg(test)]
mod tests {
    use super::super::parse;
    use super::*;
    use crate::types::{RdfFormat, Triple};
    use proptest::prelude::*;

    const RDF: &str = "xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"";

    fn document(declarations: &str, attributes: &str, body: &str) -> String {
        format!("<!DOCTYPE rdf:RDF [{declarations}]><rdf:RDF {RDF} {attributes}>{body}</rdf:RDF>")
    }

    fn read(text: &str) -> LodResult<Vec<Triple>> {
        parse(RdfFormat::RdfXml, text, None)
    }

    #[test]
    fn the_entities_that_ontologies_use_are_read() {
        let owl = "http://www.w3.org/2002/07/owl#";
        let text = document(
            &format!(
                "<!ENTITY owl \"{owl}\"> <!ENTITY dash \"a&#x2014;b\"><!ENTITY lt \"&#38;#60;\">"
            ),
            "xmlns:owl=\"&owl;\" xmlns:e=\"urn:e:\"",
            "<owl:Class rdf:about=\"&owl;Thing\"><e:p>&dash; &lt; &amp;</e:p></owl:Class>",
        );
        let triples = read(&text).unwrap();
        assert_eq!(triples[0].subject, format!("{owl}Thing"));
        assert_eq!(triples[0].object, RdfValue::Uri(format!("{owl}Class")));
        assert_eq!(triples[1].object, RdfValue::string("a\u{2014}b < &"));
    }

    #[test]
    fn entities_of_entities_are_refused() {
        for (declarations, body) in [
            (
                "<!ENTITY a \"aaaa\"><!ENTITY b \"&a;&a;\">",
                "<e:x e:p=\"&b;\"/>",
            ),
            (
                "<!ENTITY a \"aaaa\"><!ENTITY b \"&#38;a;&#x26;a;&#038;a;\">",
                "<e:x e:p=\"&b;\"/>",
            ),
            ("<!ENTITY % a \"&a;\">", "<e:x/>"),
            ("<!ENTITY\na\n\"&#38;a;\">", "<e:x e:p=\"&a;\"/>"),
        ] {
            let text = document(declarations, "xmlns:e=\"urn:e:\"", body);
            let error = read(&text).unwrap_err().to_string();
            assert!(error.contains("refers to another entity"), "{error}");
        }
    }

    #[test]
    fn a_long_text_used_often_is_refused() {
        let long = "a".repeat(100_000);
        let entity = format!("<!ENTITY a \"{long}\">");
        let own = "xmlns:e=\"urn:e:\"";
        for (declarations, attributes, body) in [
            // In text, in an attribute, and in namespaces.
            (&entity, own.to_string(), "<e:x><e:p>&a;&a;&a;</e:p></e:x>"),
            (&entity, own.to_string(), "<e:x e:p=\"&a;&a;&a;\"/>"),
            (&entity, "xmlns:e = 'urn:&a;'".to_string(), "<e:x/><e:x/>"),
            (&String::new(), format!("xmlns:e=\"urn:{long}\""), "<e:x/>"),
            (
                &String::new(),
                format!("{own} xml:base=\"urn:{long}\""),
                "<e:x rdf:about=\"#a\"/>",
            ),
        ] {
            let once = document(declarations, &attributes, body);
            assert!(read(&once).is_ok(), "{attributes:.20} {body}");
            let often = document(declarations, &attributes, &body.repeat(2000));
            let error = read(&often).unwrap_err().to_string();
            assert!(error.contains("expands to too much"), "{error}");
        }
    }

    #[test]
    fn prefixes_of_every_syntax_are_bounded() {
        let long = "a".repeat(20_000);
        let uses = 20_000;
        let turtle = format!(
            "@prefix e: <urn:{long}> .\n{}",
            (0..uses)
                .map(|i| format!("e:{i} e:p 1 .\n"))
                .collect::<String>()
        );
        let keys: Vec<_> = (0..uses).map(|i| format!("\"p{i}\":1")).collect();
        let json = format!(
            "{{\"@context\":{{\"@vocab\":\"urn:{long}\"}},\"@id\":\"urn:a\",{}}}",
            keys.join(",")
        );
        for (format, text) in [
            (RdfFormat::Turtle, &turtle),
            (RdfFormat::TriG, &turtle),
            (RdfFormat::JsonLd, &json),
        ] {
            let error = parse(format, text, None).unwrap_err().to_string();
            assert!(error.contains("expands to too much"), "{error}");
        }
    }

    #[test]
    fn terms_of_json_ld_are_bounded_through_their_prefixes() {
        let long = "a".repeat(30_000);
        let keys: Vec<_> = (0..500).map(|i| format!("\"t:p{i}\":1")).collect();
        let read = |context: String, keys: &[String]| {
            let text = format!(
                "{{\"@context\":{context},\"@id\":\"urn:a\",{}}}",
                keys.join(",")
            );
            parse(RdfFormat::JsonLd, &text, None)
        };
        // Each definition adds to the one it uses.
        let chain: Vec<_> = (0..3)
            .map(|i| format!("\"t{}\":\"t{i}:{}\"", i + 1, "a".repeat(10_000) + "/"))
            .collect();
        let chain = format!("{{\"t0\":\"urn:x/\",{},\"t\":\"t3:/\"}}", chain.join(","));
        for context in [
            format!("{{\"t\":\"urn:{long}/\"}}"),
            format!("{{\"t\":{{\"@id\":\"urn:{long}/\",\"@prefix\":true}}}}"),
            format!("[{{\"b\":\"urn:{long}/\"}},{{\"t\":\"b:/\"}}]"),
            chain,
        ] {
            let once = read(context.clone(), &keys[..1]).unwrap();
            assert!(
                once[0].predicate.len() > 29_000,
                "{}",
                once[0].predicate.len()
            );
            let error = read(context, &keys).unwrap_err().to_string();
            assert!(error.contains("expands to too much"), "{error:.200}");
        }
    }

    proptest! {
        /// The check is made on any text and cuts it at no wrong place.
        #[test]
        fn any_text_is_checked(parts in proptest::collection::vec(
            prop_oneof![
                Just("<!ENTITY"), Just("<!DOCTYPE a ["), Just("]>"), Just("%"), Just(" a "),
                Just("\""), Just("'"), Just("="), Just("xmlns"), Just("xml:base"), Just("&"),
                Just(";"), Just("#38"), Just("#x"), Just("\u{65e5}"), Just("<a"), Just(">"),
            ],
            0..30,
        )) {
            let text = parts.concat();
            let _ = check_xml(&text, Some("urn:x"));
            let _ = read(&text);
        }
    }
}
