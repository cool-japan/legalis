//! RDF terms as numbers. A prefixed name and the full IRI are one term, so
//! are the ways of this crate to write a blank node.

use super::datatypes::Value;
use crate::rdf_io::PrefixMap;
use crate::{LodResult, Namespaces, RdfValue, Triple};
use std::collections::HashMap;

pub(super) type Id = u32;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Key {
    Iri(String),
    Blank(String),
    /// Lexical form, full IRI of the datatype, language in lower case.
    Literal(String, String, String),
}

#[derive(Debug)]
struct Term {
    key: Key,
    /// As the caller wrote it first; a term that only the rules know is
    /// written with a prefix.
    written: RdfValue,
    /// Whether the caller wrote it.
    given: bool,
    /// The value of a literal.
    value: Option<Value>,
}

const XSD_STRING: &str = "http://www.w3.org/2001/XMLSchema#string";
const LANG_STRING: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString";

#[derive(Debug)]
pub(super) struct Terms {
    prefixes: PrefixMap,
    terms: Vec<Term>,
    ids: HashMap<Key, Id>,
    /// Whether the terms come from the caller now.
    giving: bool,
}

impl Terms {
    pub(super) fn new() -> LodResult<Self> {
        Ok(Self {
            prefixes: PrefixMap::new(&Namespaces::default())?,
            terms: Vec::new(),
            ids: HashMap::new(),
            giving: false,
        })
    }

    fn full(&self, text: &str) -> String {
        match text.split_once(':') {
            Some((prefix, local)) if !local.starts_with("//") => self
                .prefixes
                .namespace(prefix)
                .map_or_else(|| text.to_string(), |iri| format!("{iri}{local}")),
            _ => text.to_string(),
        }
    }

    fn intern(&mut self, key: Key, written: impl FnOnce() -> RdfValue) -> Id {
        if let Some(id) = self.ids.get(&key) {
            if self.giving
                && let Some(term) = self.terms.get_mut(*id as usize)
                && !term.given
            {
                term.written = written();
                term.given = true;
            }
            return *id;
        }
        let id = Id::try_from(self.terms.len()).unwrap_or(Id::MAX);
        let value = match &key {
            Key::Literal(text, datatype, language) => Value::parse(text, datatype, language),
            Key::Iri(_) | Key::Blank(_) => None,
        };
        self.terms.push(Term {
            key: key.clone(),
            written: written(),
            given: self.giving,
            value,
        });
        self.ids.insert(key, id);
        id
    }

    /// The term of an IRI, a prefixed name or a blank node `_:x`.
    pub(super) fn name(&mut self, text: &str) -> Id {
        match text.strip_prefix("_:") {
            Some(label) => self.blank(label),
            None => self.intern(Key::Iri(self.full(text)), || {
                RdfValue::Uri(text.to_string())
            }),
        }
    }

    fn blank(&mut self, label: &str) -> Id {
        self.intern(Key::Blank(label.to_string()), || {
            RdfValue::BlankNode(label.to_string())
        })
    }

    pub(super) fn value(&mut self, value: &RdfValue) -> Id {
        let (text, datatype, language) = match value {
            RdfValue::Uri(text) => return self.name(text),
            RdfValue::BlankNode(label) => {
                return self.blank(label.strip_prefix("_:").unwrap_or(label));
            }
            RdfValue::Literal(text, None) => (text, XSD_STRING.to_string(), String::new()),
            RdfValue::Literal(text, Some(language)) => {
                (text, LANG_STRING.to_string(), language.to_ascii_lowercase())
            }
            RdfValue::TypedLiteral(text, datatype) => (text, self.full(datatype), String::new()),
        };
        self.intern(Key::Literal(text.clone(), datatype, language), || {
            value.clone()
        })
    }

