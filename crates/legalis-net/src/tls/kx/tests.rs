//! Known-answer and robustness tests of the key-exchange groups.
//!
//! The vectors (`tests/data/x25519mlkem768.json`) were produced by an
//! independent implementation: the ML-KEM-768 encapsulation key, ciphertext
//! and shared key by OpenSSL 4.1.0 from a fixed seed, the X25519 values are
//! RFC 7748 §6.1 (re-derived with OpenSSL). The server-side ciphertext for
//! a fixed message was computed by this crate and its shared key confirmed
//! by OpenSSL's decapsulation. Neither the draft nor rustls publishes
//! whole-group vectors for X25519MLKEM768.

use super::*;

struct Vectors {
    seed: [u8; 64],
    ek: Vec<u8>,
    ct_openssl: Vec<u8>,
    ss_openssl: Vec<u8>,
    client_scalar: [u8; 32],
    client_public: Vec<u8>,
    server_scalar: [u8; 32],
    server_public: Vec<u8>,
    x25519_secret: Vec<u8>,
    message: [u8; 32],
    ct_for_message: Vec<u8>,
    ss_for_message: Vec<u8>,
}

fn field(json: &serde_json::Value, name: &str) -> Vec<u8> {
    let text = json[name].as_str().unwrap_or_default();
    hex::decode(text).unwrap_or_default()
}

fn array<const N: usize>(bytes: &[u8]) -> [u8; N] {
    let mut out = [0_u8; N];
    if bytes.len() == N {
        out.copy_from_slice(bytes);
    }
    out
}

fn vectors() -> Vectors {
    let json: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/data/x25519mlkem768.json"))
            .unwrap_or_default();
    Vectors {
        seed: array(&field(&json, "mlkem768_seed")),
        ek: field(&json, "mlkem768_encapsulation_key"),
        ct_openssl: field(&json, "mlkem768_ciphertext_openssl"),
        ss_openssl: field(&json, "mlkem768_shared_key_openssl"),
        client_scalar: array(&field(&json, "x25519_client_scalar")),
        client_public: field(&json, "x25519_client_public"),
        server_scalar: array(&field(&json, "x25519_server_scalar")),
        server_public: field(&json, "x25519_server_public"),
        x25519_secret: field(&json, "x25519_shared_secret"),
        message: array(&field(&json, "mlkem768_message")),
        ct_for_message: field(&json, "mlkem768_ciphertext_for_message"),
        ss_for_message: field(&json, "mlkem768_shared_key_for_message"),
    }
}

fn concat(a: &[u8], b: &[u8]) -> Vec<u8> {
    [a, b].concat()
}

fn is_invalid_share<T>(result: &Result<T, Error>) -> bool {
    matches!(
        result,
        Err(Error::PeerMisbehaved(PeerMisbehaved::InvalidKeyShare))
    )
}

fn client(v: &Vectors) -> ActiveX25519MlKem768 {
    match X25519MlKem768::start_with(
        MlKem768DecapsulationKey::from_seed(&v.seed),
        X25519Secret::from_bytes(&v.client_scalar),
    ) {
        Ok(active) => active,
        Err(e) => panic!("client start: {e}"),
    }
}

#[test]
fn vectors_are_complete() {
    let v = vectors();
    assert_eq!(v.ek.len(), MLKEM768_ENCAPSULATION_KEY_LEN);
    assert_eq!(v.ct_openssl.len(), MLKEM768_CIPHERTEXT_LEN);
    assert_eq!(v.ss_openssl.len(), 32);
    assert_eq!(v.ct_for_message.len(), MLKEM768_CIPHERTEXT_LEN);
    assert_eq!(v.ss_for_message.len(), 32);
    assert_eq!(v.x25519_secret.len(), 32);
}

#[test]
fn code_point_and_versions() {
    assert_eq!(u16::from(X25519MLKEM768.name()), 0x11EC);
    assert!(X25519MLKEM768.name().post_quantum_secure());
    assert!(X25519MLKEM768.usable_for_version(ProtocolVersion::TLSv1_3));
    assert!(!X25519MLKEM768.usable_for_version(ProtocolVersion::TLSv1_2));
    assert!(X25519MLKEM768.ffdhe_group().is_none());
    assert!(!X25519MLKEM768.fips());
    assert_eq!(X25519.name(), NamedGroup::X25519);
}

