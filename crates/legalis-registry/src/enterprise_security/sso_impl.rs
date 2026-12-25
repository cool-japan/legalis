//! [`SsoManager`] on `legalis_net::oidc` (OpenID Connect Core 1.0,
//! authorization-code flow with PKCE, RFC 7636) and `legalis_net::saml`
//! (SAML 2.0 Web Browser SSO, feature `saml`).
//!
//! A login is two calls. [`SsoManager::begin_login`] returns the URL to send
//! the browser to and a [`LoginRequest::session_binding`]: the OpenID Connect
//! `state` or the SAML `AuthnRequest` ID. The caller keeps the binding in the
//! user's own session (an `HttpOnly`, `SameSite`, `Secure` cookie or a
//! server-side session) and passes it to [`SsoManager::complete_login`] with
//! the callback. A callback is accepted only for the binding of the session
//! it arrives in, once; so a response started by somebody else cannot be
//! posted into a victim's session (login CSRF).
//!
//! Everything the identity provider says is checked by legalis-net: for
//! OpenID Connect the issuer (byte for byte), the `state` (constant time),
//! the PKCE verifier, the ID token's signature against the provider's JWKS,
//! `iss`, `aud`, `exp`, `nonce`; for SAML the XML signature with the pinned
//! identity-provider certificates, audience, recipient, `InResponseTo`,
//! validity and replay. Unsolicited SAML responses are refused.

use std::collections::VecDeque;

use legalis_net::http::{Clock as NetClock, HttpClientOptions};
use legalis_net::oidc::{AuthorizationResponse, ClientAuth, OidcClient, PendingAuthorization};

use super::*;
use crate::error::{ServiceError, ServiceResult};
use crate::runtime::block_on_dedicated;

/// The error text of the deprecated `initiate_login` when a login could be
/// started.
pub(super) const INITIATE_LOGIN_REFUSED: &str = "invalid input: initiate_login returns only a URL \
     and would lose the session binding; use SsoManager::begin_login and keep \
     LoginRequest::session_binding in the user's session";

/// The error text of the deprecated `handle_callback`.
pub(super) const HANDLE_CALLBACK_REFUSED: &str = "invalid input: handle_callback receives only a \
     code, without the state that binds it to the user's session; use SsoManager::complete_login";

/// The most logins that may be pending at once; beyond it the oldest is
/// dropped (it can no longer complete).
pub const MAX_PENDING_LOGINS: usize = 10_000;

/// Connection settings of an identity provider that [`SsoConfig`] has no
/// fields for: the HTTP client options (trust anchors, proxies, timeouts),
/// the clock used to check token and assertion times, and whether a
/// plain-`http` issuer is allowed (a test server only).
#[derive(Debug, Clone, Default)]
pub struct SsoProviderOptions {
    http: Option<HttpClientOptions>,
    clock: Option<Arc<dyn NetClock>>,
    allow_insecure_http: bool,
}

impl SsoProviderOptions {
    /// Default options: HTTPS, Mozilla roots, system clock.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The HTTP client options for discovery, token and key requests.
    #[must_use]
    pub fn http_options(mut self, options: HttpClientOptions) -> Self {
        self.http = Some(options);
        self
    }

    /// The clock for `exp` / `iat` / `nbf` and SAML validity checks.
    #[must_use]
    pub fn clock(mut self, clock: Arc<dyn NetClock>) -> Self {
        self.clock = Some(clock);
        self
    }

    /// Allow a plain-`http` OpenID Connect issuer (never in production).
    #[must_use]
    pub fn allow_insecure_http(mut self, allow: bool) -> Self {
        self.allow_insecure_http = allow;
        self
    }
}

/// A started login: where to send the browser, and the value to keep in
/// the user's session until the callback arrives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginRequest {
    provider: SsoProvider,
    url: String,
    session_binding: String,
}

impl LoginRequest {
    /// The provider of this login.
    pub fn provider(&self) -> SsoProvider {
        self.provider
    }

    /// The URL to redirect the browser to (OpenID Connect authorization
    /// request, or SAML HTTP-Redirect `AuthnRequest`).
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The value to keep in the user's own session and hand to
    /// [`SsoManager::complete_login`]: the OpenID Connect `state` or the SAML
    /// request ID. Not a secret, but it must not come from the callback.
    pub fn session_binding(&self) -> &str {
        &self.session_binding
    }
}

