//! The tamper-proof log tags and field-level encryption.

use chrono::TimeZone;
use legalis_core::clock::Clock;
use legalis_crypto::aead::{AeadAlgorithm, KeyId, KeyRing, SymmetricKey};

use super::*;
use crate::error::ServiceError;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn fixed_entry() -> Result<TamperProofLogEntry, Box<dyn std::error::Error>> {
    let timestamp = Utc
        .with_ymd_and_hms(2026, 1, 2, 3, 4, 5)
        .single()
        .ok_or("time")?
        .checked_add_signed(chrono::Duration::nanoseconds(123_456_789))
        .ok_or("time")?;
    Ok(TamperProofLogEntry {
        entry_id: Uuid::from_u128(0x0011_2233_4455_6677_8899_aabb_ccdd_eeff),
        timestamp,
        data: "Statut über §5".to_string(),
        previous_hash: "genesis".to_string(),
        entry_hash: "abc123".to_string(),
        signature: None,
    })
}

#[test]
fn entry_tag_matches_an_independent_hmac() -> TestResult {
    // Computed with Python's hmac/hashlib over the framing documented in
    // log_mac (F(x) = u64be(len) || x; seconds 1767323045, nanos 123456789).
    let mut entry = fixed_entry()?;
    entry.try_sign("k3y")?;
    assert_eq!(
        entry.signature.as_deref(),
        Some("hmac-sha256:v1:bc75fd9c4b8fa5dd69681b7ae75a2c90aaccef8fe9e1d03c1794e25716554dd2")
    );
    assert!(entry.verify_signature("k3y"));
    Ok(())
}

#[test]
fn every_field_is_covered_and_forgeries_fail() -> TestResult {
    let mut signed = fixed_entry()?;
    signed.sign("k3y");
    assert!(signed.verify_signature("k3y"));
    type Edit = Box<dyn Fn(&mut TamperProofLogEntry)>;
    let edits: Vec<Edit> = vec![
        Box::new(|e| e.data.push('!')),
        Box::new(|e| e.previous_hash = "other".into()),
        Box::new(|e| e.entry_hash = "abc124".into()),
        Box::new(|e| e.entry_id = Uuid::from_u128(1)),
        Box::new(|e| e.timestamp += chrono::Duration::nanoseconds(1)),
        // Moving bytes between fields keeps the 0.1.6 concatenation, not M.
        Box::new(|e| {
            e.data = "Statut über §5g".into();
            e.previous_hash = "enesis".into();
        }),
    ];
    for (index, edit) in edits.iter().enumerate() {
        let mut changed = signed.clone();
        edit(&mut changed);
        assert!(!changed.verify_signature("k3y"), "edit {index}");
    }
    // The 0.1.6 forgery: anybody could write sig_<key>_<hash>.
    let mut legacy = signed.clone();
    legacy.signature = Some(format!("sig_k3y_{}", legacy.entry_hash));
    assert!(!legacy.verify_signature("k3y"));
    let mut garbage = signed.clone();
    garbage.signature = Some(format!("{ENTRY_MAC_PREFIX}zz"));
    assert!(!garbage.verify_signature("k3y"));
    let mut upper = signed.clone();
    upper.signature = upper.signature.map(|s| s.to_uppercase());
    assert!(!upper.verify_signature("k3y"));
    assert!(!signed.verify_signature(""));
    Ok(())
}

#[test]
fn an_empty_key_does_not_sign() -> TestResult {
    let mut entry = fixed_entry()?;
    assert!(matches!(
        entry.try_sign(""),
        Err(ServiceError::InvalidInput(_))
    ));
    entry.sign("");
    assert!(entry.signature.is_none());
    Ok(())
}

