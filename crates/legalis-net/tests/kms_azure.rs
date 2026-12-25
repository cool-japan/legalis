//! Azure Key Vault client, Entra ID token source and key store against the
//! in-process TLS mock with real keys.
#![cfg(all(feature = "test-util", feature = "kms-azure"))]

use std::sync::Arc;
use std::time::{Duration, Instant};

use legalis_crypto::CryptoError;
use legalis_crypto::aead::AeadAlgorithm;
use legalis_crypto::classical::{ClassicalAlgorithm, ClassicalKeySpec, ClassicalSignature};
use legalis_crypto::keystore::{KeyBackend, KeySpec, KeyStatus, RawSignInput, RawSignatureScheme};
use legalis_crypto::sign::SignatureAlgorithm;
use legalis_net::NetError;
use legalis_net::http::RetryPolicy;
use legalis_net::kms::azure::{
    KeyVaultClient, KeyVaultCreateKey, KeyVaultCurve, KeyVaultEncryptionAlgorithm,
    KeyVaultKeyOperation, KeyVaultKeyStore, KeyVaultKeyUpdate, KeyVaultSignatureAlgorithm,
};
use legalis_net::kms::entra::{
    AccessToken, AccessTokenSource, EntraClientCredentials, StaticAccessToken,
};
use legalis_net::kms::{KmsError, KmsProvider, KmsStoreOptions, RsaKeyUsage, TAG_STATUS};
use legalis_net::test_util::kms::MockKeyVault;

const TENANT: &str = "contoso-tenant";
const APP: &str = "app-1";
const SECRET: &str = "app-secret-value";

fn mock() -> Result<MockKeyVault, NetError> {
    MockKeyVault::start(TENANT, APP, SECRET)
}

fn tokens(mock: &MockKeyVault) -> Result<EntraClientCredentials, NetError> {
    EntraClientCredentials::builder(TENANT, APP, SECRET)
        .authority_host(mock.authority_host())
        .http_client(mock.http_client()?)
        .build()
}

fn policy() -> RetryPolicy {
    RetryPolicy::new()
        .max_attempts(4)
        .initial_backoff(Duration::from_millis(1))
        .max_backoff(Duration::from_millis(5))
}

fn client(mock: &MockKeyVault) -> Result<KeyVaultClient, NetError> {
    KeyVaultClient::builder(mock.vault_url())
        .token_source(Arc::new(tokens(mock)?))
        .http_client(mock.http_client()?)
        .retry_policy(policy())
        .build()
}

fn kms(error: &NetError) -> Option<&KmsError> {
    error.as_kms()
}

fn digest(algorithm: KeyVaultSignatureAlgorithm) -> Vec<u8> {
    vec![0x5a; algorithm.digest_len()]
}

#[tokio::test]
async fn tokens_are_cached_refreshed_and_typed() -> Result<(), NetError> {
    let mock = mock()?;
    let source = tokens(&mock)?;
    let first = source.token().await?;
    let second = source.token().await?;
    assert_eq!(first.expose_secret(), second.expose_secret());
    assert_eq!(mock.token_requests(), 1);
    assert!(!format!("{first:?}").contains(first.expose_secret()));
    source.invalidate();
    let third = source.token().await?;
    assert_ne!(first.expose_secret(), third.expose_secret());
    assert_eq!(mock.token_requests(), 2);

    // Short-lived tokens are replaced once half their lifetime has passed.
    mock.set_token_lifetime(Duration::from_secs(1));
    source.invalidate();
    let short = source.token().await?;
    let deadline = Instant::now() + Duration::from_secs(5);
    tokio::time::sleep(Duration::from_millis(600)).await;
    let renewed = source.token().await?;
    assert!(Instant::now() < deadline);
    assert_ne!(short.expose_secret(), renewed.expose_secret());

    // Concurrent callers share one request.
    mock.set_token_lifetime(Duration::from_secs(3600));
    source.invalidate();
    let before = mock.token_requests();
    let (a, b, c) = tokio::join!(source.token(), source.token(), source.token());
    assert_eq!(a?.expose_secret(), b?.expose_secret());
    drop(c?);
    assert_eq!(mock.token_requests(), before + 1);

    // A wrong secret is access denied, not retried.
    let wrong = EntraClientCredentials::builder(TENANT, APP, "wrong")
        .authority_host(mock.authority_host())
        .http_client(mock.http_client()?)
        .build()?;
    let before = mock.token_requests();
    let err = wrong.token().await;
    assert!(
        matches!(
            err.as_ref().map_err(kms),
            Err(Some(KmsError::AccessDenied {
                provider: KmsProvider::EntraId,
                ..
            }))
        ),
        "{err:?}"
    );
    assert!(!format!("{err:?}").contains("wrong"));
    assert_eq!(mock.token_requests(), before + 1);
    Ok(())
}

