//! Exclusive XML Canonicalization 1.0 (W3C Recommendation, 18 July 2002),
//! with and without comments, with an `InclusiveNamespaces PrefixList`,
//! over a whole document or one element subtree (optionally leaving out one
//! descendant: the enveloped-signature transform).
//!
//! The rules implemented:
//!
//! - an element's namespace declarations are output for the prefixes it
//!   *visibly utilizes* (its own prefix, or the default namespace when it
//!   has none, and the prefixes of its attributes) plus those of the
//!   prefix list, when the nearest output ancestor did not already output
//!   the same binding; `xmlns=""` is output only to undo a default
//!   namespace an output ancestor rendered; the `xml` prefix is never
//!   declared;
//! - declarations are sorted by prefix (the default namespace first) and
//!   attributes by namespace URI then local name, attributes without a
//!   namespace first, comparing UTF-8 bytes;
//! - `xml:` attributes of ancestors are not inherited (unlike inclusive
//!   C14N);
//! - empty elements are written as start and end tag; character data and
//!   attribute values are escaped as section 2.3 of Canonical XML 1.0
//!   says;
//! - for a whole document, comments and processing instructions outside
//!   the document element are separated from it by a line feed.

use std::collections::HashMap;

use super::tree::{Document, Element, NamespaceDecl, NodeId, NodeKind};

/// What to canonicalize and how.
#[derive(Debug, Clone, Default)]
pub(crate) struct C14nOptions {
    pub(crate) with_comments: bool,
    /// Prefixes of the `InclusiveNamespaces PrefixList`; `None` stands for
    /// `#default`.
    pub(crate) inclusive: Vec<Option<String>>,
    /// A descendant to leave out with its subtree.
    pub(crate) exclude: Option<NodeId>,
}

fn escape_text(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#xD;"),
            other => out.push(other),
        }
    }
}

fn escape_attribute(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            other => out.push(other),
        }
    }
}

/// Namespace bindings in scope, as one stack of URIs per prefix (`None` =
/// default namespace): an element pushes its bindings on entry and pops
/// them on exit, so canonicalization stays linear in the size of the
/// document however many declarations are in scope.
#[derive(Default)]
struct Bindings {
    by_prefix: HashMap<Option<String>, Vec<String>>,
}

impl Bindings {
    fn get(&self, prefix: &Option<String>) -> Option<&str> {
        self.by_prefix
            .get(prefix)
            .and_then(|stack| stack.last())
            .map(String::as_str)
    }

    fn push(&mut self, prefix: &Option<String>, uri: &str) {
        self.by_prefix
            .entry(prefix.clone())
            .or_default()
            .push(uri.to_string());
    }

    fn pop(&mut self, prefix: &Option<String>) {
        if let Some(stack) = self.by_prefix.get_mut(prefix) {
            stack.pop();
        }
    }
}

struct Canonicalizer<'d> {
    document: &'d Document,
    options: &'d C14nOptions,
    out: String,
    /// The bindings in scope (declared on the element or an ancestor).
    scope: Bindings,
    /// The bindings rendered by output ancestors.
    rendered: Bindings,
}

impl<'d> Canonicalizer<'d> {
    fn new(document: &'d Document, options: &'d C14nOptions, scope: &[NamespaceDecl]) -> Self {
        let mut bindings = Bindings::default();
        for binding in scope {
            bindings.push(&binding.prefix, &binding.uri);
        }
        Self {
            document,
            options,
            out: String::new(),
            scope: bindings,
            rendered: Bindings::default(),
        }
    }

    fn node(&mut self, id: NodeId) {
        if self.options.exclude == Some(id) {
            return;
        }
        let document = self.document;
        let Some(node) = document.nodes.get(id) else {
            return;
        };
        match &node.kind {
            NodeKind::Element(element) => self.element(element),
            NodeKind::Text(text) => escape_text(text, &mut self.out),
            NodeKind::Comment(text) => {
                if self.options.with_comments {
                    self.out.push_str("<!--");
                    self.out.push_str(text);
                    self.out.push_str("-->");
                }
            }
            NodeKind::ProcessingInstruction { target, data } => {
                self.out.push_str("<?");
                self.out.push_str(target);
                if !data.is_empty() {
                    self.out.push(' ');
                    self.out.push_str(data);
                }
                self.out.push_str("?>");
            }
        }
    }

