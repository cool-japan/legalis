//! Signing in with a real identity provider: OpenID Connect and SAML 2.0.

use super::{SsoProtocol, SsoSession};
use crate::governance::Principal;
use crate::runtime::NetClock;
use crate::service_error::{ServiceError, ServiceResult};
use chrono::{DateTime, Utc};
use legalis_core::clock::Clock;
use legalis_crypto::rand::random_token;
use legalis_net::NetError;
use legalis_net::oidc::{
    AuthorizationResponse, OidcClient, OidcClientBuilder, OidcError, PendingAuthorization,
};
use serde_json::Value;
use std::sync::Arc;

/// Under which names an identity provider says who somebody is.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AttributeNames {
    /// The name to show.
    pub display_name: String,
    /// The email address.
    pub email: String,
    /// The groups, from which [`rbac`](crate::governance::rbac) derives roles.
    pub groups: String,
}

impl AttributeNames {
    fn new(display_name: &str, email: &str, groups: &str) -> Self {
        Self {
            display_name: display_name.to_string(),
            email: email.to_string(),
            groups: groups.to_string(),
        }
    }

    /// `name`, `email` and `groups`: the claims of OpenID Connect, and the one
    /// that most providers use for groups.
    #[must_use]
    pub fn oidc() -> Self {
        Self::new("name", "email", "groups")
    }

    /// `displayName`, `mail` and `groups`.
    #[must_use]
    pub fn saml() -> Self {
        Self::new("displayName", "mail", "groups")
    }
}

/// A session with a random identifier.
fn session(
    protocol: SsoProtocol,
    principal: Principal,
    now: DateTime<Utc>,
    expires_at: Option<DateTime<Utc>>,
) -> ServiceResult<SsoSession> {
    let refuse = |why: &str| Err(ServiceError::Refused(format!("{protocol} sign-in: {why}")));
    let Some(expires_at) = expires_at else {
        return refuse("the identity provider does not say until when it is valid");
    };
    if expires_at <= now {
        return refuse("it is no longer valid");
    }
    Ok(SsoSession {
        session_id: random_token(32)?,
        protocol,
        principal,
        established_at: now,
        expires_at,
    })
}

/// Signing in with an OpenID Connect provider, by the authorization code flow
/// with PKCE of [`legalis_net::oidc`].
///
/// The provider signs its ID tokens. Accepted is one that verifies against the
/// published keys of the provider and is for this client, not expired, and for
/// the sign-in that was begun (`state` and `nonce`).
///
/// ```no_run
/// use legalis_core::clock::SystemClock;
/// use legalis_diff::governance::sso::OidcSignIn;
/// use legalis_net::oidc::{ClientAuth, OidcClient};
/// use std::sync::Arc;
///
/// # async fn example(secret: String, redirected_to: &str) -> Result<(), Box<dyn std::error::Error>> {
/// let client = OidcClient::builder("https://idp.example", "legalis")
///     .client_auth(ClientAuth::secret_basic(secret))
///     .redirect_uri("https://app.example/callback")
///     .scopes(&["openid", "profile", "email", "groups"]);
/// let sign_in = OidcSignIn::discover(client, Arc::new(SystemClock)).await?;
///
/// // Keep `pending` in the browser session of the user and send the user to
/// // `url`. The provider sends the user back to the redirect URI.
/// let (url, pending) = sign_in.begin()?;
/// # let _ = url;
/// let session = sign_in.complete(pending, redirected_to).await?;
/// println!("{} is signed in", session.principal.subject);
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct OidcSignIn {
    client: OidcClient,
    clock: Arc<dyn Clock>,
    names: AttributeNames,
    user_info: bool,
}

impl OidcSignIn {
    /// Asks the provider for its configuration. The clock replaces the one of
    /// the builder.
    ///
    /// The connections belong to the Tokio runtime this runs on: use the
    /// result on the same one.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Refused`] when the configuration is for another issuer
    /// or invalid, [`ServiceError::Network`] when it cannot be had.
    pub async fn discover(client: OidcClientBuilder, clock: Arc<dyn Clock>) -> ServiceResult<Self> {
        let net_clock = Arc::new(NetClock(Arc::clone(&clock)));
        let client = client.clock(net_clock).discover().await;
        Ok(Self {
            client: client.map_err(oidc_error)?,
            clock,
            names: AttributeNames::oidc(),
            user_info: false,
        })
    }

    /// Reads who the user is from these claims.
    #[must_use]
    pub fn with_names(mut self, names: AttributeNames) -> Self {
        self.names = names;
        self
    }

