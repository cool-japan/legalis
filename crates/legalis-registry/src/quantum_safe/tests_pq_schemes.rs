//! ML-DSA-65, SLH-DSA-SHA2-128s and ML-KEM-768 on registry records. The
//! primitives' published vectors are checked in legalis-crypto.

use super::*;
use crate::error::ServiceError;
use chrono::{TimeZone, Utc};
use legalis_core::clock::FixedClock;
use legalis_core::{Effect, EffectType, Statute};
use legalis_crypto::rand::DeterministicRng;
use legalis_crypto::sign::{SignatureAlgorithm, SigningKey, TrustStore, Validity};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

fn entry(title: &str) -> StatuteEntry {
    let statute = Statute::new("act-1", title, Effect::new(EffectType::Grant, "grant"));
    StatuteEntry::new(statute, "JP")
}

fn signer(key: impl Into<Arc<SigningKey>>) -> PqStatuteSigner {
    let key: Arc<SigningKey> = key.into();
    let at = Utc.with_ymd_and_hms(2026, 4, 1, 0, 0, 0).single();
    PqStatuteSigner::new(key)
        .expect("post-quantum key")
        .with_clock(Arc::new(FixedClock::new(at.expect("time"))))
}

fn key(scheme: SignatureScheme, seed: u8) -> SigningKey {
    scheme
        .generate_key_with(&mut DeterministicRng::from_seed([seed; 32]))
        .expect("key")
}

#[test]
fn both_schemes_sign_and_reject_what_was_not_signed() {
    for scheme in [SignatureScheme::MlDsa65, SignatureScheme::SlhDsaSha2128s] {
        let signer = signer(key(scheme, 1));
        let public = signer.public_key().expect("public key");
        assert_eq!(public.algorithm().to_string(), scheme.canonical_id());
        let item = entry("An Act");
        let signed = signer.sign_entry(&item).expect("sign");
        assert_eq!(signed.signed_at, "2026-04-01T00:00:00+00:00");
        assert_eq!(
            signed.verify(&item, &public).expect("verifies"),
            public.key_id()
        );

        // Altered content, another version, another key.
        assert!(matches!(
            signed.verify(&entry("Another Act"), &public),
            Err(ServiceError::Integrity(_))
        ));
        let mut later = item.clone();
        later.version = 2;
        assert!(signed.verify(&later, &public).is_err());
        let stranger = SigningKey::generate(SignatureAlgorithm::MlDsa65).expect("key");
        assert!(matches!(
            signed.verify(&item, stranger.public_key()),
            Err(ServiceError::Refused(_))
        ));

        // The claimed time and the format version are covered.
        let mut backdated = signed.clone();
        backdated.signed_at = "2020-01-01T00:00:00+00:00".into();
        assert!(matches!(
            backdated.verify(&item, &public),
            Err(ServiceError::Refused(_))
        ));
        let mut other_format = signed.clone();
        other_format.format_version = 2;
        assert!(other_format.verify(&item, &public).is_err());

        let json = serde_json::to_string(&signed).expect("ser");
        let back: PqSignedStatute = serde_json::from_str(&json).expect("de");
        assert_eq!(back, signed);
        assert!(back.verify(&item, &public).is_ok());
    }
}

#[test]
fn an_attackers_key_does_not_verify_and_a_signature_of_another_purpose_neither() {
    let genuine = Arc::new(key(SignatureScheme::MlDsa65, 1));
    let item = entry("Altered");
    let forged = signer(key(SignatureScheme::MlDsa65, 2))
        .sign_entry(&item)
        .expect("sign");
    assert!(forged.verify(&item, genuine.public_key()).is_err());

    // The genuine key's signature over the same bytes for another purpose.
    let mut transplanted = signer(Arc::clone(&genuine))
        .sign_entry(&item)
        .expect("sign");
    transplanted.signature = genuine
        .sign(crate::crypto_contexts::COMMIT_SIGNATURE, b"anything")
        .expect("sign");
    assert!(transplanted.verify(&item, genuine.public_key()).is_err());
}

#[test]
fn a_trust_store_applies_revocation() {
    let genuine = Arc::new(key(SignatureScheme::MlDsa65, 1));
    let item = entry("An Act");
    let signed = signer(Arc::clone(&genuine))
        .sign_entry(&item)
        .expect("sign");
    let t = |s| SystemTime::UNIX_EPOCH + Duration::from_secs(s);
    let mut store = TrustStore::new();
    assert!(signed.verify(&item, &store.at(t(10))).is_err());
    let id = store
        .insert(genuine.public_key().clone(), Validity::default())
        .expect("insert");
    assert_eq!(signed.verify(&item, &store.at(t(10))).expect("ok"), id);
    store.revoke(&id, t(20)).expect("revoke");
    assert!(signed.verify(&item, &store.at(t(30))).is_err());
}

#[test]
fn hybrid_keys_are_accepted_and_classical_ones_refused() {
    let hybrid = Arc::new(SigningKey::generate(SignatureAlgorithm::default()).expect("key"));
    let item = entry("An Act");
    let signed = signer(Arc::clone(&hybrid)).sign_entry(&item).expect("sign");
    assert_eq!(signed.algorithm(), SignatureAlgorithm::Ed25519MlDsa65);
    assert!(signed.verify(&item, hybrid.public_key()).is_ok());

    let classical = SigningKey::generate(SignatureAlgorithm::Ed25519).expect("key");
    assert!(matches!(
        PqStatuteSigner::new(Arc::new(classical)),
        Err(ServiceError::InvalidInput(_))
    ));
}

#[test]
fn the_stateful_scheme_has_no_stateless_key() {
    let scheme = SignatureScheme::HashMerkleLamportSha256;
    assert!(scheme.is_stateful());
    assert!(matches!(
        scheme.generate_key(),
        Err(ServiceError::InvalidInput(_))
    ));
    assert!(!SignatureScheme::MlDsa65.is_stateful());
}

#[test]
fn encapsulated_secrets_agree_only_for_the_recipient() {
    for scheme in [KemScheme::MlKem768, KemScheme::X25519MlKem768] {
        assert_eq!(KemScheme::from_id(scheme.canonical_id()), Some(scheme));
        assert_eq!(scheme.algorithm().to_string(), scheme.canonical_id());
        assert_eq!(
            serde_json::to_string(&scheme).expect("ser"),
            format!("\"{}\"", scheme.canonical_id())
        );
        let recipient = scheme.generate_key().expect("key");
        let (ciphertext, secret) = scheme.encapsulate(recipient.public_key()).expect("encaps");
        let opened = scheme.decapsulate(&recipient, &ciphertext).expect("decaps");
        assert_eq!(opened.expose(), secret.expose());

        let stranger = scheme.generate_key().expect("key");
        let wrong = scheme
            .decapsulate(&stranger, &ciphertext)
            .expect("implicit rejection");
        assert_ne!(wrong.expose(), secret.expose());
    }
    let hybrid = KemScheme::X25519MlKem768.generate_key().expect("key");
    assert!(matches!(
        KemScheme::MlKem768.encapsulate(hybrid.public_key()),
        Err(ServiceError::InvalidInput(_))
    ));
}
