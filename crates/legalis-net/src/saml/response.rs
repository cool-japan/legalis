//! Processing of a `Response` received by the HTTP-POST binding.
//!
//! 1. The message is parsed strictly; identifiers must be unique; the
//!    document holds exactly one `Assertion` or `EncryptedAssertion`, as a
//!    child of the `Response`, and signatures only as children of the
//!    `Response` and of that assertion.
//! 2. Every signature present is verified with the identity provider's
//!    configured certificates; the [`SignatureRequirement`] decides which
//!    must be present.
//! 3. The response's own fields are read from the response's signed octets
//!    when it is signed (otherwise from the message: status, destination,
//!    `IssueInstant` and `InResponseTo`, which only restrict; the
//!    response's `ID` is then not delivered), the assertion's from the
//!    assertion's signed octets, or from the signed response's octets
//!    when only the response is signed. Nothing is read from the received
//!    tree after verification.
//! 4. Issuer, status, destination, age (of the response and of the signed
//!    assertion), subject confirmation (bearer,
//!    recipient, validity, `InResponseTo`), conditions (validity, audience),
//!    authentication statement and session expiry are checked; then the
//!    pending request is consumed and the assertion recorded against
//!    replay.

use std::time::{Duration, SystemTime};

use crate::NetError;
use crate::saml::binding::check_relay_state;
use crate::saml::codec::decode_base64;
use crate::saml::dsig::verify::{Verified, signature_child, verify_enveloped};
use crate::saml::encryption::decrypt_assertion;
use crate::saml::error::{SamlError, truncate};
use crate::saml::model::{
    AttributeValue, AuthnStatement, NameId, SamlAttribute, SignedElement, VerifiedAssertion,
};
use crate::saml::sp::{ServiceProvider, SignatureRequirement};
use crate::saml::store::SamlStateStore;
use crate::saml::time::parse_datetime;
use crate::saml::xml::c14n::{C14nOptions, canonicalize_element};
use crate::saml::xml::check_unique_ids;
use crate::saml::xml::names::{DSIG_NS, SAML_NS, SAMLP_NS, XSI_NS};
use crate::saml::xml::parse::parse;
use crate::saml::xml::tree::{Document, Element, NodeId};
use crate::x509::Certificate;

const SUCCESS: &str = "urn:oasis:names:tc:SAML:2.0:status:Success";
const BEARER: &str = "urn:oasis:names:tc:SAML:2.0:cm:bearer";
const ENTITY_FORMAT: &str = "urn:oasis:names:tc:SAML:2.0:nameid-format:entity";
/// Most attributes delivered.
const MAX_ATTRIBUTES: usize = 1024;
/// Most values of one attribute.
const MAX_VALUES: usize = 1024;
/// Most subject confirmations examined.
const MAX_CONFIRMATIONS: usize = 16;

fn children<'d>(
    document: &'d Document,
    id: NodeId,
    namespace: &'d str,
    local: &'d str,
) -> impl Iterator<Item = (NodeId, &'d Element)> + 'd {
    document
        .child_elements(id)
        .filter(move |(_, element)| element.is(namespace, local))
}

fn at_most_one<'d>(
    mut iter: impl Iterator<Item = (NodeId, &'d Element)>,
    what: &str,
) -> Result<Option<(NodeId, &'d Element)>, SamlError> {
    let first = iter.next();
    if first.is_some() && iter.next().is_some() {
        return Err(SamlError::structure(format!("{what} given twice")));
    }
    Ok(first)
}

fn text_of(document: &Document, id: NodeId, what: &str) -> Result<String, SamlError> {
    document
        .simple_text(id)
        .ok_or_else(|| SamlError::structure(format!("{what} contains markup")))
}

fn time_attribute(element: &Element, name: &str) -> Result<Option<SystemTime>, SamlError> {
    element.attribute(name).map(parse_datetime).transpose()
}

fn required<'e>(element: &'e Element, name: &str) -> Result<&'e str, SamlError> {
    element
        .attribute(name)
        .ok_or_else(|| SamlError::structure(format!("{} without {name}", element.local)))
}

/// Check an `Issuer` element: the value is the identity provider's entity
/// id and the format, if any, is the entity format.
fn check_issuer(document: &Document, issuer: NodeId, expected: &str) -> Result<(), SamlError> {
    let element = document
        .element(issuer)
        .ok_or_else(|| SamlError::structure("Issuer"))?;
    if let Some(format) = element.attribute("Format")
        && format != ENTITY_FORMAT
    {
        return Err(SamlError::IssuerMismatch {
            expected: expected.to_string(),
            found: truncate(format),
        });
    }
    let value = text_of(document, issuer, "Issuer")?;
    if value.trim() != expected {
        return Err(SamlError::IssuerMismatch {
            expected: expected.to_string(),
            found: truncate(&value),
        });
    }
    Ok(())
}