    /// Also asks the UserInfo endpoint, for providers that do not put email
    /// address and groups into the ID token. What the ID token says counts
    /// first.
    #[must_use]
    pub fn with_user_info(mut self) -> Self {
        self.user_info = true;
        self
    }

    /// Begins a sign-in: the URL to send the user to, and what has to be kept
    /// in the session of the browser until the user comes back.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] without a redirect URI,
    /// [`ServiceError::Network`] without random numbers.
    pub fn begin(&self) -> ServiceResult<(String, PendingAuthorization)> {
        self.client.authorization_url().map_err(oidc_error)
    }

    /// Completes the sign-in that `pending` is from, with the URL that the
    /// provider sent the user to.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Refused`] when the user was refused, the answer is for
    /// another sign-in, or the ID token is not acceptable;
    /// [`ServiceError::Network`] when the provider cannot be asked.
    pub async fn complete(
        &self,
        pending: PendingAuthorization,
        redirected_to: &str,
    ) -> ServiceResult<SsoSession> {
        let answer = AuthorizationResponse::from_redirect_url(redirected_to).map_err(oidc_error)?;
        let tokens = self.client.exchange_code(pending, &answer).await;
        let tokens = tokens.map_err(oidc_error)?;
        let Some(id_token) = tokens.id_token_claims() else {
            return Err(ServiceError::Refused("OIDC sign-in: no ID token".into()));
        };
        let mut claims = id_token.claims().clone();
        if self.user_info {
            let info = self.client.userinfo(&tokens).await.map_err(oidc_error)?;
            add_missing(&mut claims, info.claims());
        }
        let expires_at = id_token
            .expires_at()
            .and_then(|seconds| DateTime::from_timestamp(i64::try_from(seconds).ok()?, 0));
        let principal = principal_of(id_token.subject(), &claims, &self.names);
        session(SsoProtocol::Oidc, principal, self.clock.now(), expires_at)
    }
}

/// Adds the claims of `more` that `claims` does not have. That an email address
/// is verified is only taken along with the address itself; that it is not, in
/// any case.
fn add_missing(claims: &mut Value, more: &Value) {
    let (Value::Object(claims), Value::Object(more)) = (claims, more) else {
        return;
    };
    let has_email = claims.contains_key("email");
    for (name, value) in more {
        let verified = name == "email_verified" && !is_unverified(value);
        if !(has_email && verified) {
            claims.entry(name).or_insert_with(|| value.clone());
        }
    }
}

/// The claims that are about the token or the sign-in, not about the user.
const PROTOCOL_CLAIMS: &[&str] = &[
    "iss",
    "sub",
    "aud",
    "exp",
    "iat",
    "nbf",
    "jti",
    "nonce",
    "azp",
    "at_hash",
    "c_hash",
    "s_hash",
    "auth_time",
    "acr",
    "amr",
    "sid",
    "email_verified",
];

/// Whether this value of `email_verified` says no. Some providers write the
/// truth value as a text.
fn is_unverified(verified: &Value) -> bool {
    !(verified.as_bool() == Some(true) || verified.as_str() == Some("true"))
}

/// Reads the claims. An email address that the provider calls unverified is
/// left out: anybody could have entered it.
fn principal_of(subject: &str, claims: &Value, names: &AttributeNames) -> Principal {
    let mut principal = Principal::new(subject);
    let Value::Object(claims) = claims else {
        return principal;
    };
    let unverified = claims.get("email_verified").is_some_and(is_unverified);
    for (name, value) in claims {
        if *name == names.groups {
            principal.groups = match value {
                Value::String(group) => vec![group.clone()],
                Value::Array(groups) => groups
                    .iter()
                    .filter_map(|group| group.as_str().map(str::to_string))
                    .collect(),
                _ => Vec::new(),
            };
            continue;
        }
        let text = match value {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            Value::Bool(truth) => truth.to_string(),
            _ => continue,
        };
        if *name == names.display_name {
            principal.display_name = text;
        } else if *name == names.email {
            principal.email = (!unverified).then_some(text);
        } else if !PROTOCOL_CLAIMS.contains(&name.as_str()) {
            principal.attributes.insert(name.clone(), text);
        }
    }
    principal
}

/// A refusal is one of the provider or of a check; everything else is a
/// problem of the network or the configuration.
fn oidc_error(err: NetError) -> ServiceError {
    match err.as_oidc() {
        Some(OidcError::TokenEndpoint { status, .. }) if *status >= 500 => err.into(),
        Some(_) => ServiceError::Refused(err.to_string()),
        None => net_error(err),
    }
}

