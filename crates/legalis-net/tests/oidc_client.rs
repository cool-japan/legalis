//! OpenID Connect relying party against the mock identity provider: the
//! authorization-code flow with PKCE, the three client authentication
//! methods, ID-token verification (EdDSA and ES256), key rotation, and one
//! test per identity-provider misbehaviour.

use std::sync::Arc;
use std::time::Duration;

use legalis_crypto::jwt::JwsAlgorithm;
use legalis_net::NetError;
use legalis_net::http::RetryPolicy;
use legalis_net::oidc::{
    AuthorizationResponse, ClientAuth, OidcClient, OidcError, PkceVerifier, TokenSet,
};
use legalis_net::test_util::ManualClock;
use legalis_net::test_util::oidc::{IdpMisbehaviour, MockIdentityProvider};

const SECRET: &str = "s3cret:with+plus/and space";
const REDIRECT: &str = "https://app.example/callback";

fn clock() -> Arc<ManualClock> {
    // Wall time near the mock's tokens (the mock reads the same clock).
    Arc::new(ManualClock::starting_at(
        std::time::UNIX_EPOCH + Duration::from_secs(1_800_000_000),
    ))
}

fn start(alg: JwsAlgorithm, auth: &str, clock: &Arc<ManualClock>) -> MockIdentityProvider {
    let secret = (auth != "none").then_some(SECRET);
    MockIdentityProvider::builder()
        .algorithm(alg)
        .client("app", secret, auth, REDIRECT)
        .clock(clock.clone())
        .start()
        .expect("mock IdP")
}

async fn client(
    idp: &MockIdentityProvider,
    auth: ClientAuth,
    clock: &Arc<ManualClock>,
) -> Result<OidcClient, NetError> {
    OidcClient::builder(&idp.issuer(), "app")
        .client_auth(auth)
        .redirect_uri(REDIRECT)
        .scopes(&["openid", "email"])
        .http_options(idp.client_options())
        .retry_policy(RetryPolicy::no_retries())
        .clock(clock.clone())
        .allowed_algorithms(&[JwsAlgorithm::EdDsa, JwsAlgorithm::Es256])
        .discover()
        .await
}

async fn login(
    idp: &MockIdentityProvider,
    client: &OidcClient,
    user: &str,
) -> Result<TokenSet, NetError> {
    let (url, pending) = client.authorization_url()?;
    let redirect = idp.authorize(&url, user)?;
    let response = AuthorizationResponse::from_redirect_url(&redirect)?;
    client.exchange_code(pending, &response).await
}

fn oidc_error(result: &Result<impl std::fmt::Debug, NetError>) -> &OidcError {
    match result {
        Err(error) => match error.as_oidc() {
            Some(oidc) => oidc,
            None => panic!("not an OIDC error: {error:?}"),
        },
        Ok(value) => panic!("expected an error, got {value:?}"),
    }
}