    /// The terms of a triple of the caller.
    pub(super) fn triple(&mut self, triple: &Triple) -> [Id; 3] {
        self.giving = true;
        let ids = [
            self.name(&triple.subject),
            self.name(&triple.predicate),
            self.value(&triple.object),
        ];
        self.giving = false;
        ids
    }

    /// The number of a triple whose terms are all known.
    pub(super) fn find(&self, triple: &Triple) -> Option<[Id; 3]> {
        let name = |text: &str| {
            let key = match text.strip_prefix("_:") {
                Some(label) => Key::Blank(label.to_string()),
                None => Key::Iri(self.full(text)),
            };
            self.ids.get(&key).copied()
        };
        let object = match &triple.object {
            RdfValue::Uri(text) => name(text),
            RdfValue::BlankNode(label) => {
                name(&format!("_:{}", label.strip_prefix("_:").unwrap_or(label)))
            }
            RdfValue::Literal(text, language) => {
                let key = match language {
                    None => Key::Literal(text.clone(), XSD_STRING.to_string(), String::new()),
                    Some(language) => Key::Literal(
                        text.clone(),
                        LANG_STRING.to_string(),
                        language.to_ascii_lowercase(),
                    ),
                };
                self.ids.get(&key).copied()
            }
            RdfValue::TypedLiteral(text, datatype) => self
                .ids
                .get(&Key::Literal(
                    text.clone(),
                    self.full(datatype),
                    String::new(),
                ))
                .copied(),
        };
        Some([name(&triple.subject)?, name(&triple.predicate)?, object?])
    }

    pub(super) fn count(&self) -> Id {
        Id::try_from(self.terms.len()).unwrap_or(Id::MAX)
    }

    fn get(&self, id: Id) -> Option<&Term> {
        self.terms.get(id as usize)
    }

    /// The full IRI of a term that is one.
    pub(super) fn iri(&self, id: Id) -> Option<&str> {
        match &self.get(id)?.key {
            Key::Iri(iri) => Some(iri),
            Key::Blank(_) | Key::Literal(..) => None,
        }
    }

    /// The text and the datatype of a literal.
    pub(super) fn literal(&self, id: Id) -> Option<(&str, &str)> {
        match &self.get(id)?.key {
            Key::Literal(text, datatype, _) => Some((text, datatype)),
            Key::Iri(_) | Key::Blank(_) => None,
        }
    }

    pub(super) fn is_literal(&self, id: Id) -> bool {
        self.literal(id).is_some()
    }

    pub(super) fn literal_value(&self, id: Id) -> Option<&Value> {
        self.get(id)?.value.as_ref()
    }

    fn text(&self, id: Id) -> Option<String> {
        Some(match &self.get(id)?.written {
            RdfValue::Uri(text) => text.clone(),
            RdfValue::BlankNode(label) => format!("_:{label}"),
            RdfValue::Literal(..) | RdfValue::TypedLiteral(..) => return None,
        })
    }

    /// The triple as the caller would write it; `None` when it is no RDF,
    /// with a literal as the subject for instance.
    pub(super) fn written(&self, [s, p, o]: [Id; 3]) -> Option<Triple> {
        self.iri(p)?;
        Some(Triple {
            subject: self.text(s)?,
            predicate: self.text(p)?,
            object: self.get(o)?.written.clone(),
        })
    }

    /// The triple as a line of text, also when it is no RDF.
    pub(super) fn describe(&self, triple: [Id; 3]) -> String {
        triple
            .map(|id| match self.get(id).map(|term| &term.written) {
                Some(RdfValue::Uri(text)) => text.clone(),
                Some(RdfValue::BlankNode(label)) => format!("_:{label}"),
                Some(RdfValue::Literal(text, None)) => format!("{text:?}"),
                Some(RdfValue::Literal(text, Some(language))) => format!("{text:?}@{language}"),
                Some(RdfValue::TypedLiteral(text, datatype)) => format!("{text:?}^^{datatype}"),
                None => String::new(),
            })
            .join(" ")
    }
}
