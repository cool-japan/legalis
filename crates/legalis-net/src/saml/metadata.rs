//! Identity-provider metadata (SAML Metadata 2.0): the entity id, the
//! single sign-on and logout endpoints with their bindings, the signing
//! and encryption certificates and the validity of the document.

use std::time::SystemTime;

use crate::NetError;
use crate::http::{HttpClient, Request};
use crate::saml::codec::decode_base64;
use crate::saml::dsig::algorithms::XmlSignaturePolicy;
use crate::saml::dsig::verify::{signature_child, verify_enveloped};
use crate::saml::error::{SamlError, truncate};
use crate::saml::time::parse_datetime;
use crate::saml::xml::names::{DSIG_NS, MD_NS};
use crate::saml::xml::parse::parse;
use crate::saml::xml::tree::{Document, Element, NodeId};
use crate::saml::xml::{XmlLimits, check_unique_ids};
use crate::x509::Certificate;

/// The SAML 2.0 protocol identifier in `protocolSupportEnumeration`.
const SAML2_PROTOCOL: &str = "urn:oasis:names:tc:SAML:2.0:protocol";
/// Most certificates read from one role descriptor.
const MAX_KEY_DESCRIPTORS: usize = 16;
/// Most endpoints of one kind read from one role descriptor.
const MAX_ENDPOINTS: usize = 32;
/// Most entity descriptors searched in an aggregate.
const MAX_ENTITIES: usize = 10_000;
/// Default limit for fetched metadata: 8 MiB (aggregates are large).
pub const DEFAULT_MAX_METADATA_BYTES: u64 = 8 * 1024 * 1024;

/// A SAML binding.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Binding {
    /// HTTP Redirect (`urn:oasis:names:tc:SAML:2.0:bindings:HTTP-Redirect`).
    HttpRedirect,
    /// HTTP POST (`urn:oasis:names:tc:SAML:2.0:bindings:HTTP-POST`).
    HttpPost,
    /// Any other binding, by URI (listed, never used by this module).
    Other(String),
}

impl Binding {
    /// The binding URI.
    pub fn uri(&self) -> &str {
        match self {
            Self::HttpRedirect => "urn:oasis:names:tc:SAML:2.0:bindings:HTTP-Redirect",
            Self::HttpPost => "urn:oasis:names:tc:SAML:2.0:bindings:HTTP-POST",
            Self::Other(uri) => uri,
        }
    }

    /// The binding named by `uri`.
    pub fn from_uri(uri: &str) -> Self {
        match uri {
            "urn:oasis:names:tc:SAML:2.0:bindings:HTTP-Redirect" => Self::HttpRedirect,
            "urn:oasis:names:tc:SAML:2.0:bindings:HTTP-POST" => Self::HttpPost,
            other => Self::Other(other.to_string()),
        }
    }
}

/// An endpoint of a role descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    binding: Binding,
    location: String,
}

impl Endpoint {
    /// An endpoint (`location` must be an `https` URL, or `http` on a
    /// loopback host).
    ///
    /// # Errors
    ///
    /// [`SamlError::Metadata`] for another URL.
    pub fn new(binding: Binding, location: impl Into<String>) -> Result<Self, NetError> {
        let location = location.into();
        check_endpoint_url(&location)?;
        Ok(Self { binding, location })
    }

    /// The binding.
    pub fn binding(&self) -> &Binding {
        &self.binding
    }

    /// The URL.
    pub fn location(&self) -> &str {
        &self.location
    }
}

/// Accept `https` URLs, and `http` only on loopback hosts (development).
pub(crate) fn check_endpoint_url(url: &str) -> Result<(), SamlError> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|_| SamlError::metadata(format!("invalid URL {:?}", truncate(url))))?;
    let loopback = matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    match parsed.scheme() {
        "https" => Ok(()),
        "http" if loopback => Ok(()),
        _ => Err(SamlError::metadata(format!(
            "endpoint {:?} is not an https URL",
            truncate(url)
        ))),
    }
}

/// A configured identity provider: what the service provider trusts.
///
/// Built from metadata ([`IdentityProvider::from_metadata`],
/// [`IdentityProvider::from_signed_metadata`],
/// [`IdentityProvider::fetch_metadata`]) or by hand
/// ([`IdentityProvider::builder`]). Only the signing certificates listed
/// here can ever verify a response.
#[derive(Debug, Clone)]
pub struct IdentityProvider {
    entity_id: String,
    sso: Vec<Endpoint>,
    slo: Vec<Endpoint>,
    signing: Vec<Certificate>,
    encryption: Vec<Certificate>,
    want_authn_requests_signed: bool,
    valid_until: Option<SystemTime>,
}

/// Builds an [`IdentityProvider`] by hand.
#[derive(Debug, Clone)]
pub struct IdentityProviderBuilder {
    inner: IdentityProvider,
}

