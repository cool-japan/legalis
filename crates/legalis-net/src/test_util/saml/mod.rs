//! A mock SAML 2.0 identity provider (features `test-util` and `saml`).
//!
//! [`MockIdentityProvider`] issues real signed responses (RSA PKCS #1 v1.5,
//! RSASSA-PSS, ECDSA P-256 / P-384) from a run-time test PKI, answers
//! authentication requests sent by the HTTP-Redirect or HTTP-POST binding,
//! encrypts assertions on request, and produces each classic attack on
//! XML Signature ([`Attack`]) so that tests can show they are refused.
//!
//! ```
//! use std::time::SystemTime;
//! use legalis_net::saml::{InMemorySamlStore, ServiceProvider};
//! use legalis_net::test_util::saml::{Attack, MockIdentityProvider, ResponseSpec};
//!
//! let idp = MockIdentityProvider::ecdsa_p256()?;
//! let sp = ServiceProvider::builder(ResponseSpec::DEFAULT_SP, ResponseSpec::DEFAULT_ACS)
//!     .identity_provider(idp.identity_provider()?)
//!     .allow_unsolicited(true)
//!     .build()?;
//! let store = InMemorySamlStore::default();
//! let good = idp.response(&ResponseSpec::new("bob"))?;
//! assert!(sp.process_post_response(&store, &good, None).is_ok());
//! let wrapped = idp.response(&ResponseSpec::new("bob").attack(Attack::Xsw(3)))?;
//! assert!(sp.process_post_response(&store, &wrapped, None).is_err());
//! # Ok::<(), legalis_net::NetError>(())
//! ```

mod attacks;

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use crate::NetError;
use crate::saml::test_support::{
    RedirectMessage, Template, XmlSignatureAlgorithm, decode_base64, decode_redirect,
    encode_base64, encrypt_assertion, escape_attribute, escape_text, format_datetime,
    sign_template, signature_child, verify_enveloped,
};
use crate::saml::xml::{XmlDocument, XmlLimits};
use crate::saml::{Binding, Endpoint, IdentityProvider, PostForm};
use crate::test_util::x509::{KeyKind, TestCa, TestEndEntity};
use crate::x509::{Certificate, Purpose, SoftwareSigner};

pub use attacks::Attack;

const SAML_NS: &str = "urn:oasis:names:tc:SAML:2.0:assertion";
const SAMLP_NS: &str = "urn:oasis:names:tc:SAML:2.0:protocol";
const MD_NS: &str = "urn:oasis:names:tc:SAML:2.0:metadata";
const DSIG_NS: &str = "http://www.w3.org/2000/09/xmldsig#";

/// Which elements the identity provider signs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SignWhat {
    /// The assertion only (the default).
    Assertion,
    /// The response only.
    Response,
    /// Both.
    Both,
    /// Nothing.
    Nothing,
}

/// What the next response says. Every field has a valid default for the
/// service provider [`ResponseSpec::DEFAULT_SP`] at
/// [`ResponseSpec::DEFAULT_ACS`].
#[derive(Debug, Clone)]
pub struct ResponseSpec {
    pub(crate) name_id: String,
    pub(crate) name_id_format: String,
    pub(crate) attributes: Vec<(String, Vec<String>)>,
    pub(crate) sp_entity_id: String,
    pub(crate) acs_url: String,
    pub(crate) destination: Option<String>,
    pub(crate) recipient: Option<String>,
    pub(crate) audience: Option<String>,
    pub(crate) in_response_to: Option<String>,
    pub(crate) issued_at: Option<SystemTime>,
    pub(crate) validity: Duration,
    pub(crate) not_before_offset: Option<Duration>,
    pub(crate) issuer: Option<String>,
    pub(crate) status: Option<String>,
    pub(crate) sign: SignWhat,
    pub(crate) encrypt_for: Option<Certificate>,
    pub(crate) attack: Option<Attack>,
    pub(crate) assertion_id: Option<String>,
    pub(crate) session_not_on_or_after: Option<SystemTime>,
}

impl ResponseSpec {
    /// The default service-provider entity id.
    pub const DEFAULT_SP: &'static str = "https://sp.example/";
    /// The default assertion consumer service URL.
    pub const DEFAULT_ACS: &'static str = "https://sp.example/acs";

