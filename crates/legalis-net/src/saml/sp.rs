//! The service provider: configuration, authentication requests (HTTP
//! Redirect and HTTP POST bindings) and service-provider metadata.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use crate::NetError;
use crate::http::{Clock, OsRandom, RandomSource, SystemClock};
use crate::saml::binding::{
    PostForm, append_query, check_relay_state, deflate_encode, redirect_query,
};
use crate::saml::codec::{ecdsa_der_to_fixed, encode_base64, escape_attribute, escape_text};
use crate::saml::dsig::algorithms::{XmlSignatureAlgorithm, XmlSignaturePolicy};
use crate::saml::dsig::sign::sign_enveloped;
use crate::saml::encryption::DecryptionKey;
use crate::saml::error::SamlError;
use crate::saml::metadata::{Binding, IdentityProvider, check_endpoint_url};
use crate::saml::store::{PendingRequest, SamlStateStore};
use crate::saml::time::format_datetime;
use crate::saml::xml::XmlLimits;
use crate::saml::xml::names::{DSIG_NS, MD_NS, SAML_NS, SAMLP_NS};
use crate::x509::{
    Certificate, EcCurve, PathValidator, PublicKeyAlgorithm, RawSigner, ValidationPolicy,
};

/// Default [`ServiceProviderBuilder::clock_skew`]: 60 seconds.
pub const DEFAULT_CLOCK_SKEW: Duration = Duration::from_secs(60);
/// Default [`ServiceProviderBuilder::max_response_age`]: 5 minutes.
pub const DEFAULT_MAX_RESPONSE_AGE: Duration = Duration::from_secs(300);
/// Default [`ServiceProviderBuilder::request_lifetime`]: 10 minutes.
pub const DEFAULT_REQUEST_LIFETIME: Duration = Duration::from_secs(600);

/// `NameID` format URIs (SAML Core section 8.3).
pub mod name_id_format {
    /// `urn:oasis:names:tc:SAML:2.0:nameid-format:persistent`.
    pub const PERSISTENT: &str = "urn:oasis:names:tc:SAML:2.0:nameid-format:persistent";
    /// `urn:oasis:names:tc:SAML:2.0:nameid-format:transient`.
    pub const TRANSIENT: &str = "urn:oasis:names:tc:SAML:2.0:nameid-format:transient";
    /// `urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress`.
    pub const EMAIL_ADDRESS: &str = "urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress";
    /// `urn:oasis:names:tc:SAML:1.1:nameid-format:unspecified`.
    pub const UNSPECIFIED: &str = "urn:oasis:names:tc:SAML:1.1:nameid-format:unspecified";
}

/// Which element of a response must carry a valid signature by the
/// identity provider. Whatever the requirement, every signature that is
/// present must verify, and the data delivered comes from signed octets
/// only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum SignatureRequirement {
    /// The assertion must be signed (a signed response is not enough).
    Assertion,
    /// The response must be signed (it covers the assertion it contains).
    Response,
    /// The assertion, or the response that contains it (the default).
    #[default]
    AssertionOrResponse,
    /// Both.
    Both,
}

/// How an authentication request is delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum RequestBinding {
    /// HTTP Redirect (DEFLATE in the query string; signed with a detached
    /// query-string signature when a request signer is configured).
    #[default]
    Redirect,
    /// HTTP POST (an auto-submitting form; signed with an enveloped
    /// signature when a request signer is configured).
    Post,
}

/// Options of one authentication request.
///
/// ```
/// use legalis_net::saml::AuthnRequestOptions;
///
/// let options = AuthnRequestOptions::new()
///     .relay_state("/dashboard")
///     .force_authn(true)
///     .authn_context_class_ref("urn:oasis:names:tc:SAML:2.0:ac:classes:PasswordProtectedTransport");
/// # drop(options);
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuthnRequestOptions {
    relay_state: Option<String>,
    force_authn: bool,
    is_passive: bool,
    name_id_format: Option<String>,
    allow_create: Option<bool>,
    authn_context_class_refs: Vec<String>,
    binding: RequestBinding,
}

impl AuthnRequestOptions {
    /// No relay state, no forced or passive authentication, the service
    /// provider's `NameID` format, HTTP Redirect.
    pub fn new() -> Self {
        Self::default()
    }