impl IdentityProviderBuilder {
    /// Add a single sign-on endpoint.
    #[must_use]
    pub fn sso_endpoint(mut self, endpoint: Endpoint) -> Self {
        self.inner.sso.push(endpoint);
        self
    }

    /// Add a signing certificate.
    #[must_use]
    pub fn signing_certificate(mut self, certificate: Certificate) -> Self {
        self.inner.signing.push(certificate);
        self
    }

    /// Add an encryption certificate.
    #[must_use]
    pub fn encryption_certificate(mut self, certificate: Certificate) -> Self {
        self.inner.encryption.push(certificate);
        self
    }

    /// Whether the identity provider wants signed requests.
    #[must_use]
    pub fn want_authn_requests_signed(mut self, want: bool) -> Self {
        self.inner.want_authn_requests_signed = want;
        self
    }

    /// The identity provider.
    ///
    /// # Errors
    ///
    /// [`SamlError::Metadata`] without a signing certificate.
    pub fn build(self) -> Result<IdentityProvider, NetError> {
        if self.inner.signing.is_empty() {
            return Err(SamlError::metadata("no signing certificate").into());
        }
        Ok(self.inner)
    }
}

fn md_children<'d>(
    document: &'d Document,
    id: NodeId,
    local: &'d str,
) -> impl Iterator<Item = (NodeId, &'d Element)> + 'd {
    document
        .child_elements(id)
        .filter(move |(_, element)| element.is(MD_NS, local))
}

fn parse_bool(value: Option<&str>) -> Result<bool, SamlError> {
    match value {
        None | Some("false" | "0") => Ok(false),
        Some("true" | "1") => Ok(true),
        Some(other) => Err(SamlError::metadata(format!(
            "invalid boolean {:?}",
            truncate(other)
        ))),
    }
}

fn earliest(a: Option<SystemTime>, b: Option<SystemTime>) -> Option<SystemTime> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Certificates of the `KeyDescriptor`s of `role` for `use_` (`signing` or
/// `encryption`; a descriptor without `use` counts for both).
fn certificates(
    document: &Document,
    role: NodeId,
    wanted: &str,
) -> Result<Vec<Certificate>, SamlError> {
    let mut out = Vec::new();
    for (descriptor_id, descriptor) in md_children(document, role, "KeyDescriptor") {
        match descriptor.attribute("use") {
            None => {}
            Some(use_) if use_ == wanted => {}
            Some("signing" | "encryption") => continue,
            Some(other) => {
                return Err(SamlError::metadata(format!(
                    "invalid KeyDescriptor use {:?}",
                    truncate(other)
                )));
            }
        }
        for (info_id, _) in document
            .child_elements(descriptor_id)
            .filter(|(_, e)| e.is(DSIG_NS, "KeyInfo"))
        {
            for (data_id, _) in document
                .child_elements(info_id)
                .filter(|(_, e)| e.is(DSIG_NS, "X509Data"))
            {
                for (cert_id, _) in document
                    .child_elements(data_id)
                    .filter(|(_, e)| e.is(DSIG_NS, "X509Certificate"))
                {
                    if out.len() >= MAX_KEY_DESCRIPTORS {
                        return Err(SamlError::limit(
                            "metadata certificates",
                            MAX_KEY_DESCRIPTORS,
                        ));
                    }
                    let text = document
                        .simple_text(cert_id)
                        .ok_or_else(|| SamlError::metadata("X509Certificate with markup"))?;
                    let der = decode_base64(&text, "X509Certificate", 64 * 1024)?;
                    let certificate = Certificate::from_der(&der)
                        .map_err(|e| SamlError::metadata(format!("unusable certificate: {e}")))?;
                    if !out
                        .iter()
                        .any(|c: &Certificate| c.as_der() == certificate.as_der())
                    {
                        out.push(certificate);
                    }
                }
            }
        }
    }
    Ok(out)
}

fn endpoints(document: &Document, role: NodeId, local: &str) -> Result<Vec<Endpoint>, SamlError> {
    let mut out = Vec::new();
    for (_, endpoint) in md_children(document, role, local) {
        if out.len() >= MAX_ENDPOINTS {
            return Err(SamlError::limit(
                format!("{local} endpoints"),
                MAX_ENDPOINTS,
            ));
        }
        let binding = endpoint
            .attribute("Binding")
            .ok_or_else(|| SamlError::metadata(format!("{local} without Binding")))?;
        let location = endpoint
            .attribute("Location")
            .ok_or_else(|| SamlError::metadata(format!("{local} without Location")))?;
        let binding = Binding::from_uri(binding);
        if matches!(binding, Binding::Other(_)) {
            // Listed bindings this module does not speak are skipped
            // without validating their location.
            if let Ok(url) = reqwest::Url::parse(location) {
                out.push(Endpoint {
                    binding,
                    location: url.to_string(),
                });
            }
            continue;
        }
        check_endpoint_url(location)?;
        out.push(Endpoint {
            binding,
            location: location.to_string(),
        });
    }
    Ok(out)
}

/// The entity descriptor for `entity_id` (or the only one) and the
/// earliest `validUntil` on the way to it.
fn find_entity(
    document: &Document,
    entity_id: Option<&str>,
) -> Result<(NodeId, Option<SystemTime>), SamlError> {
    let root = document.root;
    let root_element = document
        .element(root)
        .ok_or_else(|| SamlError::metadata("no document element"))?;
    let valid_until = |element: &Element| -> Result<Option<SystemTime>, SamlError> {
        element
            .attribute("validUntil")
            .map(parse_datetime)
            .transpose()
    };
    if root_element.is(MD_NS, "EntityDescriptor") {
        if let Some(wanted) = entity_id
            && root_element.attribute("entityID") != Some(wanted)
        {
            return Err(SamlError::metadata("the metadata describes another entity"));
        }
        return Ok((root, valid_until(root_element)?));
    }
    if !root_element.is(MD_NS, "EntitiesDescriptor") {
        return Err(SamlError::metadata(
            "the document element is not EntityDescriptor or EntitiesDescriptor",
        ));
    }
    let wanted = entity_id.ok_or_else(|| {
        SamlError::metadata("an EntitiesDescriptor needs the entity id to select")
    })?;
    // Depth-first over nested EntitiesDescriptor elements.
    let mut stack = vec![(root, valid_until(root_element)?)];
    let mut visited = 0usize;
    let mut found = None;
    while let Some((node, until)) = stack.pop() {
        for (child, element) in document.child_elements(node) {
            visited += 1;
            if visited > MAX_ENTITIES {
                return Err(SamlError::limit("entities in an aggregate", MAX_ENTITIES));
            }
            if element.is(MD_NS, "EntitiesDescriptor") {
                stack.push((child, earliest(until, valid_until(element)?)));
            } else if element.is(MD_NS, "EntityDescriptor")
                && element.attribute("entityID") == Some(wanted)
            {
                if found.is_some() {
                    return Err(SamlError::metadata("the entity is described twice"));
                }
                found = Some((child, earliest(until, valid_until(element)?)));
            }
        }
    }
    found.ok_or_else(|| SamlError::metadata("the entity is not in the aggregate"))
}

impl IdentityProvider {
    /// Describe an identity provider by hand.
    pub fn builder(entity_id: impl Into<String>) -> IdentityProviderBuilder {
        IdentityProviderBuilder {
            inner: Self {
                entity_id: entity_id.into(),
                sso: Vec::new(),
                slo: Vec::new(),
                signing: Vec::new(),
                encryption: Vec::new(),
                want_authn_requests_signed: false,
                valid_until: None,
            },
        }
    }

    /// An identity provider nobody trusts (no certificates), replaced by
    /// the configured one before a service provider is built.
    pub(crate) fn placeholder() -> Self {
        Self::builder("").inner
    }

    fn from_document(document: &Document, entity_id: Option<&str>) -> Result<Self, SamlError> {
        let (entity, valid_until) = find_entity(document, entity_id)?;
        let element = document
            .element(entity)
            .ok_or_else(|| SamlError::metadata("no entity"))?;
        let entity_id = element
            .attribute("entityID")
            .filter(|id| !id.is_empty())
            .ok_or_else(|| SamlError::metadata("EntityDescriptor without entityID"))?
            .to_string();
        let mut roles = md_children(document, entity, "IDPSSODescriptor").filter(|(_, role)| {
            role.attribute("protocolSupportEnumeration")
                .is_some_and(|list| list.split_ascii_whitespace().any(|p| p == SAML2_PROTOCOL))
        });
        let (role_id, role) = roles
            .next()
            .ok_or_else(|| SamlError::metadata("no SAML 2.0 IDPSSODescriptor"))?;
        if roles.next().is_some() {
            return Err(SamlError::metadata(
                "several SAML 2.0 IDPSSODescriptor elements",
            ));
        }
        let role_until = role
            .attribute("validUntil")
            .map(parse_datetime)
            .transpose()?;
        let signing = certificates(document, role_id, "signing")?;
        if signing.is_empty() {
            return Err(SamlError::metadata("no signing certificate"));
        }
        Ok(Self {
            entity_id,
            sso: endpoints(document, role_id, "SingleSignOnService")?,
            slo: endpoints(document, role_id, "SingleLogoutService")?,
            signing,
            encryption: certificates(document, role_id, "encryption")?,
            want_authn_requests_signed: parse_bool(role.attribute("WantAuthnRequestsSigned"))?,
            valid_until: earliest(valid_until, role_until),
        })
    }

    /// Read unsigned metadata: an `EntityDescriptor`, or an
    /// `EntitiesDescriptor` from which `entity_id` is selected. Use this
    /// only for metadata obtained over an authenticated channel (a file
    /// the operator installed, an HTTPS download from the identity
    /// provider itself); prefer [`IdentityProvider::from_signed_metadata`].
    ///
    /// # Errors
    ///
    /// [`SamlError::Metadata`] and XML errors.
    pub fn from_metadata(xml: &str, entity_id: Option<&str>) -> Result<Self, NetError> {
        let limits = XmlLimits::default()
            .max_bytes(DEFAULT_MAX_METADATA_BYTES as usize)
            .max_nodes(2_000_000);
        let document = parse(xml, &limits, &[])?;
        check_unique_ids(&document)?;
        Ok(Self::from_document(&document, entity_id)?)
    }

    /// Read metadata whose document element carries an enveloped signature
    /// by one of `trusted` (a federation operator's or the identity
    /// provider's metadata signing certificate). The entity is read from
    /// the signed octets only.
    ///
    /// # Errors
    ///
    /// [`SamlError::SignatureMissing`], the signature errors, and as
    /// [`IdentityProvider::from_metadata`].
    pub fn from_signed_metadata(
        xml: &str,
        entity_id: Option<&str>,
        trusted: &[Certificate],
        policy: &XmlSignaturePolicy,
    ) -> Result<Self, NetError> {
        let limits = XmlLimits::default()
            .max_bytes(DEFAULT_MAX_METADATA_BYTES as usize)
            .max_nodes(2_000_000);
        let document = parse(xml, &limits, &[])?;
        check_unique_ids(&document)?;
        let signature = signature_child(&document, document.root)?.ok_or_else(|| {
            SamlError::SignatureMissing {
                element: "metadata".to_string(),
            }
        })?;
        let verified = verify_enveloped(
            &document,
            document.root,
            signature,
            trusted,
            policy,
            &limits,
        )?;
        Ok(Self::from_document(&verified.document, entity_id)?)
    }

    /// Fetch metadata over HTTPS with `http` (bounded by
    /// [`DEFAULT_MAX_METADATA_BYTES`], redirects never followed as the
    /// client is configured) and read it: signed by one of `trusted` when
    /// that is not empty, otherwise unsigned (the TLS server identity is
    /// then the only authentication).
    ///
    /// # Errors
    ///
    /// HTTP errors, and as [`IdentityProvider::from_signed_metadata`].
    pub async fn fetch_metadata(
        http: &HttpClient,
        url: &str,
        entity_id: Option<&str>,
        trusted: &[Certificate],
        policy: &XmlSignaturePolicy,
    ) -> Result<Self, NetError> {
        if !url.starts_with("https://") {
            check_endpoint_url(url)?;
        }
        let response = http
            .send(Request::get(url)?.max_response_bytes(DEFAULT_MAX_METADATA_BYTES))
            .await?;
        let text = std::str::from_utf8(response.body())
            .map_err(|_| SamlError::metadata("metadata is not UTF-8"))?;
        if trusted.is_empty() {
            Self::from_metadata(text, entity_id)
        } else {
            Self::from_signed_metadata(text, entity_id, trusted, policy)
        }
    }

    /// The entity id.
    pub fn entity_id(&self) -> &str {
        &self.entity_id
    }

    /// Single sign-on endpoints.
    pub fn sso_endpoints(&self) -> &[Endpoint] {
        &self.sso
    }

    /// The single sign-on endpoint for `binding`, if listed.
    pub fn sso_endpoint(&self, binding: &Binding) -> Option<&Endpoint> {
        self.sso
            .iter()
            .find(|endpoint| &endpoint.binding == binding)
    }

    /// Single logout endpoints (listed; this module does not implement
    /// single logout).
    pub fn slo_endpoints(&self) -> &[Endpoint] {
        &self.slo
    }

    /// The certificates whose keys may sign responses.
    pub fn signing_certificates(&self) -> &[Certificate] {
        &self.signing
    }

    /// The identity provider's encryption certificates.
    pub fn encryption_certificates(&self) -> &[Certificate] {
        &self.encryption
    }

    /// Whether the identity provider wants signed requests.
    pub fn wants_authn_requests_signed(&self) -> bool {
        self.want_authn_requests_signed
    }

    /// The earliest `validUntil` of the metadata, if any.
    pub fn valid_until(&self) -> Option<SystemTime> {
        self.valid_until
    }

    /// Refuse metadata past its `validUntil`.
    pub(crate) fn check_valid_at(&self, now: SystemTime) -> Result<(), SamlError> {
        match self.valid_until {
            Some(until) if now >= until => Err(SamlError::metadata("the metadata has expired")),
            _ => Ok(()),
        }
    }
}