fn net_error(err: NetError) -> ServiceError {
    match err {
        NetError::NotConfigured { .. } => ServiceError::not_configured(err.to_string()),
        err => err.into(),
    }
}

#[cfg(feature = "saml")]
pub use saml::SamlSignIn;

#[cfg(feature = "saml")]
mod saml {
    use super::*;
    use legalis_net::saml::{
        AuthnRequest, AuthnRequestOptions, SamlStateStore, ServiceProvider, ServiceProviderBuilder,
        VerifiedAssertion,
    };

    /// Signing in with a SAML 2.0 identity provider: the Web Browser SSO
    /// profile of [`legalis_net::saml`], with an answer by HTTP POST.
    ///
    /// Accepted is an assertion that the identity provider signed, for this
    /// service provider, still valid, not seen before, and in answer to the
    /// request that this browser session made. A sign-in that begins at the
    /// identity provider is refused.
    ///
    /// ```no_run
    /// use legalis_core::clock::SystemClock;
    /// use legalis_diff::governance::sso::SamlSignIn;
    /// use legalis_net::saml::{
    ///     AuthnRequestOptions, IdentityProvider, InMemorySamlStore, ServiceProvider,
    /// };
    /// use std::sync::Arc;
    ///
    /// # async fn example(metadata: &str, posted: &str, relay_state: Option<&str>)
    /// # -> Result<(), Box<dyn std::error::Error>> {
    /// let provider = ServiceProvider::builder("https://app.example", "https://app.example/acs")
    ///     .identity_provider(IdentityProvider::from_metadata(metadata, None)?);
    /// // All servers of the application must share one store.
    /// let store = Arc::new(InMemorySamlStore::default());
    /// let sign_in = SamlSignIn::new(provider, store, Arc::new(SystemClock))?;
    ///
    /// // Keep the id in the browser session and send the user to the URL. The
    /// // identity provider has the browser post `SAMLResponse` and `RelayState`.
    /// let request = sign_in.begin(&AuthnRequestOptions::new()).await?;
    /// let (id, _url) = (request.id().to_string(), request.redirect_url());
    /// let session = sign_in.complete(posted, relay_state, &id)?;
    /// println!("{} is signed in", session.principal.subject);
    /// # Ok(())
    /// # }
    /// ```
    #[derive(Debug)]
    pub struct SamlSignIn {
        provider: ServiceProvider,
        store: Arc<dyn SamlStateStore>,
        clock: Arc<dyn Clock>,
        names: AttributeNames,
    }

    impl SamlSignIn {
        /// Signs in with the identity provider of this service provider. The
        /// clock replaces the one of the builder, and unsolicited responses are
        /// switched off.
        ///
        /// # Errors
        ///
        /// [`ServiceError::NotConfigured`] or [`ServiceError::Network`] when
        /// something is missing or invalid in the builder.
        pub fn new(
            provider: ServiceProviderBuilder,
            store: Arc<dyn SamlStateStore>,
            clock: Arc<dyn Clock>,
        ) -> ServiceResult<Self> {
            let provider = provider
                .allow_unsolicited(false)
                .clock(Arc::new(NetClock(Arc::clone(&clock))))
                .build()
                .map_err(net_error)?;
            Ok(Self {
                provider,
                store,
                clock,
                names: AttributeNames::saml(),
            })
        }

        /// Reads who the user is from these attributes.
        #[must_use]
        pub fn with_names(mut self, names: AttributeNames) -> Self {
            self.names = names;
            self
        }

        /// The service provider, for example for its metadata.
        #[must_use]
        pub fn service_provider(&self) -> &ServiceProvider {
            &self.provider
        }

        /// Begins a sign-in. Keep [`AuthnRequest::id`] in the session of the
        /// browser and send the user to the identity provider with the request.
        ///
        /// # Errors
        ///
        /// [`ServiceError::NotConfigured`] when the identity provider wants
        /// signed requests and there is no key for that, or has no endpoint for
        /// the binding; [`ServiceError::Network`] when the store fails.
        pub async fn begin(&self, options: &AuthnRequestOptions) -> ServiceResult<AuthnRequest> {
            let request = self.provider.authn_request(self.store.as_ref(), options);
            request.await.map_err(saml_error)
        }