#[tokio::test]
async fn missing_configuration_is_typed() -> Result<(), NetError> {
    let err = KeyVaultClient::builder("https://example.vault.azure.net").build();
    assert!(matches!(err, Err(ref e) if e.is_not_configured()));
    let token = Arc::new(StaticAccessToken::new(AccessToken::new("t", None)?));
    let err = KeyVaultClient::builder("http://example.vault.azure.net")
        .token_source(token.clone())
        .build();
    assert!(matches!(
        err.as_ref().map_err(kms),
        Err(Some(KmsError::InvalidRequest { .. }))
    ));
    let err = KeyVaultClient::builder("https://example.vault.azure.net/keys")
        .token_source(token)
        .build();
    assert!(matches!(
        err.as_ref().map_err(kms),
        Err(Some(KmsError::InvalidRequest { .. }))
    ));
    Ok(())
}

#[tokio::test]
async fn signatures_are_verified_locally() -> Result<(), Box<dyn std::error::Error>> {
    let mock = mock()?;
    let client = client(&mock)?;
    let cases = [
        (
            KeyVaultCreateKey::ec(KeyVaultCurve::P256),
            KeyVaultSignatureAlgorithm::Es256,
        ),
        (
            KeyVaultCreateKey::ec(KeyVaultCurve::P384),
            KeyVaultSignatureAlgorithm::Es384,
        ),
        (
            KeyVaultCreateKey::rsa_signing(2048),
            KeyVaultSignatureAlgorithm::Ps256,
        ),
        (
            KeyVaultCreateKey::rsa_signing(2048),
            KeyVaultSignatureAlgorithm::Rs512,
        ),
    ];
    for (i, (request, algorithm)) in cases.into_iter().enumerate() {
        let name = format!("signer-{i}");
        let key = client.create_key(&name, &request).await?;
        let public = key.public_key().cloned().ok_or("no public key")?;
        let d = digest(algorithm);
        // Without a version the latest is resolved first.
        let signature = client.sign(&name, None, algorithm, &d).await?;
        assert_eq!(signature.kid(), key.kid());
        let alg = algorithm.classical();
        let parsed = if alg.ec_curve().is_some() {
            ClassicalSignature::from_ecdsa_fixed(alg, signature.as_bytes())?
        } else {
            ClassicalSignature::from_rsa(alg, signature.as_bytes())?
        };
        public.verify_digest(alg, &d, &parsed)?;
        assert!(
            client
                .verify(
                    &name,
                    Some(key.version()),
                    algorithm,
                    &d,
                    signature.as_bytes()
                )
                .await?
        );
        let mut other = d.clone();
        other[0] ^= 1;
        assert!(
            !client
                .verify(
                    &name,
                    Some(key.version()),
                    algorithm,
                    &other,
                    signature.as_bytes()
                )
                .await?
        );
    }
    // Digest length is checked before sending.
    let err = client
        .sign(
            "signer-0",
            None,
            KeyVaultSignatureAlgorithm::Es256,
            &[0; 31],
        )
        .await;
    assert!(matches!(
        err.as_ref().map_err(kms),
        Err(Some(KmsError::InvalidRequest { .. }))
    ));
    // A corrupted signature never reaches the caller.
    mock.tamper_signatures(1);
    let err = client
        .sign(
            "signer-0",
            None,
            KeyVaultSignatureAlgorithm::Es256,
            &[1; 32],
        )
        .await;
    assert!(
        matches!(
            err.as_ref().map_err(kms),
            Err(Some(KmsError::SignatureMismatch { .. }))
        ),
        "{err:?}"
    );
    Ok(())
}