#[test]
fn verify_chain_rejects_stripped_signatures_and_a_dropped_head() {
    let log = TamperProofLog::new().with_signing_key("chain-key".into());
    let first = log.append("one".into());
    let second = log.append("two".into());
    let _third = log.append("three".into());
    assert!(log.verify_chain().is_ok());

    // Stripping a tag passed in 0.1.6 ("verify signature if present").
    {
        let mut entries = lock(&log.entries);
        entries[1].signature = None;
    }
    assert_eq!(log.verify_chain(), Err(vec![second]));

    // Dropping the first entry leaves a chain that no longer starts at
    // genesis.
    let unsigned = TamperProofLog::new();
    let a = unsigned.append("a".into());
    let b = unsigned.append("b".into());
    lock(&unsigned.entries).remove(0);
    assert_eq!(unsigned.verify_chain(), Err(vec![b]));
    let _ = (first, a);

    // A key that differs from the signer's rejects every entry.
    let other = TamperProofLog::new().with_signing_key("other".into());
    *lock(&other.entries) = log.get_all_entries();
    assert!(other.verify_chain().is_err_and(|ids| ids.len() == 3));
}

fn ring(id: &str, algorithm: AeadAlgorithm) -> Result<KeyRing, Box<dyn std::error::Error>> {
    let mut ring = KeyRing::new();
    ring.insert_primary(KeyId::new(id)?, SymmetricKey::generate(algorithm)?)?;
    Ok(ring)
}

fn manager(algorithm: &str) -> FieldEncryptionConfig {
    FieldEncryptionConfig::new(algorithm.into(), "k1".into())
        .add_field("email".into())
        .add_field("ssn".into())
}

#[test]
fn field_aad_has_the_documented_layout() {
    // Written out with Python: F(context) || F("email") || F("k1").
    assert_eq!(
        legalis_crypto::encoding::hex_encode(&field_crypto::field_aad("email", "k1")),
        "00000000000000246c6567616c69732f72656769737472792f6669656c642d656e6372797074696f6e2f76310000000000000005656d61696c00000000000000026b31"
    );
}

#[test]
fn field_values_are_sealed_and_bound_to_their_field() -> TestResult {
    let m = FieldEncryptionManager::new(manager("AES-256-GCM"))
        .with_key_ring(ring("k1", AeadAlgorithm::Aes256Gcm)?);
    let a = m.try_encrypt_field("email", "alice@example.org")?;
    let b = m.try_encrypt_field("email", "alice@example.org")?;
    assert!(!a.ciphertext.contains("alice"));
    assert_ne!(a.iv, "random_iv");
    assert_ne!(a.iv, b.iv, "fresh nonce");
    assert_eq!(
        legalis_crypto::encoding::base64_decode(&a.iv)?.len(),
        12,
        "AES-GCM nonce"
    );
    assert_eq!(a.key_id, "k1");
    assert_eq!(m.decrypt_field_for("email", &a)?, "alice@example.org");

    // The same ciphertext read as another field is refused.
    assert!(matches!(
        m.decrypt_field_for("ssn", &a),
        Err(ServiceError::Integrity(_))
    ));
    // Tampering is refused.
    let mut bytes = legalis_crypto::encoding::base64_decode(&a.ciphertext)?;
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    let tampered = EncryptedField {
        ciphertext: legalis_crypto::encoding::base64_encode(&bytes),
        ..a.clone()
    };
    assert!(matches!(
        m.decrypt_field_for("email", &tampered),
        Err(ServiceError::Integrity(_))
    ));
    // An iv that is not the envelope's is refused.
    let wrong_iv = EncryptedField {
        iv: b.iv.clone(),
        ..a.clone()
    };
    assert!(matches!(
        m.decrypt_field_for("email", &wrong_iv),
        Err(ServiceError::Integrity(_))
    ));
    // The 0.1.6 "ciphertext" is not accepted as one.
    let legacy = EncryptedField::new(
        "AES-256-GCM".into(),
        "k1".into(),
        "encrypted_x".into(),
        "random_iv".into(),
    );
    assert!(m.decrypt_field_for("email", &legacy).is_err());
    assert_eq!(
        FieldEncryptionManager::read_legacy_v016_plaintext(&legacy).as_deref(),
        Some("x")
    );
    assert_eq!(FieldEncryptionManager::read_legacy_v016_plaintext(&a), None);
    Ok(())
}

