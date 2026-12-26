//! Prefixes: from the strings of a [`Triple`] to checked RDF terms and back.

use crate::iri::{checked_blank_node, checked_iri};
use crate::types::{LodError, LodResult, Namespaces, RdfValue, Triple};
use oxixml_iri::{Iri, IriRef};
use oxixml_model::{Literal, NamedNode, NamedOrBlankNode, Term, Triple as ModelTriple};

/// The standard and custom prefixes and the base IRI of a document.
///
/// The strings of a [`Triple`] are read by one rule: `prefix:local` with a
/// known prefix (and a `local` that does not begin with `//`) is a prefixed
/// name, `_:label` is a blank node, any other text with a scheme is an
/// absolute IRI, and text without one is resolved against the base.
#[derive(Debug, Clone)]
pub struct PrefixMap {
    base: String,
    /// Sorted by prefix name.
    prefixes: Vec<(String, String)>,
}

impl PrefixMap {
    /// The standard prefixes together with those of `namespaces`. A standard
    /// prefix cannot be redefined.
    ///
    /// # Errors
    ///
    /// [`LodError::InvalidUri`] when the base or a custom namespace is not an
    /// absolute IRI, or a custom prefix is not a name made of ASCII letters,
    /// digits, `-` and `_` that starts with a letter.
    pub fn new(namespaces: &Namespaces) -> LodResult<Self> {
        checked_iri(&namespaces.base)?;
        let mut prefixes: Vec<(String, String)> = Namespaces::standard_prefixes()
            .into_iter()
            .map(|(prefix, iri)| (prefix.to_string(), iri.to_string()))
            .collect();
        for (prefix, iri) in &namespaces.custom {
            if !prefix.is_empty() && !is_simple_name(prefix) {
                return Err(LodError::InvalidUri(format!(
                    "{prefix:?} is not a prefix name"
                )));
            }
            checked_iri(iri)?;
            if !prefixes.iter().any(|(known, _)| known == prefix) {
                prefixes.push((prefix.clone(), iri.clone()));
            }
        }
        prefixes.sort();
        Ok(Self {
            base: namespaces.base.clone(),
            prefixes,
        })
    }

    pub(crate) fn base(&self) -> &str {
        &self.base
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.prefixes.iter().map(|(p, i)| (p.as_str(), i.as_str()))
    }

    /// The namespace of a prefix.
    #[must_use]
    pub fn namespace(&self, prefix: &str) -> Option<&str> {
        self.iter().find(|(p, _)| *p == prefix).map(|(_, iri)| iri)
    }

    /// Resolves a prefixed name, an absolute IRI or a relative reference.
    ///
    /// # Errors
    ///
    /// [`LodError::InvalidUri`] when the result is not an absolute IRI.
    pub fn expand(&self, text: &str) -> LodResult<NamedNode> {
        if let Some((prefix, local)) = text.split_once(':')
            && !local.starts_with("//")
            && let Some(namespace) = self.namespace(prefix)
        {
            return checked_iri(&format!("{namespace}{local}"));
        }
        if let Ok(node) = NamedNode::new(text) {
            return Ok(node);
        }
        let invalid = |e: String| LodError::InvalidUri(format!("{text:?}: {e}"));
        let base = Iri::parse(self.base.as_str()).map_err(|e| invalid(e.to_string()))?;
        let reference = IriRef::parse(text).map_err(|e| invalid(e.to_string()))?;
        let resolved = base
            .resolve(&reference)
            .map_err(|e| invalid(e.to_string()))?;
        checked_iri(resolved.as_str())
    }

    /// As [`Self::expand`], but refuses a relative reference.
    ///
    /// # Errors
    ///
    /// [`LodError::InvalidUri`].
    pub fn expand_absolute(&self, text: &str) -> LodResult<NamedNode> {
        if text.contains(':') {
            self.expand(text)
        } else {
            checked_iri(text)
        }
    }

    /// The prefixed name of an IRI, when a declared prefix covers it and the
    /// rest is a plain name in every syntax.
    #[must_use]
    pub fn compact(&self, iri: &str) -> Option<String> {
        self.iter()
            .filter(|(prefix, _)| !prefix.is_empty())
            .filter_map(|(prefix, namespace)| {
                let local = iri.strip_prefix(namespace)?;
                is_simple_name(local).then(|| (namespace.len(), format!("{prefix}:{local}")))
            })
            .max_by_key(|(length, _)| *length)
            .map(|(_, name)| name)
    }

    fn compact_or_full(&self, iri: &str) -> String {
        self.compact(iri).unwrap_or_else(|| iri.to_string())
    }

    /// Rewrites the full IRIs of a triple as prefixed names where possible:
    /// the form the exporters of this crate produce.
    #[must_use]
    pub fn compact_triple(&self, triple: &Triple) -> Triple {
        Triple {
            subject: self.compact_or_full(&triple.subject),
            predicate: self.compact_or_full(&triple.predicate),
            object: match &triple.object {
                RdfValue::Uri(iri) => RdfValue::Uri(self.compact_or_full(iri)),
                RdfValue::TypedLiteral(text, datatype) => {
                    RdfValue::TypedLiteral(text.clone(), self.compact_or_full(datatype))
                }
                other @ (RdfValue::Literal(..) | RdfValue::BlankNode(_)) => other.clone(),
            },
        }
    }

    pub(crate) fn subject(&self, text: &str) -> LodResult<NamedOrBlankNode> {
        match text.strip_prefix("_:") {
            Some(label) => Ok(checked_blank_node(label)?.into()),
            None => Ok(self.expand(text)?.into()),
        }
    }

    /// Converts a value to a checked RDF term.
    pub(crate) fn term(&self, value: &RdfValue) -> LodResult<Term> {
        Ok(match value {
            RdfValue::Uri(text) => match self.subject(text)? {
                NamedOrBlankNode::NamedNode(node) => node.into(),
                NamedOrBlankNode::BlankNode(node) => node.into(),
            },
            RdfValue::BlankNode(label) => {
                checked_blank_node(label.strip_prefix("_:").unwrap_or(label))?.into()
            }
            RdfValue::Literal(text, None) => Literal::new_simple_literal(text).into(),
            RdfValue::Literal(text, Some(language)) => {
                Literal::new_language_tagged_literal(text, language.as_str())
                    .map_err(|e| LodError::InvalidUri(format!("language {language:?}: {e}")))?
                    .into()
            }
            RdfValue::TypedLiteral(text, datatype) => {
                let datatype = self.expand(datatype)?;
                if datatype == oxixml_model::vocab::rdf::LANG_STRING {
                    return Err(LodError::InvalidUri(
                        "a language-tagged string without its language".to_string(),
                    ));
                }
                Literal::new_typed_literal(text, datatype).into()
            }
        })
    }

    /// Converts a triple to checked RDF terms.
    pub(crate) fn to_model(&self, triple: &Triple) -> LodResult<ModelTriple> {
        Ok(ModelTriple::new(
            self.subject(&triple.subject)?,
            self.expand(&triple.predicate)?,
            self.term(&triple.object)?,
        ))
    }
}

/// `[A-Za-z][A-Za-z0-9_-]*`: a name with the same meaning in Turtle, SPARQL,
/// XML and JSON-LD.
fn is_simple_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}
