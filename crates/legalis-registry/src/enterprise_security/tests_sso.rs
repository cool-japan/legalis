//! [`SsoManager`] against legalis-net's in-process identity providers.

use std::time::{Duration, SystemTime};

use legalis_net::test_util::ManualClock;
use legalis_net::test_util::oidc::{IdpMisbehaviour, MockIdentityProvider};

use super::*;
use crate::error::ServiceError;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// 2026-06-01T00:00:00Z, shared by the provider and the client.
fn clock() -> Arc<ManualClock> {
    Arc::new(ManualClock::starting_at(
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_780_272_000),
    ))
}

fn oidc_manager(
    idp: &MockIdentityProvider,
    clock: Arc<ManualClock>,
) -> Result<SsoManager, Box<dyn std::error::Error>> {
    let manager = SsoManager::new();
    let config = SsoConfig::oidc(
        idp.issuer(),
        "legalis-app".into(),
        "app-secret".into(),
        "https://sp.example/callback".into(),
    );
    manager.register_provider_with(
        config,
        SsoProviderOptions::new()
            .http_options(idp.client_options())
            .clock(clock),
    );
    Ok(manager)
}

fn start_idp(clock: Arc<ManualClock>) -> Result<MockIdentityProvider, Box<dyn std::error::Error>> {
    Ok(MockIdentityProvider::builder()
        .client(
            "legalis-app",
            Some("app-secret"),
            "client_secret_basic",
            "https://sp.example/callback",
        )
        .clock(clock)
        .start()?)
}

#[test]
fn an_oidc_login_completes_only_with_its_session_binding() -> TestResult {
    let clock = clock();
    let idp = start_idp(clock.clone())?;
    let manager = oidc_manager(&idp, clock)?;

    let login = manager.begin_login(SsoProvider::OIDC)?;
    assert!(login.url().contains("code_challenge_method=S256"));
    assert!(
        login
            .url()
            .contains(&format!("state={}", login.session_binding()))
    );
    assert_eq!(manager.pending_logins(), 1);
    let callback = idp.authorize(login.url(), "alice")?;

    let user = manager.complete_login(SsoProvider::OIDC, &callback, login.session_binding())?;
    assert_eq!(user.user_id, "alice");
    assert_ne!(
        user.user_id, "user123",
        "0.1.6 logged everybody in as user123"
    );
    assert_eq!(user.provider, SsoProvider::OIDC);
    assert_eq!(user.claims.get("iss"), Some(&idp.issuer()));
    assert_eq!(manager.active_sessions(), 1);
    assert_eq!(manager.pending_logins(), 0);

    // The same callback cannot be used twice.
    let replay = manager.complete_login(SsoProvider::OIDC, &callback, login.session_binding());
    assert!(matches!(replay, Err(ServiceError::Refused(_))));
    assert_eq!(manager.active_sessions(), 1);
    Ok(())
}

#[test]
fn a_callback_started_by_somebody_else_is_refused() -> TestResult {
    let clock = clock();
    let idp = start_idp(clock.clone())?;
    let manager = oidc_manager(&idp, clock)?;
    // The attacker starts a login and signs in as himself...
    let attacker = manager.begin_login(SsoProvider::OIDC)?;
    let attacker_callback = idp.authorize(attacker.url(), "mallory")?;
    // ...and makes the victim's browser deliver it into the victim's session.
    let victim = manager.begin_login(SsoProvider::OIDC)?;
    let result = manager.complete_login(
        SsoProvider::OIDC,
        &attacker_callback,
        victim.session_binding(),
    );
    assert!(result.is_err(), "{result:?}");
    // A binding that was never issued is refused without a network call.
    let unknown = manager.complete_login(SsoProvider::OIDC, &attacker_callback, "made-up");
    assert!(matches!(unknown, Err(ServiceError::Refused(_))));
    assert_eq!(manager.active_sessions(), 0);
    Ok(())
}

#[test]
fn tokens_that_do_not_verify_are_refused() -> TestResult {
    for misbehaviour in [
        IdpMisbehaviour::BadSignature,
        IdpMisbehaviour::WrongAudience,
        IdpMisbehaviour::Expired,
        IdpMisbehaviour::AlgNone,
        IdpMisbehaviour::ReplayedNonce,
        IdpMisbehaviour::MissingIdToken,
    ] {
        let clock = clock();
        let idp = start_idp(clock.clone())?;
        let manager = oidc_manager(&idp, clock)?;
        let login = manager.begin_login(SsoProvider::OIDC)?;
        let callback = idp.authorize(login.url(), "alice")?;
        idp.misbehave(misbehaviour);
        let result = manager.complete_login(SsoProvider::OIDC, &callback, login.session_binding());
        assert!(result.is_err(), "{misbehaviour:?}: {result:?}");
        assert_eq!(manager.active_sessions(), 0, "{misbehaviour:?}");
    }
    Ok(())
}

#[test]
fn a_discovery_document_for_another_issuer_is_refused() -> TestResult {
    let clock = clock();
    let idp = start_idp(clock.clone())?;
    idp.misbehave(IdpMisbehaviour::DiscoveryIssuer);
    let manager = oidc_manager(&idp, clock)?;
    assert!(manager.begin_login(SsoProvider::OIDC).is_err());
    assert_eq!(manager.pending_logins(), 0);
    Ok(())
}