#[test]
#[allow(deprecated)]
fn decrypt_field_without_a_field_name_is_refused() -> TestResult {
    let m = FieldEncryptionManager::new(manager("AES-256-GCM"))
        .with_key_ring(ring("k1", AeadAlgorithm::Aes256Gcm)?);
    let sealed = m.try_encrypt_field("email", "v")?;
    assert!(
        m.decrypt_field(&sealed)
            .is_err_and(|e| e.contains("decrypt_field_for"))
    );
    Ok(())
}

#[test]
fn field_encryption_needs_a_key_and_a_known_algorithm() -> TestResult {
    let none = FieldEncryptionManager::new(manager("AES-256-GCM"));
    assert!(
        none.try_encrypt_field("email", "v")
            .is_err_and(|e| e.is_not_configured())
    );
    assert!(
        none.encrypt_field("email", "v")
            .is_err_and(|e| e.starts_with("not configured: "))
    );
    let unknown = FieldEncryptionManager::new(manager("ROT13"))
        .with_key_ring(ring("k1", AeadAlgorithm::Aes256Gcm)?);
    assert!(
        unknown
            .try_encrypt_field("email", "v")
            .is_err_and(|e| e.is_unsupported())
    );
    // The output never names an algorithm other than the one used.
    let mismatch = FieldEncryptionManager::new(manager("AES-256-GCM"))
        .with_key_ring(ring("k1", AeadAlgorithm::XChaCha20Poly1305)?);
    assert!(
        mismatch
            .try_encrypt_field("email", "v")
            .is_err_and(|e| e.is_unsupported())
    );
    let xchacha = FieldEncryptionManager::new(manager("XChaCha20-Poly1305"))
        .with_key_ring(ring("k1", AeadAlgorithm::XChaCha20Poly1305)?);
    let sealed = xchacha.try_encrypt_field("ssn", "123-45-6789")?;
    assert_eq!(
        legalis_crypto::encoding::base64_decode(&sealed.iv)?.len(),
        24
    );
    assert_eq!(xchacha.decrypt_field_for("ssn", &sealed)?, "123-45-6789");
    Ok(())
}

#[test]
fn rotation_keeps_old_values_readable() -> TestResult {
    let clock = Arc::new(legalis_core::clock::FixedClock::new(
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
            .single()
            .ok_or("time")?,
    ));
    let m = FieldEncryptionManager::new(manager("AES-256-GCM").with_rotation_period(30))
        .with_key_ring(ring("k1", AeadAlgorithm::Aes256Gcm)?)
        .with_clock(clock.clone());
    let old = m.try_encrypt_field("email", "v")?;
    assert!(!m.is_due_for_rotation_at(&old, clock.now() + chrono::Duration::days(29)));
    assert!(m.is_due_for_rotation_at(&old, clock.now() + chrono::Duration::days(30)));
    m.rotate_key(
        KeyId::new("k2")?,
        SymmetricKey::generate(AeadAlgorithm::Aes256Gcm)?,
    )?;
    assert_eq!(m.decrypt_field_for("email", &old)?, "v");
    let renewed = m.reencrypt_field_for("email", &old)?;
    assert_eq!(renewed.key_id, "k2");
    assert_eq!(m.decrypt_field_for("email", &renewed)?, "v");
    // A value claiming another key id than its envelope is refused.
    let relabelled = EncryptedField {
        key_id: "k2".into(),
        ..old
    };
    assert!(matches!(
        m.decrypt_field_for("email", &relabelled),
        Err(ServiceError::Integrity(_))
    ));
    Ok(())
}

