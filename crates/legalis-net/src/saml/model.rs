//! What a verified response delivers to the caller. Every value here was
//! read from the canonical octets that the identity provider's signature
//! covers.

use std::collections::BTreeMap;
use std::time::SystemTime;

use crate::saml::{DigestMethod, XmlSignatureAlgorithm};
use crate::x509::Certificate;

/// The subject's `NameID`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameId {
    pub(crate) value: String,
    pub(crate) format: Option<String>,
    pub(crate) name_qualifier: Option<String>,
    pub(crate) sp_name_qualifier: Option<String>,
    pub(crate) sp_provided_id: Option<String>,
}

impl NameId {
    /// The identifier, whole (comments inside it never split it).
    pub fn value(&self) -> &str {
        &self.value
    }

    /// The `Format` URI, if given.
    pub fn format(&self) -> Option<&str> {
        self.format.as_deref()
    }

    /// The `NameQualifier`, if given.
    pub fn name_qualifier(&self) -> Option<&str> {
        self.name_qualifier.as_deref()
    }

    /// The `SPNameQualifier`, if given.
    pub fn sp_name_qualifier(&self) -> Option<&str> {
        self.sp_name_qualifier.as_deref()
    }

    /// The `SPProvidedID`, if given.
    pub fn sp_provided_id(&self) -> Option<&str> {
        self.sp_provided_id.as_deref()
    }
}

/// One `AttributeValue`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AttributeValue {
    /// Character content (whole: comments inside it never split it).
    Text(String),
    /// `xsi:nil="true"`.
    Nil,
    /// Element content, as its exclusive canonical XML.
    Xml(String),
}

impl AttributeValue {
    /// The text of a [`AttributeValue::Text`] value.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }
}

/// One `Attribute` of an attribute statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SamlAttribute {
    pub(crate) name: String,
    pub(crate) name_format: Option<String>,
    pub(crate) friendly_name: Option<String>,
    pub(crate) values: Vec<AttributeValue>,
}

impl SamlAttribute {
    /// The `Name`.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The `NameFormat`, if given.
    pub fn name_format(&self) -> Option<&str> {
        self.name_format.as_deref()
    }

    /// The `FriendlyName`, if given.
    pub fn friendly_name(&self) -> Option<&str> {
        self.friendly_name.as_deref()
    }

    /// The values, in document order.
    pub fn values(&self) -> &[AttributeValue] {
        &self.values
    }

    /// The text values, in document order.
    pub fn text_values(&self) -> impl Iterator<Item = &str> {
        self.values.iter().filter_map(AttributeValue::as_text)
    }
}

/// The authentication statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthnStatement {
    pub(crate) authn_instant: SystemTime,
    pub(crate) session_index: Option<String>,
    pub(crate) session_not_on_or_after: Option<SystemTime>,
    pub(crate) context_class_ref: Option<String>,
}

impl AuthnStatement {
    /// When the user authenticated.
    pub fn authn_instant(&self) -> SystemTime {
        self.authn_instant
    }

    /// The identity provider's session index, if given.
    pub fn session_index(&self) -> Option<&str> {
        self.session_index.as_deref()
    }

    /// When the identity provider's session ends, if given.
    pub fn session_not_on_or_after(&self) -> Option<SystemTime> {
        self.session_not_on_or_after
    }

    /// The `AuthnContextClassRef` URI, if given.
    pub fn context_class_ref(&self) -> Option<&str> {
        self.context_class_ref.as_deref()
    }
}

/// Which element's signature covered the delivered data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SignedElement {
    /// The `Response` (which contains the assertion).
    Response,
    /// The `Assertion`.
    Assertion,
    /// Both carried valid signatures; the data comes from the assertion's.
    Both,
}