    /// A response for `name_id` with attributes `mail` and `groups`,
    /// valid for five minutes, unsolicited, assertion signed.
    pub fn new(name_id: impl Into<String>) -> Self {
        Self {
            name_id: name_id.into(),
            name_id_format: "urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress".to_string(),
            attributes: vec![
                ("mail".to_string(), vec!["user@example.org".to_string()]),
                (
                    "groups".to_string(),
                    vec!["staff".to_string(), "judges".to_string()],
                ),
            ],
            sp_entity_id: Self::DEFAULT_SP.to_string(),
            acs_url: Self::DEFAULT_ACS.to_string(),
            destination: None,
            recipient: None,
            audience: None,
            in_response_to: None,
            issued_at: None,
            validity: Duration::from_secs(300),
            not_before_offset: None,
            issuer: None,
            status: None,
            sign: SignWhat::Assertion,
            encrypt_for: None,
            attack: None,
            assertion_id: None,
            session_not_on_or_after: None,
        }
    }

    /// Replace the attributes.
    #[must_use]
    pub fn attributes(mut self, attributes: &[(&str, &[&str])]) -> Self {
        self.attributes = attributes
            .iter()
            .map(|(name, values)| {
                (
                    (*name).to_string(),
                    values.iter().map(|v| (*v).to_string()).collect(),
                )
            })
            .collect();
        self
    }

    /// The service provider (entity id and assertion consumer service).
    #[must_use]
    pub fn service_provider(mut self, entity_id: &str, acs_url: &str) -> Self {
        self.sp_entity_id = entity_id.to_string();
        self.acs_url = acs_url.to_string();
        self
    }

    /// Override the response's `Destination`.
    #[must_use]
    pub fn destination(mut self, destination: &str) -> Self {
        self.destination = Some(destination.to_string());
        self
    }

    /// Override the bearer confirmation's `Recipient`.
    #[must_use]
    pub fn recipient(mut self, recipient: &str) -> Self {
        self.recipient = Some(recipient.to_string());
        self
    }

    /// Override the `Audience`.
    #[must_use]
    pub fn audience(mut self, audience: &str) -> Self {
        self.audience = Some(audience.to_string());
        self
    }

    /// Answer the request `id`.
    #[must_use]
    pub fn in_response_to(mut self, id: &str) -> Self {
        self.in_response_to = Some(id.to_string());
        self
    }

    /// Issue at `time` (default: now).
    #[must_use]
    pub fn issued_at(mut self, time: SystemTime) -> Self {
        self.issued_at = Some(time);
        self
    }

    /// Validity of the conditions and the confirmation (default 5 min).
    #[must_use]
    pub fn validity(mut self, validity: Duration) -> Self {
        self.validity = validity;
        self
    }

    /// Start the conditions `offset` after the issue instant (a response
    /// that is not yet valid).
    #[must_use]
    pub fn not_before_in(mut self, offset: Duration) -> Self {
        self.not_before_offset = Some(offset);
        self
    }

    /// Override the assertion's issuer.
    #[must_use]
    pub fn issuer(mut self, issuer: &str) -> Self {
        self.issuer = Some(issuer.to_string());
        self
    }

    /// A non-success top-level status code.
    #[must_use]
    pub fn status(mut self, code: &str) -> Self {
        self.status = Some(code.to_string());
        self
    }

    /// Which elements to sign.
    #[must_use]
    pub fn sign(mut self, sign: SignWhat) -> Self {
        self.sign = sign;
        self
    }

    /// Encrypt the assertion for the holder of `certificate`.
    #[must_use]
    pub fn encrypt_for(mut self, certificate: Certificate) -> Self {
        self.encrypt_for = Some(certificate);
        self
    }

    /// Produce `attack` instead of an honest response.
    #[must_use]
    pub fn attack(mut self, attack: Attack) -> Self {
        self.attack = Some(attack);
        self
    }

    /// Use this assertion `ID` (default: fresh).
    #[must_use]
    pub fn assertion_id(mut self, id: &str) -> Self {
        self.assertion_id = Some(id.to_string());
        self
    }

    /// Set `SessionNotOnOrAfter`.
    #[must_use]
    pub fn session_not_on_or_after(mut self, time: SystemTime) -> Self {
        self.session_not_on_or_after = Some(time);
        self
    }
}