/// The discovered and pending state of the manager.
#[derive(Default)]
pub(super) struct SsoRuntime {
    options: HashMap<SsoProvider, SsoProviderOptions>,
    oidc: Option<Arc<OidcClient>>,
    pending: HashMap<String, PendingAuthorization>,
    order: VecDeque<String>,
    #[cfg(feature = "saml")]
    saml: Option<saml::SamlRuntime>,
}

impl SsoRuntime {
    fn remember(&mut self, pending: PendingAuthorization) {
        let state = pending.state().to_string();
        if self.pending.insert(state.clone(), pending).is_none() {
            self.order.push_back(state);
        }
        while self.order.len() > MAX_PENDING_LOGINS {
            if let Some(oldest) = self.order.pop_front() {
                self.pending.remove(&oldest);
            }
        }
    }

    fn take(&mut self, binding: &str) -> Option<PendingAuthorization> {
        let pending = self.pending.remove(binding)?;
        self.order.retain(|state| state != binding);
        Some(pending)
    }
}

fn oauth2_refused() -> ServiceError {
    ServiceError::unsupported(
        "sign-on with plain OAuth 2.0: it authorizes access but does not identify the user \
         (RFC 6749 has no identity token); configure the provider as OpenID Connect",
    )
}

/// A claim value as text (strings as they are, other JSON as JSON).
fn claim_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

impl SsoManager {
    /// Register an SSO configuration with connection options (see
    /// [`SsoProviderOptions`]). Replaces an earlier registration for the
    /// same provider and drops its discovered metadata and pending logins.
    pub fn register_provider_with(&self, config: SsoConfig, options: SsoProviderOptions) {
        let provider = config.provider;
        lock(&self.configs).insert(provider, config);
        let mut runtime = lock(&self.runtime);
        runtime.options.insert(provider, options);
        if provider == SsoProvider::OIDC {
            runtime.oidc = None;
            runtime.pending.clear();
            runtime.order.clear();
        }
    }

    fn config(&self, provider: SsoProvider) -> ServiceResult<SsoConfig> {
        lock(&self.configs)
            .get(&provider)
            .cloned()
            .ok_or_else(|| ServiceError::not_configured(format!("SSO provider {provider:?}")))
    }

    /// Whether a login with `provider` could be started (no network).
    pub(super) fn preflight(&self, provider: SsoProvider) -> ServiceResult<()> {
        match provider {
            SsoProvider::OAuth2 => Err(oauth2_refused()),
            SsoProvider::OIDC => self.config(provider).map(|_| ()),
            SsoProvider::SAML => self.saml_preflight(),
        }
    }

