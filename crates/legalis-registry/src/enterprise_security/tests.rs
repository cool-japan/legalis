//! The 0.1.6 tests of this module, rewritten where they asserted the old
//! placeholder behaviour.

use super::*;

#[test]
fn test_ldap_config_creation() {
    let config = LdapConfig::new(
        "ldap://ldap.example.com".to_string(),
        "dc=example,dc=com".to_string(),
    );

    assert_eq!(config.server_url, "ldap://ldap.example.com");
    assert_eq!(config.base_dn, "dc=example,dc=com");
    assert!(config.use_tls);
}

#[test]
fn test_ldap_config_with_credentials() {
    let config = LdapConfig::new(
        "ldap://ldap.example.com".to_string(),
        "dc=example,dc=com".to_string(),
    )
    .with_bind_credentials(
        "cn=admin,dc=example,dc=com".to_string(),
        "secret".to_string(),
    );

    assert!(config.bind_dn.is_some());
    assert!(config.bind_password.is_some());
}

#[test]
fn test_ldap_user_creation() {
    let user = LdapUser::new("uid=jdoe,dc=example,dc=com".to_string(), "jdoe".to_string());

    assert_eq!(user.username, "jdoe");
    assert_eq!(user.dn, "uid=jdoe,dc=example,dc=com");
}

#[test]
fn test_ldap_user_group_membership() {
    let mut user = LdapUser::new("uid=jdoe,dc=example,dc=com".to_string(), "jdoe".to_string());
    user.add_group("admins".to_string());
    user.add_group("users".to_string());

    assert!(user.is_member_of("admins"));
    assert!(user.is_member_of("users"));
    assert!(!user.is_member_of("guests"));
}

#[test]
fn test_sso_config_saml() {
    let config = SsoConfig::saml(
        "https://idp.example.com".to_string(),
        "https://sp.example.com".to_string(),
        "https://idp.example.com/metadata".to_string(),
    );

    assert_eq!(config.provider, SsoProvider::SAML);
    assert!(config.metadata_url.is_some());
}

#[test]
fn test_sso_config_oidc() {
    let config = SsoConfig::oidc(
        "https://idp.example.com".to_string(),
        "client123".to_string(),
        "secret".to_string(),
        "https://sp.example.com/callback".to_string(),
    );

    assert_eq!(config.provider, SsoProvider::OIDC);
    assert!(config.scopes.contains(&"openid".to_string()));
}

#[test]
fn test_sso_user_creation() {
    let user = SsoUser::new(
        "user123".to_string(),
        "user@example.com".to_string(),
        SsoProvider::OIDC,
    )
    .with_claim("name".to_string(), "John Doe".to_string());

    assert_eq!(user.user_id, "user123");
    assert_eq!(user.email, "user@example.com");
    assert!(user.claims.contains_key("name"));
}

#[test]
#[allow(deprecated)]
fn test_sso_manager_register_provider() {
    let manager = SsoManager::new();
    // Unregistered: the deprecated entry point names what is missing.
    let missing = manager.initiate_login(SsoProvider::OIDC);
    assert!(missing.is_err_and(|e| e.starts_with("not configured: ")));

    let config = SsoConfig::oidc(
        "https://idp.example.com".to_string(),
        "client123".to_string(),
        "secret".to_string(),
        "https://sp.example.com/callback".to_string(),
    );
    manager.register_provider(config);

    // Registered: still no bare URL (it would lose the session binding);
    // nothing is contacted and nothing is left pending.
    let result = manager.initiate_login(SsoProvider::OIDC);
    assert!(result.is_err_and(|e| e.contains("begin_login")));
    assert_eq!(manager.pending_logins(), 0);
}

#[test]
#[allow(deprecated)]
fn test_sso_manager_handle_callback() {
    let manager = SsoManager::new();
    let config = SsoConfig::oidc(
        "https://idp.example.com".to_string(),
        "client123".to_string(),
        "secret".to_string(),
        "https://sp.example.com/callback".to_string(),
    );

    manager.register_provider(config);

    // 0.1.6 logged in "user123" for any non-empty code.
    let result = manager.handle_callback(SsoProvider::OIDC, "auth_code".to_string());
    assert!(result.is_err_and(|e| e.contains("complete_login")));

    assert_eq!(manager.active_sessions(), 0);
}

#[test]
fn test_hsm_key_creation() {
    let key = HsmKey::new(
        "key123".to_string(),
        HsmKeyType::AES,
        "encryption-key".to_string(),
        256,
    );

    assert_eq!(key.key_id, "key123");
    assert_eq!(key.key_type, HsmKeyType::AES);
    assert_eq!(key.key_size, 256);
}