/// An authentication request the mock received.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReceivedRequest {
    /// The request's `ID`.
    pub id: String,
    /// The service provider's entity id (`Issuer`).
    pub issuer: String,
    /// `AssertionConsumerServiceURL`.
    pub acs_url: String,
    /// The `RelayState`.
    pub relay_state: Option<String>,
    /// The request XML.
    pub xml: String,
    /// The signature method (`SigAlg` for the redirect binding, the
    /// enveloped signature's method for POST) and whether the signature
    /// verified with the certificate given to
    /// [`MockIdentityProvider::receive_redirect`] /
    /// [`MockIdentityProvider::receive_post`].
    pub signature: Option<(String, bool)>,
}

/// A mock identity provider. See the [module documentation](self).
#[derive(Debug)]
pub struct MockIdentityProvider {
    entity_id: String,
    sso_url: String,
    ca: TestCa,
    leaf: TestEndEntity,
    signer: SoftwareSigner,
    algorithm: XmlSignatureAlgorithm,
    counter: std::sync::atomic::AtomicU64,
}

fn signer_algorithm(signer: &SoftwareSigner) -> Result<XmlSignatureAlgorithm, NetError> {
    use crate::x509::RawSigner as _;
    XmlSignatureAlgorithm::from_x509(signer.signature_algorithm())
        .ok_or_else(|| NetError::not_configured("an XML Signature method for this test key"))
}

impl MockIdentityProvider {
    /// The default entity id.
    pub const ENTITY_ID: &'static str = "https://idp.example/";
    /// The default single sign-on URL (both bindings).
    pub const SSO_URL: &'static str = "https://idp.example/sso";

    /// An identity provider signing with `kind` (RSA PKCS #1 v1.5 with
    /// [`KeyKind::Rsa2048Pkcs1`], RSASSA-PSS with [`KeyKind::Rsa2048`],
    /// ECDSA with [`KeyKind::EcdsaP256`] / [`KeyKind::EcdsaP384`]). Its
    /// certificate is issued by a test CA ([`MockIdentityProvider::ca`]).
    ///
    /// # Errors
    ///
    /// Key generation failures; [`NetError::NotConfigured`] for a key kind
    /// XML Signature has no method for.
    pub fn new(kind: KeyKind) -> Result<Self, NetError> {
        let ca = TestCa::new(kind)?;
        let leaf = ca.issue_end_entity("CN=Mock SAML IdP", kind, Purpose::any())?;
        let signer = leaf.signer()?;
        let algorithm = signer_algorithm(&signer)?;
        Ok(Self {
            entity_id: Self::ENTITY_ID.to_string(),
            sso_url: Self::SSO_URL.to_string(),
            ca,
            leaf,
            signer,
            algorithm,
            counter: std::sync::atomic::AtomicU64::new(1),
        })
    }

    /// RSA-2048 with PKCS #1 v1.5 SHA-256 (`rsa-sha256`), the most common
    /// identity-provider configuration.
    ///
    /// # Errors
    ///
    /// As [`MockIdentityProvider::new`].
    pub fn rsa() -> Result<Self, NetError> {
        Self::new(KeyKind::Rsa2048Pkcs1)
    }

    /// RSA-2048 with RSASSA-PSS SHA-256 (`sha256-rsa-MGF1`).
    ///
    /// # Errors
    ///
    /// As [`MockIdentityProvider::new`].
    pub fn rsa_pss() -> Result<Self, NetError> {
        Self::new(KeyKind::Rsa2048)
    }

    /// ECDSA P-256 with SHA-256.
    ///
    /// # Errors
    ///
    /// As [`MockIdentityProvider::new`].
    pub fn ecdsa_p256() -> Result<Self, NetError> {
        Self::new(KeyKind::EcdsaP256)
    }

    /// ECDSA P-384 with SHA-384.
    ///
    /// # Errors
    ///
    /// As [`MockIdentityProvider::new`].
    pub fn ecdsa_p384() -> Result<Self, NetError> {
        Self::new(KeyKind::EcdsaP384)
    }

    /// The entity id.
    pub fn entity_id(&self) -> &str {
        &self.entity_id
    }

    /// The signing certificate.
    pub fn certificate(&self) -> &Certificate {
        self.leaf.certificate()
    }