    /// The `RelayState` (at most 80 bytes); it comes back with the response
    /// and is checked against the stored request.
    #[must_use]
    pub fn relay_state(mut self, relay_state: impl Into<String>) -> Self {
        self.relay_state = Some(relay_state.into());
        self
    }

    /// Ask the identity provider to authenticate again (`ForceAuthn`).
    #[must_use]
    pub fn force_authn(mut self, force: bool) -> Self {
        self.force_authn = force;
        self
    }

    /// Ask for no user interaction (`IsPassive`).
    #[must_use]
    pub fn is_passive(mut self, passive: bool) -> Self {
        self.is_passive = passive;
        self
    }

    /// The `NameIDPolicy` format for this request.
    #[must_use]
    pub fn name_id_format(mut self, format: impl Into<String>) -> Self {
        self.name_id_format = Some(format.into());
        self
    }

    /// The `NameIDPolicy` `AllowCreate` flag.
    #[must_use]
    pub fn allow_create(mut self, allow: bool) -> Self {
        self.allow_create = Some(allow);
        self
    }

    /// Request an authentication context class (exact comparison).
    #[must_use]
    pub fn authn_context_class_ref(mut self, class: impl Into<String>) -> Self {
        self.authn_context_class_refs.push(class.into());
        self
    }

    /// The binding (HTTP Redirect by default).
    #[must_use]
    pub fn binding(mut self, binding: RequestBinding) -> Self {
        self.binding = binding;
        self
    }
}

/// A request ready to be delivered by the browser.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AuthnRequestDelivery {
    /// Redirect the browser to this URL.
    Redirect(String),
    /// Serve this auto-submitting form.
    Post(PostForm),
}

/// An authentication request that was created and remembered in the
/// state store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthnRequest {
    id: String,
    xml: String,
    delivery: AuthnRequestDelivery,
}

impl AuthnRequest {
    /// The request's `ID` (the response's `InResponseTo`).
    ///
    /// Keep it in the user's own session (an `HttpOnly`, `SameSite`
    /// cookie or a server-side session) and pass it to
    /// [`ServiceProvider::process_post_response_for`]: that is what binds
    /// the response to the browser that started the login.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The request XML (unsigned for the redirect binding; with its
    /// enveloped signature for a signed POST).
    pub fn xml(&self) -> &str {
        &self.xml
    }

    /// How to deliver it.
    pub fn delivery(&self) -> &AuthnRequestDelivery {
        &self.delivery
    }

    /// The redirect URL, for the redirect binding.
    pub fn redirect_url(&self) -> Option<&str> {
        match &self.delivery {
            AuthnRequestDelivery::Redirect(url) => Some(url),
            AuthnRequestDelivery::Post(_) => None,
        }
    }

    /// The form, for the POST binding.
    pub fn post_form(&self) -> Option<&PostForm> {
        match &self.delivery {
            AuthnRequestDelivery::Post(form) => Some(form),
            AuthnRequestDelivery::Redirect(_) => None,
        }
    }
}

/// A key that signs authentication requests, with its certificate.
#[derive(Clone)]
pub(crate) struct RequestSigner {
    pub(crate) signer: Arc<dyn RawSigner>,
    pub(crate) certificate: Certificate,
    pub(crate) algorithm: XmlSignatureAlgorithm,
}

impl fmt::Debug for RequestSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequestSigner")
            .field("algorithm", &self.algorithm)
            .finish_non_exhaustive()
    }
}

/// Configuration of the signing certificate's X.509 path validation.
#[derive(Debug, Clone)]
pub(crate) struct CertificateValidation {
    pub(crate) validator: Arc<PathValidator>,
    pub(crate) policy: ValidationPolicy,
}