#[test]
fn pkce_matches_rfc7636_appendix_b() {
    let octets = [
        116, 24, 223, 180, 151, 153, 224, 37, 79, 250, 96, 125, 216, 173, 187, 186, 22, 212, 37,
        77, 105, 214, 191, 240, 91, 88, 5, 88, 83, 132, 141, 121,
    ];
    let verifier = PkceVerifier::from_bytes(octets);
    assert_eq!(
        verifier.expose(),
        "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"
    );
    assert_eq!(
        verifier.challenge_s256(),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
    assert!(!format!("{verifier:?}").contains("dBjf"));
}

#[tokio::test]
async fn code_flow_with_each_client_authentication_method() -> Result<(), NetError> {
    for (alg, method, auth) in [
        (
            JwsAlgorithm::EdDsa,
            "client_secret_basic",
            ClientAuth::secret_basic(SECRET),
        ),
        (
            JwsAlgorithm::Es256,
            "client_secret_post",
            ClientAuth::secret_post(SECRET),
        ),
        (JwsAlgorithm::EdDsa, "none", ClientAuth::None),
    ] {
        let clock = clock();
        let idp = start(alg, method, &clock);
        let client = client(&idp, auth, &clock).await?;
        let tokens = login(&idp, &client, "alice").await?;
        let claims = tokens.id_token_claims().expect("ID token");
        assert_eq!(claims.subject(), "alice", "{method}");
        assert_eq!(claims.issuer(), idp.issuer());
        assert_eq!(claims.algorithm(), alg);
        assert!(tokens.refresh_token().is_some());

        // The token request carried PKCE and the right authentication.
        let token_request = idp.token_requests().pop().expect("token request");
        let body = token_request.body_text();
        assert!(body.contains("code_verifier="), "{body}");
        assert!(body.contains("grant_type=authorization_code"));
        match method {
            "client_secret_basic" => {
                assert!(token_request.header("authorization").is_some());
                assert!(!body.contains("client_secret"));
            }
            "client_secret_post" => {
                assert!(token_request.header("authorization").is_none());
                assert!(body.contains("client_secret="));
            }
            _ => {
                assert!(token_request.header("authorization").is_none());
                assert!(!body.contains("client_secret"));
                assert!(body.contains("client_id=app"));
            }
        }
        // Secrets and tokens never show in Debug output.
        let shown = format!("{tokens:?} {client:?}");
        assert!(!shown.contains(tokens.access_token()), "{shown}");
        assert!(!shown.contains("s3cret"), "{shown}");

        // UserInfo with subject check, refresh, logout URL.
        let info = client.userinfo(&tokens).await?;
        assert_eq!(info.subject(), "alice");
        assert_eq!(info.claims()["email"], "alice@idp.example");
        let refreshed = client.refresh(&tokens).await?;
        assert_ne!(refreshed.access_token(), tokens.access_token());
        let logout = client.logout_url(&tokens, Some("https://app.example/bye"), Some("st"))?;
        assert!(
            logout
                .as_str()
                .starts_with(&format!("{}/logout?", idp.issuer()))
        );
        assert!(logout.as_str().contains("id_token_hint="));
        assert!(!format!("{logout:?}").contains(tokens.id_token().unwrap_or("-")));
    }
    Ok(())
}

#[tokio::test]
async fn authorization_codes_are_single_use_and_never_retried() -> Result<(), NetError> {
    let clock = clock();
    let idp = start(JwsAlgorithm::EdDsa, "client_secret_basic", &clock);
    let client = client(&idp, ClientAuth::secret_basic(SECRET), &clock).await?;
    let (url, pending) = client.authorization_url()?;
    let redirect = idp.authorize(&url, "alice")?;
    let response = AuthorizationResponse::from_redirect_url(&redirect)?;
    let second_pending = pending.clone();
    client.exchange_code(pending, &response).await?;
    let replay = client.exchange_code(second_pending, &response).await;
    assert!(matches!(
        oidc_error(&replay),
        OidcError::TokenEndpoint { error, .. } if error == "invalid_grant"
    ));
    Ok(())
}

#[tokio::test]
async fn state_mismatch_and_error_responses_are_rejected() -> Result<(), NetError> {
    let clock = clock();
    let idp = start(JwsAlgorithm::EdDsa, "client_secret_basic", &clock);
    let client = client(&idp, ClientAuth::secret_basic(SECRET), &clock).await?;
    let (url_a, pending_a) = client.authorization_url()?;
    let (url_b, _pending_b) = client.authorization_url()?;
    assert_ne!(url_a, url_b);
    let redirect_b = idp.authorize(&url_b, "alice")?;
    let response_b = AuthorizationResponse::from_redirect_url(&redirect_b)?;
    let crossed = client.exchange_code(pending_a, &response_b).await;
    assert!(matches!(oidc_error(&crossed), OidcError::StateMismatch));
    assert!(idp.token_requests().is_empty(), "nothing may be sent");

    let denied = AuthorizationResponse::from_redirect_url(
        "https://app.example/callback?error=access_denied&error_description=no&state=x",
    );
    assert!(matches!(
        oidc_error(&denied),
        OidcError::AuthorizationDenied { error, .. } if error == "access_denied"
    ));
    Ok(())
}

#[tokio::test]
async fn discovery_requires_an_exact_issuer() -> Result<(), NetError> {
    let clock = clock();
    let idp = start(JwsAlgorithm::EdDsa, "client_secret_basic", &clock);
    idp.misbehave(IdpMisbehaviour::DiscoveryIssuer);
    let result = client(&idp, ClientAuth::secret_basic(SECRET), &clock).await;
    assert!(matches!(
        oidc_error(&result),
        OidcError::IssuerMismatch { .. }
    ));

    // A trailing slash on the configured issuer is not the same issuer.
    idp.behave();
    let result = OidcClient::builder(&format!("{}/", idp.issuer()), "app")
        .http_options(idp.client_options())
        .discover()
        .await;
    assert!(matches!(
        oidc_error(&result),
        OidcError::IssuerMismatch { .. }
    ));
    Ok(())
}

async fn rejected(misbehaviour: IdpMisbehaviour, alg: JwsAlgorithm) -> OidcError {
    let clock = clock();
    let idp = start(alg, "client_secret_basic", &clock);
    let client = client(&idp, ClientAuth::secret_basic(SECRET), &clock)
        .await
        .expect("client");
    // A first, normal login fills the JWKS cache and the replay store.
    login(&idp, &client, "alice").await.expect("normal login");
    idp.misbehave(misbehaviour);
    let result = login(&idp, &client, "alice").await;
    match result {
        Err(error) => error
            .as_oidc()
            .cloned()
            .unwrap_or_else(|| panic!("not an OIDC error: {error:?}")),
        Ok(tokens) => panic!("{misbehaviour:?} accepted: {tokens:?}"),
    }
}

#[tokio::test]
async fn every_misbehaviour_is_caught() {
    use IdpMisbehaviour as M;
    for alg in [JwsAlgorithm::EdDsa, JwsAlgorithm::Es256] {
        let e = rejected(M::WrongIssuer, alg).await;
        assert!(matches!(e, OidcError::IdTokenClaims { .. }), "{e:?}");
        let e = rejected(M::WrongAudience, alg).await;
        assert!(matches!(e, OidcError::IdTokenClaims { .. }), "{e:?}");
        let e = rejected(M::Expired, alg).await;
        assert!(matches!(e, OidcError::IdTokenClaims { .. }), "{e:?}");
        let e = rejected(M::IssuedInFuture, alg).await;
        assert!(matches!(e, OidcError::IdTokenClaims { .. }), "{e:?}");
        let e = rejected(M::BadSignature, alg).await;
        assert!(matches!(e, OidcError::IdTokenSignature { .. }), "{e:?}");
        let e = rejected(M::ReplayedNonce, alg).await;
        assert!(matches!(e, OidcError::NonceMismatch), "{e:?}");
        let e = rejected(M::MissingNonce, alg).await;
        assert!(matches!(e, OidcError::NonceMismatch), "{e:?}");
        let e = rejected(M::AlgNone, alg).await;
        assert!(matches!(e, OidcError::IdTokenSignature { .. }), "{e:?}");
        let e = rejected(M::HmacWithClientSecret, alg).await;
        assert!(matches!(e, OidcError::IdTokenSignature { .. }), "{e:?}");
        let e = rejected(M::WrongAtHash, alg).await;
        assert!(matches!(e, OidcError::AtHashMismatch), "{e:?}");
        let e = rejected(M::ExtraAudienceWithoutAzp, alg).await;
        assert!(matches!(e, OidcError::IdTokenRejected { .. }), "{e:?}");
        let e = rejected(M::WrongAzp, alg).await;
        assert!(matches!(e, OidcError::IdTokenRejected { .. }), "{e:?}");
        let e = rejected(M::UnknownSigningKey, alg).await;
        assert!(matches!(e, OidcError::IdTokenSignature { .. }), "{e:?}");
        let e = rejected(M::MissingIdToken, alg).await;
        assert!(matches!(e, OidcError::MissingIdToken), "{e:?}");
        let e = rejected(M::IssuerParameter, alg).await;
        assert!(matches!(e, OidcError::IssuerParameterMismatch), "{e:?}");
        let e = rejected(M::TokenEndpointRedirect, alg).await;
        assert!(matches!(e, OidcError::UnexpectedRedirect { .. }), "{e:?}");
        let e = rejected(M::MalformedTokenResponse, alg).await;
        assert!(matches!(e, OidcError::InvalidTokenResponse { .. }), "{e:?}");
    }
}

#[tokio::test]
async fn userinfo_subject_must_match() -> Result<(), NetError> {
    let clock = clock();
    let idp = start(JwsAlgorithm::EdDsa, "client_secret_basic", &clock);
    let client = client(&idp, ClientAuth::secret_basic(SECRET), &clock).await?;
    let tokens = login(&idp, &client, "alice").await?;
    idp.misbehave(IdpMisbehaviour::UserInfoSubject);
    let info = client.userinfo(&tokens).await;
    assert!(matches!(oidc_error(&info), OidcError::SubjectMismatch));
    Ok(())
}

#[tokio::test]
async fn key_rotation_refetches_once_and_is_rate_limited() -> Result<(), NetError> {
    let clock = clock();
    let idp = start(JwsAlgorithm::Es256, "client_secret_basic", &clock);
    let client = client(&idp, ClientAuth::secret_basic(SECRET), &clock).await?;
    login(&idp, &client, "alice").await?;
    assert_eq!(idp.jwks_fetches(), 1);

    // New key with a new kid: one refetch, then success.
    idp.rotate_keys()?;
    login(&idp, &client, "alice").await?;
    assert_eq!(idp.jwks_fetches(), 2);
    login(&idp, &client, "alice").await?;
    assert_eq!(idp.jwks_fetches(), 2, "the refreshed set is cached");

    // Tokens signed by a key the IdP never publishes: one refetch is
    // allowed per interval, a second unknown kid right after is not.
    idp.misbehave(IdpMisbehaviour::UnknownSigningKey);
    assert!(login(&idp, &client, "alice").await.is_err());
    assert_eq!(
        idp.jwks_fetches(),
        2,
        "refetched too soon after the rotation"
    );
    clock.advance(Duration::from_secs(120));
    assert!(login(&idp, &client, "alice").await.is_err());
    assert_eq!(idp.jwks_fetches(), 3);
    assert!(login(&idp, &client, "alice").await.is_err());
    assert_eq!(idp.jwks_fetches(), 3, "rate limited");

    // A bad signature with a known kid never triggers a refetch.
    idp.misbehave(IdpMisbehaviour::BadSignature);
    clock.advance(Duration::from_secs(120));
    assert!(login(&idp, &client, "alice").await.is_err());
    assert_eq!(idp.jwks_fetches(), 3);
    Ok(())
}

#[tokio::test]
async fn token_endpoint_failures_are_typed() -> Result<(), NetError> {
    let clock = clock();
    let idp = start(JwsAlgorithm::EdDsa, "client_secret_basic", &clock);

    // Wrong client secret: OAuth error invalid_client, no secret in text.
    let wrong = client(&idp, ClientAuth::secret_basic("not-the-secret"), &clock).await?;
    let result = login(&idp, &wrong, "alice").await;
    match oidc_error(&result) {
        OidcError::TokenEndpoint { status, error, .. } => {
            assert_eq!(*status, 401);
            assert_eq!(error, "invalid_client");
        }
        other => panic!("{other:?}"),
    }
    let text = format!(
        "{:?} {}",
        result,
        result
            .as_ref()
            .err()
            .map(ToString::to_string)
            .unwrap_or_default()
    );
    assert!(!text.contains("not-the-secret"), "{text}");

    // Server error and timeout.
    let client = client(&idp, ClientAuth::secret_basic(SECRET), &clock).await?;
    idp.misbehave(IdpMisbehaviour::TokenEndpointStatus(503));
    let result = login(&idp, &client, "alice").await;
    assert!(matches!(
        oidc_error(&result),
        OidcError::TokenEndpoint { status: 503, .. }
    ));

    idp.misbehave(IdpMisbehaviour::TokenEndpointDelay(Duration::from_secs(3)));
    let slow = OidcClient::builder(&idp.issuer(), "app")
        .client_auth(ClientAuth::secret_basic(SECRET))
        .redirect_uri(REDIRECT)
        .http_options(idp.client_options())
        .attempt_timeout(Duration::from_millis(200))
        .clock(clock.clone())
        .allowed_algorithms(&[JwsAlgorithm::EdDsa])
        .discover()
        .await?;
    let result = login(&idp, &slow, "alice").await;
    assert!(matches!(result, Err(ref e) if e.is_timeout()), "{result:?}");
    Ok(())
}

#[tokio::test]
async fn configuration_is_required() {
    let missing = OidcClient::builder("https://idp.example", "app")
        .allowed_algorithms(&[])
        .discover()
        .await;
    assert!(
        matches!(missing, Err(ref e) if e.is_not_configured()),
        "{missing:?}"
    );
}