    /// The test CA that issued the signing certificate.
    pub fn ca(&self) -> &TestCa {
        &self.ca
    }

    /// The signing key's PKCS #8 PEM (for xmlsec1 interoperability tests).
    pub fn private_key_pem(&self) -> zeroize::Zeroizing<String> {
        self.leaf.key().pkcs8_pem()
    }

    /// The XML Signature method used.
    pub fn algorithm(&self) -> XmlSignatureAlgorithm {
        self.algorithm
    }

    /// Identity-provider metadata (an `EntityDescriptor`).
    pub fn metadata_xml(&self) -> String {
        format!(
            "<md:EntityDescriptor xmlns:md=\"{MD_NS}\" xmlns:ds=\"{DSIG_NS}\" entityID=\"{}\" ID=\"_md1\">\
             <md:IDPSSODescriptor WantAuthnRequestsSigned=\"false\" protocolSupportEnumeration=\"{SAMLP_NS}\">\
             <md:KeyDescriptor use=\"signing\"><ds:KeyInfo><ds:X509Data><ds:X509Certificate>{}\
             </ds:X509Certificate></ds:X509Data></ds:KeyInfo></md:KeyDescriptor>\
             <md:NameIDFormat>urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress</md:NameIDFormat>\
             <md:SingleSignOnService Binding=\"{}\" Location=\"{}\"/>\
             <md:SingleSignOnService Binding=\"{}\" Location=\"{}\"/>\
             </md:IDPSSODescriptor></md:EntityDescriptor>",
            escape_attribute(&self.entity_id),
            encode_base64(self.certificate().as_der()),
            Binding::HttpRedirect.uri(),
            escape_attribute(&self.sso_url),
            Binding::HttpPost.uri(),
            escape_attribute(&self.sso_url),
        )
    }

    /// The identity provider as a service provider configures it.
    ///
    /// # Errors
    ///
    /// Never in practice (the metadata is well-formed).
    pub fn identity_provider(&self) -> Result<IdentityProvider, NetError> {
        IdentityProvider::builder(&self.entity_id)
            .sso_endpoint(Endpoint::new(Binding::HttpRedirect, &self.sso_url)?)
            .sso_endpoint(Endpoint::new(Binding::HttpPost, &self.sso_url)?)
            .signing_certificate(self.certificate().clone())
            .build()
    }

    pub(crate) fn fresh_id(&self, prefix: &str) -> String {
        let n = self
            .counter
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let random = legalis_crypto::rand::random_u64().unwrap_or(n);
        format!("_{prefix}{n:04}{random:016x}")
    }

    pub(crate) fn sign_raw(&self, message: &[u8]) -> Result<Vec<u8>, NetError> {
        self.signer.sign_now(message)
    }

    /// Sign the element `id` of `xml` with the identity provider's key (the
    /// usual enveloped signature).
    ///
    /// # Errors
    ///
    /// XML and signing errors.
    pub fn sign_element(&self, xml: &str, id: &str) -> Result<String, NetError> {
        self.sign_with(xml, &Template::standard(id, self.algorithm))
    }

    pub(crate) fn sign_with(&self, xml: &str, template: &Template) -> Result<String, NetError> {
        sign_template(
            xml,
            template,
            self.certificate(),
            |message| self.sign_raw(message),
            &XmlLimits::default(),
        )
    }

