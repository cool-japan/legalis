//! Namespace names and algorithm identifiers used by the SAML module.

/// The `xml` prefix's namespace (Namespaces in XML 1.0, section 3).
pub(crate) const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
/// The `xmlns` prefix's namespace, which no prefix may be bound to.
pub(crate) const XMLNS_NS: &str = "http://www.w3.org/2000/xmlns/";

/// XML Signature.
pub(crate) const DSIG_NS: &str = "http://www.w3.org/2000/09/xmldsig#";
/// XML Encryption 1.0.
pub(crate) const XENC_NS: &str = "http://www.w3.org/2001/04/xmlenc#";
/// XML Encryption 1.1.
pub(crate) const XENC11_NS: &str = "http://www.w3.org/2009/xmlenc11#";
/// Exclusive canonicalization (also the namespace of `InclusiveNamespaces`).
pub(crate) const EXC_C14N_NS: &str = "http://www.w3.org/2001/10/xml-exc-c14n#";

/// SAML 2.0 assertions.
pub(crate) const SAML_NS: &str = "urn:oasis:names:tc:SAML:2.0:assertion";
/// SAML 2.0 protocol.
pub(crate) const SAMLP_NS: &str = "urn:oasis:names:tc:SAML:2.0:protocol";
/// SAML 2.0 metadata.
pub(crate) const MD_NS: &str = "urn:oasis:names:tc:SAML:2.0:metadata";
/// XML Schema instance (`xsi:type`, `xsi:nil`).
pub(crate) const XSI_NS: &str = "http://www.w3.org/2001/XMLSchema-instance";
