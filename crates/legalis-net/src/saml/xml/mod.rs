//! Strict XML parsing and Exclusive XML Canonicalization 1.0, the
//! foundation of the SAML module's signature checks.
//!
//! [`XmlDocument::parse`] accepts UTF-8 XML 1.0 only, refuses every
//! document type declaration (so no entity can be declared, expanded or
//! fetched), resolves namespaces strictly, and bounds the input with
//! [`XmlLimits`]. [`XmlDocument::canonicalize`] and
//! [`XmlDocument::canonicalize_element`] implement Exclusive XML
//! Canonicalization 1.0 with and without comments and with an
//! `InclusiveNamespaces PrefixList`.
//!
//! ```
//! use legalis_net::saml::xml::{ExclusiveC14n, XmlDocument, XmlLimits};
//!
//! let doc = XmlDocument::parse(
//!     r#"<a:root xmlns:a="urn:a" xmlns:unused="urn:u" z="1" b="2"><a:child ID="c1"/></a:root>"#,
//!     &XmlLimits::default(),
//! )?;
//! assert_eq!(
//!     doc.canonicalize(&ExclusiveC14n::new()),
//!     br#"<a:root xmlns:a="urn:a" b="2" z="1"><a:child ID="c1"></a:child></a:root>"#.to_vec()
//! );
//! assert_eq!(
//!     doc.canonicalize_element("c1", &ExclusiveC14n::new())?,
//!     br#"<a:child xmlns:a="urn:a" ID="c1"></a:child>"#.to_vec()
//! );
//! // Document type declarations are refused outright.
//! assert!(XmlDocument::parse("<!DOCTYPE a [<!ENTITY x 'y'>]><a>&x;</a>", &XmlLimits::default()).is_err());
//! # Ok::<(), legalis_net::NetError>(())
//! ```
//!
//! # Security model
//!
//! - No document type declaration is accepted, whatever it contains:
//!   internal entity bombs, external entities and external DTD subsets are
//!   all refused before any of their content is used. References other
//!   than the five predefined entities and character references are
//!   refused.
//! - Every input is bounded by [`XmlLimits`] (bytes, depth, nodes,
//!   attributes and namespace declarations per element) and arbitrary
//!   input never panics.
//! - Canonicalization is checked byte for byte against libxml2 (`xmllint
//!   --exc-c14n` and `xmlsec1`) on a corpus in the crate's tests; it does
//!   not implement inclusive Canonical XML 1.0 / 1.1 or 2.0, which the
//!   SAML module refuses.

pub(crate) mod c14n;
pub(crate) mod names;
pub(crate) mod parse;
pub(crate) mod tree;

use crate::error::NetError;
use crate::saml::error::SamlError;

/// Default [`XmlLimits::max_bytes`]: 1 MiB.
pub const DEFAULT_MAX_XML_BYTES: usize = 1024 * 1024;
/// Default [`XmlLimits::max_depth`].
pub const DEFAULT_MAX_XML_DEPTH: usize = 64;
/// Default [`XmlLimits::max_nodes`].
pub const DEFAULT_MAX_XML_NODES: usize = 20_000;
/// Default [`XmlLimits::max_attributes`].
pub const DEFAULT_MAX_XML_ATTRIBUTES: usize = 64;
/// Default [`XmlLimits::max_namespace_declarations`].
pub const DEFAULT_MAX_XML_NAMESPACE_DECLARATIONS: usize = 32;

/// Bounds applied while parsing XML.
///
/// ```
/// use legalis_net::saml::xml::XmlLimits;
///
/// let limits = XmlLimits::default().max_bytes(64 * 1024).max_depth(32);
/// assert_eq!(limits.bytes(), 64 * 1024);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlLimits {
    pub(crate) max_bytes: usize,
    pub(crate) max_depth: usize,
    pub(crate) max_nodes: usize,
    pub(crate) max_attributes: usize,
    pub(crate) max_namespace_declarations: usize,
}

impl Default for XmlLimits {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_XML_BYTES,
            max_depth: DEFAULT_MAX_XML_DEPTH,
            max_nodes: DEFAULT_MAX_XML_NODES,
            max_attributes: DEFAULT_MAX_XML_ATTRIBUTES,
            max_namespace_declarations: DEFAULT_MAX_XML_NAMESPACE_DECLARATIONS,
        }
    }
}

impl XmlLimits {
    /// Largest accepted document, in bytes.
    #[must_use]
    pub fn max_bytes(mut self, bytes: usize) -> Self {
        self.max_bytes = bytes;
        self
    }

    /// Deepest accepted element nesting (the document element is depth 1).
    #[must_use]
    pub fn max_depth(mut self, depth: usize) -> Self {
        self.max_depth = depth;
        self
    }

    /// Most nodes (elements, text runs, comments, processing
    /// instructions) in one document.
    #[must_use]
    pub fn max_nodes(mut self, nodes: usize) -> Self {
        self.max_nodes = nodes;
        self
    }

    /// Most attributes on one element (namespace declarations not
    /// counted).
    #[must_use]
    pub fn max_attributes(mut self, attributes: usize) -> Self {
        self.max_attributes = attributes;
        self
    }

    /// Most namespace declarations on one element.
    #[must_use]
    pub fn max_namespace_declarations(mut self, declarations: usize) -> Self {
        self.max_namespace_declarations = declarations;
        self
    }

