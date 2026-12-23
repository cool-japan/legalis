//! Mutated real messages for every secure-aggregation wire decoder.
//!
//! `tests::parsers_never_panic` and `tests::prefixed_parsers_never_panic`
//! feed arbitrary bytes, which almost never get past the first length
//! field. Here one message of each of the twelve kinds is taken from a real
//! session (hybrid X25519 + ML-KEM-768 masks, hybrid Ed25519 + ML-DSA-65
//! roster, the defaults) and then truncated, bit-flipped, given edited
//! length and count fields, duplicated, dropped and inserted bytes. The
//! properties: no panic, and whatever still parses re-encodes to exactly
//! the bytes it was parsed from (one encoding per message).

use std::collections::BTreeMap;
use std::sync::LazyLock;

use proptest::prelude::*;

use super::*;
use crate::error::{CryptoError, Result};
use crate::rand::DeterministicRng;
use crate::sign::{SignatureAlgorithm, SigningKey};

/// Parses `bytes` as one kind and re-encodes it; `None` when refused.
type Codec = fn(&[u8]) -> Option<Vec<u8>>;

/// (name, real encoding, codec) for each of the twelve kinds.
/// An empty list (the session failed) makes
/// `real_messages_round_trip_exactly` fail with the error instead of
/// panicking inside the static.
static SAMPLES: LazyLock<Vec<(&'static str, Vec<u8>, Codec)>> =
    LazyLock::new(|| real_session().unwrap_or_default());

fn real_session() -> Result<Vec<(&'static str, Vec<u8>, Codec)>> {
    let mut rng = DeterministicRng::from_seed([21; 32]);
    let keys: Vec<SigningKey> = (0..3)
        .map(|_| SigningKey::generate(SignatureAlgorithm::default()))
        .collect::<Result<_>>()?;
    let ids: Vec<ClientId> = (1..=3).map(ClientId::new).collect::<Result<_>>()?;
    let mut builder = SessionConfig::builder(Modulus::power_of_two(32)?, 3).session_id([4; 32]);
    for (id, k) in ids.iter().zip(&keys) {
        builder = builder.client(*id, k.public_key().clone());
    }
    let config = builder.build()?;
    let key = |id: ClientId| -> Result<&SigningKey> {
        keys.get(usize::from(id.get()) - 1)
            .ok_or(CryptoError::Internal { context: "test" })
    };

    let mut server = ServerCollectingKeys::new(&config);
    let mut advertised = BTreeMap::new();
    let mut advertise = None;
    for &id in &ids {
        let (state, msg) = ClientAdvertised::start_with(&config, id, key(id)?, &mut rng)?;
        advertise.get_or_insert_with(|| msg.to_bytes());
        server.receive(msg)?;
        advertised.insert(id, state);
    }
    let (mut server, directory) = server.finish()?;
    let mut shared = BTreeMap::new();
    let mut share_keys = None;
    for (id, state) in advertised {
        let (next, msg) = state.share_keys_with(&directory, key(id)?, &mut rng)?;
        share_keys.get_or_insert_with(|| msg.clone());
        server.receive(msg)?;
        shared.insert(id, next);
    }
    let (mut server, forwarded) = server.finish()?;
    let mut masked = BTreeMap::new();
    let mut masked_input = None;
    let mut forwarded_bytes = None;
    for fwd in forwarded {
        let id = fwd.recipient();
        let state = shared
            .remove(&id)
            .ok_or(CryptoError::Internal { context: "test" })?;
        forwarded_bytes.get_or_insert_with(|| fwd.to_bytes());
        let (next, msg) = state.masked_input(&fwd, &[1, 2, 3], key(id)?)?;
        masked_input.get_or_insert_with(|| msg.to_bytes());
        server.receive(msg)?;
        masked.insert(id, next);
    }
    let (mut server, request) = server.finish()?;
    let mut consistent = BTreeMap::new();
    let mut signature = None;
    for (id, state) in masked {
        let (next, msg) = state.sign_survivors(&request, key(id)?)?;
        signature.get_or_insert_with(|| msg.to_bytes());
        server.receive(msg)?;
        consistent.insert(id, next);
    }
    let (mut server, unmask) = server.finish()?;
    let mut response = None;
    for (id, state) in consistent {
        let msg = state.unmask(&unmask, key(id)?)?;
        response.get_or_insert_with(|| msg.to_bytes().expose().to_vec());
        server.receive(msg)?;
    }
    let result = server.finish()?;
    if result.sum() != [3u64, 6, 9].as_slice() {
        return Err(CryptoError::Internal {
            context: "secure-aggregation sample session",
        });
    }
    let missing = || CryptoError::Internal { context: "test" };
    let share_keys = share_keys.ok_or_else(missing)?;
    let entry = share_keys.entries.first().ok_or_else(missing)?.to_bytes();
    Ok(vec![
        ("LGXC SessionConfig", config.to_bytes(), |b| {
            SessionConfig::from_bytes(b).ok().map(|m| m.to_bytes())
        }),
        ("AdvertiseKeys", advertise.ok_or_else(missing)?, |b| {
            AdvertiseKeys::from_bytes(b).ok().map(|m| m.to_bytes())
        }),
        ("KeyDirectory", directory.to_bytes(), |b| {
            KeyDirectory::from_bytes(b).ok().map(|m| m.to_bytes())
        }),
        ("ShareEntry", entry, |b| {
            ShareEntry::from_bytes(b).ok().map(|m| m.to_bytes())
        }),
        ("ShareManifest", share_keys.manifest.to_bytes(), |b| {
            ShareManifest::from_bytes(b).ok().map(|m| m.to_bytes())
        }),
        ("ShareKeys", share_keys.to_bytes(), |b| {
            ShareKeys::from_bytes(b).ok().map(|m| m.to_bytes())
        }),
        (
            "ForwardedShares",
            forwarded_bytes.ok_or_else(missing)?,
            |b| ForwardedShares::from_bytes(b).ok().map(|m| m.to_bytes()),
        ),
        ("MaskedInput", masked_input.ok_or_else(missing)?, |b| {
            MaskedInput::from_bytes(b).ok().map(|m| m.to_bytes())
        }),
        ("ConsistencyRequest", request.to_bytes(), |b| {
            ConsistencyRequest::from_bytes(b).ok().map(|m| m.to_bytes())
        }),
        (
            "ConsistencySignature",
            signature.ok_or_else(missing)?,
            |b| {
                ConsistencySignature::from_bytes(b)
                    .ok()
                    .map(|m| m.to_bytes())
            },
        ),
        ("UnmaskRequest", unmask.to_bytes(), |b| {
            UnmaskRequest::from_bytes(b).ok().map(|m| m.to_bytes())
        }),
        ("UnmaskResponse", response.ok_or_else(missing)?, |b| {
            UnmaskResponse::from_bytes(b)
                .ok()
                .map(|m| m.to_bytes().expose().to_vec())
        }),
    ])
}

/// Every parser of the module, on any input.
fn parse_all(bytes: &[u8]) {
    let _ = SessionConfig::from_bytes(bytes);
    let _ = AdvertiseKeys::from_bytes(bytes);
    let _ = KeyDirectory::from_bytes(bytes);
    let _ = ShareEntry::from_bytes(bytes);
    let _ = ShareManifest::from_bytes(bytes);
    let _ = ShareKeys::from_bytes(bytes);
    let _ = ForwardedShares::from_bytes(bytes);
    let _ = MaskedInput::from_bytes(bytes);
    let _ = ConsistencyRequest::from_bytes(bytes);
    let _ = ConsistencySignature::from_bytes(bytes);
    let _ = UnmaskRequest::from_bytes(bytes);
    let _ = UnmaskResponse::from_bytes(bytes);
}

#[test]
fn real_messages_round_trip_exactly() {
    assert_eq!(
        SAMPLES.len(),
        12,
        "the sample session failed: {:?}",
        real_session().err()
    );
    for (name, bytes, codec) in SAMPLES.iter() {
        assert_eq!(codec(bytes).as_ref(), Some(bytes), "{name}");
    }
}

/// Every truncation of every real message is refused (each format ends
/// with a `finish` check, so a prefix is never a complete message).
#[test]
fn every_truncation_of_a_real_message_is_refused() {
    for (name, bytes, codec) in SAMPLES.iter() {
        for cut in 0..bytes.len() {
            let prefix = bytes.get(..cut).unwrap_or_default();
            assert!(codec(prefix).is_none(), "{name} cut at {cut}");
            parse_all(prefix);
        }
    }
}

proptest! {
    #![proptest_config(crate::fuzz::config())]

    #[test]
    fn mutated_real_messages_never_panic_and_round_trip(
        which in 0usize..12,
        muts in crate::fuzz::mutations(),
    ) {
        let samples = &*SAMPLES;
        prop_assume!(!samples.is_empty());
        let (name, bytes, codec) = &samples[which % samples.len()];
        let mutated = crate::fuzz::mutate(bytes, &muts);
        if let Some(again) = codec(&mutated) {
            prop_assert_eq!(&again, &mutated, "{} re-encoded differently", name);
        }
        parse_all(&mutated);
    }
}