/// A response that passed every check: signature, issuer, destination,
/// `InResponseTo`, subject confirmation, conditions, audience and replay.
///
/// Every value comes from signed octets, with two exceptions that are
/// authenticated another way: [`Self::in_response_to`] (when only the
/// assertion is signed, it is equal to the signed subject confirmation's
/// `InResponseTo`, and matched a pending request) and
/// [`Self::relay_state`] (never signed in the HTTP-POST binding; for a
/// solicited response it equals the one stored with the request).
/// [`Self::response_id`] is `None` unless the `Response` was signed.
#[derive(Debug, Clone)]
pub struct VerifiedAssertion {
    pub(crate) response_id: Option<String>,
    pub(crate) in_response_to: Option<String>,
    pub(crate) relay_state: Option<String>,
    pub(crate) issuer: String,
    pub(crate) assertion_id: String,
    pub(crate) issue_instant: SystemTime,
    pub(crate) name_id: NameId,
    pub(crate) not_before: Option<SystemTime>,
    pub(crate) not_on_or_after: Option<SystemTime>,
    pub(crate) audiences: Vec<String>,
    pub(crate) authn: AuthnStatement,
    pub(crate) attributes: Vec<SamlAttribute>,
    pub(crate) signed_element: SignedElement,
    pub(crate) signer: Certificate,
    pub(crate) signature_algorithm: XmlSignatureAlgorithm,
    pub(crate) digest_method: DigestMethod,
    pub(crate) encrypted: bool,
    pub(crate) verified_xml: String,
}

impl VerifiedAssertion {
    /// The `Response`'s `ID`, only when the `Response` signature verified
    /// ([`SignedElement::Response`] or [`SignedElement::Both`]). When only
    /// the assertion is signed the response's `ID` is not covered by any
    /// signature, so it is not delivered (`None`); use
    /// [`Self::assertion_id`] to identify the login.
    pub fn response_id(&self) -> Option<&str> {
        self.response_id.as_deref()
    }

    /// The request this answers; `None` for an unsolicited response.
    ///
    /// Unless the response was processed with
    /// [`ServiceProvider::process_post_response_for`](crate::saml::ServiceProvider::process_post_response_for),
    /// compare it with the request ID kept in the user's session before
    /// accepting the login.
    pub fn in_response_to(&self) -> Option<&str> {
        self.in_response_to.as_deref()
    }

    /// The `RelayState` that came back with the response (equal to the one
    /// sent, for a solicited response).
    pub fn relay_state(&self) -> Option<&str> {
        self.relay_state.as_deref()
    }

    /// The identity provider's entity id.
    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    /// The assertion's `ID`.
    pub fn assertion_id(&self) -> &str {
        &self.assertion_id
    }

    /// The assertion's `IssueInstant`.
    pub fn issue_instant(&self) -> SystemTime {
        self.issue_instant
    }

    /// The subject.
    pub fn name_id(&self) -> &NameId {
        &self.name_id
    }

    /// `Conditions/@NotBefore`, if given.
    pub fn not_before(&self) -> Option<SystemTime> {
        self.not_before
    }

    /// `Conditions/@NotOnOrAfter`, if given.
    pub fn not_on_or_after(&self) -> Option<SystemTime> {
        self.not_on_or_after
    }

    /// Every `Audience` of the audience restrictions (this service
    /// provider is among them).
    pub fn audiences(&self) -> &[String] {
        &self.audiences
    }

    /// The authentication statement.
    pub fn authn_statement(&self) -> &AuthnStatement {
        &self.authn
    }

    /// The attributes, in document order.
    pub fn attributes(&self) -> &[SamlAttribute] {
        &self.attributes
    }

    /// The first attribute named `name`.
    pub fn attribute(&self, name: &str) -> Option<&SamlAttribute> {
        self.attributes
            .iter()
            .find(|attribute| attribute.name == name)
    }

    /// Text values by attribute name, values of attributes that share a
    /// name concatenated in document order.
    pub fn attribute_map(&self) -> BTreeMap<String, Vec<String>> {
        let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for attribute in &self.attributes {
            map.entry(attribute.name.clone())
                .or_default()
                .extend(attribute.text_values().map(str::to_string));
        }
        map
    }

    /// Which signature covered the data.
    pub fn signed_element(&self) -> SignedElement {
        self.signed_element
    }

    /// The configured identity-provider certificate whose key verified the
    /// signature over the data.
    pub fn signer(&self) -> &Certificate {
        &self.signer
    }

    /// The signature method of the signature the data was read under (the
    /// assertion's when it is signed, otherwise the response's).
    pub fn signature_algorithm(&self) -> XmlSignatureAlgorithm {
        self.signature_algorithm
    }

    /// The digest method of that signature's reference.
    pub fn digest_method(&self) -> DigestMethod {
        self.digest_method
    }

    /// Whether the assertion arrived encrypted.
    pub fn was_encrypted(&self) -> bool {
        self.encrypted
    }

    /// The exclusive canonical XML of the assertion as it was verified (for
    /// audit logs).
    pub fn verified_xml(&self) -> &str {
        &self.verified_xml
    }
}