#[test]
fn test_hsm_config_creation() {
    let config = HsmConfig::new("AWS CloudHSM".to_string(), "hsm.example.com".to_string())
        .with_credential("api_key".to_string(), "secret".to_string());

    assert_eq!(config.provider, "AWS CloudHSM");
    assert!(config.credentials.contains_key("api_key"));
}

#[test]
fn test_hsm_client_generate_key() {
    let config = HsmConfig::new("memory".to_string(), String::new());
    let client = HsmClient::new(config);

    let key = client.generate_key("test-key".to_string(), HsmKeyType::AES, 256);
    assert!(key.is_ok());

    let key = key.unwrap();
    assert_eq!(key.label, "test-key");
    assert_eq!(key.key_size, 256);
}

#[test]
fn test_hsm_client_sign_verify() {
    let config = HsmConfig::new("memory".to_string(), String::new());
    let client = HsmClient::new(config);

    let key = client
        .generate_key("signing-key".to_string(), HsmKeyType::EC, 256)
        .unwrap();

    let data = b"test data";
    let signature = client.sign(&key.key_id, data).unwrap();
    assert_ne!(signature, data.to_vec());
    let verified = client.verify(&key.key_id, data, &signature).unwrap();

    assert!(verified);
    // 0.1.6 accepted the data itself as its signature.
    assert_eq!(client.verify(&key.key_id, data, data), Ok(false));
    assert_eq!(
        client.verify(&key.key_id, b"other data", &signature),
        Ok(false)
    );
}

#[test]
fn test_hsm_client_encrypt_decrypt() {
    let config = HsmConfig::new("memory".to_string(), String::new());
    let client = HsmClient::new(config);

    let key = client
        .generate_key("encryption-key".to_string(), HsmKeyType::AES, 256)
        .unwrap();

    let data = b"sensitive data";
    let encrypted = client.encrypt(&key.key_id, data).unwrap();
    assert_ne!(encrypted, data.to_vec());
    assert!(!encrypted.windows(data.len()).any(|w| w == data));
    let decrypted = client.decrypt(&key.key_id, &encrypted).unwrap();

    assert_eq!(data.to_vec(), decrypted);
}

#[test]
fn test_hsm_client_list_keys() {
    let config = HsmConfig::new("memory".to_string(), String::new());
    let client = HsmClient::new(config);

    client
        .generate_key("key1".to_string(), HsmKeyType::AES, 256)
        .unwrap();
    client
        .generate_key("key2".to_string(), HsmKeyType::EC, 384)
        .unwrap();

    let keys = client.list_keys();
    assert_eq!(keys.len(), 2);
}

#[test]
fn test_hsm_client_delete_key() {
    let config = HsmConfig::new("memory".to_string(), String::new());
    let client = HsmClient::new(config);

    let key = client
        .generate_key("temp-key".to_string(), HsmKeyType::AES, 256)
        .unwrap();

    let result = client.delete_key(&key.key_id);
    assert!(result.is_ok());

    let keys = client.list_keys();
    assert_eq!(keys.len(), 0);
}

#[test]
fn test_tamper_proof_log_entry_creation() {
    let entry = TamperProofLogEntry::new("test log".to_string(), "genesis".to_string());

    assert_eq!(entry.data, "test log");
    assert_eq!(entry.previous_hash, "genesis");
    assert!(entry.verify_hash());
}

#[test]
fn test_tamper_proof_log_entry_signing() {
    let mut entry = TamperProofLogEntry::new("test log".to_string(), "genesis".to_string());
    entry.sign("signing_key");

    assert!(entry.signature.is_some());
    assert!(entry.verify_signature("signing_key"));
    assert!(!entry.verify_signature("wrong_key"));
    // 0.1.6 put the key itself into the signature.
    assert!(
        entry
            .signature
            .as_deref()
            .is_some_and(|s| !s.contains("signing_key") && s.starts_with(ENTRY_MAC_PREFIX))
    );
}

#[test]
fn test_tamper_proof_log_append() {
    let log = TamperProofLog::new();

    let id1 = log.append("first entry".to_string());
    let id2 = log.append("second entry".to_string());

    assert_eq!(log.entry_count(), 2);

    let entry1 = log.get_entry(id1).unwrap();
    let entry2 = log.get_entry(id2).unwrap();

    assert_eq!(entry1.data, "first entry");
    assert_eq!(entry2.data, "second entry");
    assert_eq!(entry2.previous_hash, entry1.entry_hash);
}