#[test]
fn field_encryption_with_an_hsm_data_key() -> TestResult {
    let hsm = Arc::new(HsmClient::new(HsmConfig::new(
        "memory".into(),
        String::new(),
    )));
    let key = hsm.try_generate_key("fields".into(), HsmKeyType::AES, 256)?;
    let config = FieldEncryptionConfig::new("AES-256-GCM".into(), key.key_id.clone())
        .add_field("email".into());
    let m = FieldEncryptionManager::new(config).with_hsm(Arc::clone(&hsm));
    let sealed = m.try_encrypt_field("email", "bob@example.org")?;
    assert!(!sealed.iv.is_empty());
    assert_eq!(m.decrypt_field_for("email", &sealed)?, "bob@example.org");
    assert!(matches!(
        m.decrypt_field_for("ssn", &sealed),
        Err(ServiceError::Integrity(_))
    ));

    // A key id the HSM does not hold, or a non-AES key, is refused.
    let missing = FieldEncryptionManager::new(
        FieldEncryptionConfig::new("AES-256-GCM".into(), "nope".into()).add_field("email".into()),
    )
    .with_hsm(Arc::clone(&hsm));
    assert!(
        missing
            .try_encrypt_field("email", "v")
            .is_err_and(|e| e.is_not_configured())
    );
    let ec = hsm.try_generate_key("ec".into(), HsmKeyType::EC, 256)?;
    let wrong = FieldEncryptionManager::new(
        FieldEncryptionConfig::new("AES-256-GCM".into(), ec.key_id).add_field("email".into()),
    )
    .with_hsm(hsm);
    assert!(matches!(
        wrong.try_encrypt_field("email", "v"),
        Err(ServiceError::InvalidInput(_))
    ));
    Ok(())
}

mod mutation {
    use proptest::prelude::*;

    use super::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        /// A mutated tag text never verifies and never panics.
        #[test]
        fn mutated_tags_never_verify(index in 0usize..79, byte in any::<u8>(), cut in 0usize..80) {
            let mut entry = fixed_entry().map_err(|e| TestCaseError::fail(e.to_string()))?;
            entry.sign("k3y");
            let original = entry.signature.clone().unwrap_or_default();
            let mut bytes = original.clone().into_bytes();
            let position = index % bytes.len();
            bytes[position] = byte;
            bytes.truncate(cut.max(1).min(bytes.len()));
            let mutated = String::from_utf8_lossy(&bytes).to_string();
            entry.signature = Some(mutated.clone());
            prop_assert_eq!(entry.verify_signature("k3y"), mutated == original);
        }

        /// A mutated sealed field never opens and never panics.
        #[test]
        fn mutated_ciphertexts_never_open(index in 0usize..4096, byte in 1u8..=255, text in any::<bool>()) {
            let ring = ring("k1", AeadAlgorithm::Aes256Gcm).map_err(|e| TestCaseError::fail(e.to_string()))?;
            let m = FieldEncryptionManager::new(manager("AES-256-GCM")).with_key_ring(ring);
            let sealed = m.try_encrypt_field("email", "alice@example.org")
                .map_err(|e| TestCaseError::fail(e.to_string()))?;
            let mutated = if text {
                // Mutate the base64 text itself (also invalid base64).
                let mut chars = sealed.ciphertext.clone().into_bytes();
                let position = index % chars.len();
                chars[position] ^= byte;
                EncryptedField { ciphertext: String::from_utf8_lossy(&chars).to_string(), ..sealed.clone() }
            } else {
                let mut bytes = legalis_crypto::encoding::base64_decode(&sealed.ciphertext)
                    .map_err(|e| TestCaseError::fail(e.to_string()))?;
                let position = index % bytes.len();
                bytes[position] ^= byte;
                EncryptedField { ciphertext: legalis_crypto::encoding::base64_encode(&bytes), ..sealed.clone() }
            };
            if mutated.ciphertext != sealed.ciphertext {
                prop_assert!(m.decrypt_field_for("email", &mutated).is_err());
            }
        }
    }
}

fn checkpoint_key(seed: u8) -> legalis_crypto::sign::SigningKey {
    legalis_crypto::sign::SigningKey::from_ed25519_seed(&[seed; 32]).expect("key")
}

/// A log of `n` entries, and the key that signs its checkpoints.
fn checkpoint_fixture(n: usize) -> (TamperProofLog, legalis_crypto::sign::SigningKey) {
    let log = TamperProofLog::new().with_signing_key("log key".into());
    for i in 0..n {
        log.append(format!("event {i}"));
    }
    (log, checkpoint_key(1))
}