#[test]
fn unregistered_and_unsupported_providers_are_typed_errors() {
    let manager = SsoManager::new();
    assert!(
        manager
            .begin_login(SsoProvider::OIDC)
            .is_err_and(|e| e.is_not_configured())
    );
    assert!(
        manager
            .begin_login(SsoProvider::OAuth2)
            .is_err_and(|e| e.is_unsupported())
    );
    assert!(
        manager
            .complete_login(SsoProvider::OAuth2, "https://sp/cb?code=x&state=y", "y")
            .is_err_and(|e| e.is_unsupported())
    );
    assert!(matches!(
        manager.complete_login(SsoProvider::SAML, "SAMLResponse=x", "id"),
        Err(ServiceError::InvalidInput(_))
    ));
    let config = SsoConfig::oidc(
        "https://idp".into(),
        "c".into(),
        String::new(),
        "https://sp/cb".into(),
    );
    assert!(!format!("{config:?}").contains("app-secret"));
    let secret = SsoConfig::oidc(
        "https://idp".into(),
        "c".into(),
        "app-secret".into(),
        "https://sp/cb".into(),
    );
    assert!(!format!("{secret:?}").contains("app-secret"));
}

#[cfg(not(feature = "saml"))]
#[test]
fn saml_without_its_feature_is_unsupported() {
    let manager = SsoManager::new();
    manager.register_provider(SsoConfig::saml(
        "https://idp.example".into(),
        "https://sp.example".into(),
        "https://idp.example/metadata".into(),
    ));
    assert!(
        manager
            .begin_login(SsoProvider::SAML)
            .is_err_and(|e| e.is_unsupported())
    );
}

#[cfg(feature = "saml")]
mod saml {
    use legalis_net::test_util::saml::{MockIdentityProvider, ResponseSpec};

    use super::*;

    const SP: &str = "https://sp.example";
    const ACS: &str = "https://sp.example/callback";

    /// The provider's assertions and the service provider's checks use
    /// the same fixed instant (see [`clock`]).
    fn manager(idp: &MockIdentityProvider) -> Result<SsoManager, Box<dyn std::error::Error>> {
        let manager = SsoManager::new();
        manager.register_saml_identity_provider_with_store(
            SsoConfig::saml(
                idp.entity_id().into(),
                SP.into(),
                format!("{}metadata", idp.entity_id()),
            ),
            idp.identity_provider()?,
            Arc::new(legalis_net::saml::InMemorySamlStore::default()),
            SsoProviderOptions::new().clock(clock()),
        )?;
        Ok(manager)
    }

    fn spec(name: &str) -> ResponseSpec {
        ResponseSpec::new(name)
            .service_provider(SP, ACS)
            .issued_at(SystemTime::UNIX_EPOCH + Duration::from_secs(1_780_272_000))
            .attributes(&[
                ("mail", &["alice@example.org"]),
                ("displayName", &["Alice"]),
            ])
    }

    #[test]
    fn a_saml_login_with_a_pinned_identity_provider() -> TestResult {
        let idp = MockIdentityProvider::rsa()?;
        let manager = manager(&idp)?;
        let login = manager.begin_login(SsoProvider::SAML)?;
        let (response, relay) = idp.respond_to_redirect(login.url(), &spec("alice@example.org"))?;
        let user =
            manager.complete_saml_login(&response, relay.as_deref(), login.session_binding())?;
        assert_eq!(user.user_id, "alice@example.org");
        assert_eq!(user.email, "alice@example.org");
        assert_eq!(user.name.as_deref(), Some("Alice"));
        assert_eq!(manager.active_sessions(), 1);
        // Replay is refused.
        assert!(
            manager
                .complete_saml_login(&response, relay.as_deref(), login.session_binding())
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn responses_from_another_key_or_session_are_refused() -> TestResult {
        let idp = MockIdentityProvider::rsa()?;
        let manager = manager(&idp)?;
        // Signed by a key that was not pinned.
        let impostor = idp.impostor()?;
        let login = manager.begin_login(SsoProvider::SAML)?;
        let (forged, relay) = impostor.respond_to_redirect(login.url(), &spec("mallory"))?;
        assert!(
            manager
                .complete_saml_login(&forged, relay.as_deref(), login.session_binding())
                .is_err()
        );
        // A genuine response for another login of the same service.
        let other = manager.begin_login(SsoProvider::SAML)?;
        let (genuine, relay) = idp.respond_to_redirect(other.url(), &spec("alice"))?;
        let third = manager.begin_login(SsoProvider::SAML)?;
        assert!(
            manager
                .complete_saml_login(&genuine, relay.as_deref(), third.session_binding())
                .is_err()
        );
        assert_eq!(manager.active_sessions(), 0);
        Ok(())
    }

    #[test]
    fn saml_without_a_registered_identity_provider_is_not_configured() {
        let manager = SsoManager::new();
        manager.register_provider(SsoConfig::saml(
            "https://idp.example".into(),
            SP.into(),
            "https://idp.example/metadata".into(),
        ));
        assert!(
            manager
                .begin_login(SsoProvider::SAML)
                .is_err_and(|e| e.is_not_configured())
        );
    }
}
