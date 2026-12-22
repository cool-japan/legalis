//! Regression tests: raw Ed25519 signing must never produce a signature that
//! verifies as one of this crate's framed (`LGSG`) signatures.
//!
//! Framed Ed25519 is pure Ed25519 over the public transcript
//! `F("legalis-crypto/sign/v1") || F(alg) || F(key id) || F(context) ||
//! F(message)`. Before the guard, whoever could drive `sign_raw` with the
//! Ed25519 scheme could submit that transcript and wrap the 64 returned
//! bytes as a crate signature for any context and message.

use std::time::Duration;

use proptest::prelude::*;

use super::*;
use crate::kdf::Argon2idParams;
use crate::sign::{PublicKeyId, Signature, SignatureAlgorithm};

const PASS: &[u8] = b"correct horse battery staple";

/// `u64be(len(x)) || x`, written out by hand (not through the crate's
/// transcript code) so the test is independent of it.
fn push_framed(out: &mut Vec<u8>, part: &[u8]) {
    out.extend_from_slice(&(part.len() as u64).to_be_bytes());
    out.extend_from_slice(part);
}

fn hand_built_tbs(key_id: &PublicKeyId, context: &str, message: &[u8]) -> Vec<u8> {
    let mut tbs = Vec::new();
    push_framed(&mut tbs, b"legalis-crypto/sign/v1");
    push_framed(&mut tbs, b"ed25519");
    push_framed(&mut tbs, key_id.as_bytes());
    push_framed(&mut tbs, context.as_bytes());
    push_framed(&mut tbs, message);
    tbs
}

/// The reviewer's proof of concept, run against `store`.
fn forgery_is_refused(store: &dyn KeyBackend) {
    let info = store
        .generate(KeySpec::Signing(SignatureAlgorithm::Ed25519))
        .unwrap();
    let id = info.key_id();
    let public = info.public_key().as_signing().cloned().unwrap();
    let context = "legalis/contract/approve/v1";
    let message = b"pay 1000000";
    let tbs = hand_built_tbs(&id, context, message);

    let attempt = store.sign_raw(
        &id,
        RawSignatureScheme::Ed25519,
        RawSignInput::Message(&tbs),
    );
    match attempt {
        Ok(raw) => {
            // Without the guard the forged LGSG signature verifies; make the
            // failure message say exactly that.
            let mut lgsg = b"LGSG\x01".to_vec();
            lgsg.push(SignatureAlgorithm::Ed25519.id());
            lgsg.extend_from_slice(id.as_bytes());
            lgsg.extend_from_slice(&raw);
            let forged = Signature::from_bytes(&lgsg).unwrap();
            let verdict = public.verify(context, message, &forged);
            panic!(
                "raw Ed25519 signed a framed transcript (forged signature verifies: {verdict:?})"
            );
        }
        Err(e) => assert!(e.is_key_unusable(), "unexpected error kind: {e}"),
    }

    // Only the prefix is refused: an ordinary interoperability input (a JWS
    // signing input never starts with a zero byte) still signs, and a
    // message that merely contains the tag later on is fine too.
    let raw = store
        .sign_raw(
            &id,
            RawSignatureScheme::Ed25519,
            RawSignInput::Message(b"eyJhbGciOiJFZERTQSJ9.e30"),
        )
        .unwrap();
    crate::sign::primitives::ed25519_verify(public.material(), b"eyJhbGciOiJFZERTQSJ9.e30", &raw)
        .unwrap();
    let mut late = b"x".to_vec();
    late.extend_from_slice(&tbs);
    store
        .sign_raw(
            &id,
            RawSignatureScheme::Ed25519,
            RawSignInput::Message(&late),
        )
        .unwrap();
    // The framed path is unaffected.
    let sig = store.sign(&id, context, message).unwrap();
    public.verify(context, message, &sig).unwrap();
}

#[test]
fn memory_store_refuses_raw_ed25519_over_a_framed_transcript() {
    forgery_is_refused(&MemoryKeyStore::new());
}

#[test]
fn software_store_refuses_raw_ed25519_over_a_framed_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let options = SoftwareKeyStoreOptions::new()
        .argon2_params(Argon2idParams::minimum())
        .lock_timeout(Duration::from_secs(20));
    let store = SoftwareKeyStore::open(dir.path(), PASS, options).unwrap();
    forgery_is_refused(&store);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Every transcript the framed API can sign with an Ed25519 key is
    /// refused by the raw path, whatever the context and message.
    #[test]
    fn every_framed_transcript_is_refused(
        context in "[a-z]{1,8}(/[a-z0-9]{1,8}){0,4}",
        message in proptest::collection::vec(any::<u8>(), 0..200),
    ) {
        let store = MemoryKeyStore::new();
        let id = store
            .generate(KeySpec::Signing(SignatureAlgorithm::Ed25519))
            .unwrap()
            .key_id();
        let tbs = crate::sign::tbs::to_be_signed(SignatureAlgorithm::Ed25519, &id, &context, &message)
            .unwrap();
        let err = store
            .sign_raw(&id, RawSignatureScheme::Ed25519, RawSignInput::Message(&tbs))
            .unwrap_err();
        prop_assert!(err.is_key_unusable());
    }
}