#[tokio::test]
async fn wrapping_rotation_operations_and_listing() -> Result<(), Box<dyn std::error::Error>> {
    let mock = mock()?;
    let client = client(&mock)?;
    let key = client
        .create_key("wrapper", &KeyVaultCreateKey::rsa_wrapping(3072))
        .await?;
    let alg = KeyVaultEncryptionAlgorithm::RsaOaep256;
    let (kid, wrapped) = client.wrap_key("wrapper", None, alg, &[7; 32]).await?;
    assert_eq!(kid, key.kid());
    assert_eq!(
        client
            .unwrap_key("wrapper", key.version(), alg, &wrapped)
            .await?
            .expose(),
        &[7; 32]
    );
    let (_, ct) = client
        .encrypt("wrapper", Some(key.version()), alg, b"short")
        .await?;
    assert_eq!(
        client
            .decrypt("wrapper", key.version(), alg, &ct)
            .await?
            .expose(),
        b"short"
    );
    // Wrapped locally with the public key, unwrapped by the service.
    let local = key
        .public_key()
        .ok_or("no key")?
        .rsa_oaep_encrypt(b"local")?;
    assert_eq!(
        client
            .unwrap_key("wrapper", key.version(), alg, &local)
            .await?
            .expose(),
        b"local"
    );

    // Rotation keeps the old version usable.
    let rotated = client.rotate_key("wrapper").await?;
    assert_ne!(rotated.version(), key.version());
    assert_eq!(
        client.get_key("wrapper", None).await?.version(),
        rotated.version()
    );
    assert_eq!(
        client
            .unwrap_key("wrapper", key.version(), alg, &wrapped)
            .await?
            .expose(),
        &[7; 32]
    );

    // Removing an operation makes the service refuse it.
    client
        .update_key(
            "wrapper",
            key.version(),
            &KeyVaultKeyUpdate::new().key_ops([KeyVaultKeyOperation::UnwrapKey]),
        )
        .await?;
    let err = client
        .wrap_key("wrapper", Some(key.version()), alg, &[1; 32])
        .await;
    assert!(
        matches!(
            err.as_ref().map_err(kms),
            Err(Some(KmsError::KeyUnusable { .. }))
        ),
        "{err:?}"
    );

    // Paged listings.
    mock.set_page_size(2);
    for i in 0..4 {
        client
            .create_key(
                &format!("k{i}"),
                &KeyVaultCreateKey::ec(KeyVaultCurve::P256),
            )
            .await?;
    }
    assert_eq!(client.list_keys(100).await?.len(), 5);
    assert_eq!(client.list_keys(3).await?.len(), 3);
    assert_eq!(client.list_versions("wrapper", 100).await?.len(), 2);

    client.delete_key("k0").await?;
    let err = client.get_key("k0", None).await;
    assert!(matches!(
        err.as_ref().map_err(kms),
        Err(Some(KmsError::NotFound { .. }))
    ));
    let err = client.get_key("bad name", None).await;
    assert!(matches!(
        err.as_ref().map_err(kms),
        Err(Some(KmsError::InvalidRequest { .. }))
    ));
    Ok(())
}

