//! A small XML tree for the importers of document formats.
//!
//! The reader reports `&gt;` and the like as events of their own, apart from
//! the text around them. An importer that looks at the text events only reads
//! `age &gt;= 18` as `age = 18`; the text of this tree is complete.

use crate::{InteropError, InteropResult};
use quick_xml::Reader;
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesStart, Event};

/// An element, with its local name (without the namespace prefix).
#[derive(Debug, Default, Clone)]
pub(crate) struct Element {
    pub(crate) name: String,
    /// The name as written, with its prefix.
    pub(crate) qualified: String,
    /// The namespaces that the element declares; the prefix of the default
    /// namespace is empty.
    pub(crate) namespaces: Vec<(String, String)>,
    attributes: Vec<(String, String)>,
    pub(crate) children: Vec<Node>,
}

#[derive(Debug, Clone)]
pub(crate) enum Node {
    Element(Element),
    Text(String),
}

fn malformed(error: impl std::fmt::Display) -> InteropError {
    InteropError::ParseError(format!("XML parse error: {error}"))
}

fn open(start: &BytesStart<'_>) -> InteropResult<Element> {
    let mut attributes = Vec::new();
    let mut namespaces = Vec::new();
    for attribute in start.attributes() {
        let attribute = attribute.map_err(malformed)?;
        let raw = std::str::from_utf8(&attribute.value).map_err(malformed)?;
        let value = quick_xml::escape::unescape(raw).map_err(malformed)?;
        let full = attribute.key.as_ref();
        if full == b"xmlns".as_slice() {
            namespaces.push((String::new(), value.to_string()));
        } else if let Some(prefix) = full.strip_prefix(b"xmlns:") {
            namespaces.push((
                String::from_utf8_lossy(prefix).into_owned(),
                value.to_string(),
            ));
        }
        let key = String::from_utf8_lossy(attribute.key.local_name().as_ref()).into_owned();
        attributes.push((key, value.into_owned()));
    }
    Ok(Element {
        name: String::from_utf8_lossy(start.local_name().as_ref()).into_owned(),
        qualified: String::from_utf8_lossy(start.name().as_ref()).into_owned(),
        namespaces,
        attributes,
        children: Vec::new(),
    })
}

/// Deepest nesting of elements. The tree is dropped recursively.
pub(crate) const MAX_DEPTH: usize = 256;

/// Reads `source`; the result has the top-level elements as its children.
///
/// # Errors
///
/// [`InteropError::ParseError`] for a document that is not well-formed or
/// ends early, and for a reference to an entity that XML does not define.
pub(crate) fn read(source: &str) -> InteropResult<Element> {
    let mut reader = Reader::from_str(source);
    let mut stack = vec![Element::default()];
    loop {
        let text = match reader.read_event().map_err(malformed)? {
            Event::Start(start) => {
                if stack.len() > MAX_DEPTH {
                    return Err(malformed(format!("more than {MAX_DEPTH} nested elements")));
                }
                stack.push(open(&start)?);
                continue;
            }
            Event::Empty(start) => {
                let element = open(&start)?;
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(Node::Element(element));
                }
                continue;
            }
            Event::End(_) => {
                let Some(element) = stack.pop() else {
                    return Err(malformed("an end tag without a start tag"));
                };
                let Some(parent) = stack.last_mut() else {
                    return Err(malformed("an end tag without a start tag"));
                };
                parent.children.push(Node::Element(element));
                continue;
            }
            Event::Text(text) => std::str::from_utf8(&text).map_err(malformed)?.to_string(),
            Event::CData(text) => std::str::from_utf8(&text).map_err(malformed)?.to_string(),
            Event::GeneralRef(reference) => {
                let name = std::str::from_utf8(&reference).map_err(malformed)?;
                match reference.resolve_char_ref().map_err(malformed)? {
                    Some(c) => c.to_string(),
                    None => resolve_predefined_entity(name)
                        .ok_or_else(|| malformed(format!("unknown entity '&{name};'")))?
                        .to_string(),
                }
            }
            Event::Eof => break,
            _ => continue,
        };
        if let Some(parent) = stack.last_mut() {
            match parent.children.last_mut() {
                Some(Node::Text(before)) => before.push_str(&text),
                _ => parent.children.push(Node::Text(text)),
            }
        }
    }
    match (stack.pop(), stack.is_empty()) {
        (Some(root), true) => Ok(root),
        (open, _) => Err(malformed(format!(
            "the element '{}' is not closed",
            open.unwrap_or_default().name
        ))),
    }
}

impl Element {
    pub(crate) fn elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|child| match child {
            Node::Element(element) => Some(element),
            Node::Text(_) => None,
        })
    }

    pub(crate) fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub(crate) fn is(&self, names: &[&str]) -> bool {
        names.contains(&self.name.as_str())
    }

    /// The outermost descendants with one of `names`, in document order.
    pub(crate) fn find_all(&self, names: &[&str]) -> Vec<&Element> {
        let mut found = Vec::new();
        let mut open: Vec<&Element> = self.elements().collect();
        open.reverse();
        while let Some(element) = open.pop() {
            if element.is(names) {
                found.push(element);
            } else {
                let at = open.len();
                open.extend(element.elements());
                if let Some(added) = open.get_mut(at..) {
                    added.reverse();
                }
            }
        }
        found
    }

    /// The first child called `name`.
    pub(crate) fn child(&self, name: &str) -> Option<&Element> {
        self.elements().find(|e| e.name == name)
    }

    /// The text directly in the element, with its spaces.
    pub(crate) fn raw_text(&self) -> String {
        let text = self.children.iter().filter_map(|child| match child {
            Node::Text(text) => Some(text.as_str()),
            Node::Element(_) => None,
        });
        text.collect()
    }

    /// The text of the first descendant called `name`.
    pub(crate) fn text_of(&self, name: &str) -> Option<String> {
        self.find_all(&[name]).first().map(|e| e.text())
    }

    /// The text of the element and its descendants, with single spaces.
    pub(crate) fn text(&self) -> String {
        self.text_without(&[])
    }

    /// [`Self::text`] without the descendants called one of `names`.
    pub(crate) fn text_without(&self, names: &[&str]) -> String {
        let mut raw = String::new();
        let mut open: Vec<&Node> = self.children.iter().rev().collect();
        while let Some(node) = open.pop() {
            match node {
                Node::Text(text) => raw.push_str(text),
                // Elements of a document are paragraphs, points and the like.
                Node::Element(element) => {
                    raw.push(' ');
                    if !element.is(names) {
                        open.push(const { &Node::Text(String::new()) });
                        open.extend(element.children.iter().rev());
                    }
                }
            }
        }
        raw.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_is_complete() {
        let root = read("<a:r x='&lt;1'>age &gt;= 18 &#38; <b>x</b><![CDATA[<y>]]><e/></a:r>")
            .expect("well-formed");
        let r = root.elements().next().expect("root");
        assert_eq!((r.name.as_str(), r.attribute("x")), ("r", Some("<1")));
        assert_eq!(r.text(), "age >= 18 & x<y>");
        assert_eq!(r.text_without(&["b"]), "age >= 18 & <y>");
        assert_eq!(root.find_all(&["b", "e"]).len(), 2);
    }

    #[test]
    fn a_broken_document_is_an_error() {
        for source in ["<a>", "<a></b>", "<a>&nope;</a>", "<a", "</a>"] {
            assert!(read(source).is_err(), "{source}");
        }
        let deep = format!("{}{}", "<a>".repeat(50_000), "</a>".repeat(50_000));
        assert!(read(&deep).is_err());
    }
}
