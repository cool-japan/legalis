//! AWS KMS client and key store against the in-process mock with real keys.
#![cfg(all(feature = "test-util", feature = "kms-aws"))]

use std::collections::BTreeMap;
use std::time::Duration;

use legalis_crypto::CryptoError;
use legalis_crypto::aead::AeadAlgorithm;
use legalis_crypto::classical::{ClassicalAlgorithm, ClassicalKeySpec, ClassicalSignature};
use legalis_crypto::keystore::{KeyBackend, KeySpec, KeyStatus, RawSignInput, RawSignatureScheme};
use legalis_crypto::sign::SignatureAlgorithm;
use legalis_net::NetError;
use legalis_net::http::RetryPolicy;
use legalis_net::kms::aws::{
    AwsCreateKey, AwsEncryptionAlgorithm, AwsKeySpec, AwsKeyUsage, AwsKmsClient, AwsKmsKeyStore,
    AwsMessage, AwsSigningAlgorithm,
};
use legalis_net::kms::{KmsError, KmsStoreOptions, RsaKeyUsage, TAG_PREDECESSOR, TAG_STATUS};
use legalis_net::sigv4::Credentials;
use legalis_net::test_util::kms::MockAwsKms;

const REGION: &str = "eu-west-1";

fn mock() -> Result<MockAwsKms, NetError> {
    MockAwsKms::start(REGION, "AKIDEXAMPLE", "wJalrXUtnFEMI/K7MDENG")
}

fn client(mock: &MockAwsKms) -> Result<AwsKmsClient, NetError> {
    AwsKmsClient::builder(REGION)
        .credentials(Credentials::new("AKIDEXAMPLE", "wJalrXUtnFEMI/K7MDENG"))
        .endpoint(mock.endpoint())
        .allow_plain_http(true)
        .http_client(mock.http_client()?)
        .retry_policy(
            RetryPolicy::new()
                .max_attempts(4)
                .initial_backoff(Duration::from_millis(1))
                .max_backoff(Duration::from_millis(5)),
        )
        .build()
}

fn kms(error: &NetError) -> Option<&KmsError> {
    error.as_kms()
}

#[tokio::test]
async fn missing_credentials_and_plain_http_are_refused() -> Result<(), NetError> {
    let err = AwsKmsClient::builder(REGION).build();
    assert!(
        matches!(err, Err(ref e) if e.is_not_configured()),
        "{err:?}"
    );
    let err = AwsKmsClient::builder(REGION)
        .credentials(Credentials::new("", "secret"))
        .build();
    assert!(matches!(err, Err(ref e) if e.is_not_configured()));
    let err = AwsKmsClient::builder(REGION)
        .credentials(Credentials::new("AKID", "secret"))
        .endpoint("http://127.0.0.1:1")
        .build();
    assert!(matches!(
        err.as_ref().map_err(kms),
        Err(Some(KmsError::InvalidRequest { .. }))
    ));
    Ok(())
}

#[tokio::test]
async fn ml_dsa_signatures_raw_and_external_mu_verify() -> Result<(), NetError> {
    let mock = mock()?;
    let client = client(&mock)?;
    for (spec, len) in [
        (AwsKeySpec::MlDsa44, 2420),
        (AwsKeySpec::MlDsa65, 3309),
        (AwsKeySpec::MlDsa87, 4627),
    ] {
        let key = client
            .create_key(&AwsCreateKey::new(spec.clone(), AwsKeyUsage::SignVerify))
            .await?;
        assert_eq!(key.key_spec(), &spec);
        let signature = client
            .sign(
                key.arn(),
                AwsSigningAlgorithm::MlDsaShake256,
                AwsMessage::Raw(b"statute 42"),
            )
            .await?;
        assert_eq!(signature.as_bytes().len(), len);
        assert!(
            client
                .verify(
                    key.arn(),
                    AwsSigningAlgorithm::MlDsaShake256,
                    AwsMessage::Raw(b"statute 42"),
                    signature.as_bytes()
                )
                .await?
        );
        assert!(
            !client
                .verify(
                    key.arn(),
                    AwsSigningAlgorithm::MlDsaShake256,
                    AwsMessage::Raw(b"statute 43"),
                    signature.as_bytes()
                )
                .await?
        );
    }
    // Oversized RAW messages are refused before sending.
    let key = client.create_key(&AwsCreateKey::ml_dsa_65()).await?;
    let err = client
        .sign(
            key.arn(),
            AwsSigningAlgorithm::MlDsaShake256,
            AwsMessage::Raw(&[0_u8; 4097]),
        )
        .await;
    assert!(matches!(
        err.as_ref().map_err(kms),
        Err(Some(KmsError::InvalidRequest { .. }))
    ));
    Ok(())
}