/// A SAML 2.0 service provider bound to one identity provider.
///
/// See the [module documentation](crate::saml) for the flow and the
/// security model.
#[derive(Debug, Clone)]
pub struct ServiceProvider {
    pub(crate) entity_id: String,
    pub(crate) acs_url: String,
    pub(crate) idp: IdentityProvider,
    pub(crate) requirement: SignatureRequirement,
    pub(crate) policy: XmlSignaturePolicy,
    pub(crate) clock_skew: Duration,
    pub(crate) max_response_age: Duration,
    pub(crate) request_lifetime: Duration,
    pub(crate) allow_unsolicited: bool,
    pub(crate) name_id_format: Option<String>,
    pub(crate) request_signer: Option<RequestSigner>,
    pub(crate) decryption: Option<Arc<dyn DecryptionKey>>,
    pub(crate) require_encryption: bool,
    pub(crate) certificate_validation: Option<CertificateValidation>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) random: Arc<dyn RandomSource>,
    pub(crate) limits: XmlLimits,
}

/// Builds a [`ServiceProvider`].
#[derive(Debug, Clone)]
pub struct ServiceProviderBuilder {
    inner: ServiceProvider,
    idp: Option<IdentityProvider>,
}

impl ServiceProvider {
    /// Start configuring the service provider `entity_id` whose assertion
    /// consumer service (HTTP-POST) is `acs_url`.
    pub fn builder(
        entity_id: impl Into<String>,
        acs_url: impl Into<String>,
    ) -> ServiceProviderBuilder {
        ServiceProviderBuilder {
            inner: Self {
                entity_id: entity_id.into(),
                acs_url: acs_url.into(),
                idp: IdentityProvider::placeholder(),
                requirement: SignatureRequirement::default(),
                policy: XmlSignaturePolicy::default(),
                clock_skew: DEFAULT_CLOCK_SKEW,
                max_response_age: DEFAULT_MAX_RESPONSE_AGE,
                request_lifetime: DEFAULT_REQUEST_LIFETIME,
                allow_unsolicited: false,
                name_id_format: None,
                request_signer: None,
                decryption: None,
                require_encryption: false,
                certificate_validation: None,
                clock: Arc::new(SystemClock),
                random: Arc::new(OsRandom),
                limits: XmlLimits::default(),
            },
            idp: None,
        }
    }

    /// This service provider's entity id.
    pub fn entity_id(&self) -> &str {
        &self.entity_id
    }

    /// The assertion consumer service URL.
    pub fn acs_url(&self) -> &str {
        &self.acs_url
    }

    /// The configured identity provider.
    pub fn identity_provider(&self) -> &IdentityProvider {
        &self.idp
    }

    fn new_id(&self) -> Result<String, NetError> {
        let mut id = String::from("_");
        for _ in 0..3 {
            let value = self.random.next_u64().ok_or_else(|| NetError::Crypto {
                reason: "random source failed".to_string(),
            })?;
            id.push_str(&format!("{value:016x}"));
        }
        Ok(id)
    }

    fn request_xml(
        &self,
        id: &str,
        destination: &str,
        now: SystemTime,
        options: &AuthnRequestOptions,
    ) -> Result<String, NetError> {
        let mut attributes = format!(
            " ID=\"{id}\" Version=\"2.0\" IssueInstant=\"{}\" Destination=\"{}\" \
             AssertionConsumerServiceURL=\"{}\" ProtocolBinding=\"{}\"",
            format_datetime(now)?,
            escape_attribute(destination),
            escape_attribute(&self.acs_url),
            Binding::HttpPost.uri()
        );
        if options.force_authn {
            attributes.push_str(" ForceAuthn=\"true\"");
        }
        if options.is_passive {
            attributes.push_str(" IsPassive=\"true\"");
        }
        let mut body = format!(
            "<saml:Issuer>{}</saml:Issuer>",
            escape_text(&self.entity_id)
        );
        let format = options
            .name_id_format
            .as_ref()
            .or(self.name_id_format.as_ref());
        if format.is_some() || options.allow_create.is_some() {
            body.push_str("<samlp:NameIDPolicy");
            if let Some(format) = format {
                body.push_str(&format!(" Format=\"{}\"", escape_attribute(format)));
            }
            if let Some(allow) = options.allow_create {
                body.push_str(&format!(" AllowCreate=\"{allow}\""));
            }
            body.push_str("/>");
        }
        if !options.authn_context_class_refs.is_empty() {
            body.push_str("<samlp:RequestedAuthnContext Comparison=\"exact\">");
            for class in &options.authn_context_class_refs {
                body.push_str(&format!(
                    "<saml:AuthnContextClassRef>{}</saml:AuthnContextClassRef>",
                    escape_text(class)
                ));
            }
            body.push_str("</samlp:RequestedAuthnContext>");
        }
        Ok(format!(
            "<samlp:AuthnRequest xmlns:samlp=\"{SAMLP_NS}\" xmlns:saml=\"{SAML_NS}\"{attributes}>{body}</samlp:AuthnRequest>"
        ))
    }