        /// Completes the sign-in with the form fields `SAMLResponse` and
        /// `RelayState` that the browser posted, and the id of the request from
        /// the session of this browser.
        ///
        /// The session ends when the identity provider says that its own does,
        /// and if it does not say so, with the validity of the assertion.
        ///
        /// # Errors
        ///
        /// [`ServiceError::Refused`] when the response is not acceptable;
        /// [`ServiceError::Network`] when the store fails.
        pub fn complete(
            &self,
            saml_response: &str,
            relay_state: Option<&str>,
            request_id: &str,
        ) -> ServiceResult<SsoSession> {
            let now = self.clock.now();
            let assertion = self
                .provider
                .process_post_response_for_at(
                    self.store.as_ref(),
                    saml_response,
                    relay_state,
                    request_id,
                    now.into(),
                )
                .map_err(saml_error)?;
            let expires_at = assertion
                .authn_statement()
                .session_not_on_or_after()
                .or(assertion.not_on_or_after())
                .map(DateTime::from);
            let principal = self.principal_of(&assertion);
            session(SsoProtocol::Saml2, principal, now, expires_at)
        }

        /// An attribute with several values, other than the groups, is left
        /// out: a [`Principal`] has room for one, and which would be a guess.
        fn principal_of(&self, assertion: &VerifiedAssertion) -> Principal {
            let mut principal = Principal::new(assertion.name_id().value());
            for (name, mut values) in assertion.attribute_map() {
                if name == self.names.groups {
                    principal.groups = values;
                } else if let (Some(value), true) = (values.pop(), values.is_empty()) {
                    if name == self.names.display_name {
                        principal.display_name = value;
                    } else if name == self.names.email {
                        principal.email = Some(value);
                    } else {
                        principal.attributes.insert(name, value);
                    }
                }
            }
            principal
        }
    }

    fn saml_error(err: NetError) -> ServiceError {
        match err.as_saml() {
            Some(_) => ServiceError::Refused(err.to_string()),
            None => net_error(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn claims_say_who_somebody_is() {
        let claims = json!({
            "iss": "https://idp.example", "sub": "42", "exp": 1, "name": "Alice Counsel",
            "email": "alice@example.org", "email_verified": true, "groups": ["editors", 7],
            "department": "tax", "level": 3, "address": {"country": "JP"},
        });
        let principal = principal_of("42", &claims, &AttributeNames::oidc());
        let expected = Principal::new("42")
            .with_display_name("Alice Counsel")
            .with_email("alice@example.org")
            .with_group("editors")
            .with_attribute("department", "tax")
            .with_attribute("level", "3");
        assert_eq!(principal, expected);

        let names = AttributeNames {
            groups: "roles".to_string(),
            ..AttributeNames::oidc()
        };
        let claims = json!({"roles": "one", "groups": ["not", "these"]});
        assert_eq!(principal_of("42", &claims, &names).groups, ["one"]);
    }

    #[test]
    fn an_unverified_email_address_is_not_taken_over() {
        for (verified, taken) in [
            (json!(true), true),
            (json!("true"), true),
            (json!(false), false),
            (json!("false"), false),
            (json!(null), false),
        ] {
            let claims = json!({"email": "ceo@example.org", "email_verified": verified});
            let principal = principal_of("42", &claims, &AttributeNames::oidc());
            assert_eq!(principal.email.is_some(), taken, "{claims}");
        }
        // The two endpoints do not vouch for each other's address.
        let mut claims = json!({"email": "ceo@example.org"});
        let more = json!({"email": "me@example.org", "email_verified": true, "name": "Me"});
        add_missing(&mut claims, &more);
        assert_eq!(claims, json!({"email": "ceo@example.org", "name": "Me"}));
        let mut claims = json!({"email": "ceo@example.org"});
        add_missing(&mut claims, &json!({"email_verified": false}));
        let principal = principal_of("42", &claims, &AttributeNames::oidc());
        assert_eq!(principal.email, None);
    }

    #[test]
    fn a_session_must_have_an_end() {
        let now = DateTime::from_timestamp(1_000, 0).expect("time");
        let new = |end| session(SsoProtocol::Oidc, Principal::new("a"), now, end);
        assert!(matches!(new(None), Err(ServiceError::Refused(_))));
        assert!(matches!(new(Some(now)), Err(ServiceError::Refused(_))));
        let later = DateTime::from_timestamp(1_001, 0);
        let (one, other) = (new(later).expect("ok"), new(later).expect("ok"));
        assert_ne!(one.session_id, other.session_id);
    }
}