    pub(crate) fn assertion_xml(
        &self,
        spec: &ResponseSpec,
        id: &str,
        name_id: &str,
    ) -> Result<String, NetError> {
        let now = spec.issued_at.unwrap_or_else(SystemTime::now);
        let until = now + spec.validity;
        let not_before = now + spec.not_before_offset.unwrap_or_default();
        let not_before = if spec.not_before_offset.is_some() {
            not_before
        } else {
            now.checked_sub(Duration::from_secs(30)).unwrap_or(now)
        };
        let in_response_to = spec
            .in_response_to
            .as_ref()
            .map(|irt| format!(" InResponseTo=\"{}\"", escape_attribute(irt)))
            .unwrap_or_default();
        let session = spec
            .session_not_on_or_after
            .map(|t| format_datetime(t).map(|t| format!(" SessionNotOnOrAfter=\"{t}\"")))
            .transpose()?
            .unwrap_or_default();
        let attributes: String = spec
            .attributes
            .iter()
            .map(|(name, values)| {
                let values: String = values
                    .iter()
                    .map(|value| {
                        format!(
                            "<saml:AttributeValue xsi:type=\"xs:string\">{}</saml:AttributeValue>",
                            escape_text(value)
                        )
                    })
                    .collect();
                format!(
                    "<saml:Attribute Name=\"{}\" NameFormat=\"urn:oasis:names:tc:SAML:2.0:attrname-format:basic\">{values}</saml:Attribute>",
                    escape_attribute(name)
                )
            })
            .collect();
        Ok(format!(
            "<saml:Assertion xmlns:saml=\"{SAML_NS}\" xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" \
             xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" ID=\"{id}\" Version=\"2.0\" IssueInstant=\"{}\">\
             <saml:Issuer>{}</saml:Issuer>\
             <saml:Subject><saml:NameID Format=\"{}\">{}</saml:NameID>\
             <saml:SubjectConfirmation Method=\"urn:oasis:names:tc:SAML:2.0:cm:bearer\">\
             <saml:SubjectConfirmationData{in_response_to} Recipient=\"{}\" NotOnOrAfter=\"{}\"/>\
             </saml:SubjectConfirmation></saml:Subject>\
             <saml:Conditions NotBefore=\"{}\" NotOnOrAfter=\"{}\"><saml:AudienceRestriction>\
             <saml:Audience>{}</saml:Audience></saml:AudienceRestriction></saml:Conditions>\
             <saml:AuthnStatement AuthnInstant=\"{}\" SessionIndex=\"{id}-session\"{session}><saml:AuthnContext>\
             <saml:AuthnContextClassRef>urn:oasis:names:tc:SAML:2.0:ac:classes:PasswordProtectedTransport</saml:AuthnContextClassRef>\
             </saml:AuthnContext></saml:AuthnStatement>\
             <saml:AttributeStatement>{attributes}</saml:AttributeStatement></saml:Assertion>",
            format_datetime(now)?,
            escape_text(spec.issuer.as_deref().unwrap_or(&self.entity_id)),
            escape_attribute(&spec.name_id_format),
            escape_text(name_id),
            escape_attribute(spec.recipient.as_deref().unwrap_or(&spec.acs_url)),
            format_datetime(until)?,
            format_datetime(not_before)?,
            format_datetime(until)?,
            escape_text(spec.audience.as_deref().unwrap_or(&spec.sp_entity_id)),
            format_datetime(now)?,
        ))
    }

    pub(crate) fn response_wrapper(
        &self,
        spec: &ResponseSpec,
        id: &str,
        body: &str,
    ) -> Result<String, NetError> {
        let now = spec.issued_at.unwrap_or_else(SystemTime::now);
        let in_response_to = spec
            .in_response_to
            .as_ref()
            .map(|irt| format!(" InResponseTo=\"{}\"", escape_attribute(irt)))
            .unwrap_or_default();
        let status = spec
            .status
            .as_deref()
            .unwrap_or("urn:oasis:names:tc:SAML:2.0:status:Success");
        Ok(format!(
            "<samlp:Response xmlns:samlp=\"{SAMLP_NS}\" xmlns:saml=\"{SAML_NS}\" ID=\"{id}\" Version=\"2.0\" \
             IssueInstant=\"{}\" Destination=\"{}\"{in_response_to}>\
             <saml:Issuer>{}</saml:Issuer><samlp:Status><samlp:StatusCode Value=\"{}\"/></samlp:Status>{body}\
             </samlp:Response>",
            format_datetime(now)?,
            escape_attribute(spec.destination.as_deref().unwrap_or(&spec.acs_url)),
            escape_text(&self.entity_id),
            escape_attribute(status),
        ))
    }