    /// The configured byte limit.
    pub fn bytes(&self) -> usize {
        self.max_bytes
    }

    /// The configured depth limit.
    pub fn depth(&self) -> usize {
        self.max_depth
    }
}

/// Options of Exclusive XML Canonicalization 1.0.
///
/// ```
/// use legalis_net::saml::xml::ExclusiveC14n;
///
/// let options = ExclusiveC14n::new().with_comments().inclusive_prefixes("xs #default");
/// assert!(options.includes_comments());
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExclusiveC14n {
    with_comments: bool,
    inclusive: Vec<Option<String>>,
}

impl ExclusiveC14n {
    /// Without comments and with an empty prefix list
    /// (`http://www.w3.org/2001/10/xml-exc-c14n#`).
    pub fn new() -> Self {
        Self::default()
    }

    /// Keep comments (`http://www.w3.org/2001/10/xml-exc-c14n#WithComments`).
    #[must_use]
    pub fn with_comments(mut self) -> Self {
        self.with_comments = true;
        self
    }

    /// Set the `InclusiveNamespaces PrefixList`: white-space separated
    /// prefixes, `#default` for the default namespace.
    #[must_use]
    pub fn inclusive_prefixes(mut self, list: &str) -> Self {
        self.inclusive = parse_prefix_list(list);
        self
    }

    /// Whether comments are kept.
    pub fn includes_comments(&self) -> bool {
        self.with_comments
    }

    pub(crate) fn options(&self, exclude: Option<tree::NodeId>) -> c14n::C14nOptions {
        c14n::C14nOptions {
            with_comments: self.with_comments,
            inclusive: self.inclusive.clone(),
            exclude,
        }
    }
}

/// Split a `PrefixList` (`None` stands for `#default`).
pub(crate) fn parse_prefix_list(list: &str) -> Vec<Option<String>> {
    let mut prefixes: Vec<Option<String>> = Vec::new();
    for token in list
        .split([' ', '\t', '\r', '\n'])
        .filter(|t| !t.is_empty())
    {
        let prefix = if token == "#default" {
            None
        } else {
            Some(token.to_string())
        };
        if !prefixes.contains(&prefix) {
            prefixes.push(prefix);
        }
    }
    prefixes
}

/// A parsed, namespace-resolved XML document.
#[derive(Debug, Clone)]
pub struct XmlDocument {
    pub(crate) document: tree::Document,
}

impl XmlDocument {
    /// Parse `text` strictly (see the [module documentation](self)).
    ///
    /// # Errors
    ///
    /// [`NetError::Saml`] with [`SamlError::Xml`] for malformed input,
    /// [`SamlError::DoctypeRefused`], [`SamlError::EntityRefused`],
    /// [`SamlError::LimitExceeded`] or [`SamlError::Unsupported`] (XML
    /// 1.1, encodings other than UTF-8).
    pub fn parse(text: &str, limits: &XmlLimits) -> Result<Self, NetError> {
        Ok(Self {
            document: parse::parse(text, limits, &[])?,
        })
    }

    /// The canonical form of the whole document.
    pub fn canonicalize(&self, options: &ExclusiveC14n) -> Vec<u8> {
        c14n::canonicalize_document(&self.document, &options.options(None))
    }

    /// The canonical form of the element whose `ID`, `Id`, `id` or
    /// `xml:id` attribute is `id`.
    ///
    /// # Errors
    ///
    /// [`SamlError::DuplicateId`] if several attributes carry `id`;
    /// [`SamlError::Reference`] if none does.
    pub fn canonicalize_element(
        &self,
        id: &str,
        options: &ExclusiveC14n,
    ) -> Result<Vec<u8>, NetError> {
        let element = find_by_id(&self.document, id)?;
        Ok(c14n::canonicalize_element(
            &self.document,
            element,
            &options.options(None),
        ))
    }
}

/// Whether an attribute is one of the identifier attributes this module
/// recognises: unqualified `ID`, `Id` or `id`, or `xml:id`.
pub(crate) fn is_id_attribute(attribute: &tree::Attribute) -> bool {
    match attribute.namespace.as_deref() {
        None => matches!(attribute.local.as_str(), "ID" | "Id" | "id"),
        Some(names::XML_NS) => attribute.local == "id",
        Some(_) => false,
    }
}

/// Every identifier value of the document must be unique.
pub(crate) fn check_unique_ids(document: &tree::Document) -> Result<(), SamlError> {
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for (_, element) in document.elements() {
        for attribute in element.attributes.iter().filter(|a| is_id_attribute(a)) {
            if !seen.insert(attribute.value.as_str()) {
                return Err(SamlError::DuplicateId {
                    id: attribute.value.chars().take(64).collect(),
                });
            }
        }
    }
    Ok(())
}

/// The one element carrying identifier `id`.
pub(crate) fn find_by_id(document: &tree::Document, id: &str) -> Result<tree::NodeId, SamlError> {
    let mut found = None;
    for (node, element) in document.elements() {
        for attribute in element.attributes.iter().filter(|a| is_id_attribute(a)) {
            if attribute.value == id {
                if found.is_some() {
                    return Err(SamlError::DuplicateId {
                        id: id.chars().take(64).collect(),
                    });
                }
                found = Some(node);
            }
        }
    }
    found.ok_or_else(|| SamlError::Reference {
        reason: "no element carries the referenced identifier".to_string(),
    })
}