#[tokio::test]
async fn a_tampered_signature_is_never_returned() -> Result<(), NetError> {
    let mock = mock()?;
    let client = client(&mock)?;
    let ec = client
        .create_key(&AwsCreateKey::new(
            AwsKeySpec::EccNistP256,
            AwsKeyUsage::SignVerify,
        ))
        .await?;
    let ml = client.create_key(&AwsCreateKey::ml_dsa_65()).await?;
    mock.tamper_signatures(2);
    let digest = [7_u8; 32];
    let err = client
        .sign(
            ec.arn(),
            AwsSigningAlgorithm::EcdsaSha256,
            AwsMessage::Digest(&digest),
        )
        .await;
    assert!(
        matches!(
            err.as_ref().map_err(kms),
            Err(Some(KmsError::SignatureMismatch { .. }))
        ),
        "{err:?}"
    );
    let err = client
        .sign(
            ml.arn(),
            AwsSigningAlgorithm::MlDsaShake256,
            AwsMessage::Raw(b"m"),
        )
        .await;
    assert!(matches!(
        err.as_ref().map_err(kms),
        Err(Some(KmsError::SignatureMismatch { .. }))
    ));
    // Untampered again.
    client
        .sign(
            ec.arn(),
            AwsSigningAlgorithm::EcdsaSha256,
            AwsMessage::Digest(&digest),
        )
        .await?;
    Ok(())
}

#[tokio::test]
async fn classical_signatures_verify_with_legalis_crypto() -> Result<(), Box<dyn std::error::Error>>
{
    let mock = mock()?;
    let client = client(&mock)?;
    let cases = [
        (AwsKeySpec::EccNistP256, AwsSigningAlgorithm::EcdsaSha256),
        (AwsKeySpec::EccNistP384, AwsSigningAlgorithm::EcdsaSha384),
        (AwsKeySpec::Rsa2048, AwsSigningAlgorithm::RsassaPssSha256),
        (
            AwsKeySpec::Rsa2048,
            AwsSigningAlgorithm::RsassaPkcs1V15Sha512,
        ),
    ];
    for (spec, algorithm) in cases {
        let key = client
            .create_key(&AwsCreateKey::new(spec, AwsKeyUsage::SignVerify))
            .await?;
        let signature = client
            .sign(key.arn(), algorithm, AwsMessage::Raw(b"order 7"))
            .await?;
        let public = client.get_public_key(key.arn()).await?;
        let classical = public.classical().ok_or("not classical")?;
        let alg = algorithm.classical().ok_or("not classical")?;
        let parsed = if alg.ec_curve().is_some() {
            ClassicalSignature::from_ecdsa_der(alg, signature.as_bytes())
        } else {
            ClassicalSignature::from_rsa(alg, signature.as_bytes())
        }?;
        classical.verify(alg, b"order 7", &parsed)?;
        assert!(classical.verify(alg, b"order 8", &parsed).is_err());
    }
    Ok(())
}

