//! [`HsmClient`]: real keys, real signatures and envelopes, typed errors
//! for what cannot be provided.

use super::*;
use crate::error::ServiceError;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn memory() -> HsmClient {
    HsmClient::new(HsmConfig::new("memory".to_string(), String::new()))
}

#[test]
fn echoed_data_is_not_a_signature() -> TestResult {
    let client = memory();
    for (key_type, size) in [
        (HsmKeyType::EC, 256),
        (HsmKeyType::EC, 384),
        (HsmKeyType::EC, 521),
    ] {
        let key = client.try_generate_key("k".into(), key_type, size)?;
        let signature = client.try_sign(&key.key_id, b"statute 42")?;
        assert!(client.try_verify(&key.key_id, b"statute 42", &signature)?);
        // 0.1.6: the signature was the data, and verify compared the two.
        assert!(!client.try_verify(&key.key_id, b"statute 42", b"statute 42")?);
        assert!(!client.try_verify(&key.key_id, b"statute 43", &signature)?);
        let mut flipped = signature.clone();
        flipped[0] ^= 1;
        assert!(!client.try_verify(&key.key_id, b"statute 42", &flipped)?);
        assert!(!client.try_verify(&key.key_id, b"statute 42", &[])?);
    }
    Ok(())
}

#[test]
fn a_signature_of_one_key_does_not_verify_under_another() -> TestResult {
    let client = memory();
    let a = client.try_generate_key("a".into(), HsmKeyType::EC, 256)?;
    let b = client.try_generate_key("b".into(), HsmKeyType::EC, 256)?;
    assert_ne!(a.key_id, b.key_id);
    let signature = client.try_sign(&a.key_id, b"m")?;
    assert!(!client.try_verify(&b.key_id, b"m", &signature)?);
    Ok(())
}

#[test]
fn signatures_verify_with_the_exported_public_key() -> TestResult {
    use legalis_crypto::classical::{ClassicalAlgorithm, ClassicalSignature};
    use legalis_crypto::keystore::PublicKeyMaterial;

    let client = memory();
    let key = client.try_generate_key("k".into(), HsmKeyType::EC, 256)?;
    let signature = client.try_sign(&key.key_id, b"payload")?;
    assert_eq!(signature.len(), 64, "fixed r || s for P-256");
    let backend = client.key_backend()?;
    let id = key.key_id.parse()?;
    let PublicKeyMaterial::Classical(public) = backend.public_key(&id)? else {
        return Err("not a classical key".into());
    };
    let parsed =
        ClassicalSignature::from_ecdsa_fixed(ClassicalAlgorithm::EcdsaP256Sha256, &signature)?;
    public.verify(ClassicalAlgorithm::EcdsaP256Sha256, b"payload", &parsed)?;
    // The key id is the legalis-crypto key id of that public key.
    assert_eq!(public.key_id().to_string(), key.key_id);
    Ok(())
}

#[test]
fn aes_sealing_is_real_and_authenticated() -> TestResult {
    let client = memory();
    let key = client.try_generate_key("data".into(), HsmKeyType::AES, 256)?;
    let first = client.try_encrypt(&key.key_id, b"sensitive data")?;
    let second = client.try_encrypt(&key.key_id, b"sensitive data")?;
    assert_ne!(first, b"sensitive data".to_vec());
    assert_ne!(first, second, "fresh nonce per encryption");
    assert!(HsmClient::envelope_nonce(&first).is_some());
    assert_eq!(client.try_decrypt(&key.key_id, &first)?, b"sensitive data");

    // A flipped bit anywhere is refused (0.1.6 returned the input).
    for index in [0, first.len() / 2, first.len() - 1] {
        let mut tampered = first.clone();
        tampered[index] ^= 0x01;
        assert!(
            client.try_decrypt(&key.key_id, &tampered).is_err(),
            "{index}"
        );
    }
    // Associated data is bound.
    let bound = client.try_encrypt_with_aad(&key.key_id, b"v", b"record-1")?;
    assert_eq!(
        client.try_decrypt_with_aad(&key.key_id, &bound, b"record-1")?,
        b"v"
    );
    assert!(
        client
            .try_decrypt_with_aad(&key.key_id, &bound, b"record-2")
            .is_err()
    );
    assert!(client.try_decrypt(&key.key_id, &bound).is_err());
    // Another key does not open it.
    let other = client.try_generate_key("other".into(), HsmKeyType::AES, 256)?;
    assert!(client.try_decrypt(&other.key_id, &first).is_err());
    Ok(())
}

