//! The front-channel half of the authorization-code flow: the pending
//! authorization kept by the client between redirect and callback, and the
//! parsed callback.

use std::fmt;

use super::error::OidcError;
use super::form;
use super::pkce::PkceVerifier;
use crate::error::NetError;
use crate::redact::REDACTED;

/// What the client must remember between sending the user to the provider
/// and receiving the callback: `state`, `nonce` and the PKCE verifier.
///
/// Store it server-side (in the user's session) and hand it to
/// [`super::OidcClient::exchange_code`], which consumes it, so that one
/// authorization can complete at most once per stored value. `Debug`
/// output hides the nonce and the verifier.
#[derive(Clone, PartialEq, Eq)]
pub struct PendingAuthorization {
    pub(crate) state: String,
    pub(crate) nonce: String,
    pub(crate) verifier: PkceVerifier,
    pub(crate) redirect_uri: String,
}

impl fmt::Debug for PendingAuthorization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingAuthorization")
            .field("state", &self.state)
            .field("nonce", &REDACTED)
            .field("verifier", &self.verifier)
            .field("redirect_uri", &self.redirect_uri)
            .finish()
    }
}

impl PendingAuthorization {
    /// Rebuild a pending authorization from stored parts.
    pub fn from_parts(
        state: impl Into<String>,
        nonce: impl Into<String>,
        verifier: PkceVerifier,
        redirect_uri: impl Into<String>,
    ) -> Self {
        Self {
            state: state.into(),
            nonce: nonce.into(),
            verifier,
            redirect_uri: redirect_uri.into(),
        }
    }

    /// The `state` value sent to the provider.
    pub fn state(&self) -> &str {
        &self.state
    }

    /// The `nonce` value sent to the provider.
    pub fn nonce(&self) -> &str {
        &self.nonce
    }

    /// The PKCE verifier.
    pub fn verifier(&self) -> &PkceVerifier {
        &self.verifier
    }

    /// The redirect URI used.
    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }
}

/// A successful authorization response (the callback's query).
///
/// ```
/// use legalis_net::oidc::AuthorizationResponse;
///
/// let ok = AuthorizationResponse::from_redirect_url("https://app.example/cb?code=abc&state=xyz")?;
/// assert_eq!(ok.state(), "xyz");
/// let denied = AuthorizationResponse::from_redirect_url("https://app.example/cb?error=access_denied&state=xyz");
/// assert!(denied.is_err());
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct AuthorizationResponse {
    pub(crate) code: String,
    pub(crate) state: String,
    pub(crate) iss: Option<String>,
}

impl fmt::Debug for AuthorizationResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthorizationResponse")
            .field("code", &REDACTED)
            .field("state", &self.state)
            .field("iss", &self.iss)
            .finish()
    }
}

impl AuthorizationResponse {
    /// Parse the full redirect URL the provider sent the user to.
    ///
    /// # Errors
    ///
    /// As [`Self::from_query`].
    pub fn from_redirect_url(url: &str) -> Result<Self, NetError> {
        let without_fragment = url.split('#').next().unwrap_or_default();
        let query = without_fragment
            .split_once('?')
            .map(|(_, q)| q)
            .unwrap_or_default();
        Self::from_query(query)
    }

    /// Parse the callback's query string (without `?`).
    ///
    /// # Errors
    ///
    /// [`NetError::Oidc`]: [`OidcError::AuthorizationDenied`] for an error
    /// response; [`NetError::InvalidRequest`] when `code` or `state` is
    /// missing or repeated.
    pub fn from_query(query: &str) -> Result<Self, NetError> {
        let pairs = form::decode(query);
        let single = |name: &str| -> Result<Option<String>, NetError> {
            let mut values = pairs.iter().filter(|(n, _)| n == name).map(|(_, v)| v);
            let first = values.next().cloned();
            if values.next().is_some() {
                return Err(NetError::invalid_request(format!(
                    "authorization response repeats {name}"
                )));
            }
            Ok(first)
        };
        if let Some(error) = single("error")? {
            return Err(OidcError::AuthorizationDenied {
                error,
                description: single("error_description")?,
            }
            .into());
        }
        let code = single("code")?
            .ok_or_else(|| NetError::invalid_request("authorization response without code"))?;
        let state = single("state")?
            .ok_or_else(|| NetError::invalid_request("authorization response without state"))?;
        Ok(Self {
            code,
            state,
            iss: single("iss")?,
        })
    }

    /// The `state` value.
    pub fn state(&self) -> &str {
        &self.state
    }

    /// The `iss` parameter (RFC 9207), when the provider sends it.
    pub fn issuer(&self) -> Option<&str> {
        self.iss.as_deref()
    }
}