    fn element(&mut self, element: &Element) {
        for declaration in &element.declarations {
            self.scope.push(&declaration.prefix, &declaration.uri);
        }

        // Prefixes to consider: visibly utilized, then the prefix list.
        let mut candidates: Vec<&Option<String>> = vec![&element.prefix];
        for attribute in &element.attributes {
            if attribute.prefix.as_deref().is_some_and(|p| p != "xml") {
                candidates.push(&attribute.prefix);
            }
        }
        candidates.extend(self.options.inclusive.iter());

        let mut output: Vec<(Option<String>, String)> = Vec::new();
        for prefix in candidates {
            if prefix.as_deref() == Some("xml") || output.iter().any(|(p, _)| p == prefix) {
                continue;
            }
            let value = self.scope.get(prefix);
            match prefix {
                None => {
                    let value = value.unwrap_or("");
                    if self.rendered.get(&None).unwrap_or("") != value {
                        output.push((None, value.to_string()));
                    }
                }
                Some(_) => {
                    let Some(value) = value else { continue };
                    if self.rendered.get(prefix) != Some(value) {
                        output.push((prefix.clone(), value.to_string()));
                    }
                }
            }
        }
        output.sort_by(|(a, _), (b, _)| {
            a.as_deref()
                .unwrap_or("")
                .as_bytes()
                .cmp(b.as_deref().unwrap_or("").as_bytes())
        });

        let mut attributes: Vec<_> = element.attributes.iter().collect();
        attributes.sort_by(|a, b| {
            let key_a = (
                a.namespace.as_deref().unwrap_or("").as_bytes(),
                a.local.as_bytes(),
            );
            let key_b = (
                b.namespace.as_deref().unwrap_or("").as_bytes(),
                b.local.as_bytes(),
            );
            key_a.cmp(&key_b)
        });

        let name = element.qualified_name();
        self.out.push('<');
        self.out.push_str(&name);
        for (prefix, uri) in &output {
            match prefix {
                Some(prefix) => {
                    self.out.push_str(" xmlns:");
                    self.out.push_str(prefix);
                }
                None => self.out.push_str(" xmlns"),
            }
            self.out.push_str("=\"");
            escape_attribute(uri, &mut self.out);
            self.out.push('"');
        }
        for attribute in attributes {
            self.out.push(' ');
            self.out.push_str(&attribute.qualified_name());
            self.out.push_str("=\"");
            escape_attribute(&attribute.value, &mut self.out);
            self.out.push('"');
        }
        self.out.push('>');

        for (prefix, uri) in &output {
            self.rendered.push(prefix, uri);
        }
        for &child in &element.children {
            self.node(child);
        }
        for (prefix, _) in &output {
            self.rendered.pop(prefix);
        }
        for declaration in &element.declarations {
            self.scope.pop(&declaration.prefix);
        }
        self.out.push_str("</");
        self.out.push_str(&name);
        self.out.push('>');
    }
}

/// Canonicalize the subtree of element `apex` (its in-scope namespaces
/// come from its ancestors and the document's context).
pub(crate) fn canonicalize_element(
    document: &Document,
    apex: NodeId,
    options: &C14nOptions,
) -> Vec<u8> {
    let scope = match document.parent(apex) {
        Some(parent) => document.in_scope(parent),
        None => {
            let mut scope = document.context.clone();
            scope.retain(|binding| binding.prefix.as_deref() != Some("xml"));
            scope
        }
    };
    let mut canonicalizer = Canonicalizer::new(document, options, &scope);
    canonicalizer.node(apex);
    canonicalizer.out.into_bytes()
}

/// Canonicalize a whole document.
pub(crate) fn canonicalize_document(document: &Document, options: &C14nOptions) -> Vec<u8> {
    let scope: Vec<NamespaceDecl> = document
        .context
        .iter()
        .filter(|binding| binding.prefix.as_deref() != Some("xml"))
        .cloned()
        .collect();
    let mut canonicalizer = Canonicalizer::new(document, options, &scope);
    let visible = |id: &NodeId| match document.nodes.get(*id).map(|n| &n.kind) {
        Some(NodeKind::Comment(_)) => options.with_comments,
        Some(_) => true,
        None => false,
    };
    // Comments and processing instructions carry no namespaces: the scope
    // does not matter for them.
    for id in document.prolog.iter().filter(|id| visible(id)) {
        canonicalizer.node(*id);
        canonicalizer.out.push('\n');
    }
    canonicalizer.node(document.root);
    for id in document.epilog.iter().filter(|id| visible(id)) {
        canonicalizer.out.push('\n');
        canonicalizer.node(*id);
    }
    canonicalizer.out.into_bytes()
}