#[test]
fn rsa_keys_sign_with_pss_and_encrypt_with_oaep() -> TestResult {
    let client = memory();
    let key = client.try_generate_key("rsa".into(), HsmKeyType::RSA, 2048)?;
    let signature = client.try_sign(&key.key_id, b"m")?;
    assert_eq!(signature.len(), 256);
    assert!(client.try_verify(&key.key_id, b"m", &signature)?);
    assert!(!client.try_verify(&key.key_id, b"m", b"m")?);

    let sealed = client.try_encrypt(&key.key_id, b"short secret")?;
    assert_eq!(sealed.len(), 256);
    assert_eq!(client.try_decrypt(&key.key_id, &sealed)?, b"short secret");
    let mut tampered = sealed.clone();
    tampered[10] ^= 1;
    assert!(client.try_decrypt(&key.key_id, &tampered).is_err());
    // RSA-OAEP with SHA-256 holds at most 256 - 2 * 32 - 2 = 190 bytes.
    assert!(client.try_encrypt(&key.key_id, &[7u8; 190]).is_ok());
    assert!(client.try_encrypt(&key.key_id, &[7u8; 191]).is_err());
    // Associated data is the OAEP label: it must be repeated exactly.
    let labelled = client.try_encrypt_with_aad(&key.key_id, b"x", b"record-1")?;
    assert_eq!(
        client.try_decrypt_with_aad(&key.key_id, &labelled, b"record-1")?,
        b"x"
    );
    for other in [&b""[..], b"record-2"] {
        assert!(
            client
                .try_decrypt_with_aad(&key.key_id, &labelled, other)
                .is_err()
        );
    }
    Ok(())
}

#[test]
fn wrong_key_types_and_sizes_are_refused() -> TestResult {
    let client = memory();
    let aes = client.try_generate_key("aes".into(), HsmKeyType::AES, 256)?;
    assert!(matches!(
        client.try_sign(&aes.key_id, b"m"),
        Err(ServiceError::InvalidInput(_))
    ));
    assert!(client.try_verify(&aes.key_id, b"m", b"m").is_err());
    let ec = client.try_generate_key("ec".into(), HsmKeyType::EC, 256)?;
    assert!(
        client
            .try_encrypt(&ec.key_id, b"m")
            .is_err_and(|e| e.is_unsupported())
    );
    assert!(
        client
            .try_decrypt(&ec.key_id, b"m")
            .is_err_and(|e| e.is_unsupported())
    );

    for (key_type, size) in [
        (HsmKeyType::AES, 128),
        (HsmKeyType::AES, 0),
        (HsmKeyType::RSA, 1024),
        (HsmKeyType::EC, 255),
    ] {
        assert!(
            matches!(
                client.try_generate_key("x".into(), key_type, size),
                Err(ServiceError::InvalidInput(_))
            ),
            "{key_type:?} {size}"
        );
    }
    assert!(client.sign("unknown", b"m").is_err());
    Ok(())
}