/// Locate the single assertion (or encrypted assertion) of the message and
/// check where signatures are.
fn locate_assertion(document: &Document) -> Result<(NodeId, bool), SamlError> {
    let root = document.root;
    let mut found: Vec<(NodeId, bool)> = Vec::new();
    for (id, element) in document.elements() {
        if element.is(SAML_NS, "Assertion") {
            found.push((id, false));
        } else if element.is(SAML_NS, "EncryptedAssertion") {
            found.push((id, true));
        }
    }
    let (assertion, encrypted) = match found.as_slice() {
        [single] => *single,
        [] => return Err(SamlError::structure("the response contains no assertion")),
        _ => {
            return Err(SamlError::structure(format!(
                "the message contains {} assertions",
                found.len()
            )));
        }
    };
    if document.parent(assertion) != Some(root) {
        return Err(SamlError::structure(
            "the assertion is not a child of the Response",
        ));
    }
    for (id, element) in document.elements() {
        if element.is(DSIG_NS, "Signature") {
            let parent = document.parent(id);
            if parent != Some(root) && (encrypted || parent != Some(assertion)) {
                return Err(SamlError::structure(
                    "a signature outside the Response and Assertion",
                ));
            }
        }
    }
    Ok((assertion, encrypted))
}

/// Structural checks of a decrypted assertion document.
fn check_decrypted(document: &Document) -> Result<(), SamlError> {
    check_unique_ids(document)?;
    let root = document.root;
    for (id, element) in document.elements() {
        if id != root
            && (element.is(SAML_NS, "Assertion") || element.is(SAML_NS, "EncryptedAssertion"))
        {
            return Err(SamlError::structure("an assertion inside the assertion"));
        }
        if element.is(DSIG_NS, "Signature") && document.parent(id) != Some(root) {
            return Err(SamlError::structure("a signature outside the Assertion"));
        }
    }
    Ok(())
}

/// The response's own fields.
struct Envelope {
    id: String,
    in_response_to: Option<String>,
}

/// The assertion's fields, read from signed octets.
struct AssertionData {
    id: String,
    issue_instant: SystemTime,
    name_id: NameId,
    confirmations: Vec<Confirmation>,
    not_before: Option<SystemTime>,
    not_on_or_after: Option<SystemTime>,
    audience_restrictions: Vec<Vec<String>>,
    authn: AuthnStatement,
    attributes: Vec<SamlAttribute>,
}

struct Confirmation {
    bearer: bool,
    recipient: Option<String>,
    not_before: Option<SystemTime>,
    not_on_or_after: Option<SystemTime>,
    in_response_to: Option<String>,
}

fn parse_name_id(document: &Document, subject: NodeId) -> Result<NameId, SamlError> {
    if children(document, subject, SAML_NS, "EncryptedID")
        .next()
        .is_some()
        || children(document, subject, SAML_NS, "BaseID")
            .next()
            .is_some()
    {
        return Err(SamlError::unsupported("EncryptedID and BaseID subjects"));
    }
    let (id, element) = at_most_one(children(document, subject, SAML_NS, "NameID"), "NameID")?
        .ok_or_else(|| SamlError::structure("the subject has no NameID"))?;
    let value = text_of(document, id, "NameID")?;
    if value.is_empty() {
        return Err(SamlError::structure("an empty NameID"));
    }
    Ok(NameId {
        value,
        format: element.attribute("Format").map(str::to_string),
        name_qualifier: element.attribute("NameQualifier").map(str::to_string),
        sp_name_qualifier: element.attribute("SPNameQualifier").map(str::to_string),
        sp_provided_id: element.attribute("SPProvidedID").map(str::to_string),
    })
}

fn parse_confirmations(
    document: &Document,
    subject: NodeId,
) -> Result<Vec<Confirmation>, SamlError> {
    let mut out = Vec::new();
    for (id, element) in children(document, subject, SAML_NS, "SubjectConfirmation") {
        if out.len() >= MAX_CONFIRMATIONS {
            return Err(SamlError::limit("subject confirmations", MAX_CONFIRMATIONS));
        }
        let bearer = required(element, "Method")? == BEARER;
        let data = at_most_one(
            children(document, id, SAML_NS, "SubjectConfirmationData"),
            "SubjectConfirmationData",
        )?;
        let confirmation = match data {
            Some((_, data)) => Confirmation {
                bearer,
                recipient: data.attribute("Recipient").map(str::to_string),
                not_before: time_attribute(data, "NotBefore")?,
                not_on_or_after: time_attribute(data, "NotOnOrAfter")?,
                in_response_to: data.attribute("InResponseTo").map(str::to_string),
            },
            None => Confirmation {
                bearer,
                recipient: None,
                not_before: None,
                not_on_or_after: None,
                in_response_to: None,
            },
        };
        out.push(confirmation);
    }
    Ok(out)
}