#[test]
fn x25519_matches_rfc7748() {
    let v = vectors();
    let client = X25519Secret::from_bytes(&v.client_scalar);
    let server = X25519Secret::from_bytes(&v.server_scalar);
    assert_eq!(client.public_key().to_vec(), v.client_public);
    assert_eq!(server.public_key().to_vec(), v.server_public);
    let shared = x25519(&client, &v.server_public).map(|s| s.expose().to_vec());
    assert_eq!(shared.ok(), Some(v.x25519_secret.clone()));
}

#[test]
fn client_share_is_ek_then_x25519() {
    let v = vectors();
    let active = client(&v);
    assert_eq!(active.pub_key(), concat(&v.ek, &v.client_public).as_slice());
    assert_eq!(active.pub_key().len(), X25519MLKEM768_CLIENT_SHARE_LEN);
    assert_eq!(
        active.hybrid_component(),
        Some((NamedGroup::X25519, v.client_public.as_slice()))
    );
    assert_eq!(active.group(), NamedGroup::X25519MLKEM768);
}

#[test]
fn client_decapsulates_the_openssl_ciphertext() {
    let v = vectors();
    let secret = Box::new(client(&v)).complete(&concat(&v.ct_openssl, &v.server_public));
    let expected = concat(&v.ss_openssl, &v.x25519_secret);
    assert_eq!(
        secret.map(|s| s.secret_bytes().to_vec()).ok(),
        Some(expected)
    );
}

#[test]
fn server_response_is_known() {
    let v = vectors();
    let client_share = concat(&v.ek, &v.client_public);
    let encapsulate =
        |ek: &[u8]| legalis_crypto::kem::raw::ml_kem_768_encapsulate_deterministic(ek, &v.message);
    let (share, secret) = match X25519MlKem768::respond_with(
        &client_share,
        encapsulate,
        &X25519Secret::from_bytes(&v.server_scalar),
    ) {
        Ok(out) => out,
        Err(e) => panic!("server: {e}"),
    };
    assert_eq!(share.len(), X25519MLKEM768_SERVER_SHARE_LEN);
    assert_eq!(share, concat(&v.ct_for_message, &v.server_public));
    let expected = concat(&v.ss_for_message, &v.x25519_secret);
    assert_eq!(secret.as_slice(), expected.as_slice());
    // The client derives the same secret from the server's share.
    let client_secret = Box::new(client(&v)).complete(&share);
    assert_eq!(
        client_secret.map(|s| s.secret_bytes().to_vec()).ok(),
        Some(expected)
    );
}

#[test]
fn random_round_trip_and_component() {
    let started = X25519MLKEM768.start();
    let Ok(client) = started else {
        panic!("start failed")
    };
    let Ok(server) = X25519MLKEM768.start_and_complete(client.pub_key()) else {
        panic!("server failed")
    };
    assert_eq!(server.group, NamedGroup::X25519MLKEM768);
    assert_eq!(server.pub_key.len(), X25519MLKEM768_SERVER_SHARE_LEN);
    let server_secret = server.secret.secret_bytes().to_vec();
    assert_eq!(server_secret.len(), X25519MLKEM768_SECRET_LEN);
    let client_secret = client
        .complete(&server.pub_key)
        .map(|s| s.secret_bytes().to_vec());
    assert_eq!(client_secret.ok(), Some(server_secret));

    // A classical server answers the X25519 component only.
    let Ok(client) = X25519MLKEM768.start() else {
        panic!("start failed")
    };
    let component = client
        .hybrid_component()
        .map(|(_, public)| public.to_vec())
        .unwrap_or_default();
    let Ok(classical) = X25519.start_and_complete(&component) else {
        panic!("X25519 server failed")
    };
    let secret = client
        .complete_hybrid_component(&classical.pub_key)
        .map(|s| s.secret_bytes().to_vec());
    assert_eq!(secret.ok(), Some(classical.secret.secret_bytes().to_vec()));
}

#[test]
fn wrong_client_share_lengths_are_rejected() {
    let v = vectors();
    let share = concat(&v.ek, &v.client_public);
    for len in [0, 32, 1184, 1215] {
        assert!(is_invalid_share(
            &X25519MLKEM768.start_and_complete(&share[..len])
        ));
    }
    let mut longer = share.clone();
    longer.push(0);
    assert!(is_invalid_share(
        &X25519MLKEM768.start_and_complete(&longer)
    ));
}