#[tokio::test]
async fn throttling_revoked_tokens_and_access_denied() -> Result<(), Box<dyn std::error::Error>> {
    let mock = mock()?;
    let client = client(&mock)?;
    client
        .create_key("k", &KeyVaultCreateKey::ec(KeyVaultCurve::P256))
        .await?;
    mock.fail_requests(429, "Throttled", 2);
    client.get_key("k", None).await?;
    mock.fail_requests(429, "Throttled", 4);
    let err = client.get_key("k", None).await;
    assert!(
        matches!(
            err.as_ref().map_err(kms),
            Err(Some(KmsError::Throttled { attempts: 4, .. }))
        ),
        "{err:?}"
    );
    // A revoked token: one 401, a fresh token, success.
    let before = mock.token_requests();
    mock.revoke_tokens();
    client.get_key("k", None).await?;
    assert_eq!(mock.token_requests(), before + 1);
    // 403 is final.
    let ops = mock.operations().len();
    mock.fail_requests(403, "Forbidden", 1);
    let err = client.get_key("k", None).await;
    assert!(matches!(
        err.as_ref().map_err(kms),
        Err(Some(KmsError::AccessDenied { .. }))
    ));
    assert_eq!(mock.operations().len(), ops + 1);
    // A lost create is not retried.
    mock.fail_requests(503, "ServiceUnavailable", 1);
    let err = client
        .create_key("k2", &KeyVaultCreateKey::ec(KeyVaultCurve::P256))
        .await;
    assert!(matches!(
        err.as_ref().map_err(kms),
        Err(Some(KmsError::OutcomeUnknown { .. }))
    ));
    // A static token the vault never issued.
    let stranger = KeyVaultClient::builder(mock.vault_url())
        .token_source(Arc::new(StaticAccessToken::new(AccessToken::new(
            "forged", None,
        )?)))
        .http_client(mock.http_client()?)
        .build()?;
    let err = stranger.get_key("k", None).await;
    assert!(matches!(
        err.as_ref().map_err(kms),
        Err(Some(KmsError::AccessDenied { .. }))
    ));
    Ok(())
}

fn store(mock: &MockKeyVault) -> Result<KeyVaultKeyStore, Box<dyn std::error::Error>> {
    Ok(KeyVaultKeyStore::new(client(mock)?)?)
}

#[test]
fn key_store_raw_signatures() -> Result<(), Box<dyn std::error::Error>> {
    let mock = mock()?;
    let store = store(&mock)?;
    for (spec, alg) in [
        (
            ClassicalKeySpec::EcP256,
            ClassicalAlgorithm::EcdsaP256Sha256,
        ),
        (
            ClassicalKeySpec::EcP384,
            ClassicalAlgorithm::EcdsaP384Sha384,
        ),
        (ClassicalKeySpec::Rsa2048, ClassicalAlgorithm::RsaPssSha384),
    ] {
        let info = store.generate(KeySpec::Classical(spec))?;
        let public = info
            .public_key()
            .as_classical()
            .cloned()
            .ok_or("not classical")?;
        let sig = store.sign_raw(
            &info.key_id(),
            RawSignatureScheme::Classical(alg),
            RawSignInput::Message(b"statute"),
        )?;
        let parsed = if alg.ec_curve().is_some() {
            ClassicalSignature::from_ecdsa_fixed(alg, &sig)?
        } else {
            ClassicalSignature::from_rsa(alg, &sig)?
        };
        public.verify(alg, b"statute", &parsed)?;
        assert!(matches!(
            store.sign(&info.key_id(), "legalis/x/v1", b"m"),
            Err(CryptoError::KeyUnusable { .. })
        ));
    }
    for spec in [
        KeySpec::Signing(SignatureAlgorithm::MlDsa65),
        KeySpec::signing(),
    ] {
        assert!(matches!(
            store.generate(spec),
            Err(CryptoError::Unsupported { .. })
        ));
    }
    Ok(())
}