#[tokio::test]
async fn encryption_and_data_keys() -> Result<(), NetError> {
    let mock = mock()?;
    let client = client(&mock)?;
    let key = client.create_key(&AwsCreateKey::symmetric()).await?;
    let mut context = BTreeMap::new();
    context.insert("tenant".to_string(), "acme".to_string());
    let blob = client
        .encrypt(
            key.arn(),
            AwsEncryptionAlgorithm::SymmetricDefault,
            b"secret",
            &context,
        )
        .await?;
    let plain = client
        .decrypt(
            key.arn(),
            AwsEncryptionAlgorithm::SymmetricDefault,
            &blob,
            &context,
        )
        .await?;
    assert_eq!(plain.expose(), b"secret");
    let err = client
        .decrypt(
            key.arn(),
            AwsEncryptionAlgorithm::SymmetricDefault,
            &blob,
            &BTreeMap::new(),
        )
        .await;
    assert_eq!(
        err.as_ref()
            .map_err(|e| kms(e).and_then(KmsError::code))
            .err(),
        Some(Some("InvalidCiphertextException"))
    );
    let data_key = client
        .generate_data_key(key.arn(), AeadAlgorithm::default(), &context)
        .await?;
    assert!(!format!("{data_key:?}").contains(&hex_of(data_key.plaintext().expose_secret())));
    let unwrapped = client
        .decrypt(
            key.arn(),
            AwsEncryptionAlgorithm::SymmetricDefault,
            data_key.ciphertext_blob(),
            &context,
        )
        .await?;
    assert_eq!(unwrapped.expose(), data_key.plaintext().expose_secret());

    // In-place rotation keeps old ciphertexts readable.
    client.rotate_key_on_demand(key.arn()).await?;
    let plain = client
        .decrypt(
            key.arn(),
            AwsEncryptionAlgorithm::SymmetricDefault,
            &blob,
            &context,
        )
        .await?;
    assert_eq!(plain.expose(), b"secret");

    // RSA-OAEP keys.
    let rsa = client
        .create_key(&AwsCreateKey::new(
            AwsKeySpec::Rsa3072,
            AwsKeyUsage::EncryptDecrypt,
        ))
        .await?;
    let ct = client
        .encrypt(
            rsa.arn(),
            AwsEncryptionAlgorithm::RsaesOaepSha256,
            b"k",
            &BTreeMap::new(),
        )
        .await?;
    let pt = client
        .decrypt(
            rsa.arn(),
            AwsEncryptionAlgorithm::RsaesOaepSha256,
            &ct,
            &BTreeMap::new(),
        )
        .await?;
    assert_eq!(pt.expose(), b"k");
    Ok(())
}

fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[tokio::test]
async fn throttling_is_retried_but_access_denied_is_not() -> Result<(), NetError> {
    let mock = mock()?;
    let client = client(&mock)?;
    let key = client.create_key(&AwsCreateKey::symmetric()).await?;
    mock.fail_requests(400, "ThrottlingException", 2);
    client.describe_key(key.arn()).await?;
    let before = mock.calls().len();
    mock.fail_requests(400, "AccessDeniedException", 1);
    let err = client.describe_key(key.arn()).await;
    assert!(matches!(
        err.as_ref().map_err(kms),
        Err(Some(KmsError::AccessDenied { .. }))
    ));
    assert_eq!(
        mock.calls().len(),
        before + 1,
        "access denied must not be retried"
    );
    // Exactly the policy's four attempts.
    mock.fail_requests(400, "ThrottlingException", 4);
    let err = client.describe_key(key.arn()).await;
    assert!(
        matches!(
            err.as_ref().map_err(kms),
            Err(Some(KmsError::Throttled { attempts: 4, .. }))
        ),
        "{err:?}"
    );
    // A lost CreateKey is not retried: its outcome is unknown.
    mock.fail_requests(500, "KMSInternalException", 1);
    let before = mock.calls().len();
    let err = client.create_key(&AwsCreateKey::symmetric()).await;
    assert!(
        matches!(
            err.as_ref().map_err(kms),
            Err(Some(KmsError::OutcomeUnknown { .. }))
        ),
        "{err:?}"
    );
    assert_eq!(mock.calls().len(), before + 1);
    // Unknown keys are typed.
    let err = client.describe_key("alias/none").await;
    assert!(matches!(
        err.as_ref().map_err(kms),
        Err(Some(KmsError::NotFound { .. }))
    ));
    Ok(())
}