fn parse_attribute_value(document: &Document, id: NodeId, element: &Element) -> AttributeValue {
    if element
        .attribute_ns(XSI_NS, "nil")
        .is_some_and(|v| v == "true" || v == "1")
    {
        return AttributeValue::Nil;
    }
    match document.simple_text(id) {
        Some(text) => AttributeValue::Text(text),
        None => AttributeValue::Xml(
            String::from_utf8_lossy(&canonicalize_element(document, id, &C14nOptions::default()))
                .into_owned(),
        ),
    }
}

fn parse_assertion(
    document: &Document,
    assertion: NodeId,
    idp: &str,
) -> Result<AssertionData, SamlError> {
    let element = document
        .element(assertion)
        .filter(|e| e.is(SAML_NS, "Assertion"))
        .ok_or_else(|| SamlError::structure("not an Assertion"))?;
    if required(element, "Version")? != "2.0" {
        return Err(SamlError::structure("assertion Version is not 2.0"));
    }
    let id = required(element, "ID")?.to_string();
    let issue_instant = parse_datetime(required(element, "IssueInstant")?)?;
    let (issuer, _) = at_most_one(children(document, assertion, SAML_NS, "Issuer"), "Issuer")?
        .ok_or_else(|| SamlError::IssuerMismatch {
            expected: idp.to_string(),
            found: String::new(),
        })?;
    check_issuer(document, issuer, idp)?;
    let (subject, _) = at_most_one(children(document, assertion, SAML_NS, "Subject"), "Subject")?
        .ok_or_else(|| SamlError::structure("the assertion has no Subject"))?;
    let name_id = parse_name_id(document, subject)?;
    let confirmations = parse_confirmations(document, subject)?;

    let mut not_before = None;
    let mut not_on_or_after = None;
    let mut audience_restrictions = Vec::new();
    if let Some((conditions, conditions_element)) = at_most_one(
        children(document, assertion, SAML_NS, "Conditions"),
        "Conditions",
    )? {
        not_before = time_attribute(conditions_element, "NotBefore")?;
        not_on_or_after = time_attribute(conditions_element, "NotOnOrAfter")?;
        for (condition, condition_element) in document.child_elements(conditions) {
            if condition_element.is(SAML_NS, "AudienceRestriction") {
                let mut audiences = Vec::new();
                for (audience, _) in children(document, condition, SAML_NS, "Audience") {
                    audiences.push(text_of(document, audience, "Audience")?.trim().to_string());
                }
                audience_restrictions.push(audiences);
            } else if condition_element.is(SAML_NS, "OneTimeUse")
                || condition_element.is(SAML_NS, "ProxyRestriction")
            {
                // Every assertion is consumed once (replay store); proxying
                // is not done by this module.
            } else {
                return Err(SamlError::structure(format!(
                    "unknown condition {}",
                    truncate(&condition_element.local)
                )));
            }
        }
    }

    let mut statements = children(document, assertion, SAML_NS, "AuthnStatement");
    let (statement, statement_element) = statements
        .next()
        .ok_or_else(|| SamlError::structure("the assertion has no AuthnStatement"))?;
    if statements.next().is_some() {
        return Err(SamlError::unsupported("several AuthnStatement elements"));
    }
    let context_class_ref = match at_most_one(
        children(document, statement, SAML_NS, "AuthnContext"),
        "AuthnContext",
    )? {
        Some((context, _)) => at_most_one(
            children(document, context, SAML_NS, "AuthnContextClassRef"),
            "AuthnContextClassRef",
        )?
        .map(|(class, _)| {
            text_of(document, class, "AuthnContextClassRef").map(|t| t.trim().to_string())
        })
        .transpose()?,
        None => None,
    };
    let authn = AuthnStatement {
        authn_instant: parse_datetime(required(statement_element, "AuthnInstant")?)?,
        session_index: statement_element
            .attribute("SessionIndex")
            .map(str::to_string),
        session_not_on_or_after: time_attribute(statement_element, "SessionNotOnOrAfter")?,
        context_class_ref,
    };

    let mut attributes = Vec::new();
    for (statement, _) in children(document, assertion, SAML_NS, "AttributeStatement") {
        if children(document, statement, SAML_NS, "EncryptedAttribute")
            .next()
            .is_some()
        {
            return Err(SamlError::unsupported("EncryptedAttribute"));
        }
        for (attribute, attribute_element) in children(document, statement, SAML_NS, "Attribute") {
            if attributes.len() >= MAX_ATTRIBUTES {
                return Err(SamlError::limit("attributes", MAX_ATTRIBUTES));
            }
            let mut values = Vec::new();
            for (value, value_element) in children(document, attribute, SAML_NS, "AttributeValue") {
                if values.len() >= MAX_VALUES {
                    return Err(SamlError::limit("attribute values", MAX_VALUES));
                }
                values.push(parse_attribute_value(document, value, value_element));
            }
            attributes.push(SamlAttribute {
                name: required(attribute_element, "Name")?.to_string(),
                name_format: attribute_element
                    .attribute("NameFormat")
                    .map(str::to_string),
                friendly_name: attribute_element
                    .attribute("FriendlyName")
                    .map(str::to_string),
                values,
            });
        }
    }

    Ok(AssertionData {
        id,
        issue_instant,
        name_id,
        confirmations,
        not_before,
        not_on_or_after,
        audience_restrictions,
        authn,
        attributes,
    })
}