    /// Start a login: build the authorization request (OpenID Connect:
    /// discovery on first use, fresh `state`, `nonce` and PKCE S256
    /// challenge; SAML: a fresh `AuthnRequest` over HTTP-Redirect).
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] for a provider that is not
    /// registered (for SAML: whose identity provider is not registered);
    /// [`ServiceError::Unsupported`] for OAuth 2.0 and, without the feature
    /// `saml`, for SAML; network and protocol errors of discovery (an issuer
    /// that does not match, an endpoint that is not `https`).
    pub fn begin_login(&self, provider: SsoProvider) -> ServiceResult<LoginRequest> {
        match provider {
            SsoProvider::OAuth2 => Err(oauth2_refused()),
            SsoProvider::OIDC => {
                let client = self.oidc_client()?;
                let (url, pending) = client.authorization_url()?;
                let session_binding = pending.state().to_string();
                lock(&self.runtime).remember(pending);
                Ok(LoginRequest {
                    provider,
                    url,
                    session_binding,
                })
            }
            SsoProvider::SAML => self.begin_saml_login(),
        }
    }

    /// Finish a login started by [`SsoManager::begin_login`].
    ///
    /// For OpenID Connect `callback` is the redirect URL the browser
    /// arrived at (or its query string) and `session_binding` the value kept
    /// in the user's session. The pending login is consumed whatever the
    /// outcome. For SAML use `SsoManager::complete_saml_login` (feature `saml`; the
    /// response is a POST body, not a URL).
    ///
    /// # Errors
    ///
    /// [`ServiceError::Refused`] when no login is pending for
    /// `session_binding` (unknown, already used or expired) or the provider
    /// sent no ID token; network errors carrying the OpenID Connect error:
    /// a `state` that does not match, an error response, a token that does
    /// not verify (signature, issuer, audience, expiry, nonce);
    /// [`ServiceError::InvalidInput`] for SAML and OAuth 2.0.
    pub fn complete_login(
        &self,
        provider: SsoProvider,
        callback: &str,
        session_binding: &str,
    ) -> ServiceResult<SsoUser> {
        match provider {
            SsoProvider::OIDC => {}
            SsoProvider::SAML => {
                return Err(ServiceError::invalid(
                    "a SAML response arrives by HTTP-POST: use SsoManager::complete_saml_login",
                ));
            }
            SsoProvider::OAuth2 => return Err(oauth2_refused()),
        }
        let client = lock(&self.runtime)
            .oidc
            .clone()
            .ok_or_else(|| ServiceError::Refused("no login is pending".to_string()))?;
        let pending = lock(&self.runtime).take(session_binding).ok_or_else(|| {
            ServiceError::Refused(
                "no login is pending for this session (unknown, used or expired)".to_string(),
            )
        })?;
        let response = if callback.contains("://") {
            AuthorizationResponse::from_redirect_url(callback)?
        } else {
            AuthorizationResponse::from_query(callback.trim_start_matches('?'))?
        };
        let tokens =
            block_on_dedicated(async move { client.exchange_code(pending, &response).await })??;
        let claims = tokens
            .id_token_claims()
            .ok_or_else(|| ServiceError::Refused("the provider sent no ID token".to_string()))?;
        let body = claims.claims();
        let mut user = SsoUser::new(
            claims.subject().to_string(),
            body.get("email")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string(),
            SsoProvider::OIDC,
        );
        user.name = body
            .get("name")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        if let Some(object) = body.as_object() {
            for (name, value) in object {
                user.claims.insert(name.clone(), claim_text(value));
            }
        }
        Ok(self.open_session(user))
    }

    fn open_session(&self, user: SsoUser) -> SsoUser {
        lock(&self.sessions).insert(Uuid::new_v4().to_string(), user.clone());
        user
    }

    fn oidc_client(&self) -> ServiceResult<Arc<OidcClient>> {
        if let Some(client) = lock(&self.runtime).oidc.clone() {
            return Ok(client);
        }
        let config = self.config(SsoProvider::OIDC)?;
        let options = lock(&self.runtime)
            .options
            .get(&SsoProvider::OIDC)
            .cloned()
            .unwrap_or_default();
        if config.client_id.is_empty() {
            return Err(ServiceError::not_configured("OpenID Connect client id"));
        }
        if config.redirect_url.is_empty() {
            return Err(ServiceError::not_configured("OpenID Connect redirect URL"));
        }
        let scopes: Vec<&str> = config.scopes.iter().map(String::as_str).collect();
        let mut builder = OidcClient::builder(&config.idp_url, &config.client_id)
            .client_auth(if config.client_secret.is_empty() {
                ClientAuth::None
            } else {
                ClientAuth::secret_basic(config.client_secret.clone())
            })
            .redirect_uri(&config.redirect_url)
            .scopes(&scopes)
            .allow_insecure_http(options.allow_insecure_http);
        if let Some(http) = options.http {
            builder = builder.http_options(http);
        }
        if let Some(clock) = options.clock {
            builder = builder.clock(clock);
        }
        let client = Arc::new(block_on_dedicated(builder.discover())??);
        lock(&self.runtime).oidc = Some(Arc::clone(&client));
        Ok(client)
    }

    /// The number of logins started and not yet completed.
    pub fn pending_logins(&self) -> usize {
        lock(&self.runtime).pending.len()
    }
}

#[cfg(not(feature = "saml"))]
impl SsoManager {
    fn saml_unsupported() -> ServiceError {
        ServiceError::unsupported("SAML 2.0 sign-on (enable the cargo feature `saml`)")
    }

    fn saml_preflight(&self) -> ServiceResult<()> {
        Err(Self::saml_unsupported())
    }

    fn begin_saml_login(&self) -> ServiceResult<LoginRequest> {
        Err(Self::saml_unsupported())
    }
}

#[cfg(feature = "saml")]
mod saml {
    use legalis_net::saml::{
        AuthnRequestOptions, IdentityProvider, InMemorySamlStore, SamlStateStore, ServiceProvider,
    };

    use super::*;

    /// The service provider and the one shared state store.
    pub(in crate::enterprise_security) struct SamlRuntime {
        sp: Arc<ServiceProvider>,
        store: Arc<dyn SamlStateStore>,
    }