#[tokio::test]
async fn session_tokens_and_wrong_secrets() -> Result<(), NetError> {
    let mock = MockAwsKms::start_with_session_token(REGION, "ASIA", "secret", "session-token")?;
    let base = AwsKmsClient::builder(REGION)
        .endpoint(mock.endpoint())
        .allow_plain_http(true)
        .http_client(mock.http_client()?);
    let good = base
        .credentials(Credentials::new("ASIA", "secret").with_session_token("session-token"))
        .build()?;
    good.create_key(&AwsCreateKey::symmetric()).await?;
    let bad = AwsKmsClient::builder(REGION)
        .endpoint(mock.endpoint())
        .allow_plain_http(true)
        .http_client(mock.http_client()?)
        .credentials(Credentials::new("ASIA", "wrong").with_session_token("session-token"))
        .build()?;
    let err = bad.create_key(&AwsCreateKey::symmetric()).await;
    assert!(matches!(
        err.as_ref().map_err(kms),
        Err(Some(KmsError::AccessDenied { .. }))
    ));
    Ok(())
}

fn store(mock: &MockAwsKms) -> Result<AwsKmsKeyStore, Box<dyn std::error::Error>> {
    Ok(AwsKmsKeyStore::new(client(mock)?)?)
}

#[test]
fn key_store_ml_dsa_framed_and_raw_signatures() -> Result<(), Box<dyn std::error::Error>> {
    let mock = mock()?;
    let store = store(&mock)?;
    for algorithm in [SignatureAlgorithm::MlDsa65, SignatureAlgorithm::MlDsa87] {
        let info = store.generate(KeySpec::Signing(algorithm))?;
        let public = info
            .public_key()
            .as_signing()
            .cloned()
            .ok_or("not signing")?;
        assert_eq!(public.algorithm(), algorithm);
        // A message far above the 4096-byte RAW limit.
        let message = vec![0x5a_u8; 100_000];
        let signature = store.sign(&info.key_id(), "legalis/registry/record/v1", &message)?;
        public.verify("legalis/registry/record/v1", &message, &signature)?;
        assert!(
            public
                .verify("legalis/other/v1", &message, &signature)
                .is_err()
        );
        let raw = store.sign_raw(
            &info.key_id(),
            RawSignatureScheme::MlDsa,
            RawSignInput::Message(b"plain fips 204"),
        )?;
        assert_eq!(raw.len(), signature.material().len());
        assert!(matches!(
            store.sign_raw(
                &info.key_id(),
                RawSignatureScheme::MlDsa,
                RawSignInput::Digest(&[0; 32])
            ),
            Err(CryptoError::Unsupported { .. })
        ));
    }
    // Hybrid keys do not exist in KMS.
    assert!(matches!(
        store.generate(KeySpec::signing()),
        Err(CryptoError::Unsupported { .. })
    ));
    Ok(())
}