#[test]
fn deleted_keys_are_retired() -> TestResult {
    let client = memory();
    let key = client.try_generate_key("k".into(), HsmKeyType::EC, 256)?;
    let signature = client.try_sign(&key.key_id, b"m")?;
    client.try_delete_key(&key.key_id)?;
    assert!(client.list_keys().is_empty());
    assert!(client.try_sign(&key.key_id, b"m").is_err());
    // The back end keeps the retired key for verification.
    let backend = client.key_backend()?;
    let info = backend.key_info(&key.key_id.parse()?)?;
    assert_eq!(info.status(), legalis_crypto::keystore::KeyStatus::Retired);
    let _ = signature;
    Ok(())
}

#[test]
fn hardware_and_unknown_providers_are_typed_errors() {
    for provider in ["PKCS#11", "pkcs11", "AWS CloudHSM", "acme-hsm", "Mock HSM"] {
        let client = HsmClient::new(HsmConfig::new(provider.to_string(), "localhost".into()));
        let err = client.try_generate_key("k".into(), HsmKeyType::AES, 256);
        assert!(
            err.as_ref().is_err_and(ServiceError::is_unsupported),
            "{provider}: {err:?}"
        );
        // The 0.1.6 String API keeps the stable prefix.
        let text = client.generate_key("k".into(), HsmKeyType::AES, 256);
        assert!(
            text.is_err_and(|e| e.starts_with("unsupported: ")),
            "{provider}"
        );
        assert!(client.list_keys().is_empty());
    }
    assert!(
        HsmClient::connect(
            HsmConfig::new(String::new(), String::new()),
            HsmConnectOptions::new()
        )
        .is_err_and(|e| e.is_not_configured())
    );
}

#[test]
fn software_store_needs_directory_and_passphrase_and_persists_keys() -> TestResult {
    use legalis_crypto::kdf::Argon2idParams;
    use legalis_crypto::keystore::SoftwareKeyStoreOptions;

    let no_dir = HsmClient::connect(
        HsmConfig::new("software".into(), String::new()),
        HsmConnectOptions::new(),
    );
    assert!(no_dir.is_err_and(|e| e.is_not_configured()));
    let dir = tempfile::Builder::new()
        .prefix("legalis-hsm-")
        .tempdir_in(std::env::temp_dir())?;
    let path = dir.path().join("keys");
    let endpoint = path.to_string_lossy().to_string();
    let no_pass = HsmClient::connect(
        HsmConfig::new("software".into(), endpoint.clone()),
        HsmConnectOptions::new(),
    );
    assert!(no_pass.is_err_and(|e| e.is_not_configured()));

    let options = HsmConnectOptions::new().software_store_options(
        SoftwareKeyStoreOptions::new().argon2_params(Argon2idParams::new(19 * 1024, 2, 1)?),
    );
    let config = HsmConfig::new("software".into(), endpoint)
        .with_credential("passphrase".into(), "correct horse".into());
    let client = HsmClient::connect(config.clone(), options.clone())?;
    let key = client.try_generate_key("k".into(), HsmKeyType::AES, 256)?;
    let sealed = client.try_encrypt(&key.key_id, b"kept")?;
    assert!(
        std::fs::read_dir(&path)?.count() >= 2,
        "key file and check record"
    );

    // A wrong passphrase is refused before anything is used.
    let wrong = HsmConfig {
        credentials: HashMap::from([("passphrase".to_string(), "guess".to_string())]),
        ..config
    };
    assert!(HsmClient::connect(wrong, options).is_err());
    let backend = client.key_backend()?;
    let opened = backend.open(&key.key_id.parse()?, &sealed, &hsm_aad_for_test())?;
    assert_eq!(opened.expose(), b"kept");
    Ok(())
}

/// The associated data `F(HSM_ENCRYPTION) || F("")`, written out by hand.
fn hsm_aad_for_test() -> Vec<u8> {
    let context = crate::crypto_contexts::HSM_ENCRYPTION.as_bytes();
    let mut out = (context.len() as u64).to_be_bytes().to_vec();
    out.extend_from_slice(context);
    out.extend_from_slice(&0u64.to_be_bytes());
    out
}