#[test]
fn wrong_server_share_lengths_are_rejected() {
    let v = vectors();
    let share = concat(&v.ct_openssl, &v.server_public);
    for len in [0, 32, 1088, 1119] {
        assert!(is_invalid_share(
            &Box::new(client(&v)).complete(&share[..len])
        ));
    }
    let mut longer = share;
    longer.push(0);
    assert!(is_invalid_share(&Box::new(client(&v)).complete(&longer)));
    for len in [0, 31, 33, 1120] {
        let bytes = vec![9_u8; len];
        assert!(is_invalid_share(
            &Box::new(client(&v)).complete_hybrid_component(&bytes)
        ));
    }
}

#[test]
fn encapsulation_key_failing_the_modulus_check_is_rejected() {
    let v = vectors();
    let mut share = concat(&v.ek, &v.client_public);
    // The first 12-bit coefficient becomes 0xFFF = 4095 >= q = 3329.
    share[0] = 0xff;
    share[1] |= 0x0f;
    assert!(is_invalid_share(&X25519MLKEM768.start_and_complete(&share)));
}

#[test]
fn all_zero_x25519_secret_is_rejected() {
    let v = vectors();
    // u = 0 has small order: every scalar maps it to zero.
    let zero = [0_u8; 32];
    let share = concat(&v.ek, &zero);
    assert!(is_invalid_share(&X25519MLKEM768.start_and_complete(&share)));
    let server = concat(&v.ct_openssl, &zero);
    assert!(is_invalid_share(&Box::new(client(&v)).complete(&server)));
    assert!(is_invalid_share(
        &Box::new(client(&v)).complete_hybrid_component(&zero)
    ));
    assert!(is_invalid_share(&X25519.start_and_complete(&zero)));
    // u = 1 has order 1 as well (the identity).
    let mut one = [0_u8; 32];
    one[0] = 1;
    assert!(is_invalid_share(&X25519.start_and_complete(&one)));
}

#[test]
fn tampered_ciphertext_gives_an_unrelated_mlkem_secret() {
    let v = vectors();
    let mut ct = v.ct_openssl.clone();
    ct[17] ^= 0x01;
    let secret = Box::new(client(&v))
        .complete(&concat(&ct, &v.server_public))
        .map(|s| s.secret_bytes().to_vec())
        .unwrap_or_default();
    assert_eq!(secret.len(), X25519MLKEM768_SECRET_LEN);
    assert_ne!(&secret[..32], v.ss_openssl.as_slice());
    assert_eq!(&secret[32..], v.x25519_secret.as_slice());
}

mod mutated_shares {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        /// A client share (the peer's bytes on the server side) with any
        /// one byte changed, or cut, or extended: a share or a typed
        /// error, never a panic.
        #[test]
        fn mutated_client_shares_never_panic(
            at in any::<prop::sample::Index>(),
            value in any::<u8>(),
            cut in any::<prop::sample::Index>(),
            extend in any::<bool>(),
        ) {
            let v = vectors();
            let mut share = concat(&v.ek, &v.client_public);
            let at = at.index(share.len());
            share[at] = value;
            let _ = X25519MLKEM768.start_and_complete(&share);
            let mut cut_share = share[..cut.index(share.len() + 1)].to_vec();
            if extend {
                cut_share.extend_from_slice(&share);
            }
            let _ = X25519MLKEM768.start_and_complete(&cut_share);
        }

        /// Arbitrary bytes as either share: a typed error, never a panic.
        #[test]
        fn arbitrary_shares_never_panic(
            data in proptest::collection::vec(any::<u8>(), 0..1300),
        ) {
            let v = vectors();
            prop_assert!(X25519MLKEM768.start_and_complete(&data).is_err() || data.len() == 1216);
            let _ = Box::new(client(&v)).complete(&data);
            let _ = Box::new(client(&v)).complete_hybrid_component(&data);
        }

        /// A server share (the peer's bytes on the client side) with any
        /// one byte changed, or cut: a secret or a typed error, never a
        /// panic.
        #[test]
        fn mutated_server_shares_never_panic(
            at in any::<prop::sample::Index>(),
            value in any::<u8>(),
            cut in any::<prop::sample::Index>(),
        ) {
            let v = vectors();
            let mut share = concat(&v.ct_openssl, &v.server_public);
            let at = at.index(share.len());
            share[at] = value;
            let _ = Box::new(client(&v)).complete(&share);
            let cut = cut.index(share.len() + 1);
            let _ = Box::new(client(&v)).complete(&share[..cut]);
            let _ = Box::new(client(&v)).complete_hybrid_component(&share[..cut.min(40)]);
        }
    }
}
