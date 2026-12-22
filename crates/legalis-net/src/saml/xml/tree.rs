//! The namespace-resolved document tree the parser builds.
//!
//! Nodes live in one arena; every element records the namespace
//! declarations it carries (needed by canonicalization), its resolved name,
//! its attributes with their normalized values, and the byte range of its
//! markup in the source text.

use std::ops::Range;

/// Index of a node in [`Document::nodes`].
pub(crate) type NodeId = usize;

/// A namespace declaration: `xmlns="uri"` (prefix `None`) or
/// `xmlns:p="uri"`. An empty `uri` with prefix `None` is the undeclaration
/// `xmlns=""`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NamespaceDecl {
    pub(crate) prefix: Option<String>,
    pub(crate) uri: String,
}

/// An attribute with its resolved namespace and normalized value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Attribute {
    pub(crate) prefix: Option<String>,
    pub(crate) local: String,
    /// The namespace URI; `None` for an unprefixed attribute.
    pub(crate) namespace: Option<String>,
    pub(crate) value: String,
}

impl Attribute {
    /// The attribute name as written (`p:local` or `local`).
    pub(crate) fn qualified_name(&self) -> String {
        match &self.prefix {
            Some(prefix) => format!("{prefix}:{}", self.local),
            None => self.local.clone(),
        }
    }
}

/// An element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Element {
    pub(crate) prefix: Option<String>,
    pub(crate) local: String,
    /// The namespace URI; `None` when the element is in no namespace.
    pub(crate) namespace: Option<String>,
    pub(crate) declarations: Vec<NamespaceDecl>,
    pub(crate) attributes: Vec<Attribute>,
    pub(crate) children: Vec<NodeId>,
}

impl Element {
    /// Whether the element has namespace `namespace` and local name `local`.
    pub(crate) fn is(&self, namespace: &str, local: &str) -> bool {
        self.local == local && self.namespace.as_deref() == Some(namespace)
    }

    /// The element name as written (`p:local` or `local`).
    pub(crate) fn qualified_name(&self) -> String {
        match &self.prefix {
            Some(prefix) => format!("{prefix}:{}", self.local),
            None => self.local.clone(),
        }
    }

    /// The value of the unqualified attribute `local`.
    pub(crate) fn attribute(&self, local: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|attribute| attribute.namespace.is_none() && attribute.local == local)
            .map(|attribute| attribute.value.as_str())
    }

    /// The value of the attribute `{namespace}local`.
    pub(crate) fn attribute_ns(&self, namespace: &str, local: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|attribute| {
                attribute.namespace.as_deref() == Some(namespace) && attribute.local == local
            })
            .map(|attribute| attribute.value.as_str())
    }
}

/// What a node is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NodeKind {
    Element(Element),
    /// Character data (text, CDATA sections and references merged into one
    /// node per run, line ends normalized).
    Text(String),
    Comment(String),
    ProcessingInstruction {
        target: String,
        data: String,
    },
}

/// A node with its parent and source range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Node {
    pub(crate) kind: NodeKind,
    pub(crate) parent: Option<NodeId>,
    /// Byte range of the node's markup in the parsed text (for an element:
    /// from `<` of the start tag to `>` of the end tag).
    pub(crate) span: Range<usize>,
}

/// A parsed document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Document {
    pub(crate) nodes: Vec<Node>,
    /// The document element.
    pub(crate) root: NodeId,
    /// Comments and processing instructions before the document element.
    pub(crate) prolog: Vec<NodeId>,
    /// Comments and processing instructions after the document element.
    pub(crate) epilog: Vec<NodeId>,
    /// Bindings in scope around the document element that are not declared
    /// inside the document (a fragment parsed in the context of its
    /// parent, such as decrypted content).
    pub(crate) context: Vec<NamespaceDecl>,
}

impl Document {
    /// The element at `id`, if `id` is an element.
    pub(crate) fn element(&self, id: NodeId) -> Option<&Element> {
        match self.nodes.get(id).map(|node| &node.kind) {
            Some(NodeKind::Element(element)) => Some(element),
            _ => None,
        }
    }

    /// The document element.
    pub(crate) fn root_element(&self) -> Option<&Element> {
        self.element(self.root)
    }

    /// The parent of `id`.
    pub(crate) fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.nodes.get(id).and_then(|node| node.parent)
    }

    /// The child elements of `id`, in document order.
    pub(crate) fn child_elements(&self, id: NodeId) -> impl Iterator<Item = (NodeId, &Element)> {
        let children: &[NodeId] = self.element(id).map_or(&[], |e| e.children.as_slice());
        children
            .iter()
            .filter_map(|&child| self.element(child).map(|element| (child, element)))
    }

    /// Every element of the document, in document order.
    pub(crate) fn elements(&self) -> impl Iterator<Item = (NodeId, &Element)> {
        // The arena is filled in document order.
        self.nodes
            .iter()
            .enumerate()
            .filter_map(|(id, node)| match &node.kind {
                NodeKind::Element(element) => Some((id, element)),
                _ => None,
            })
    }

    /// The concatenated character data of the children of `id`, refusing
    /// element children (`None`). Comments and processing instructions are
    /// skipped, never used to split the value.
    pub(crate) fn simple_text(&self, id: NodeId) -> Option<String> {
        let element = self.element(id)?;
        let mut text = String::new();
        for &child in &element.children {
            match self.nodes.get(child).map(|node| &node.kind) {
                Some(NodeKind::Text(data)) => text.push_str(data),
                Some(NodeKind::Comment(_) | NodeKind::ProcessingInstruction { .. }) => {}
                _ => return None,
            }
        }
        Some(text)
    }
    /// The namespace bindings in scope at element `id` (prefix `None` is
    /// the default namespace; an empty URI means "no default namespace"),
    /// innermost declaration winning. The `xml` prefix is implicit and not
    /// listed.
    pub(crate) fn in_scope(&self, id: NodeId) -> Vec<NamespaceDecl> {
        let mut chain = Vec::new();
        let mut current = Some(id);
        while let Some(node) = current {
            chain.push(node);
            current = self.parent(node);
        }
        let mut scope: Vec<NamespaceDecl> = self.context.clone();
        for node in chain.into_iter().rev() {
            if let Some(element) = self.element(node) {
                for declaration in &element.declarations {
                    scope.retain(|existing| existing.prefix != declaration.prefix);
                    scope.push(declaration.clone());
                }
            }
        }
        scope.retain(|binding| binding.prefix.as_deref() != Some("xml"));
        scope
    }
}