impl ServiceProvider {
    /// Process a `SAMLResponse` received by the HTTP-POST binding at the
    /// clock's current time. See [`ServiceProvider::process_post_response_at`].
    ///
    /// This does **not** bind the response to the browser that posts it:
    /// for a login started by [`ServiceProvider::authn_request`], use
    /// [`ServiceProvider::process_post_response_for`] (or compare
    /// [`VerifiedAssertion::in_response_to`] with the request ID kept in
    /// the user's session yourself).
    ///
    /// # Errors
    ///
    /// As [`ServiceProvider::process_post_response_at`].
    pub fn process_post_response(
        &self,
        store: &dyn SamlStateStore,
        saml_response: &str,
        relay_state: Option<&str>,
    ) -> Result<VerifiedAssertion, NetError> {
        self.process_post_response_at(store, saml_response, relay_state, self.clock.wall_time())
    }

    /// Process a `SAMLResponse` for the login that **this browser session**
    /// started, at the clock's current time: as
    /// [`ServiceProvider::process_post_response_at`], and in addition the
    /// response's `InResponseTo` must equal `expected_request_id` (compared
    /// in constant time) before any state is consumed. Unsolicited
    /// responses are refused here whatever
    /// [`ServiceProviderBuilder::allow_unsolicited`](crate::saml::ServiceProviderBuilder::allow_unsolicited)
    /// says.
    ///
    /// `InResponseTo` and `RelayState` both travel through the browser, and
    /// the pending requests of the [`SamlStateStore`] are shared by every
    /// user, so without this binding an attacker can start a login, sign
    /// in as himself at the identity provider and make a victim's browser
    /// post that response: the victim would be logged in as the attacker
    /// (login CSRF, session fixation). Keep [`AuthnRequest::id`] in the
    /// user's own session (for example in an `HttpOnly`, `SameSite`,
    /// `Secure` cookie or a server-side session) when the login starts,
    /// and pass it here.
    ///
    /// ```
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() -> Result<(), legalis_net::NetError> {
    /// use legalis_net::saml::{AuthnRequestOptions, InMemorySamlStore, ServiceProvider};
    /// use legalis_net::test_util::saml::{MockIdentityProvider, ResponseSpec};
    ///
    /// let idp = MockIdentityProvider::rsa()?;
    /// let sp = ServiceProvider::builder("https://sp.example/", "https://sp.example/acs")
    ///     .identity_provider(idp.identity_provider()?)
    ///     .build()?;
    /// let store = InMemorySamlStore::default();
    /// let request = sp.authn_request(&store, &AuthnRequestOptions::new()).await?;
    /// // Store `request.id()` in the user's session, then redirect.
    /// let session_request_id = request.id().to_string();
    /// let (saml_response, relay_state) = idp.respond_to_redirect(
    ///     request.redirect_url().unwrap_or_default(),
    ///     &ResponseSpec::new("alice@example.org"),
    /// )?;
    /// let login = sp.process_post_response_for(
    ///     &store,
    ///     &saml_response,
    ///     relay_state.as_deref(),
    ///     &session_request_id,
    /// )?;
    /// assert_eq!(login.name_id().value(), "alice@example.org");
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// [`SamlError::InResponseTo`] when the response answers another
    /// request or none; otherwise as
    /// [`ServiceProvider::process_post_response_at`].
    ///
    /// [`AuthnRequest::id`]: crate::saml::AuthnRequest::id
    pub fn process_post_response_for(
        &self,
        store: &dyn SamlStateStore,
        saml_response: &str,
        relay_state: Option<&str>,
        expected_request_id: &str,
    ) -> Result<VerifiedAssertion, NetError> {
        self.process_post_response_for_at(
            store,
            saml_response,
            relay_state,
            expected_request_id,
            self.clock.wall_time(),
        )
    }

    /// [`ServiceProvider::process_post_response_for`] at time `now`.
    ///
    /// # Errors
    ///
    /// As [`ServiceProvider::process_post_response_for`].
    pub fn process_post_response_for_at(
        &self,
        store: &dyn SamlStateStore,
        saml_response: &str,
        relay_state: Option<&str>,
        expected_request_id: &str,
        now: SystemTime,
    ) -> Result<VerifiedAssertion, NetError> {
        self.process(
            store,
            saml_response,
            relay_state,
            Some(expected_request_id),
            now,
        )
    }

    /// Process a `SAMLResponse` form value (base64) and its `RelayState`
    /// at time `now`: verify, check, consume the pending request and record
    /// the assertion against replay.
    ///
    /// The response is not bound to the browser session that posts it;
    /// see [`ServiceProvider::process_post_response_for`].
    ///
    /// # Errors
    ///
    /// [`NetError::Saml`] with the [`SamlError`] naming the failed check;
    /// [`NetError::NotConfigured`] for an encrypted assertion without a
    /// decryption key; the store's errors.
    pub fn process_post_response_at(
        &self,
        store: &dyn SamlStateStore,
        saml_response: &str,
        relay_state: Option<&str>,
        now: SystemTime,
    ) -> Result<VerifiedAssertion, NetError> {
        self.process(store, saml_response, relay_state, None, now)
    }

    fn process(
        &self,
        store: &dyn SamlStateStore,
        saml_response: &str,
        relay_state: Option<&str>,
        expected_request_id: Option<&str>,
        now: SystemTime,
    ) -> Result<VerifiedAssertion, NetError> {
        self.idp.check_valid_at(now)?;
        if let Some(relay_state) = relay_state {
            check_relay_state(relay_state)?;
        }
        let bytes = decode_base64(
            saml_response,
            "SAMLResponse",
            self.limits.max_bytes.saturating_mul(2),
        )?;
        let xml = String::from_utf8(bytes).map_err(|_| SamlError::xml("invalid UTF-8"))?;
        let document = parse(&xml, &self.limits, &[])?;
        check_unique_ids(&document)?;
        let root = document.root;
        if !document
            .element(root)
            .is_some_and(|e| e.is(SAMLP_NS, "Response"))
        {
            return Err(SamlError::structure("the message is not a Response").into());
        }
        let (assertion_node, encrypted) = locate_assertion(&document)?;
        if self.require_encryption && !encrypted {
            return Err(SamlError::structure("the assertion is not encrypted").into());
        }

        let signing = self.idp.signing_certificates();
        let response_signature = signature_child(&document, root)?;
        let verified_response = response_signature
            .map(|signature| {
                verify_enveloped(
                    &document,
                    root,
                    signature,
                    signing,
                    &self.policy,
                    &self.limits,
                )
            })
            .transpose()?;

        // The response's fields: from the signed octets when signed.
        let (envelope_document, envelope_root) = match &verified_response {
            Some(verified) => (&verified.document, verified.document.root),
            None => (&document, root),
        };
        let envelope = self.check_envelope(
            envelope_document,
            envelope_root,
            verified_response.is_some(),
            now,
        )?;

        // The assertion: decrypted (from the signed response when signed),
        // or as found; then its own signature.
        let decrypted;
        let (assertion_document, assertion_root): (&Document, NodeId) = if encrypted {
            let key = self
                .decryption
                .as_ref()
                .ok_or_else(|| NetError::not_configured("SAML decryption key"))?;
            let encrypted_node = match &verified_response {
                Some(verified) => children(
                    &verified.document,
                    verified.document.root,
                    SAML_NS,
                    "EncryptedAssertion",
                )
                .next()
                .map(|(id, _)| id)
                .ok_or_else(|| SamlError::structure("EncryptedAssertion lost on re-parse"))?,
                None => assertion_node,
            };
            decrypted = decrypt_assertion(
                envelope_document,
                encrypted_node,
                key.as_ref(),
                &self.limits,
            )?;
            check_decrypted(&decrypted)?;
            (&decrypted, decrypted.root)
        } else {
            match &verified_response {
                Some(verified) => {
                    let node = children(
                        &verified.document,
                        verified.document.root,
                        SAML_NS,
                        "Assertion",
                    )
                    .next()
                    .map(|(id, _)| id)
                    .ok_or_else(|| SamlError::structure("Assertion lost on re-parse"))?;
                    (&verified.document, node)
                }
                None => (&document, assertion_node),
            }
        };
        let assertion_signature = if encrypted {
            signature_child(assertion_document, assertion_root)?
        } else {
            // Verify the assertion's signature in the received document,
            // where its namespace context is complete.
            signature_child(&document, assertion_node)?
        };
        let verified_assertion: Option<Verified> = match assertion_signature {
            Some(signature) if encrypted => Some(verify_enveloped(
                assertion_document,
                assertion_root,
                signature,
                signing,
                &self.policy,
                &self.limits,
            )?),
            Some(signature) => Some(verify_enveloped(
                &document,
                assertion_node,
                signature,
                signing,
                &self.policy,
                &self.limits,
            )?),
            None => None,
        };

        let signed_element = match (&verified_response, &verified_assertion, self.requirement) {
            (None, _, SignatureRequirement::Response | SignatureRequirement::Both) => {
                return Err(SamlError::SignatureMissing {
                    element: "Response".to_string(),
                }
                .into());
            }
            (_, None, SignatureRequirement::Assertion | SignatureRequirement::Both) => {
                return Err(SamlError::SignatureMissing {
                    element: "Assertion".to_string(),
                }
                .into());
            }
            (None, None, _) => {
                return Err(SamlError::SignatureMissing {
                    element: "Response or Assertion".to_string(),
                }
                .into());
            }
            (Some(_), Some(_), _) => SignedElement::Both,
            (Some(_), None, _) => SignedElement::Response,
            (None, Some(_), _) => SignedElement::Assertion,
        };

        // The data source: the assertion's signed octets when it is
        // signed, otherwise the signed response's octets (or the decrypted
        // content of the signed response).
        let source: &Verified = verified_assertion
            .as_ref()
            .or(verified_response.as_ref())
            .ok_or(SamlError::SignatureInvalid)?;
        let (data_document, data_root, verified_xml) = match &verified_assertion {
            Some(verified) => (
                &verified.document,
                verified.document.root,
                String::from_utf8_lossy(&verified.canonical).into_owned(),
            ),
            None => {
                let canonical = canonicalize_element(
                    assertion_document,
                    assertion_root,
                    &C14nOptions::default(),
                );
                (
                    assertion_document,
                    assertion_root,
                    String::from_utf8_lossy(&canonical).into_owned(),
                )
            }
        };
        for verified in verified_response.iter().chain(verified_assertion.iter()) {
            self.check_certificate(signing.get(verified.signer), now)?;
        }
        let signer = signing
            .get(source.signer)
            .cloned()
            .ok_or(SamlError::SignatureInvalid)?;
        let signature_algorithm = source.algorithm;
        let digest_method = source.digest;

        let data = parse_assertion(data_document, data_root, self.idp.entity_id())?;
        let confirmation_until =
            self.check_assertion(&data, envelope.in_response_to.as_deref(), now)?;

        // The session binding, before anything is consumed.
        if let Some(expected) = expected_request_id {
            let answers = envelope.in_response_to.as_deref().is_some_and(|actual| {
                crate::saml::codec::constant_time_eq(actual.as_bytes(), expected.as_bytes())
            });
            if !answers {
                return Err(SamlError::InResponseTo {
                    reason: "the response does not answer the request this session started"
                        .to_string(),
                }
                .into());
            }
        }

        // Consume the request, then record the assertion.
        let relay_state = relay_state.map(str::to_string);
        if let Some(request_id) = &envelope.in_response_to {
            let pending =
                store
                    .take_request(request_id, now)?
                    .ok_or_else(|| SamlError::InResponseTo {
                        reason:
                            "no pending request with this ID (unknown, expired or already answered)"
                                .to_string(),
                    })?;
            if pending.identity_provider() != self.idp.entity_id() {
                return Err(SamlError::InResponseTo {
                    reason: "the request was sent to another identity provider".to_string(),
                }
                .into());
            }
            if pending.relay_state() != relay_state.as_deref() {
                return Err(SamlError::RelayStateMismatch.into());
            }
        }
        let keep_until = [Some(confirmation_until), data.not_on_or_after]
            .into_iter()
            .flatten()
            .max()
            .unwrap_or(confirmation_until);
        let keep_until = after(keep_until, self.clock_skew);
        if !store.record_assertion(self.idp.entity_id(), &data.id, keep_until, now)? {
            return Err(SamlError::Replayed {
                assertion_id: truncate(&data.id),
            }
            .into());
        }

        let audiences = data.audience_restrictions.into_iter().flatten().collect();
        Ok(VerifiedAssertion {
            // The response's ID is delivered only when its signature
            // covered it.
            response_id: verified_response.is_some().then_some(envelope.id),
            in_response_to: envelope.in_response_to,
            relay_state,
            issuer: self.idp.entity_id().to_string(),
            assertion_id: data.id,
            issue_instant: data.issue_instant,
            name_id: data.name_id,
            not_before: data.not_before,
            not_on_or_after: data.not_on_or_after,
            audiences,
            authn: data.authn,
            attributes: data.attributes,
            signed_element,
            signer,
            signature_algorithm,
            digest_method,
            encrypted,
            verified_xml,
        })
    }

    fn check_certificate(
        &self,
        certificate: Option<&Certificate>,
        now: SystemTime,
    ) -> Result<(), NetError> {
        let (Some(validation), Some(certificate)) = (&self.certificate_validation, certificate)
        else {
            return Ok(());
        };
        validation
            .validator
            .validate_offline(certificate, &[], now, &validation.policy)
            .map(|_| ())
            .map_err(|error| {
                SamlError::Certificate {
                    reason: error.to_string(),
                }
                .into()
            })
    }

    fn check_envelope(
        &self,
        document: &Document,
        root: NodeId,
        signed: bool,
        now: SystemTime,
    ) -> Result<Envelope, SamlError> {
        let element = document
            .element(root)
            .filter(|e| e.is(SAMLP_NS, "Response"))
            .ok_or_else(|| SamlError::structure("not a Response"))?;
        if required(element, "Version")? != "2.0" {
            return Err(SamlError::structure("response Version is not 2.0"));
        }
        let id = required(element, "ID")?.to_string();
        let issue_instant = parse_datetime(required(element, "IssueInstant")?)?;
        if issue_instant > after(now, self.clock_skew) {
            return Err(SamlError::NotYetValid {
                what: "the response (IssueInstant)".to_string(),
            });
        }
        if now
            > after(
                issue_instant,
                self.max_response_age.saturating_add(self.clock_skew),
            )
        {
            return Err(SamlError::Expired {
                what: "the response (IssueInstant)".to_string(),
            });
        }
        match element.attribute("Destination") {
            Some(destination) if destination != self.acs_url => {
                return Err(SamlError::DestinationMismatch);
            }
            None if signed => return Err(SamlError::DestinationMismatch),
            _ => {}
        }
        if let Some((issuer, _)) =
            at_most_one(children(document, root, SAML_NS, "Issuer"), "Issuer")?
        {
            check_issuer(document, issuer, self.idp.entity_id())?;
        }
        let (status, _) = at_most_one(children(document, root, SAMLP_NS, "Status"), "Status")?
            .ok_or_else(|| SamlError::structure("the response has no Status"))?;
        let (code, code_element) = at_most_one(
            children(document, status, SAMLP_NS, "StatusCode"),
            "StatusCode",
        )?
        .ok_or_else(|| SamlError::structure("the response has no StatusCode"))?;
        let value = required(code_element, "Value")?;
        if value != SUCCESS {
            let second_level = children(document, code, SAMLP_NS, "StatusCode")
                .next()
                .and_then(|(_, e)| e.attribute("Value"))
                .map(truncate);
            let message = children(document, status, SAMLP_NS, "StatusMessage")
                .next()
                .and_then(|(id, _)| document.simple_text(id))
                .map(|m| truncate(&m));
            return Err(SamlError::Status {
                code: truncate(value),
                second_level,
                message,
            });
        }
        let in_response_to = element.attribute("InResponseTo").map(str::to_string);
        if in_response_to.is_none() && !self.allow_unsolicited {
            return Err(SamlError::InResponseTo {
                reason: "unsolicited responses are not allowed".to_string(),
            });
        }
        Ok(Envelope { id, in_response_to })
    }

    /// Conditions, audience, subject confirmation and session checks.
    /// Returns the `NotOnOrAfter` of the confirmation that matched.
    fn check_assertion(
        &self,
        data: &AssertionData,
        in_response_to: Option<&str>,
        now: SystemTime,
    ) -> Result<SystemTime, SamlError> {
        let skew = self.clock_skew;
        if data.issue_instant > after(now, skew) {
            return Err(SamlError::NotYetValid {
                what: "the assertion (IssueInstant)".to_string(),
            });
        }
        // The age limit applies to the signed assertion: the response's
        // IssueInstant is unsigned when only the assertion is signed.
        if now
            > after(
                data.issue_instant,
                self.max_response_age.saturating_add(skew),
            )
        {
            return Err(SamlError::Expired {
                what: "the assertion (IssueInstant)".to_string(),
            });
        }
        if let Some(not_before) = data.not_before
            && after(now, skew) < not_before
        {
            return Err(SamlError::NotYetValid {
                what: "the assertion conditions".to_string(),
            });
        }
        if let Some(not_on_or_after) = data.not_on_or_after
            && now >= after(not_on_or_after, skew)
        {
            return Err(SamlError::Expired {
                what: "the assertion conditions".to_string(),
            });
        }
        if data.audience_restrictions.is_empty()
            || data
                .audience_restrictions
                .iter()
                .any(|audiences| !audiences.iter().any(|a| a == &self.entity_id))
        {
            return Err(SamlError::AudienceMismatch);
        }
        if let Some(until) = data.authn.session_not_on_or_after
            && now >= after(until, skew)
        {
            return Err(SamlError::Expired {
                what: "the identity provider session (SessionNotOnOrAfter)".to_string(),
            });
        }
        if data.authn.authn_instant > after(now, skew) {
            return Err(SamlError::NotYetValid {
                what: "the authentication (AuthnInstant)".to_string(),
            });
        }

        let mut reason = "no bearer subject confirmation".to_string();
        for confirmation in data.confirmations.iter().filter(|c| c.bearer) {
            let result = (|| {
                if confirmation.recipient.as_deref() != Some(self.acs_url.as_str()) {
                    return Err("the recipient is not this assertion consumer service");
                }
                let until = confirmation
                    .not_on_or_after
                    .ok_or("the confirmation has no NotOnOrAfter")?;
                if now >= after(until, skew) {
                    return Err("the confirmation has expired");
                }
                if let Some(not_before) = confirmation.not_before
                    && after(now, skew) < not_before
                {
                    return Err("the confirmation is not yet valid");
                }
                if confirmation.in_response_to.as_deref() != in_response_to {
                    return Err("the confirmation's InResponseTo does not match the response's");
                }
                Ok(until)
            })();
            match result {
                Ok(until) => return Ok(until),
                Err(why) => reason = why.to_string(),
            }
        }
        Err(SamlError::SubjectConfirmation { reason })
    }
}

/// The time a duration after `start` (`start` itself if that is not
/// representable, which no parsed date-time reaches).
pub(crate) fn after(start: SystemTime, duration: Duration) -> SystemTime {
    start.checked_add(duration).unwrap_or(start)
}

#[cfg(all(test, feature = "test-util"))]
mod tests {
    use super::*;
    use crate::saml::XmlSignaturePolicy;
    use crate::saml::xml::XmlLimits;
    use crate::test_util::saml::{Attack, MockIdentityProvider, ResponseSpec, SignWhat};