#[test]
fn key_store_classical_raw_signatures_and_oaep() -> Result<(), Box<dyn std::error::Error>> {
    let mock = mock()?;
    let store = store(&mock)?;
    let ec = store.generate(KeySpec::Classical(ClassicalKeySpec::EcP384))?;
    let public = ec
        .public_key()
        .as_classical()
        .cloned()
        .ok_or("not classical")?;
    let alg = ClassicalAlgorithm::EcdsaP384Sha384;
    let sig = store.sign_raw(
        &ec.key_id(),
        RawSignatureScheme::Classical(alg),
        RawSignInput::Message(b"m"),
    )?;
    assert_eq!(sig.len(), 96, "r || s");
    public.verify(alg, b"m", &ClassicalSignature::from_ecdsa_fixed(alg, &sig)?)?;
    assert!(matches!(
        store.sign(&ec.key_id(), "legalis/x/v1", b"m"),
        Err(CryptoError::KeyUnusable { .. })
    ));
    let rsa = store.generate(KeySpec::Classical(ClassicalKeySpec::Rsa2048))?;
    let rsa_public = rsa
        .public_key()
        .as_classical()
        .cloned()
        .ok_or("not classical")?;
    let pss = ClassicalAlgorithm::RsaPssSha256;
    let digest = [3_u8; 32];
    let sig = store.sign_raw(
        &rsa.key_id(),
        RawSignatureScheme::Classical(pss),
        RawSignInput::Digest(&digest),
    )?;
    rsa_public.verify_digest(pss, &digest, &ClassicalSignature::from_rsa(pss, &sig)?)?;
    assert!(!store.can_rsa_oaep_unwrap(&rsa.key_id())?);
    assert!(matches!(
        store.rsa_oaep_unwrap(&rsa.key_id(), &[0; 256]),
        Err(CryptoError::KeyUnusable { .. })
    ));

    let enc_store = AwsKmsKeyStore::with_options(
        client(&mock)?,
        KmsStoreOptions::new().rsa_usage(RsaKeyUsage::Encrypt),
    )?;
    let wrap = enc_store.generate(KeySpec::Classical(ClassicalKeySpec::Rsa2048))?;
    let wrap_public = wrap
        .public_key()
        .as_classical()
        .cloned()
        .ok_or("not classical")?;
    assert!(enc_store.can_rsa_oaep_unwrap(&wrap.key_id())?);
    let ct = wrap_public.rsa_oaep_encrypt(b"wrapped data key")?;
    assert_eq!(
        enc_store.rsa_oaep_unwrap(&wrap.key_id(), &ct)?.expose(),
        b"wrapped data key"
    );
    assert!(matches!(
        enc_store.rsa_oaep_unwrap(&wrap.key_id(), &[1; 256]),
        Err(CryptoError::VerificationFailed { .. })
    ));
    assert!(matches!(
        enc_store.sign_raw(
            &wrap.key_id(),
            RawSignatureScheme::Classical(pss),
            RawSignInput::Digest(&digest)
        ),
        Err(CryptoError::KeyUnusable { .. })
    ));
    Ok(())
}

#[test]
fn key_store_envelope_encryption_and_rotation() -> Result<(), Box<dyn std::error::Error>> {
    let mock = mock()?;
    let store = store(&mock)?;
    let info = store.generate(KeySpec::DataKey(AeadAlgorithm::Aes256Gcm))?;
    let id = info.key_id();
    let sealed = store.seal(&id, b"case file", b"case-17")?;
    assert_eq!(&sealed[..4], b"LGKE");
    assert_eq!(store.open(&id, &sealed, b"case-17")?.expose(), b"case file");
    assert!(store.open(&id, &sealed, b"case-18").is_err());
    let mut altered = sealed.clone();
    let last = altered.len() - 1;
    altered[last] ^= 1;
    assert!(store.open(&id, &altered, b"case-17").is_err());

    let (dek, wrapped) = store.generate_wrapped_data_key(&id, b"ctx")?;
    assert_eq!(dek.algorithm(), AeadAlgorithm::Aes256Gcm);
    let back = store.decrypt_data_key(&id, &wrapped, b"ctx")?;
    assert_eq!(back.expose_secret(), dek.expose_secret());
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

    // The descriptor id is stable: a second store registering the ARN sees
    // the same key id.
    let arn = store.arn(&id)?;
    let other = AwsKmsKeyStore::new(client(&mock)?)?;
    assert_eq!(other.register(&arn)?.key_id(), id);
    assert_eq!(other.open(&id, &sealed, b"case-17")?.expose(), b"case file");

    // Rotation: a new key naming its predecessor; the old one is retired
    // but still opens.
    let next = store.rotate(&id)?;
    assert_eq!(next.predecessor(), Some(id));
    assert_eq!(store.key_info(&id)?.status(), KeyStatus::Retired);
    assert!(matches!(
        store.seal(&id, b"x", b""),
        Err(CryptoError::KeyUnusable { .. })
    ));
    assert_eq!(store.open(&id, &sealed, b"case-17")?.expose(), b"case file");
    assert_eq!(
        mock.tags(&arn).get(TAG_STATUS).map(String::as_str),
        Some("retired")
    );
    let next_arn = store.arn(&next.key_id())?;
    assert_eq!(
        mock.tags(&next_arn).get(TAG_PREDECESSOR),
        Some(&id.to_hex())
    );
    // A fresh store lists both, with the recorded status and predecessor.
    let fresh = AwsKmsKeyStore::new(client(&mock)?)?;
    let listed = fresh.list()?;
    assert_eq!(listed.len(), 2);
    let old = fresh.key_info(&id)?;
    assert_eq!(old.status(), KeyStatus::Retired);
    assert_eq!(fresh.key_info(&next.key_id())?.predecessor(), Some(id));
    Ok(())
}