    /// The response XML for `spec`.
    ///
    /// # Errors
    ///
    /// XML, signing and encryption errors.
    pub fn response_xml(&self, spec: &ResponseSpec) -> Result<String, NetError> {
        if let Some(attack) = spec.attack {
            return attacks::build(self, spec, attack);
        }
        let assertion_id = spec
            .assertion_id
            .clone()
            .unwrap_or_else(|| self.fresh_id("a"));
        let response_id = self.fresh_id("r");
        let mut assertion = self.assertion_xml(spec, &assertion_id, &spec.name_id)?;
        if matches!(spec.sign, SignWhat::Assertion | SignWhat::Both) {
            assertion = self.sign_element(&assertion, &assertion_id)?;
        }
        if let Some(recipient) = &spec.encrypt_for {
            assertion = encrypt_assertion(&assertion, recipient)?;
        }
        let response = self.response_wrapper(spec, &response_id, &assertion)?;
        if matches!(spec.sign, SignWhat::Response | SignWhat::Both) {
            self.sign_element(&response, &response_id)
        } else {
            Ok(response)
        }
    }

    /// The response for `spec`, base64-encoded as the `SAMLResponse` form
    /// field of the HTTP-POST binding.
    ///
    /// # Errors
    ///
    /// As [`MockIdentityProvider::response_xml`].
    pub fn response(&self, spec: &ResponseSpec) -> Result<String, NetError> {
        Ok(encode_base64(self.response_xml(spec)?.as_bytes()))
    }

    fn read_request(
        xml: String,
        relay_state: Option<String>,
        signature: Option<(String, bool)>,
    ) -> Result<ReceivedRequest, NetError> {
        let document = XmlDocument::parse(&xml, &XmlLimits::default())?;
        let root = document
            .document
            .root_element()
            .ok_or_else(|| NetError::protocol("no request element"))?;
        if !root.is(SAMLP_NS, "AuthnRequest") {
            return Err(NetError::protocol("not an AuthnRequest"));
        }
        let id = root.attribute("ID").unwrap_or_default().to_string();
        let acs_url = root
            .attribute("AssertionConsumerServiceURL")
            .unwrap_or_default()
            .to_string();
        let issuer = document
            .document
            .child_elements(document.document.root)
            .find(|(_, e)| e.is(SAML_NS, "Issuer"))
            .and_then(|(issuer, _)| document.document.simple_text(issuer))
            .unwrap_or_default();
        Ok(ReceivedRequest {
            id,
            issuer,
            acs_url,
            relay_state,
            xml,
            signature,
        })
    }

    /// Decode an authentication request sent by the HTTP-Redirect binding
    /// and, if it is signed, check its detached signature with
    /// `sp_certificate`.
    ///
    /// # Errors
    ///
    /// Encoding and XML errors.
    pub fn receive_redirect(
        &self,
        url: &str,
        sp_certificate: Option<&Certificate>,
    ) -> Result<ReceivedRequest, NetError> {
        let RedirectMessage {
            xml,
            relay_state,
            sig_alg,
            signature,
            signed_octets,
            ..
        } = decode_redirect(url, 1024 * 1024)?;
        let checked = match (sig_alg, signature) {
            (Some(sig_alg), Some(signature)) => {
                let valid = match (XmlSignatureAlgorithm::from_uri(&sig_alg), sp_certificate) {
                    (Ok(algorithm), Some(certificate)) => verify_detached(
                        certificate,
                        algorithm,
                        signed_octets.as_bytes(),
                        &signature,
                    ),
                    _ => false,
                };
                Some((sig_alg, valid))
            }
            _ => None,
        };
        Self::read_request(xml, relay_state, checked)
    }

    /// Decode an authentication request sent by the HTTP-POST binding and,
    /// if it carries an enveloped signature, verify it with
    /// `sp_certificate` (with the verifier the service provider uses for
    /// responses).
    ///
    /// # Errors
    ///
    /// Encoding and XML errors.
    pub fn receive_post(
        &self,
        form: &PostForm,
        sp_certificate: Option<&Certificate>,
    ) -> Result<ReceivedRequest, NetError> {
        let bytes = decode_base64(form.value(), "SAMLRequest", 2 * 1024 * 1024)?;
        let xml =
            String::from_utf8(bytes).map_err(|_| NetError::protocol("request is not UTF-8"))?;
        let limits = XmlLimits::default();
        let document = XmlDocument::parse(&xml, &limits)?;
        let root = document.document.root;
        let signature = match signature_child(&document.document, root)? {
            Some(signature) => {
                let method = document
                    .document
                    .child_elements(signature)
                    .next()
                    .and_then(|(info, _)| {
                        document
                            .document
                            .child_elements(info)
                            .find(|(_, e)| e.is(DSIG_NS, "SignatureMethod"))
                    })
                    .and_then(|(_, e)| e.attribute("Algorithm"))
                    .unwrap_or_default()
                    .to_string();
                let valid = sp_certificate.is_some_and(|certificate| {
                    verify_enveloped(
                        &document.document,
                        root,
                        signature,
                        std::slice::from_ref(certificate),
                        &Default::default(),
                        &limits,
                    )
                    .is_ok()
                });
                Some((method, valid))
            }
            None => None,
        };
        Self::read_request(xml, form.relay_state().map(str::to_string), signature)
    }