    const ATTACKER: &str = "attacker@evil.example";

    /// The structural rules refuse every wrapping arrangement before the
    /// signature is looked at. This test bypasses them: it runs the
    /// verifier on every signed assertion of each wrapped document and
    /// reads the subject the way `process_post_response_at` does, from
    /// `Verified::document`. The attacker's subject, present in the
    /// received tree, never comes out of a verified signature.
    #[test]
    fn data_comes_from_the_signed_octets_not_the_received_tree() -> Result<(), NetError> {
        let idp = MockIdentityProvider::rsa()?;
        let certificates = [idp.certificate().clone()];
        let limits = XmlLimits::default();
        let mut verified_count = 0;
        for n in 1..=8 {
            let xml = idp.response_xml(
                &ResponseSpec::new("user@example.org")
                    .sign(SignWhat::Assertion)
                    .attack(Attack::Xsw(n)),
            )?;
            let document = parse(&xml, &limits, &[])?;
            let mut subjects = Vec::new();
            for (id, element) in document.elements() {
                if !element.is(SAML_NS, "Assertion") {
                    continue;
                }
                if let Ok(data) = parse_assertion(&document, id, idp.entity_id()) {
                    subjects.push(data.name_id.value);
                }
                let Ok(Some(signature)) = signature_child(&document, id) else {
                    continue;
                };
                if let Ok(verified) = verify_enveloped(
                    &document,
                    id,
                    signature,
                    &certificates,
                    &XmlSignaturePolicy::default(),
                    &limits,
                ) {
                    verified_count += 1;
                    let data = parse_assertion(
                        &verified.document,
                        verified.document.root,
                        idp.entity_id(),
                    )?;
                    assert_eq!(data.name_id.value, "user@example.org", "XSW{n}");
                    let canonical = String::from_utf8_lossy(&verified.canonical);
                    assert!(!canonical.contains(ATTACKER), "XSW{n}");
                }
            }
            assert!(
                subjects.iter().any(|s| s == ATTACKER),
                "XSW{n}: the received tree has no attacker subject"
            );
        }
        // Several arrangements keep the genuine signed assertion intact
        // somewhere in the document.
        assert!(verified_count >= 4, "{verified_count}");
        Ok(())
    }
}
