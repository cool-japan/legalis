//! `governance::sso` against the identity providers of legalis-net's tests:
//! real signatures, real HTTPS for OpenID Connect.

use chrono::{DateTime, Utc};
use legalis_core::clock::FixedClock;
use legalis_diff::governance::sso::{OidcSignIn, SsoProtocol, SsoSession};
use legalis_diff::service_error::{ServiceError, ServiceResult};
use legalis_net::http::RetryPolicy;
use legalis_net::oidc::{ClientAuth, OidcClient};
use legalis_net::test_util::ManualClock;
use legalis_net::test_util::oidc::{IdpMisbehaviour, MockIdentityProvider};
use std::sync::Arc;

const REDIRECT: &str = "https://app.example/callback";
const NOW: i64 = 1_800_000_000;

fn now() -> DateTime<Utc> {
    DateTime::from_timestamp(NOW, 0).expect("time")
}

fn clock() -> Arc<FixedClock> {
    Arc::new(FixedClock::new(now()))
}

fn oidc_provider() -> MockIdentityProvider {
    MockIdentityProvider::builder()
        .client(
            "app",
            Some("a secret of the tests"),
            "client_secret_basic",
            REDIRECT,
        )
        .clock(Arc::new(ManualClock::starting_at(now().into())))
        .start()
        .expect("provider")
}

async fn oidc(idp: &MockIdentityProvider) -> ServiceResult<OidcSignIn> {
    let client = OidcClient::builder(&idp.issuer(), "app")
        .client_auth(ClientAuth::secret_basic("a secret of the tests"))
        .redirect_uri(REDIRECT)
        .http_options(idp.client_options())
        .retry_policy(RetryPolicy::no_retries());
    OidcSignIn::discover(client, clock()).await
}

async fn sign_in(idp: &MockIdentityProvider, sign_in: &OidcSignIn) -> ServiceResult<SsoSession> {
    let (url, pending) = sign_in.begin()?;
    let redirected_to = idp.authorize(&url, "alice").expect("authorized");
    sign_in.complete(pending, &redirected_to).await
}

fn refused(result: ServiceResult<SsoSession>) -> bool {
    matches!(result, Err(ServiceError::Refused(_)))
}

#[tokio::test]
async fn somebody_signs_in_with_openid_connect() {
    let idp = oidc_provider();
    let client = oidc(&idp).await.expect("configured");
    let session = sign_in(&idp, &client).await.expect("signed in");
    assert_eq!(session.protocol, SsoProtocol::Oidc);
    assert_eq!(session.principal.subject, "alice");
    assert_eq!(session.principal.email, None);
    assert_eq!(session.established_at, now());
    assert!(session.is_active(now()) && !session.is_active(session.expires_at));

    let client = client.with_user_info();
    let again = sign_in(&idp, &client).await.expect("signed in");
    assert_eq!(again.principal.email.as_deref(), Some("alice@idp.example"));
    assert_ne!(again.session_id, session.session_id);

    // The provider changes its keys, and the new ones are fetched.
    idp.rotate_keys().expect("rotated");
    sign_in(&idp, &oidc(&idp).await.expect("configured"))
        .await
        .expect("signed in");
}

#[tokio::test]
async fn an_answer_to_another_sign_in_is_refused() {
    let idp = oidc_provider();
    let client = oidc(&idp).await.expect("configured");
    let (url, _) = client.begin().expect("begun");
    let (_, another) = client.begin().expect("begun");
    let redirected_to = idp.authorize(&url, "mallory").expect("authorized");
    assert!(refused(client.complete(another, &redirected_to).await));

    // A code can be used once.
    let (url, pending) = client.begin().expect("begun");
    let redirected_to = idp.authorize(&url, "alice").expect("authorized");
    client
        .complete(pending.clone(), &redirected_to)
        .await
        .expect("signed in");
    assert!(refused(client.complete(pending, &redirected_to).await));

    let (_, pending) = client.begin().expect("begun");
    let denied = format!("{REDIRECT}?error=access_denied&state={}", pending.state());
    assert!(refused(client.complete(pending, &denied).await));
}

#[tokio::test]
async fn a_token_that_does_not_hold_is_refused() {
    let idp = oidc_provider();
    let client = oidc(&idp).await.expect("configured");
    sign_in(&idp, &client).await.expect("signed in");
    for misbehaviour in [
        IdpMisbehaviour::IssuerParameter,
        IdpMisbehaviour::WrongIssuer,
        IdpMisbehaviour::WrongAudience,
        IdpMisbehaviour::Expired,
        IdpMisbehaviour::BadSignature,
        IdpMisbehaviour::UnknownSigningKey,
        IdpMisbehaviour::AlgNone,
        IdpMisbehaviour::HmacWithClientSecret,
        IdpMisbehaviour::ReplayedNonce,
        IdpMisbehaviour::MissingNonce,
        IdpMisbehaviour::MissingIdToken,
    ] {
        idp.misbehave(misbehaviour);
        let result = sign_in(&idp, &client).await;
        assert!(refused(result), "{misbehaviour:?}");
    }
    // Out of order is not the same as refused.
    idp.misbehave(IdpMisbehaviour::TokenEndpointStatus(503));
    let result = sign_in(&idp, &client).await;
    assert!(
        matches!(result, Err(ServiceError::Network(_))),
        "{result:?}"
    );
    idp.misbehave(IdpMisbehaviour::DiscoveryIssuer);
    assert!(matches!(oidc(&idp).await, Err(ServiceError::Refused(_))));
}