#[test]
fn a_custom_backend_plugs_in() -> TestResult {
    let backend: Arc<dyn legalis_crypto::keystore::KeyBackend> =
        Arc::new(legalis_crypto::keystore::MemoryKeyStore::new());
    let client = HsmClient::with_backend(HsmConfig::new("PKCS#11".into(), String::new()), backend);
    let key = client.try_generate_key("k".into(), HsmKeyType::EC, 256)?;
    assert!(client.try_verify(&key.key_id, b"m", &client.try_sign(&key.key_id, b"m")?)?);
    Ok(())
}

#[test]
fn config_debug_hides_credentials() {
    let config = HsmConfig::new("aws-kms".into(), String::new())
        .with_credential("secret_access_key".into(), "wJalrXUtnFEMI".into());
    let text = format!("{config:?}");
    assert!(!text.contains("wJalrXUtnFEMI"));
    assert!(text.contains("secret_access_key"));
}

#[cfg(not(feature = "kms-aws"))]
#[test]
fn aws_kms_without_its_feature_is_unsupported() {
    let client = HsmClient::new(HsmConfig::new("aws-kms".into(), String::new()));
    assert!(
        client
            .try_generate_key("k".into(), HsmKeyType::AES, 256)
            .is_err_and(|e| e.is_unsupported())
    );
}

#[cfg(not(feature = "kms-azure"))]
#[test]
fn azure_without_its_feature_is_unsupported() {
    let client = HsmClient::new(HsmConfig::new("Azure Key Vault".into(), String::new()));
    assert!(
        client
            .try_generate_key("k".into(), HsmKeyType::EC, 256)
            .is_err_and(|e| e.is_unsupported())
    );
}

#[cfg(feature = "kms-aws")]
#[test]
fn aws_kms_backend_against_the_mock() -> TestResult {
    use legalis_net::test_util::kms::MockAwsKms;

    // Missing credentials: not configured, never a local key.
    let bare = HsmConfig::new("AWS KMS".into(), String::new())
        .with_credential("region".into(), "eu-west-1".into());
    let err = HsmClient::connect(bare, HsmConnectOptions::new());
    assert!(err.is_err_and(|e| e.is_not_configured()));

    let mock = MockAwsKms::start("eu-west-1", "AKIDEXAMPLE", "kms-secret")?;
    let config = HsmConfig::new("aws-kms".into(), mock.endpoint())
        .with_credential("region".into(), "eu-west-1".into())
        .with_credential("access_key_id".into(), "AKIDEXAMPLE".into())
        .with_credential("secret_access_key".into(), "kms-secret".into());
    let options = HsmConnectOptions::new()
        .http_client(mock.http_client()?)
        .allow_plain_http(true);
    let client = HsmClient::connect(config.clone(), options.clone())?;
    let ec = client.try_generate_key("sig".into(), HsmKeyType::EC, 256)?;
    let signature = client.try_sign(&ec.key_id, b"statute")?;
    assert!(client.try_verify(&ec.key_id, b"statute", &signature)?);
    assert!(!client.try_verify(&ec.key_id, b"statute", b"statute")?);
    let aes = client.try_generate_key("data".into(), HsmKeyType::AES, 256)?;
    let sealed = client.try_encrypt(&aes.key_id, b"record")?;
    assert_ne!(sealed, b"record".to_vec());
    assert_eq!(client.try_decrypt(&aes.key_id, &sealed)?, b"record");
    assert!(mock.key_count() >= 2, "the keys live in the service");

    // What the service could not decrypt again is not encrypted.
    let rsa = client.try_generate_key("wrap".into(), HsmKeyType::RSA, 2048)?;
    assert!(
        client
            .try_encrypt_with_aad(&rsa.key_id, b"key", b"record-1")
            .is_err_and(|e| e.is_unsupported())
    );
    // A KMS key has one use, and a generated RSA key is a signing key.
    let signature = client.try_sign(&rsa.key_id, b"statute")?;
    assert!(client.try_verify(&rsa.key_id, b"statute", &signature)?);
    assert!(
        client
            .try_encrypt(&rsa.key_id, b"key")
            .is_err_and(|e| e.is_unsupported())
    );

    // Wrong secret: the service refuses.
    let wrong = HsmConfig {
        credentials: HashMap::from([
            ("region".to_string(), "eu-west-1".to_string()),
            ("access_key_id".to_string(), "AKIDEXAMPLE".to_string()),
            ("secret_access_key".to_string(), "wrong".to_string()),
        ]),
        ..config
    };
    let refused = HsmClient::connect(wrong, options)?;
    assert!(
        refused
            .try_generate_key("k".into(), HsmKeyType::EC, 256)
            .is_err()
    );
    Ok(())
}