    /// Create an authentication request, remember it in `store` (for
    /// `InResponseTo` and `RelayState`), and encode it for its binding.
    ///
    /// The store is shared by every user: the caller must also keep
    /// [`AuthnRequest::id`] in the user's own session and process the
    /// answer with [`ServiceProvider::process_post_response_for`], or a
    /// response started by somebody else can be posted into this session
    /// (login CSRF).
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] when the identity provider wants signed
    /// requests and no request signer is configured, or lists no endpoint
    /// for the binding; [`SamlError::Binding`] for a relay state over 80
    /// bytes; the store's and the signer's errors.
    pub async fn authn_request(
        &self,
        store: &dyn SamlStateStore,
        options: &AuthnRequestOptions,
    ) -> Result<AuthnRequest, NetError> {
        let now = self.clock.wall_time();
        self.idp.check_valid_at(now)?;
        if let Some(relay_state) = &options.relay_state {
            check_relay_state(relay_state)?;
        }
        if self.idp.wants_authn_requests_signed() && self.request_signer.is_none() {
            return Err(NetError::not_configured(
                "SAML request signer (the identity provider wants signed requests)",
            ));
        }
        let binding = match options.binding {
            RequestBinding::Redirect => Binding::HttpRedirect,
            RequestBinding::Post => Binding::HttpPost,
        };
        let endpoint = self.idp.sso_endpoint(&binding).ok_or_else(|| {
            NetError::not_configured(format!(
                "identity provider single sign-on endpoint for {}",
                binding.uri()
            ))
        })?;
        let id = self.new_id()?;
        let xml = self.request_xml(&id, endpoint.location(), now, options)?;
        let (xml, delivery) = match options.binding {
            RequestBinding::Redirect => {
                let encoded = deflate_encode(&xml)?;
                let url = match &self.request_signer {
                    Some(signer) => {
                        let unsigned = redirect_query(
                            "SAMLRequest",
                            &encoded,
                            options.relay_state.as_deref(),
                            Some(signer.algorithm.uri()),
                        );
                        let raw = signer.signer.sign(unsigned.as_bytes()).await?;
                        let value = redirect_signature_value(signer, &raw)?;
                        append_query(
                            endpoint.location(),
                            &format!(
                                "{unsigned}&Signature={}",
                                crate::oidc::form::encode_component(&encode_base64(&value))
                            ),
                        )
                    }
                    None => append_query(
                        endpoint.location(),
                        &redirect_query(
                            "SAMLRequest",
                            &encoded,
                            options.relay_state.as_deref(),
                            None,
                        ),
                    ),
                };
                (xml, AuthnRequestDelivery::Redirect(url))
            }
            RequestBinding::Post => {
                let xml = match &self.request_signer {
                    Some(signer) => {
                        sign_enveloped(
                            &xml,
                            &id,
                            signer.signer.as_ref(),
                            &signer.certificate,
                            &self.limits,
                        )
                        .await?
                    }
                    None => xml,
                };
                let form = PostForm {
                    action: endpoint.location().to_string(),
                    parameter: "SAMLRequest",
                    value: encode_base64(xml.as_bytes()),
                    relay_state: options.relay_state.clone(),
                };
                (xml, AuthnRequestDelivery::Post(form))
            }
        };
        store.save_request(
            PendingRequest::new(
                id.clone(),
                self.idp.entity_id(),
                options.relay_state.clone(),
                now,
                crate::saml::response::after(now, self.request_lifetime),
            ),
            now,
        )?;
        Ok(AuthnRequest { id, xml, delivery })
    }

    /// Service-provider metadata (`EntityDescriptor` with an
    /// `SPSSODescriptor`) to give to the identity provider: entity id,
    /// assertion consumer service (HTTP-POST), `NameID` format, the
    /// request-signing certificate (`AuthnRequestsSigned`) and the
    /// encryption certificate, `WantAssertionsSigned` when the assertion
    /// must be signed. The document is not signed.
    pub fn metadata_xml(&self) -> String {
        let key_descriptor = |use_: &str, certificate: &Certificate| {
            format!(
                "<md:KeyDescriptor use=\"{use_}\"><ds:KeyInfo xmlns:ds=\"{DSIG_NS}\"><ds:X509Data>\
                 <ds:X509Certificate>{}</ds:X509Certificate></ds:X509Data></ds:KeyInfo></md:KeyDescriptor>",
                encode_base64(certificate.as_der())
            )
        };
        let mut keys = String::new();
        if let Some(signer) = &self.request_signer {
            keys.push_str(&key_descriptor("signing", &signer.certificate));
        }
        if let Some(decryption) = &self.decryption {
            keys.push_str(&key_descriptor("encryption", decryption.certificate()));
        }
        let name_id = self
            .name_id_format
            .as_ref()
            .map(|format| format!("<md:NameIDFormat>{}</md:NameIDFormat>", escape_text(format)))
            .unwrap_or_default();
        let want_assertions_signed = matches!(
            self.requirement,
            SignatureRequirement::Assertion | SignatureRequirement::Both
        );
        format!(
            "<md:EntityDescriptor xmlns:md=\"{MD_NS}\" entityID=\"{}\">\
             <md:SPSSODescriptor AuthnRequestsSigned=\"{}\" WantAssertionsSigned=\"{want_assertions_signed}\" \
             protocolSupportEnumeration=\"{SAMLP_NS}\">{keys}{name_id}\
             <md:AssertionConsumerService Binding=\"{}\" Location=\"{}\" index=\"0\" isDefault=\"true\"/>\
             </md:SPSSODescriptor></md:EntityDescriptor>",
            escape_attribute(&self.entity_id),
            self.request_signer.is_some(),
            Binding::HttpPost.uri(),
            escape_attribute(&self.acs_url)
        )
    }
}