#[test]
fn key_store_signature_tampering_is_detected() -> Result<(), Box<dyn std::error::Error>> {
    let mock = mock()?;
    let store = store(&mock)?;
    let info = store.generate(KeySpec::Signing(SignatureAlgorithm::MlDsa65))?;
    mock.tamper_signatures(1);
    assert!(matches!(
        store.sign(&info.key_id(), "legalis/x/v1", b"m"),
        Err(CryptoError::VerificationFailed { .. })
    ));
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn key_store_works_inside_a_current_thread_runtime() -> Result<(), Box<dyn std::error::Error>>
{
    let mock = mock()?;
    let store = store(&mock)?;
    let info = store.generate(KeySpec::Classical(ClassicalKeySpec::EcP256))?;
    let sig = store.sign_raw(
        &info.key_id(),
        RawSignatureScheme::Classical(ClassicalAlgorithm::EcdsaP256Sha256),
        RawSignInput::Message(b"m"),
    )?;
    assert_eq!(sig.len(), 64);
    drop(store);
    Ok(())
}

#[test]
fn key_store_call_timeout_is_typed() -> Result<(), Box<dyn std::error::Error>> {
    // A listener that accepts and never answers.
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let endpoint = format!("http://{}", listener.local_addr()?);
    let client = AwsKmsClient::builder(REGION)
        .credentials(Credentials::new("AKID", "secret"))
        .endpoint(endpoint)
        .allow_plain_http(true)
        .http_client(legalis_net::http::HttpClient::new(
            &legalis_net::HttpClientOptions::new().no_proxy(),
        )?)
        .build()?;
    let store = AwsKmsKeyStore::with_options(
        client,
        KmsStoreOptions::new().call_timeout(Duration::from_millis(300)),
    )?;
    // The request was sent and never answered: whether the key was created
    // is unknown, which the typed remote failure says.
    let err = store.generate(KeySpec::DataKey(AeadAlgorithm::default()));
    assert!(
        err.as_ref()
            .is_err_and(|e| e.is_outcome_unknown() && e.to_string().contains("aws-kms")),
        "{err:?}"
    );
    drop(listener);
    Ok(())
}

/// A service that signs with another key and names it in its answer is
/// refused when the caller named the key by its id (as by its ARN): the
/// signature is never checked against a public key the service picked.
#[tokio::test]
async fn an_answer_naming_another_key_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let mock = mock()?;
    let client = client(&mock)?;
    let spec = AwsCreateKey::new(AwsKeySpec::EccNistP256, AwsKeyUsage::SignVerify);
    let wanted = client.create_key(&spec).await?;
    let other = client.create_key(&spec).await?;
    let digest = [9_u8; 32];
    for requested in [wanted.key_id(), wanted.arn()] {
        mock.answer_sign_with(other.key_id());
        let result = client
            .sign(
                requested,
                AwsSigningAlgorithm::EcdsaSha256,
                AwsMessage::Digest(&digest),
            )
            .await;
        assert!(
            matches!(
                result.as_ref().map_err(kms),
                Err(Some(KmsError::MalformedResponse { .. }))
            ),
            "{requested}: {result:?}"
        );
    }
    // Answered honestly, both forms sign.
    for requested in [wanted.key_id(), wanted.arn()] {
        let signature = client
            .sign(
                requested,
                AwsSigningAlgorithm::EcdsaSha256,
                AwsMessage::Digest(&digest),
            )
            .await?;
        assert_eq!(signature.arn(), wanted.arn());
    }
    Ok(())
}