#[cfg(feature = "kms-azure")]
#[test]
fn azure_key_vault_backend_against_the_mock() -> TestResult {
    use legalis_net::test_util::kms::MockKeyVault;

    let no_vault = HsmConfig::new("azure-key-vault".into(), String::new());
    assert!(
        HsmClient::connect(no_vault, HsmConnectOptions::new())
            .is_err_and(|e| e.is_not_configured())
    );

    let mock = MockKeyVault::start("contoso.example", "app-id", "vault-secret")?;
    let config = HsmConfig::new("Azure Key Vault".into(), mock.vault_url())
        .with_credential("tenant_id".into(), "contoso.example".into())
        .with_credential("client_id".into(), "app-id".into())
        .with_credential("client_secret".into(), "vault-secret".into())
        .with_credential("authority_host".into(), mock.authority_host());
    let client = HsmClient::connect(
        config,
        HsmConnectOptions::new().http_client(mock.http_client()?),
    )?;
    let ec = client.try_generate_key("sig".into(), HsmKeyType::EC, 256)?;
    let signature = client.try_sign(&ec.key_id, b"statute")?;
    assert!(client.try_verify(&ec.key_id, b"statute", &signature)?);
    assert!(!client.try_verify(&ec.key_id, b"statute", b"statute")?);
    assert!(mock.key_count() >= 1);

    // A generated RSA key is a signing key, and no OAEP label is taken.
    let rsa = client.try_generate_key("wrap".into(), HsmKeyType::RSA, 2048)?;
    for aad in [&b""[..], b"record-1"] {
        assert!(
            client
                .try_encrypt_with_aad(&rsa.key_id, b"key", aad)
                .is_err_and(|e| e.is_unsupported())
        );
    }
    Ok(())
}