/// The redirect binding's `Signature` value: the raw signature, with ECDSA
/// as `r || s` like XML Signature.
fn redirect_signature_value(signer: &RequestSigner, raw: &[u8]) -> Result<Vec<u8>, SamlError> {
    if !signer.algorithm.is_ecdsa() {
        return Ok(raw.to_vec());
    }
    let field_len = match signer.certificate.public_key().algorithm() {
        PublicKeyAlgorithm::Ec(EcCurve::P256) => 32,
        PublicKeyAlgorithm::Ec(EcCurve::P384) => 48,
        PublicKeyAlgorithm::Ec(EcCurve::P521) => 66,
        _ => {
            return Err(SamlError::algorithm(
                signer.algorithm.uri(),
                "not an elliptic-curve key",
            ));
        }
    };
    ecdsa_der_to_fixed(raw, field_len)
}

impl ServiceProviderBuilder {
    /// The identity provider (required).
    #[must_use]
    pub fn identity_provider(mut self, idp: IdentityProvider) -> Self {
        self.idp = Some(idp);
        self
    }

    /// Which element must be signed (default
    /// [`SignatureRequirement::AssertionOrResponse`]).
    #[must_use]
    pub fn signature_requirement(mut self, requirement: SignatureRequirement) -> Self {
        self.inner.requirement = requirement;
        self
    }

    /// The accepted algorithms (default [`XmlSignaturePolicy::default`]).
    #[must_use]
    pub fn signature_policy(mut self, policy: XmlSignaturePolicy) -> Self {
        self.inner.policy = policy;
        self
    }

    /// Clock skew allowed on every time comparison (default 60 s, at most
    /// 10 minutes).
    #[must_use]
    pub fn clock_skew(mut self, skew: Duration) -> Self {
        self.inner.clock_skew = skew;
        self
    }

    /// Oldest accepted `IssueInstant` (default 5 minutes), applied to the
    /// assertion's `IssueInstant`, which is always covered by the
    /// verified signature, and to the response's (which is unsigned when
    /// only the assertion is signed, so it can only refuse, never extend
    /// the limit).
    #[must_use]
    pub fn max_response_age(mut self, age: Duration) -> Self {
        self.inner.max_response_age = age;
        self
    }