#[test]
fn key_store_envelope_encryption_retirement_and_rotation() -> Result<(), Box<dyn std::error::Error>>
{
    let mock = mock()?;
    let store = store(&mock)?;
    let info = store.generate(KeySpec::DataKey(AeadAlgorithm::XChaCha20Poly1305))?;
    let id = info.key_id();
    let sealed = store.seal(&id, b"case file", b"case-17")?;
    assert_eq!(&sealed[..4], b"LGKE");
    assert_eq!(store.open(&id, &sealed, b"case-17")?.expose(), b"case file");
    assert!(matches!(
        store.open(&id, &sealed, b"case-18"),
        Err(CryptoError::VerificationFailed { .. })
    ));
    let mut altered = sealed.clone();
    altered[20] ^= 1; // inside the wrapped key
    assert!(store.open(&id, &altered, b"case-17").is_err());

    let (dek, wrapped) = store.generate_wrapped_data_key(&id, b"ctx")?;
    assert_eq!(
        store
            .decrypt_data_key(&id, &wrapped, b"ctx")?
            .expose_secret(),
        dek.expose_secret()
    );
    assert!(store.decrypt_data_key(&id, &wrapped, b"other").is_err());
    // KeyBackend::generate_data_key returns the same LGKD wrapped key.
    let generated = store.generate_data_key(&id, b"ctx")?;
    assert_eq!(&generated.wrapped()[..4], b"LGKD");
    assert_eq!(
        store
            .decrypt_data_key(&id, generated.wrapped(), b"ctx")?
            .expose_secret(),
        generated.key().expose_secret()
    );
    assert!(
        store
            .decrypt_data_key(&id, generated.wrapped(), b"other")
            .is_err()
    );

    // Rotation: a new version naming its predecessor; the old version is
    // retired in the service (no wrapKey) but still opens.
    let native = store.key_version(&id)?;
    let next = store.rotate(&id)?;
    assert_eq!(next.predecessor(), Some(id));
    assert_eq!(store.key_info(&id)?.status(), KeyStatus::Retired);
    assert!(matches!(
        store.seal(&id, b"x", b""),
        Err(CryptoError::KeyUnusable { .. })
    ));
    assert_eq!(store.open(&id, &sealed, b"case-17")?.expose(), b"case file");
    let (name, version) = native.split_once('/').ok_or("no version")?;
    let (tags, ops) = mock.version_details(name, version).ok_or("no version")?;
    assert_eq!(tags.get(TAG_STATUS).map(String::as_str), Some("retired"));
    assert_eq!(ops, vec!["unwrapKey".to_string(), "decrypt".to_string()]);
    let sealed2 = store.seal(&next.key_id(), b"new", b"")?;

    // A fresh store finds both versions with their status and predecessor.
    let fresh = store_from(&mock)?;
    assert_eq!(fresh.list()?.len(), 2);
    assert_eq!(fresh.key_info(&id)?.status(), KeyStatus::Retired);
    assert_eq!(fresh.key_info(&next.key_id())?.predecessor(), Some(id));
    assert_eq!(fresh.open(&next.key_id(), &sealed2, b"")?.expose(), b"new");
    Ok(())
}

fn store_from(mock: &MockKeyVault) -> Result<KeyVaultKeyStore, Box<dyn std::error::Error>> {
    store(mock)
}

#[test]
fn key_store_rsa_unwrap_keys() -> Result<(), Box<dyn std::error::Error>> {
    let mock = mock()?;
    let store = KeyVaultKeyStore::with_options(
        client(&mock)?,
        KmsStoreOptions::new().rsa_usage(RsaKeyUsage::Encrypt),
    )?;
    let info = store.generate(KeySpec::Classical(ClassicalKeySpec::Rsa2048))?;
    let public = info
        .public_key()
        .as_classical()
        .cloned()
        .ok_or("not classical")?;
    assert!(store.can_rsa_oaep_unwrap(&info.key_id())?);
    let ct = public.rsa_oaep_encrypt(b"data key")?;
    assert_eq!(
        store.rsa_oaep_unwrap(&info.key_id(), &ct)?.expose(),
        b"data key"
    );
    assert!(matches!(
        store.rsa_oaep_unwrap(&info.key_id(), &[3; 256]),
        Err(CryptoError::VerificationFailed { .. })
    ));
    store.retire(&info.key_id())?;
    // Retired wrapping keys still unwrap.
    assert_eq!(
        store.rsa_oaep_unwrap(&info.key_id(), &ct)?.expose(),
        b"data key"
    );
    // Registered by name/version from another store.
    let other = store_from(&mock)?;
    let native = store.key_version(&info.key_id())?;
    let registered = other.register(&native)?;
    assert_eq!(registered.key_id(), info.key_id());
    assert_eq!(registered.status(), KeyStatus::Retired);
    Ok(())
}
