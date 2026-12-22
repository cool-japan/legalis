//! A strict, bounded, namespace-aware XML parser.
//!
//! Tokens come from `oxixml-xml` with every well-formedness check switched
//! on (the `Char` and `Name` productions, document structure, matching end
//! tags, `--` in comments). On top of that this module:
//!
//! - refuses any document type declaration, so no entity can be declared
//!   and none but the five predefined entities and character references
//!   can be used;
//! - accepts UTF-8 XML 1.0 only;
//! - resolves namespaces itself (unbound prefixes, reserved prefixes and
//!   duplicate expanded attribute names are errors) and keeps every
//!   declaration where it was written, which canonicalization needs;
//! - normalizes line ends and attribute values as XML 1.0 sections 2.11 and
//!   3.3.3 require, and merges adjacent character data (text, CDATA
//!   sections, references) into one text node;
//! - bounds the input size, element depth, attributes and declarations per
//!   element and the number of nodes.

use oxixml_xml::Reader;
use oxixml_xml::events::Event;

use super::XmlLimits;
use super::names::{XML_NS, XMLNS_NS};
use super::tree::{Attribute, Document, Element, NamespaceDecl, Node, NodeId, NodeKind};
use crate::saml::error::SamlError;

/// Normalize line ends: `\r\n` and lone `\r` become `\n`.
fn normalize_eol(text: &str) -> String {
    if !text.contains('\r') {
        return text.to_string();
    }
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Whether `c` matches the XML 1.0 `Char` production.
fn is_xml_char(c: char) -> bool {
    matches!(c, '\u{9}' | '\u{A}' | '\u{D}' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}')
}

/// Resolve the body of a reference (`#123`, `#x7B`, `amp`, ...).
fn resolve_reference(body: &str) -> Result<char, SamlError> {
    if let Some(number) = body.strip_prefix('#') {
        let code = match number.strip_prefix('x') {
            Some(hex) if !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) => {
                u32::from_str_radix(hex, 16).ok()
            }
            Some(_) => None,
            None if !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) => {
                number.parse::<u32>().ok()
            }
            None => None,
        };
        return code
            .and_then(char::from_u32)
            .filter(|&c| is_xml_char(c))
            .ok_or_else(|| SamlError::xml(format!("invalid character reference &{body};")));
    }
    match body {
        "amp" => Ok('&'),
        "lt" => Ok('<'),
        "gt" => Ok('>'),
        "apos" => Ok('\''),
        "quot" => Ok('"'),
        other => Err(SamlError::EntityRefused {
            name: truncate(other),
        }),
    }
}

/// At most 64 characters of untrusted text for an error message.
fn truncate(text: &str) -> String {
    text.chars().take(64).collect()
}

/// Normalize an attribute value (XML 1.0 section 3.3.3, CDATA type):
/// references are replaced, and each literal tab, line feed or carriage
/// return becomes a space (after line-end normalization).
fn normalize_attribute_value(raw: &str) -> Result<String, SamlError> {
    let raw = normalize_eol(raw);
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw.as_str();
    while let Some(c) = rest.chars().next() {
        match c {
            '&' => {
                let end = rest
                    .find(';')
                    .ok_or_else(|| SamlError::xml("unterminated reference in an attribute"))?;
                out.push(resolve_reference(&rest[1..end])?);
                rest = &rest[end + 1..];
                continue;
            }
            '<' => return Err(SamlError::xml("'<' in an attribute value")),
            '\t' | '\n' => out.push(' '),
            other => out.push(other),
        }
        rest = &rest[c.len_utf8()..];
    }
    Ok(out)
}

/// Split a qualified name into prefix and local part, refusing names that
/// are not `NCName` or `NCName:NCName`.
fn split_qname(name: &str) -> Result<(Option<String>, String), SamlError> {
    let mut parts = name.split(':');
    let first = parts.next().unwrap_or_default();
    match (parts.next(), parts.next()) {
        (None, _) if !first.is_empty() => Ok((None, first.to_string())),
        (Some(local), None) if !first.is_empty() && !local.is_empty() => {
            Ok((Some(first.to_string()), local.to_string()))
        }
        _ => Err(SamlError::xml(format!(
            "{:?} is not a valid qualified name",
            truncate(name)
        ))),
    }
}