#[cfg(feature = "saml")]
mod saml {
    use super::*;
    use chrono::Duration;
    use legalis_core::clock::Clock;
    use legalis_diff::governance::sso::SamlSignIn;
    use legalis_net::saml::{AuthnRequestOptions, InMemorySamlStore, ServiceProvider};
    use legalis_net::test_util::saml::{Attack, MockIdentityProvider, ResponseSpec, SignWhat};

    struct Setup {
        idp: MockIdentityProvider,
        clock: Arc<FixedClock>,
        sign_in: SamlSignIn,
    }

    fn setup() -> Setup {
        let idp = MockIdentityProvider::ecdsa_p256().expect("provider");
        let clock = clock();
        let provider =
            ServiceProvider::builder(ResponseSpec::DEFAULT_SP, ResponseSpec::DEFAULT_ACS)
                .identity_provider(idp.identity_provider().expect("metadata"))
                // Must not get through.
                .allow_unsolicited(true);
        let store = Arc::new(InMemorySamlStore::default());
        let sign_in = SamlSignIn::new(provider, store, clock.clone()).expect("configured");
        Setup {
            idp,
            clock,
            sign_in,
        }
    }

    fn alice() -> ResponseSpec {
        ResponseSpec::new("alice").issued_at(now().into())
    }

    impl Setup {
        /// The id of a request, and the answer of `idp` to it.
        async fn answered(
            &self,
            idp: &MockIdentityProvider,
            spec: &ResponseSpec,
        ) -> (String, String) {
            let request = self.sign_in.begin(&AuthnRequestOptions::new()).await;
            let request = request.expect("begun");
            let url = request.redirect_url().expect("URL");
            let (response, _) = idp.respond_to_redirect(url, spec).expect("answered");
            (request.id().to_string(), response)
        }
    }

    #[tokio::test]
    async fn somebody_signs_in_with_saml() {
        let setup = setup();
        let ends = now() + Duration::hours(8);
        let spec = alice()
            .attributes(&[
                ("displayName", &["Alice Counsel"]),
                ("mail", &["alice@example.org"]),
                ("groups", &["editors", "judges"]),
                ("department", &["tax"]),
                ("phone", &["1", "2"]),
            ])
            .session_not_on_or_after(ends.into());
        let (id, response) = setup.answered(&setup.idp, &spec).await;
        let session = setup
            .sign_in
            .complete(&response, None, &id)
            .expect("signed in");
        assert_eq!(session.protocol, SsoProtocol::Saml2);
        assert_eq!((session.established_at, session.expires_at), (now(), ends));
        let principal = session.principal;
        assert_eq!(principal.subject, "alice");
        assert_eq!(principal.display_name, "Alice Counsel");
        assert_eq!(principal.email.as_deref(), Some("alice@example.org"));
        assert_eq!(principal.groups, ["editors", "judges"]);
        assert_eq!(principal.attributes.len(), 1);
        assert_eq!(principal.attributes["department"], "tax");

        // Once only.
        assert!(refused(setup.sign_in.complete(&response, None, &id)));

        // Without an end of the session, the one of the assertion counts.
        let (id, response) = setup.answered(&setup.idp, &alice()).await;
        let session = setup
            .sign_in
            .complete(&response, None, &id)
            .expect("signed in");
        assert_eq!(session.expires_at, now() + Duration::minutes(5));
    }

    #[tokio::test]
    async fn a_response_that_does_not_hold_is_refused() {
        let setup = setup();
        let impostor = setup.idp.impostor().expect("impostor");
        let (id, response) = setup.answered(&impostor, &alice()).await;
        assert!(refused(setup.sign_in.complete(&response, None, &id)));

        for spec in [
            alice().sign(SignWhat::Nothing),
            alice().audience("https://other.example"),
            alice().issuer("https://other.example"),
            alice().issued_at((now() - Duration::hours(1)).into()),
            alice().attack(Attack::Xsw(1)),
            alice().attack(Attack::Xsw(3)),
            alice().attack(Attack::DuplicateId),
        ] {
            let (id, response) = setup.answered(&setup.idp, &spec).await;
            let result = setup.sign_in.complete(&response, None, &id);
            assert!(refused(result), "{spec:?}");
        }

        // The answer to the request of somebody else, and to none.
        let (_, response) = setup.answered(&setup.idp, &alice()).await;
        let (mine, _) = setup.answered(&setup.idp, &alice()).await;
        assert!(refused(setup.sign_in.complete(&response, None, &mine)));
        let unsolicited = setup.idp.response(&alice()).expect("response");
        assert!(refused(setup.sign_in.complete(&unsolicited, None, &mine)));

        // Too late.
        let (id, response) = setup.answered(&setup.idp, &alice()).await;
        setup.clock.advance(Duration::hours(1));
        assert!(setup.clock.now() > now());
        assert!(refused(setup.sign_in.complete(&response, None, &id)));
    }
}