    fn answer(
        &self,
        request: &ReceivedRequest,
        spec: &ResponseSpec,
    ) -> Result<(String, Option<String>), NetError> {
        let mut spec = spec.clone();
        if spec.in_response_to.is_none() {
            spec.in_response_to = Some(request.id.clone());
        }
        if spec.sp_entity_id == ResponseSpec::DEFAULT_SP && !request.issuer.is_empty() {
            spec.sp_entity_id = request.issuer.clone();
        }
        if spec.acs_url == ResponseSpec::DEFAULT_ACS && !request.acs_url.is_empty() {
            spec.acs_url = request.acs_url.clone();
        }
        Ok((self.response(&spec)?, request.relay_state.clone()))
    }

    /// Answer a redirect-binding request: the base64 `SAMLResponse` and the
    /// `RelayState` to post back. `InResponseTo`, the audience and the
    /// assertion consumer service come from the request unless `spec`
    /// overrides them.
    ///
    /// # Errors
    ///
    /// As [`MockIdentityProvider::receive_redirect`] and
    /// [`MockIdentityProvider::response`].
    pub fn respond_to_redirect(
        &self,
        url: &str,
        spec: &ResponseSpec,
    ) -> Result<(String, Option<String>), NetError> {
        let request = self.receive_redirect(url, None)?;
        self.answer(&request, spec)
    }

    /// Answer a POST-binding request, like
    /// [`MockIdentityProvider::respond_to_redirect`].
    ///
    /// # Errors
    ///
    /// As [`MockIdentityProvider::receive_post`] and
    /// [`MockIdentityProvider::response`].
    pub fn respond_to_post(
        &self,
        form: &PostForm,
        spec: &ResponseSpec,
    ) -> Result<(String, Option<String>), NetError> {
        let request = self.receive_post(form, None)?;
        self.answer(&request, spec)
    }

    /// Another identity provider of the same kind (a key that is not in
    /// this one's metadata), sharing this one's entity id.
    ///
    /// # Errors
    ///
    /// As [`MockIdentityProvider::new`].
    pub fn impostor(&self) -> Result<Self, NetError> {
        let kind = match self.algorithm {
            XmlSignatureAlgorithm::EcdsaSha256 => KeyKind::EcdsaP256,
            XmlSignatureAlgorithm::EcdsaSha384 => KeyKind::EcdsaP384,
            XmlSignatureAlgorithm::RsaPssSha256 => KeyKind::Rsa2048,
            _ => KeyKind::Rsa2048Pkcs1,
        };
        Self::new(kind)
    }

    /// Keep the shared signer alive for callers that need an `Arc`.
    pub fn raw_signer(&self) -> Result<Arc<SoftwareSigner>, NetError> {
        Ok(Arc::new(self.leaf.signer()?))
    }
}

/// Verify a redirect-binding signature (ECDSA as `r || s`).
fn verify_detached(
    certificate: &Certificate,
    algorithm: XmlSignatureAlgorithm,
    message: &[u8],
    signature: &[u8],
) -> bool {
    use crate::x509::{AlgorithmPolicy, EcCurve, PublicKeyAlgorithm};
    let der;
    let signature = if algorithm.is_ecdsa() {
        let field_len = match certificate.public_key().algorithm() {
            PublicKeyAlgorithm::Ec(EcCurve::P384) => 48,
            _ => 32,
        };
        match crate::saml::test_support::ecdsa_fixed_to_der(signature, field_len) {
            Ok(value) => {
                der = value;
                der.as_slice()
            }
            Err(_) => return false,
        }
    } else {
        signature
    };
    certificate
        .verify_signature_with(
            algorithm.x509(),
            message,
            signature,
            &AlgorithmPolicy::default(),
        )
        .is_ok()
}