    /// How long a sent request may be answered (default 10 minutes).
    #[must_use]
    pub fn request_lifetime(mut self, lifetime: Duration) -> Self {
        self.inner.request_lifetime = lifetime;
        self
    }

    /// Accept responses without `InResponseTo` (identity-provider
    /// initiated sign-on). Off by default: unsolicited responses cannot be
    /// bound to the browser session and their `RelayState` is
    /// attacker-controlled.
    #[must_use]
    pub fn allow_unsolicited(mut self, allow: bool) -> Self {
        self.inner.allow_unsolicited = allow;
        self
    }

    /// The `NameID` format to request and to publish in metadata.
    #[must_use]
    pub fn name_id_format(mut self, format: impl Into<String>) -> Self {
        self.inner.name_id_format = Some(format.into());
        self
    }

    /// Sign authentication requests with `signer`, whose key belongs to
    /// `certificate` (published in metadata). RSA (PKCS #1 v1.5 or PSS) and
    /// ECDSA P-256 / P-384 keys are usable.
    ///
    /// # Errors
    ///
    /// [`SamlError::AlgorithmRefused`] for a key XML Signature has no
    /// method for (Ed25519, ML-DSA).
    pub fn request_signer(
        mut self,
        signer: Arc<dyn RawSigner>,
        certificate: Certificate,
    ) -> Result<Self, NetError> {
        let algorithm =
            XmlSignatureAlgorithm::from_x509(signer.signature_algorithm()).ok_or_else(|| {
                SamlError::algorithm(
                    signer.signature_algorithm().oid(),
                    "XML Signature offers no method for this key",
                )
            })?;
        self.inner.request_signer = Some(RequestSigner {
            signer,
            certificate,
            algorithm,
        });
        Ok(self)
    }

    /// Decrypt encrypted assertions with `key`.
    #[must_use]
    pub fn decryption_key(mut self, key: Arc<dyn DecryptionKey>) -> Self {
        self.inner.decryption = Some(key);
        self
    }

    /// Refuse assertions that did not arrive encrypted.
    #[must_use]
    pub fn require_encrypted_assertions(mut self, require: bool) -> Self {
        self.inner.require_encryption = require;
        self
    }

    /// Validate the certificate that verified a response with `validator`
    /// under `policy` at the time of processing (offline: revocation comes
    /// from the CRLs configured on the validator). Without this, the
    /// identity provider's certificates are trusted as keys only (their
    /// validity dates and issuers are not checked), which is how SAML
    /// metadata is normally used.
    #[must_use]
    pub fn validate_certificates(
        mut self,
        validator: PathValidator,
        policy: ValidationPolicy,
    ) -> Self {
        self.inner.certificate_validation = Some(CertificateValidation {
            validator: Arc::new(validator),
            policy,
        });
        self
    }

    /// The clock (wall time) for every time check.
    #[must_use]
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.inner.clock = clock;
        self
    }

    /// The random source for request identifiers.
    #[must_use]
    pub fn random_source(mut self, random: Arc<dyn RandomSource>) -> Self {
        self.inner.random = random;
        self
    }

    /// Limits for parsing responses (default [`XmlLimits::default`]).
    #[must_use]
    pub fn xml_limits(mut self, limits: XmlLimits) -> Self {
        self.inner.limits = limits;
        self
    }

    /// The service provider.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] without an identity provider, or when
    /// encryption is required without a decryption key;
    /// [`SamlError::Metadata`] for an assertion consumer service URL that
    /// is not `https` (or `http` on a loopback host), an empty entity id or
    /// a clock skew over 10 minutes.
    pub fn build(mut self) -> Result<ServiceProvider, NetError> {
        self.inner.idp = self
            .idp
            .ok_or_else(|| NetError::not_configured("SAML identity provider"))?;
        if self.inner.entity_id.is_empty() {
            return Err(SamlError::metadata("empty service-provider entity id").into());
        }
        check_endpoint_url(&self.inner.acs_url)?;
        if self.inner.clock_skew > Duration::from_secs(600) {
            return Err(SamlError::metadata("clock skew over 10 minutes").into());
        }
        if self.inner.require_encryption && self.inner.decryption.is_none() {
            return Err(NetError::not_configured("SAML decryption key"));
        }
        Ok(self.inner)
    }
}