/// Whether a namespace name is an absolute URI reference (has a scheme).
fn is_absolute_uri(uri: &str) -> bool {
    match uri.find(':') {
        Some(colon) if colon > 0 => {
            let scheme = &uri[..colon];
            scheme
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        }
        _ => false,
    }
}

fn utf8(bytes: &[u8]) -> Result<&str, SamlError> {
    std::str::from_utf8(bytes).map_err(|_| SamlError::xml("invalid UTF-8"))
}

struct Builder<'l> {
    limits: &'l XmlLimits,
    nodes: Vec<Node>,
    stack: Vec<NodeId>,
    root: Option<NodeId>,
    root_closed: bool,
    prolog: Vec<NodeId>,
    epilog: Vec<NodeId>,
    context: Vec<NamespaceDecl>,
    /// Character data not yet turned into a node, with its start offset.
    pending_text: Option<(String, usize)>,
}

impl Builder<'_> {
    fn push_node(
        &mut self,
        kind: NodeKind,
        span: std::ops::Range<usize>,
    ) -> Result<NodeId, SamlError> {
        if self.nodes.len() >= self.limits.max_nodes {
            return Err(SamlError::limit("XML nodes", self.limits.max_nodes));
        }
        let parent = self.stack.last().copied();
        let id = self.nodes.len();
        self.nodes.push(Node { kind, parent, span });
        match parent {
            Some(parent) => {
                if let Some(Node {
                    kind: NodeKind::Element(element),
                    ..
                }) = self.nodes.get_mut(parent)
                {
                    element.children.push(id);
                }
            }
            None if self.root.is_none() && matches!(self.nodes[id].kind, NodeKind::Element(_)) => {
                self.root = Some(id);
            }
            None if self.root.is_none() => self.prolog.push(id),
            None => self.epilog.push(id),
        }
        Ok(id)
    }

    fn add_text(&mut self, text: &str, start: usize) {
        match &mut self.pending_text {
            Some((buffer, _)) => buffer.push_str(text),
            None => self.pending_text = Some((text.to_string(), start)),
        }
    }

    fn flush_text(&mut self, end: usize) -> Result<(), SamlError> {
        if let Some((text, start)) = self.pending_text.take() {
            if self.stack.is_empty() {
                // Outside the document element only white space can occur
                // (the tokenizer enforces it); it is not part of the
                // information set canonicalization works on.
                return Ok(());
            }
            self.push_node(NodeKind::Text(text), start..end)?;
        }
        Ok(())
    }

    /// The URI bound to `prefix` given the open elements and the element
    /// being built (`own`).
    fn resolve(&self, own: &[NamespaceDecl], prefix: Option<&str>) -> Option<String> {
        if prefix == Some("xml") {
            return Some(XML_NS.to_string());
        }
        let found = own
            .iter()
            .rev()
            .find(|d| d.prefix.as_deref() == prefix)
            .cloned()
            .or_else(|| {
                self.stack
                    .iter()
                    .rev()
                    .find_map(|&id| match &self.nodes[id].kind {
                        NodeKind::Element(element) => element
                            .declarations
                            .iter()
                            .find(|d| d.prefix.as_deref() == prefix)
                            .cloned(),
                        _ => None,
                    })
            })
            .or_else(|| {
                self.context
                    .iter()
                    .rev()
                    .find(|d| d.prefix.as_deref() == prefix)
                    .cloned()
            });
        found.map(|d| d.uri).filter(|uri| !uri.is_empty())
    }

    fn start_element(
        &mut self,
        start: &oxixml_xml::events::BytesStart<'_>,
        span: std::ops::Range<usize>,
    ) -> Result<NodeId, SamlError> {
        if self.root_closed {
            return Err(SamlError::xml("content after the document element"));
        }
        if self.stack.len() >= self.limits.max_depth {
            return Err(SamlError::limit("XML element depth", self.limits.max_depth));
        }
        let name = utf8(start.name().as_ref())?.to_string();
        let (prefix, local) = split_qname(&name)?;
        let mut declarations: Vec<NamespaceDecl> = Vec::new();
        let mut raw_attributes: Vec<(Option<String>, String, String)> = Vec::new();
        for attribute in start.attributes() {
            let attribute = attribute.map_err(|e| SamlError::xml(format!("attribute: {e}")))?;
            let key = utf8(attribute.key.as_ref())?;
            let value = normalize_attribute_value(utf8(&attribute.value)?)?;
            if key == "xmlns" {
                if !value.is_empty() && !is_absolute_uri(&value) {
                    return Err(SamlError::xml("a relative namespace name"));
                }
                if value == XML_NS || value == XMLNS_NS {
                    return Err(SamlError::xml(
                        "a reserved namespace as the default namespace",
                    ));
                }
                declarations.push(NamespaceDecl {
                    prefix: None,
                    uri: value,
                });
            } else if let Some(declared) = key.strip_prefix("xmlns:") {
                let (inner_prefix, _) = split_qname(declared)?;
                if inner_prefix.is_some() {
                    return Err(SamlError::xml("invalid namespace prefix"));
                }
                if declared == "xmlns" {
                    return Err(SamlError::xml("the xmlns prefix cannot be declared"));
                }
                if declared == "xml" {
                    if value != XML_NS {
                        return Err(SamlError::xml("the xml prefix bound to another namespace"));
                    }
                } else if value == XML_NS || value == XMLNS_NS {
                    return Err(SamlError::xml("a reserved namespace bound to a prefix"));
                }
                if value.is_empty() {
                    return Err(SamlError::xml("a namespace prefix cannot be undeclared"));
                }
                if !is_absolute_uri(&value) {
                    return Err(SamlError::xml("a relative namespace name"));
                }
                declarations.push(NamespaceDecl {
                    prefix: Some(declared.to_string()),
                    uri: value,
                });
            } else {
                let (attribute_prefix, attribute_local) = split_qname(key)?;
                if attribute_prefix.as_deref() == Some("xmlns") {
                    return Err(SamlError::xml("invalid namespace declaration"));
                }
                raw_attributes.push((attribute_prefix, attribute_local, value));
            }
        }
        if declarations.len() > self.limits.max_namespace_declarations {
            return Err(SamlError::limit(
                "namespace declarations per element",
                self.limits.max_namespace_declarations,
            ));
        }
        for (i, declaration) in declarations.iter().enumerate() {
            if declarations[..i]
                .iter()
                .any(|other| other.prefix == declaration.prefix)
            {
                return Err(SamlError::xml("a namespace prefix declared twice"));
            }
        }
        if raw_attributes.len() > self.limits.max_attributes {
            return Err(SamlError::limit(
                "attributes per element",
                self.limits.max_attributes,
            ));
        }
        let namespace = match prefix.as_deref() {
            Some(p) => Some(self.resolve(&declarations, Some(p)).ok_or_else(|| {
                SamlError::xml(format!("unbound namespace prefix {:?}", truncate(p)))
            })?),
            None => self.resolve(&declarations, None),
        };
        let mut attributes: Vec<Attribute> = Vec::with_capacity(raw_attributes.len());
        for (attribute_prefix, attribute_local, value) in raw_attributes {
            let attribute_namespace = match attribute_prefix.as_deref() {
                Some(p) => Some(self.resolve(&declarations, Some(p)).ok_or_else(|| {
                    SamlError::xml(format!("unbound namespace prefix {:?}", truncate(p)))
                })?),
                None => None,
            };
            if attributes.iter().any(|existing| {
                existing.local == attribute_local && existing.namespace == attribute_namespace
            }) {
                return Err(SamlError::xml("an attribute appears twice"));
            }
            attributes.push(Attribute {
                prefix: attribute_prefix,
                local: attribute_local,
                namespace: attribute_namespace,
                value,
            });
        }
        let element = Element {
            prefix,
            local,
            namespace,
            declarations,
            attributes,
            children: Vec::new(),
        };
        self.push_node(NodeKind::Element(element), span)
    }
}