#[test]
fn keys_of_a_reopened_store_are_found_again() -> TestResult {
    use legalis_crypto::kdf::Argon2idParams;
    use legalis_crypto::keystore::SoftwareKeyStoreOptions;

    let dir = tempfile::Builder::new()
        .prefix("legalis-hsm-reopen-")
        .tempdir_in(std::env::temp_dir())?;
    let config = HsmConfig::new(
        "software".into(),
        dir.path().join("keys").to_string_lossy().to_string(),
    )
    .with_credential("passphrase".into(), "correct horse".into());
    let options = HsmConnectOptions::new().software_store_options(
        SoftwareKeyStoreOptions::new().argon2_params(Argon2idParams::new(19 * 1024, 2, 1)?),
    );
    let (aes, ec, sealed, signature, field) = {
        let first = Arc::new(HsmClient::connect(config.clone(), options.clone())?);
        let aes = first.try_generate_key("fields".into(), HsmKeyType::AES, 256)?;
        let ec = first.try_generate_key("sig".into(), HsmKeyType::EC, 384)?;
        let sealed = first.try_encrypt(&aes.key_id, b"kept")?;
        let signature = first.try_sign(&ec.key_id, b"m")?;
        let fields = FieldEncryptionManager::new(
            FieldEncryptionConfig::new("AES-256-GCM".into(), aes.key_id.clone())
                .add_field("email".into()),
        )
        .with_hsm(first);
        let field = fields.try_encrypt_field("email", "carol@example.org")?;
        (aes, ec, sealed, signature, field)
    };

    // A new client on the same directory (a restart).
    let second = Arc::new(HsmClient::connect(config, options)?);
    assert!(second.list_keys().is_empty());
    assert_eq!(second.try_decrypt(&aes.key_id, &sealed)?, b"kept");
    assert!(second.try_verify(&ec.key_id, b"m", &signature)?);
    let found = second.list_keys();
    assert!(
        found
            .iter()
            .any(|k| k.key_id == ec.key_id && k.key_type == HsmKeyType::EC && k.key_size == 384)
    );
    assert!(
        found
            .iter()
            .any(|k| k.key_id == aes.key_id && k.key_type == HsmKeyType::AES && k.label.is_empty())
    );
    let fields = FieldEncryptionManager::new(
        FieldEncryptionConfig::new("AES-256-GCM".into(), aes.key_id.clone())
            .add_field("email".into()),
    )
    .with_hsm(Arc::clone(&second));
    assert_eq!(
        fields.decrypt_field_for("email", &field)?,
        "carol@example.org"
    );
    // An id the store does not hold is still unknown.
    assert!(second.try_sign(&"0".repeat(64), b"m").is_err());
    Ok(())
}

#[test]
fn post_quantum_signatures_through_the_backend() -> TestResult {
    let client = memory();
    let key_id = client.generate_post_quantum_signing_key()?;
    let signature = client.sign_post_quantum(&key_id, b"statute 42")?;
    assert!(client.verify_post_quantum(&key_id, b"statute 42", &signature)?);
    assert!(!client.verify_post_quantum(&key_id, b"statute 42", b"statute 42")?);
    assert!(!client.verify_post_quantum(&key_id, b"statute 43", &signature)?);
    let mut flipped = signature.clone();
    let last = flipped.len() - 1;
    flipped[last] ^= 1;
    assert!(!client.verify_post_quantum(&key_id, b"statute 42", &flipped)?);
    // The signature is bound to the HSM_SIGNATURE context.
    let backend = client.key_backend()?;
    let id = key_id.parse()?;
    let legalis_crypto::keystore::PublicKeyMaterial::Signing(public) = backend.public_key(&id)?
    else {
        return Err("not a signing key".into());
    };
    let parsed = legalis_crypto::sign::Signature::from_bytes(&signature)?;
    assert!(
        public
            .verify(
                crate::crypto_contexts::HSM_SIGNATURE,
                b"statute 42",
                &parsed
            )
            .is_ok()
    );
    assert!(
        public
            .verify(
                crate::crypto_contexts::COMMIT_SIGNATURE,
                b"statute 42",
                &parsed
            )
            .is_err()
    );
    assert!(public.algorithm().is_hybrid());
    // Not an HsmKeyType key: absent from list_keys, refused by try_sign.
    assert!(client.list_keys().is_empty());
    assert!(client.try_sign(&key_id, b"m").is_err());
    let aes = client.try_generate_key("aes".into(), HsmKeyType::AES, 256)?;
    assert!(
        client
            .verify_post_quantum(&aes.key_id, b"m", &signature)
            .is_err()
    );
    Ok(())
}

/// The 0.1.6 auto traits of the types that gained private fields.
#[test]
fn public_types_keep_their_auto_traits() {
    fn assert_traits<
        T: Send + Sync + Unpin + std::panic::UnwindSafe + std::panic::RefUnwindSafe,
    >() {
    }
    assert_traits::<LdapClient>();
    assert_traits::<SsoManager>();
    assert_traits::<HsmClient>();
    assert_traits::<FieldEncryptionManager>();
    assert_traits::<TamperProofLog>();
    assert_traits::<TamperProofLogEntry>();
    assert_traits::<EncryptedField>();
}