#[test]
fn test_tamper_proof_log_verify_chain() {
    let log = TamperProofLog::new();

    log.append("entry 1".to_string());
    log.append("entry 2".to_string());
    log.append("entry 3".to_string());

    let result = log.verify_chain();
    assert!(result.is_ok());
}

#[test]
fn test_tamper_proof_log_with_signing() {
    let log = TamperProofLog::new().with_signing_key("test_key".to_string());

    log.append("signed entry 1".to_string());
    log.append("signed entry 2".to_string());

    let result = log.verify_chain();
    assert!(result.is_ok());
}

#[test]
fn test_field_encryption_config_creation() {
    let config = FieldEncryptionConfig::new("AES-256-GCM".to_string(), "key123".to_string())
        .add_field("email".to_string())
        .add_field("ssn".to_string())
        .with_rotation_period(30);

    assert_eq!(config.algorithm, "AES-256-GCM");
    assert_eq!(config.encrypted_fields.len(), 2);
    assert_eq!(config.key_rotation_days, 30);
}

#[test]
fn test_encrypted_field_creation() {
    let field = EncryptedField::new(
        "AES-256-GCM".to_string(),
        "key123".to_string(),
        "ciphertext".to_string(),
        "iv123".to_string(),
    );

    assert_eq!(field.algorithm, "AES-256-GCM");
    assert_eq!(field.ciphertext, "ciphertext");
}

#[test]
fn test_field_encryption_manager_encrypt_decrypt() {
    use legalis_crypto::aead::{AeadAlgorithm, KeyId, KeyRing, SymmetricKey};

    let config = FieldEncryptionConfig::new("AES-256-GCM".to_string(), "key123".to_string())
        .add_field("email".to_string());
    let mut ring = KeyRing::new();
    ring.insert_primary(
        KeyId::new("key123").unwrap(),
        SymmetricKey::generate(AeadAlgorithm::Aes256Gcm).unwrap(),
    )
    .unwrap();

    let manager = FieldEncryptionManager::new(config).with_key_ring(ring);

    let encrypted = manager.encrypt_field("email", "user@example.com").unwrap();
    assert!(!encrypted.ciphertext.contains("user@example.com"));
    let decrypted = manager.decrypt_field_for("email", &encrypted).unwrap();

    assert_eq!(decrypted, "user@example.com");
}

#[test]
fn test_field_encryption_manager_should_encrypt() {
    let config = FieldEncryptionConfig::new("AES-256-GCM".to_string(), "key123".to_string())
        .add_field("email".to_string())
        .add_field("ssn".to_string());

    let manager = FieldEncryptionManager::new(config);

    assert!(manager.should_encrypt("email"));
    assert!(manager.should_encrypt("ssn"));
    assert!(!manager.should_encrypt("name"));
}

#[test]
fn test_field_encryption_manager_not_configured() {
    let config = FieldEncryptionConfig::new("AES-256-GCM".to_string(), "key123".to_string())
        .add_field("email".to_string());

    let manager = FieldEncryptionManager::new(config);

    let result = manager.encrypt_field("ssn", "123-45-6789");
    assert!(result.is_err());
}

#[test]
fn test_tamper_proof_log_sha256_hash_chain() {
    let log = TamperProofLog::new();

    // Append two entries and verify that the chain is valid.
    let id1 = log.append("first event".to_string());
    let id2 = log.append("second event".to_string());

    // Both IDs should be distinct.
    assert_ne!(id1, id2);

    // The chain integrity check must pass.
    log.verify_chain()
        .expect("Hash chain should be intact after sha256-backed calculate_hash");
}

#[test]
fn test_tamper_proof_log_entry_hash_is_real_sha256() {
    let entry = TamperProofLogEntry::new("test data".to_string(), "genesis".to_string());

    // A real SHA-256 hex digest is exactly 64 characters long.
    assert_eq!(
        entry.entry_hash.len(),
        64,
        "SHA-256 hex digest must be 64 characters, got: '{}'",
        entry.entry_hash
    );
    // Every character must be a lowercase hex digit.
    assert!(
        entry.entry_hash.chars().all(|c| c.is_ascii_hexdigit()),
        "SHA-256 hex digest must contain only hex digits, got: '{}'",
        entry.entry_hash
    );

    // The hash must verify correctly.
    assert!(
        entry.verify_hash(),
        "verify_hash() must return true for a freshly created entry"
    );
}