/// Parse `text` into a [`Document`]. `context` lists namespace bindings in
/// scope around the document element (empty for a whole document).
pub(crate) fn parse(
    text: &str,
    limits: &XmlLimits,
    context: &[NamespaceDecl],
) -> Result<Document, SamlError> {
    if text.len() > limits.max_bytes {
        return Err(SamlError::limit("XML document bytes", limits.max_bytes));
    }
    let offset = if text.starts_with('\u{FEFF}') { 3 } else { 0 };
    let body = &text[offset..];
    let mut reader = Reader::from_str(body);
    {
        let config = reader.config_mut();
        config.enable_all_checks(true);
        config.expand_empty_elements = false;
        config.trim_text(false);
        config.max_element_depth = limits.max_depth.saturating_add(1);
    }
    let mut builder = Builder {
        limits,
        nodes: Vec::new(),
        stack: Vec::new(),
        root: None,
        root_closed: false,
        prolog: Vec::new(),
        epilog: Vec::new(),
        context: context.to_vec(),
        pending_text: None,
    };
    let position = |reader: &Reader<&[u8]>| -> usize {
        usize::try_from(reader.buffer_position())
            .unwrap_or(usize::MAX)
            .saturating_add(offset)
    };
    loop {
        let start = position(&reader);
        let event = reader
            .read_event()
            .map_err(|e| SamlError::xml(format!("not well-formed: {e}")))?;
        let end = position(&reader);
        match event {
            Event::Decl(decl) => {
                let version = decl
                    .version()
                    .map_err(|e| SamlError::xml(format!("XML declaration: {e}")))?;
                if version.as_ref() != b"1.0" {
                    return Err(SamlError::Unsupported {
                        what: "XML versions other than 1.0".to_string(),
                    });
                }
                if let Some(encoding) = decl.encoding() {
                    let encoding =
                        encoding.map_err(|e| SamlError::xml(format!("XML declaration: {e}")))?;
                    if !encoding.eq_ignore_ascii_case(b"UTF-8") {
                        return Err(SamlError::Unsupported {
                            what: "document encodings other than UTF-8".to_string(),
                        });
                    }
                }
            }
            Event::DocType(_) => return Err(SamlError::DoctypeRefused),
            Event::Start(tag) => {
                builder.flush_text(start)?;
                let id = builder.start_element(&tag, start..end)?;
                builder.stack.push(id);
            }
            Event::Empty(tag) => {
                builder.flush_text(start)?;
                builder.start_element(&tag, start..end)?;
                if builder.stack.is_empty() {
                    builder.root_closed = true;
                }
            }
            Event::End(_) => {
                builder.flush_text(start)?;
                let id = builder
                    .stack
                    .pop()
                    .ok_or_else(|| SamlError::xml("unmatched end tag"))?;
                if let Some(node) = builder.nodes.get_mut(id) {
                    node.span.end = end;
                }
                if builder.stack.is_empty() {
                    builder.root_closed = true;
                }
            }
            Event::Text(data) => {
                let raw = utf8(&data)?;
                if raw.contains('&') {
                    return Err(SamlError::xml("unexpected '&' in character data"));
                }
                builder.add_text(&normalize_eol(raw), start);
            }
            Event::CData(data) => {
                let raw = utf8(&data)?;
                builder.add_text(&normalize_eol(raw), start);
            }
            Event::GeneralRef(reference) => {
                let body = utf8(&reference)?;
                let c = resolve_reference(body)?;
                let mut buffer = [0u8; 4];
                builder.add_text(c.encode_utf8(&mut buffer), start);
            }
            Event::Comment(data) => {
                builder.flush_text(start)?;
                let raw = utf8(&data)?;
                builder.push_node(NodeKind::Comment(normalize_eol(raw)), start..end)?;
            }
            Event::PI(pi) => {
                builder.flush_text(start)?;
                let target = utf8(pi.target())?.to_string();
                if target.eq_ignore_ascii_case("xml") {
                    return Err(SamlError::xml("a processing instruction named xml"));
                }
                if target.contains(':') {
                    return Err(SamlError::xml("a colon in a processing-instruction target"));
                }
                let data = utf8(pi.content())?
                    .trim_start_matches([' ', '\t', '\r', '\n'])
                    .to_string();
                builder.push_node(
                    NodeKind::ProcessingInstruction {
                        target,
                        data: normalize_eol(&data),
                    },
                    start..end,
                )?;
            }
            Event::Eof => {
                builder.flush_text(start)?;
                break;
            }
        }
    }
    if !builder.stack.is_empty() {
        return Err(SamlError::xml("unclosed element"));
    }
    let root = builder
        .root
        .ok_or_else(|| SamlError::xml("no document element"))?;
    Ok(Document {
        nodes: builder.nodes,
        root,
        prolog: builder.prolog,
        epilog: builder.epilog,
        context: builder.context,
    })
}