    impl SsoManager {
        /// Register the SAML identity provider: its metadata with the
        /// signing certificates to trust (pinned: only these keys verify
        /// responses), with `config` naming this service provider
        /// (`sp_url` is the entity id, `redirect_url` the assertion
        /// consumer service). Pending requests and consumed assertions live
        /// in one in-memory store; every instance of a service must share
        /// one store, so a deployment with several instances uses
        /// [`SsoManager::register_saml_identity_provider_with_store`].
        ///
        /// # Errors
        ///
        /// [`ServiceError::InvalidInput`] for a configuration of another
        /// provider; the service provider's construction errors.
        pub fn register_saml_identity_provider(
            &self,
            config: SsoConfig,
            identity_provider: IdentityProvider,
        ) -> ServiceResult<()> {
            self.register_saml_identity_provider_with_store(
                config,
                identity_provider,
                Arc::new(InMemorySamlStore::default()),
                SsoProviderOptions::default(),
            )
        }

        /// [`SsoManager::register_saml_identity_provider`] with a shared
        /// state store and connection options (the clock).
        ///
        /// # Errors
        ///
        /// As for [`SsoManager::register_saml_identity_provider`].
        pub fn register_saml_identity_provider_with_store(
            &self,
            config: SsoConfig,
            identity_provider: IdentityProvider,
            store: Arc<dyn SamlStateStore>,
            options: SsoProviderOptions,
        ) -> ServiceResult<()> {
            if config.provider != SsoProvider::SAML {
                return Err(ServiceError::invalid("the configuration is not a SAML one"));
            }
            let mut builder = ServiceProvider::builder(&config.sp_url, &config.redirect_url)
                .identity_provider(identity_provider)
                .allow_unsolicited(false);
            if let Some(clock) = options.clock.clone() {
                builder = builder.clock(clock);
            }
            let sp = Arc::new(builder.build()?);
            lock(&self.configs).insert(SsoProvider::SAML, config);
            let mut runtime = lock(&self.runtime);
            runtime.options.insert(SsoProvider::SAML, options);
            runtime.saml = Some(SamlRuntime { sp, store });
            Ok(())
        }

        fn saml_runtime(&self) -> ServiceResult<(Arc<ServiceProvider>, Arc<dyn SamlStateStore>)> {
            lock(&self.runtime)
                .saml
                .as_ref()
                .map(|saml| (Arc::clone(&saml.sp), Arc::clone(&saml.store)))
                .ok_or_else(|| {
                    ServiceError::not_configured(
                        "SAML identity provider with pinned signing certificates \
                         (SsoManager::register_saml_identity_provider)",
                    )
                })
        }

        pub(super) fn saml_preflight(&self) -> ServiceResult<()> {
            self.saml_runtime().map(|_| ())
        }

        pub(super) fn begin_saml_login(&self) -> ServiceResult<LoginRequest> {
            let (sp, store) = self.saml_runtime()?;
            let request = block_on_dedicated(async move {
                sp.authn_request(store.as_ref(), &AuthnRequestOptions::new())
                    .await
            })??;
            let url = request
                .redirect_url()
                .ok_or_else(|| {
                    ServiceError::not_configured(
                        "an HTTP-Redirect single sign-on endpoint of the identity provider",
                    )
                })?
                .to_string();
            Ok(LoginRequest {
                provider: SsoProvider::SAML,
                url,
                session_binding: request.id().to_string(),
            })
        }

        /// Finish a SAML login: `saml_response` and `relay_state` are the
        /// `SAMLResponse` and `RelayState` fields of the POST to the
        /// assertion consumer service, `session_binding` the request ID kept
        /// in the user's session.
        ///
        /// # Errors
        ///
        /// [`ServiceError::NotConfigured`] without a registered identity
        /// provider; network errors carrying the `SamlError` of a response
        /// that does not verify (signature, untrusted key, audience,
        /// recipient, time, replay, another request ID).
        pub fn complete_saml_login(
            &self,
            saml_response: &str,
            relay_state: Option<&str>,
            session_binding: &str,
        ) -> ServiceResult<SsoUser> {
            let (sp, store) = self.saml_runtime()?;
            let assertion = sp.process_post_response_for(
                store.as_ref(),
                saml_response,
                relay_state,
                session_binding,
            )?;
            let attributes = assertion.attribute_map();
            let first = |names: &[&str]| {
                names
                    .iter()
                    .find_map(|name| attributes.get(*name).and_then(|values| values.first()))
                    .cloned()
            };
            let mut user = SsoUser::new(
                assertion.name_id().value().to_string(),
                first(&["email", "mail"]).unwrap_or_default(),
                SsoProvider::SAML,
            );
            user.name = first(&["displayName", "name", "cn"]);
            user.claims
                .insert("issuer".to_string(), assertion.issuer().to_string());
            for (name, values) in &attributes {
                user.claims.insert(name.clone(), values.join(","));
            }
            Ok(self.open_session(user))
        }
    }
}