#[test]
fn a_checkpoint_shows_that_the_end_of_the_log_was_removed() -> TestResult {
    let (log, key) = checkpoint_fixture(4);
    let checkpoint = log.checkpoint(&key)?;
    assert_eq!(checkpoint.length, 4);
    assert_eq!(
        log.verify_with_checkpoint(&checkpoint, key.public_key())?,
        key.key_id()
    );
    // Entries added later are fine.
    log.append("later".into());
    assert!(
        log.verify_with_checkpoint(&checkpoint, key.public_key())
            .is_ok()
    );
    // The last entries are removed: the log alone does not show it.
    lock(&log.entries).truncate(3);
    assert!(log.verify_chain().is_ok());
    assert!(matches!(
        log.verify_with_checkpoint(&checkpoint, key.public_key()),
        Err(ServiceError::Integrity(_))
    ));
    // Nor does filling it up again help.
    log.append("event 3".into());
    log.append("later".into());
    assert!(log.verify_chain().is_ok());
    assert!(matches!(
        log.verify_with_checkpoint(&checkpoint, key.public_key()),
        Err(ServiceError::Integrity(_))
    ));
    Ok(())
}

#[test]
fn exported_entries_are_verified_against_a_stored_checkpoint() -> TestResult {
    let (log, key) = checkpoint_fixture(3);
    let stored = serde_json::to_string(&log.checkpoint(&key)?)?;
    let checkpoint: AuditLogCheckpoint = serde_json::from_str(&stored)?;
    let export = serde_json::to_string(&log.get_all_entries())?;
    let entries: Vec<TamperProofLogEntry> = serde_json::from_str(&export)?;
    assert!(
        checkpoint
            .verify_entries(&entries, key.public_key())
            .is_ok()
    );

    let refused = |entries: &[TamperProofLogEntry]| {
        checkpoint
            .verify_entries(entries, key.public_key())
            .is_err()
    };
    let mut swapped = entries.clone();
    swapped.swap(0, 1);
    assert!(refused(&swapped));
    // A stripped tag leaves every hash and link intact.
    let mut stripped = entries.clone();
    stripped[1].signature = None;
    assert!(refused(&stripped));
    assert!(refused(&entries[1..]));
    assert!(refused(&[]));

    // Another key, and any change of what was signed.
    assert!(
        checkpoint
            .verify_entries(&entries, checkpoint_key(2).public_key())
            .is_err()
    );
    let mut shorter = checkpoint.clone();
    shorter.length = 2;
    assert!(shorter.verify_entries(&entries, key.public_key()).is_err());
    let mut other_version = checkpoint.clone();
    other_version.format_version = 2;
    assert!(matches!(
        other_version.verify_entries(&entries, key.public_key()),
        Err(ServiceError::Unsupported { .. })
    ));
    Ok(())
}

#[test]
fn an_empty_or_damaged_log_gets_no_checkpoint() {
    let (log, key) = checkpoint_fixture(0);
    assert!(matches!(
        log.checkpoint(&key),
        Err(ServiceError::InvalidInput(_))
    ));
    let (log, key) = checkpoint_fixture(2);
    if let Some(entry) = lock(&log.entries).first_mut() {
        entry.data = "altered".into();
    }
    assert!(matches!(
        log.checkpoint(&key),
        Err(ServiceError::Integrity(_))
    ));
}

#[test]
fn a_field_of_0_1_6_is_encrypted_by_the_upgrade() -> TestResult {
    let m = FieldEncryptionManager::new(manager("AES-256-GCM"))
        .with_key_ring(ring("k1", AeadAlgorithm::Aes256Gcm)?);
    let mut legacy = m.try_encrypt_field("email", "x")?;
    legacy.ciphertext = "encrypted_a@b.example".into();
    legacy.iv = "random_iv".into();
    let upgraded = m.upgrade_legacy_field("email", &legacy)?;
    assert!(!upgraded.ciphertext.contains("a@b.example"));
    assert_eq!(m.decrypt_field_for("email", &upgraded)?, "a@b.example");
    // Not applied to anything else.
    assert!(matches!(
        m.upgrade_legacy_field("email", &upgraded),
        Err(ServiceError::InvalidInput(_))
    ));
    // Without a key the value stays where it is.
    assert!(
        FieldEncryptionManager::new(manager("AES-256-GCM"))
            .upgrade_legacy_field("email", &legacy)
            .is_err_and(|e| e.is_not_configured())
    );
    Ok(())
}
