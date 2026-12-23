//! SAML 2.0 Web Browser SSO, service-provider side (feature `saml`).
//!
//! - [`IdentityProvider`]: identity-provider metadata (entity id, single
//!   sign-on endpoints and bindings, signing and encryption certificates,
//!   `validUntil`), unsigned, signed, or fetched over HTTPS; or configured
//!   by hand.
//! - [`ServiceProvider`]: authentication requests over HTTP-Redirect
//!   (DEFLATE, base64, URL encoding, optional detached query-string
//!   signature) or HTTP-POST (optionally with an enveloped signature),
//!   `RelayState`, service-provider metadata, and processing of responses
//!   received by HTTP-POST into a [`VerifiedAssertion`].
//! - [`SamlStateStore`] / [`InMemorySamlStore`]: pending requests
//!   (`InResponseTo`, `RelayState`) and consumed assertions (replay).
//! - [`DecryptionKey`] / [`RsaOaepDecryptionKey`]: encrypted assertions
//!   (RSA-OAEP-SHA-256 key transport, AES-GCM content).
//! - [`xml`]: the strict parser and Exclusive XML Canonicalization 1.0 the
//!   signature checks run on.
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), legalis_net::NetError> {
//! use legalis_net::saml::{AuthnRequestOptions, InMemorySamlStore, ServiceProvider};
//! use legalis_net::test_util::saml::{MockIdentityProvider, ResponseSpec};
//!
//! let idp = MockIdentityProvider::rsa()?;
//! let sp = ServiceProvider::builder("https://sp.example/", "https://sp.example/acs")
//!     .identity_provider(idp.identity_provider()?)
//!     .build()?;
//! let store = InMemorySamlStore::default();
//!
//! // Redirect the browser to the identity provider, keeping the request ID
//! // in the user's own session (for example an HttpOnly, SameSite cookie)...
//! let request = sp.authn_request(&store, &AuthnRequestOptions::new().relay_state("/home")).await?;
//! let session_request_id = request.id().to_string();
//! // ...which posts a response back to the assertion consumer service.
//! let (saml_response, relay_state) =
//!     idp.respond_to_redirect(request.redirect_url().unwrap_or_default(), &ResponseSpec::new("alice@example.org"))?;
//! let login = sp.process_post_response_for(
//!     &store,
//!     &saml_response,
//!     relay_state.as_deref(),
//!     &session_request_id,
//! )?;
//! assert_eq!(login.name_id().value(), "alice@example.org");
//! assert_eq!(login.relay_state(), Some("/home"));
//! // The same response cannot be used twice.
//! assert!(sp
//!     .process_post_response_for(&store, &saml_response, relay_state.as_deref(), &session_request_id)
//!     .is_err());
//! # Ok(())
//! # }
//! ```
//!
//! # Security model
//!
//! What is guaranteed, assuming the identity provider's signing key is not
//! compromised and the configured [`IdentityProvider`] is the right one:
//!
//! - **Only signed bytes reach the caller.** Each signature is checked as
//!   follows. `SignedInfo` is canonicalized and its signature verified with
//!   a configured certificate. The reference is then read from the
//!   *canonical `SignedInfo` octets, parsed again*. The signed element is
//!   canonicalized, its digest compared, and *those canonical octets are
//!   parsed again*. Every value of a [`VerifiedAssertion`] (subject,
//!   attributes, conditions, audiences, session) is read from that second
//!   parse, never from the received tree. A wrapped, moved or duplicated
//!   element therefore cannot supply data: if it was not signed, it is not
//!   in the octets the data comes from.
//! - Structure is strict on top of that:
//!   - one same-document `#ID` reference to the element that contains the
//!     signature (empty, external, XPointer and multiple references are
//!     refused);
//!   - identifier values unique across the whole document;
//!   - exactly one assertion, directly inside the `Response`; a second
//!     assertion, or one inside `Extensions`, `Advice` or a signature
//!     `Object`, refuses the message;
//!   - signatures only on the `Response` and on that assertion, and no
//!     `Object` in a signature;
//!   - transforms exactly enveloped-signature then exclusive
//!     canonicalization (XSLT, XPath, base64 and inclusive
//!     canonicalization are refused).
//! - Keys come only from the configured identity provider. A `KeyInfo`
//!   certificate selects among them and is never trusted by itself (a
//!   certificate that is not configured gives
//!   [`SamlError::KeyNotTrusted`]). Optionally the certificate is also
//!   validated with [`crate::x509::PathValidator`]. Every signature that is
//!   present must verify, whichever the [`SignatureRequirement`].
//! - Algorithms:
//!   - digests SHA-256 / 384 / 512;
//!   - RSA PKCS #1 v1.5 and RSASSA-PSS (keys of 2048 bits and more) and
//!     ECDSA P-256 / P-384 signatures;
//!   - SHA-1 only under [`XmlSignaturePolicy::legacy_allow_sha1`].
//!
//!   XML Signature has no standardized post-quantum method, so SAML
//!   signatures are classical by necessity; the TLS connections of this
//!   crate stay hybrid post-quantum.
//! - Protocol checks:
//!   - status `Success`;
//!   - issuer of the response (if present) and of the assertion;
//!   - `Destination` (required when the response is signed);
//!   - age: the signed assertion's `IssueInstant` (and the response's)
//!     no older than [`ServiceProviderBuilder::max_response_age`];
//!   - `InResponseTo` against a pending request in the [`SamlStateStore`],
//!     consumed once, with its `RelayState`;
//!   - unsolicited responses only when allowed;
//!   - a bearer confirmation with this recipient, a `NotOnOrAfter` and the
//!     same `InResponseTo`;
//!   - conditions with an explicit clock skew;
//!   - every audience restriction naming this service provider;
//!   - one `AuthnStatement` whose session has not ended;
//!   - each assertion identifier accepted once.
//! - The parser refuses every document type declaration (entity bombs,
//!   external entities), bounds sizes, depth and counts, and never panics
//!   on arbitrary input. Before a signature is checked, `SignedInfo` must
//!   hold exactly `CanonicalizationMethod`, `SignatureMethod` and one
//!   `Reference`, within 64 nodes and 8 KiB, and canonicalization is
//!   linear in the size of its input, so an unauthenticated message costs
//!   little more than parsing it. Text values are whole: a comment inside a `NameID`
//!   or attribute value never truncates it.
//!
//! What is NOT provided or NOT guaranteed:
//!
//! - Not provided:
//!   - single logout;
//!   - the Artifact, SOAP and PAOS bindings;
//!   - responses received by HTTP-Redirect;
//!   - `EncryptedID`, `BaseID` and `EncryptedAttribute`;
//!   - AES-CBC content encryption and SHA-1 key transport (refused as
//!     [`SamlError::Unsupported`]);
//!   - signing of service-provider metadata.
//! - **Binding a login to the browser is the caller's job.** The pending
//!   requests of the [`SamlStateStore`] are shared by all users, and
//!   `InResponseTo` and `RelayState` travel through the browser, so a valid
//!   response proves who signed in at the identity provider, not that the
//!   browser posting it started that login. An attacker can start a login,
//!   sign in as himself and make a victim's browser post the response
//!   (login CSRF / session fixation). Keep [`AuthnRequest::id`] in the
//!   user's own session (an `HttpOnly`, `SameSite`, `Secure` cookie or a
//!   server-side session) and process the response with
//!   [`ServiceProvider::process_post_response_for`], which refuses a
//!   response that does not answer that request (constant-time
//!   comparison) before consuming anything. [`ServiceProvider::process_post_response`]
//!   and [`ServiceProvider::process_post_response_at`] do not bind; their
//!   callers must compare [`VerifiedAssertion::in_response_to`] with the
//!   session's request ID themselves.
//! - Unsolicited responses (when allowed) cannot be bound to a browser
//!   session at all; their `RelayState` is attacker-controlled.
//! - Replay protection is as wide as the store: [`InMemorySamlStore`]
//!   protects one process.
//! - Without [`ServiceProviderBuilder::validate_certificates`] the
//!   identity provider's certificates are pinned keys: their expiry and
//!   revocation are not checked.
//! - Without signed metadata, trust in the identity provider is only as
//!   good as the channel the metadata came over.
//! - The implementation has been tested against xmlsec1 / libxml2 and an
//!   attack corpus; it has not been independently reviewed.

mod binding;
mod codec;
mod dsig;
mod encryption;
mod error;
#[cfg(all(test, feature = "test-util"))]
mod fuzz_tests;
mod metadata;
mod model;
pub(crate) mod response;
mod sp;
mod store;
mod time;
pub mod xml;

pub use binding::{MAX_RELAY_STATE_BYTES, PostForm};
pub use dsig::algorithms::{DigestMethod, XmlSignatureAlgorithm, XmlSignaturePolicy};
pub use encryption::{DecryptionKey, RsaOaepDecryptionKey};
pub use error::SamlError;
pub use metadata::{
    Binding, DEFAULT_MAX_METADATA_BYTES, Endpoint, IdentityProvider, IdentityProviderBuilder,
};
pub use model::{
    AttributeValue, AuthnStatement, NameId, SamlAttribute, SignedElement, VerifiedAssertion,
};
pub use sp::{
    AuthnRequest, AuthnRequestDelivery, AuthnRequestOptions, DEFAULT_CLOCK_SKEW,
    DEFAULT_MAX_RESPONSE_AGE, DEFAULT_REQUEST_LIFETIME, RequestBinding, ServiceProvider,
    ServiceProviderBuilder, SignatureRequirement, name_id_format,
};
pub use store::{DEFAULT_STORE_CAPACITY, InMemorySamlStore, PendingRequest, SamlStateStore};

#[cfg(feature = "test-util")]
pub(crate) mod test_support {
    //! Crate-internal access for the mock identity provider.
    pub(crate) use super::binding::{RedirectMessage, decode_redirect};
    pub(crate) use super::codec::{
        decode_base64, ecdsa_fixed_to_der, encode_base64, escape_attribute, escape_text,
    };
    pub(crate) use super::dsig::algorithms::{DigestMethod, XmlSignatureAlgorithm};
    pub(crate) use super::dsig::sign::{Template, sign_template};
    pub(crate) use super::dsig::verify::{signature_child, verify_enveloped};
    pub(crate) use super::encryption::encrypt_assertion;
    pub(crate) use super::time::format_datetime;
}
