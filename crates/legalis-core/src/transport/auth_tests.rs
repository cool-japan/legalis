//! The signed handshake and frame checks without sockets: every bit of
//! every message flipped, replays, reordering, forged acknowledgements and
//! downgrades.

use std::sync::Arc;

use legalis_crypto::sign::{SignatureAlgorithm, SigningKey};
use proptest::prelude::*;

use super::*;
use crate::transport::frame::{CONTROL_FRAME_LIMIT, HELLO_LIMIT, encode, read_frame};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn peer(name: &str) -> PeerId {
    PeerId::new(name).unwrap_or_else(|_| unreachable!("valid test name"))
}

struct Fixture {
    client_key: Arc<SigningKey>,
    server_key: Arc<SigningKey>,
    other_key: Arc<SigningKey>,
}

fn fixture() -> Result<Fixture, CryptoError> {
    let algorithm = SignatureAlgorithm::default();
    Ok(Fixture {
        client_key: Arc::new(SigningKey::generate(algorithm)?),
        server_key: Arc::new(SigningKey::generate(algorithm)?),
        other_key: Arc::new(SigningKey::generate(algorithm)?),
    })
}

impl Fixture {
    fn client_credentials(&self) -> ClientCredentials {
        ClientCredentials::Signed {
            signer: Arc::clone(&self.client_key) as Arc<dyn Signer>,
            server_key: self.server_key.public_key().clone(),
        }
    }

    /// The server knows "alice" (the client) and "carol" (another key).
    fn lookup(&self) -> impl FnOnce(&PeerId) -> Result<ServerCredentials, RefuseReason> + '_ {
        move |name: &PeerId| {
            let client_key = match name.as_str() {
                "alice" => self.client_key.public_key().clone(),
                "carol" => self.other_key.public_key().clone(),
                _ => return Err(RefuseReason::UnknownPeer),
            };
            Ok(ServerCredentials::Signed {
                signer: Arc::clone(&self.server_key) as Arc<dyn Signer>,
                client_key,
            })
        }
    }

    fn hello(&self, nonce: [u8; NONCE_LEN]) -> ClientHello {
        ClientHello::with_nonce(
            AuthenticationMode::Signed,
            peer("alice"),
            peer("bob"),
            nonce,
        )
    }
}

/// A complete in-memory handshake.
struct Run {
    nonce: [u8; NONCE_LEN],
    hello: Frame,
    hello_ack: Frame,
    pending: ServerPending,
    client: ClientSession,
    client_auth: Frame,
    server: ServerSession,
}

fn handshake(f: &Fixture) -> Result<Run, Box<dyn std::error::Error>> {
    let nonce = legalis_crypto::rand::random_array::<NONCE_LEN>()?;
    let hello = f.hello(nonce);
    let hello_frame = hello.frame();
    let (pending, hello_ack) = on_hello(
        hello_frame.clone(),
        AuthenticationMode::Signed,
        &peer("bob"),
        f.lookup(),
    )
    .map_err(|(reason, _)| format!("refused: {reason:?}"))?;
    let (client, client_auth) = hello
        .on_hello_ack(hello_ack.clone(), &f.client_credentials())
        .map_err(|e| e.to_string())?;
    let client_auth = client_auth.ok_or("no CLIENT_AUTH")?;
    let server = pending
        .clone()
        .on_client_auth(client_auth.clone())
        .map_err(|e| e.to_string())?;
    Ok(Run {
        nonce,
        hello: hello_frame,
        hello_ack,
        pending,
        client,
        client_auth,
        server,
    })
}

/// Every encoding of `frame` with exactly one bit flipped, decoded (or the
/// decoding error).
fn flipped(frame: &Frame, limit: usize) -> Vec<Result<Frame, String>> {
    let bytes = encode(frame).unwrap_or_default();
    let mut out = Vec::with_capacity(bytes.len() * 8);
    for position in 0..bytes.len() {
        for bit in 0..8 {
            let mut mutated = bytes.clone();
            if let Some(byte) = mutated.get_mut(position) {
                *byte ^= 1 << bit;
            }
            out.push(
                read_frame(&mut mutated.as_slice(), limit, &mut || {}).map_err(|e| e.to_string()),
            );
        }
    }
    out
}

#[test]
fn a_clean_handshake_and_exchange_work() -> TestResult {
    let f = fixture()?;
    let mut run = handshake(&f)?;
    assert_eq!(run.server.peer(), &peer("alice"));
    assert_eq!(
        run.server.authentication(),
        SenderAuthentication::Authenticated
    );
    let (seq, signature) = run.client.seal(b"payload")?;
    assert_eq!(seq, 1);
    run.server.open(seq, &signature, b"payload")?;
    let ack = run.server.reply(seq, None)?;
    assert_eq!(run.client.check_reply(seq, &ack), ReplyVerdict::Delivered);
    let nack = run.server.reply(seq, Some(NackReason::InboxFull))?;
    assert_eq!(
        run.client.check_reply(seq, &nack),
        ReplyVerdict::Refused(NackReason::InboxFull)
    );
    Ok(())
}

#[test]
fn every_flipped_bit_of_a_hello_fails_the_handshake() -> TestResult {
    let f = fixture()?;
    let run = handshake(&f)?;
    let mut accepted = 0usize;
    for (i, mutated) in flipped(&run.hello, HELLO_LIMIT).into_iter().enumerate() {
        let Ok(mutated) = mutated else { continue };
        let Ok((_, ack)) = on_hello(
            mutated,
            AuthenticationMode::Signed,
            &peer("bob"),
            f.lookup(),
        ) else {
            continue;
        };
        // The server answered (e.g. the nonce or the name changed to
        // another registered peer); the client must refuse the answer.
        let outcome = f
            .hello(run.nonce)
            .on_hello_ack(ack, &f.client_credentials());
        assert!(outcome.is_err(), "bit {i}: the handshake completed");
        accepted += 1;
    }
    // Nonce flips reach the server: at least 256 cases were checked end to end.
    assert!(accepted >= 256, "{accepted}");
    Ok(())
}

#[test]
fn every_flipped_bit_of_a_hello_ack_is_refused_by_the_client() -> TestResult {
    let f = fixture()?;
    let run = handshake(&f)?;
    for (i, mutated) in flipped(&run.hello_ack, CONTROL_FRAME_LIMIT)
        .into_iter()
        .enumerate()
    {
        let Ok(mutated) = mutated else { continue };
        let outcome = f
            .hello(run.nonce)
            .on_hello_ack(mutated, &f.client_credentials());
        assert!(
            outcome.is_err(),
            "bit {i}: a mutated HELLO_ACK was accepted"
        );
    }
    Ok(())
}

#[test]
fn every_flipped_bit_of_a_client_auth_is_refused_by_the_server() -> TestResult {
    let f = fixture()?;
    let run = handshake(&f)?;
    for (i, mutated) in flipped(&run.client_auth, CONTROL_FRAME_LIMIT)
        .into_iter()
        .enumerate()
    {
        let Ok(mutated) = mutated else { continue };
        assert!(
            run.pending.clone().on_client_auth(mutated).is_err(),
            "bit {i}: a mutated CLIENT_AUTH was accepted"
        );
    }
    Ok(())
}

#[test]
fn every_flipped_bit_of_a_data_frame_is_refused_by_the_server() -> TestResult {
    let f = fixture()?;
    let mut run = handshake(&f)?;
    let payload = b"statute 42 amended".to_vec();
    let (seq, signature) = run.client.seal(&payload)?;
    let data = Frame::Data {
        seq,
        signature,
        payload,
    };
    let limit = super::super::frame::DATA_OVERHEAD + 64;
    for (i, mutated) in flipped(&data, limit).into_iter().enumerate() {
        let Ok(Frame::Data {
            seq,
            signature,
            payload,
        }) = mutated
        else {
            continue;
        };
        assert!(
            run.server.clone().open(seq, &signature, &payload).is_err(),
            "bit {i}: a mutated DATA frame was accepted"
        );
    }
    // The original still opens.
    if let Frame::Data {
        seq,
        signature,
        payload,
    } = &data
    {
        run.server.open(*seq, signature, payload)?;
    }
    Ok(())
}

#[test]
fn every_flipped_bit_of_an_ack_is_not_a_delivery() -> TestResult {
    let f = fixture()?;
    let mut run = handshake(&f)?;
    let (seq, signature) = run.client.seal(b"m")?;
    run.server.open(seq, &signature, b"m")?;
    for outcome in [None, Some(NackReason::InboxFull)] {
        let reply = run.server.reply(seq, outcome)?;
        for (i, mutated) in flipped(&reply, CONTROL_FRAME_LIMIT).into_iter().enumerate() {
            let Ok(mutated) = mutated else { continue };
            let verdict = run.client.check_reply(seq, &mutated);
            assert!(
                matches!(verdict, ReplyVerdict::Invalid(_)),
                "bit {i}: a mutated {} gave {verdict:?}",
                reply.name()
            );
        }
    }
    Ok(())
}

#[test]
fn a_recorded_handshake_does_not_authenticate_a_new_connection() -> TestResult {
    let f = fixture()?;
    let first = handshake(&f)?;
    // The attacker replays alice's HELLO to the server: a fresh server
    // nonce, so the recorded CLIENT_AUTH does not verify.
    let (pending, _) = on_hello(
        first.hello.clone(),
        AuthenticationMode::Signed,
        &peer("bob"),
        f.lookup(),
    )
    .map_err(|(reason, _)| format!("{reason:?}"))?;
    assert!(pending.on_client_auth(first.client_auth.clone()).is_err());
    // A recorded HELLO_ACK replayed to alice's next connection (a fresh
    // client nonce) does not verify either.
    let fresh = ClientHello::new(AuthenticationMode::Signed, peer("alice"), peer("bob"))
        .map_err(|e| e.to_string())?;
    assert!(
        fresh
            .on_hello_ack(first.hello_ack.clone(), &f.client_credentials())
            .is_err()
    );
    Ok(())
}

#[test]
fn data_frames_cannot_be_replayed_reordered_or_moved_to_another_connection() -> TestResult {
    let f = fixture()?;
    let mut one = handshake(&f)?;
    let mut two = handshake(&f)?;
    let (s1, sig1) = one.client.seal(b"first")?;
    let (s2, sig2) = one.client.seal(b"second")?;
    // Reordered: frame 2 before frame 1.
    assert!(one.server.clone().open(s2, &sig2, b"second").is_err());
    // In order.
    one.server.open(s1, &sig1, b"first")?;
    // Replayed on the same connection.
    assert!(one.server.clone().open(s1, &sig1, b"first").is_err());
    one.server.open(s2, &sig2, b"second")?;
    // Moved to another connection, where sequence 1 is due.
    assert_eq!(two.server.expected_seq(), 1);
    assert!(two.server.open(s1, &sig1, b"first").is_err());
    // An acknowledgement of one connection is not one of another.
    let ack = one.server.reply(s1, None)?;
    let (t1, _) = two.client.seal(b"x")?;
    assert_eq!(t1, 1);
    assert!(matches!(
        two.client.check_reply(t1, &ack),
        ReplyVerdict::Invalid(_)
    ));
    Ok(())
}

#[test]
fn an_ack_signed_by_anyone_but_the_recipient_is_not_a_delivery() -> TestResult {
    let f = fixture()?;
    let mut run = handshake(&f)?;
    let (seq, _) = run.client.seal(b"m")?;
    // The attacker knows H (it is computable from the public handshake)
    // but not bob's key.
    let digest = reply_digest(&run.client.digest, seq, None)?;
    let forged = Frame::Ack {
        seq,
        signature: sign(&*f.other_key, CONTEXT_ACK, &digest)?,
    };
    assert!(matches!(
        run.client.check_reply(seq, &forged),
        ReplyVerdict::Invalid(_)
    ));
    // An unsigned ACK neither.
    let bare = Frame::Ack {
        seq,
        signature: Vec::new(),
    };
    assert!(matches!(
        run.client.check_reply(seq, &bare),
        ReplyVerdict::Invalid(_)
    ));
    // A signature by bob under another context (his HELLO_ACK signature)
    // neither.
    let Frame::HelloAck { signature, .. } = &run.hello_ack else {
        return Err("not a HELLO_ACK".into());
    };
    let reused = Frame::Ack {
        seq,
        signature: signature.clone(),
    };
    assert!(matches!(
        run.client.check_reply(seq, &reused),
        ReplyVerdict::Invalid(_)
    ));
    Ok(())
}

#[test]
fn a_hello_naming_another_registered_peer_does_not_authenticate() -> TestResult {
    let f = fixture()?;
    // The attacker rewrites alice's HELLO to say "carol" (registered with
    // another key): the server signs a transcript with carol's name, which
    // alice refuses; and alice's CLIENT_AUTH cannot verify under carol's key.
    let nonce = [3u8; NONCE_LEN];
    let rewritten = Frame::Hello {
        mode: AuthenticationMode::Signed.code(),
        peer: peer("carol"),
        nonce,
    };
    let (pending, ack) = on_hello(
        rewritten,
        AuthenticationMode::Signed,
        &peer("bob"),
        f.lookup(),
    )
    .map_err(|(reason, _)| format!("{reason:?}"))?;
    assert!(
        f.hello(nonce)
            .on_hello_ack(ack.clone(), &f.client_credentials())
            .is_err()
    );
    // Even an attacker that relays alice's own CLIENT_AUTH for an honest
    // transcript cannot pass it off as carol's.
    let honest = handshake(&f)?;
    assert!(pending.on_client_auth(honest.client_auth).is_err());
    Ok(())
}

#[test]
fn modes_are_never_downgraded() -> TestResult {
    let f = fixture()?;
    // A signed server refuses an unauthenticated HELLO...
    let open_hello = ClientHello::with_nonce(
        AuthenticationMode::Unauthenticated,
        peer("alice"),
        peer("bob"),
        [1; NONCE_LEN],
    );
    assert!(matches!(
        on_hello(
            open_hello.frame(),
            AuthenticationMode::Signed,
            &peer("bob"),
            f.lookup()
        ),
        Err((RefuseReason::ModeMismatch, _))
    ));
    // ...and an unauthenticated server a signed one.
    assert!(matches!(
        on_hello(
            f.hello([1; NONCE_LEN]).frame(),
            AuthenticationMode::Unauthenticated,
            &peer("bob"),
            |_| Ok(ServerCredentials::Unsigned)
        ),
        Err((RefuseReason::ModeMismatch, _))
    ));
    // A signed client refuses an unsigned HELLO_ACK (a man in the middle
    // pretending the server does not sign).
    let downgraded = Frame::HelloAck {
        peer: peer("bob"),
        mode: AuthenticationMode::Unauthenticated.code(),
        nonce: [2; NONCE_LEN],
        signature: Vec::new(),
    };
    assert!(matches!(
        f.hello([1; NONCE_LEN])
            .on_hello_ack(downgraded.clone(), &f.client_credentials()),
        Err(HandshakeFailure::ModeMismatch)
    ));
    // The same HELLO_ACK claiming signed mode without a signature.
    let unsigned = Frame::HelloAck {
        peer: peer("bob"),
        mode: AuthenticationMode::Signed.code(),
        nonce: [2; NONCE_LEN],
        signature: Vec::new(),
    };
    assert!(matches!(
        f.hello([1; NONCE_LEN])
            .on_hello_ack(unsigned, &f.client_credentials()),
        Err(HandshakeFailure::Authentication(_))
    ));
    // The mode is in the transcript: a server signature for the
    // unauthenticated mode's digest does not verify for the signed one.
    let client = peer("alice");
    let server = peer("bob");
    let open = handshake_digest(
        AuthenticationMode::Unauthenticated,
        &client,
        &server,
        &[1; NONCE_LEN],
        &[2; NONCE_LEN],
    )?;
    let signed = handshake_digest(
        AuthenticationMode::Signed,
        &client,
        &server,
        &[1; NONCE_LEN],
        &[2; NONCE_LEN],
    )?;
    assert_ne!(open, signed);
    let cross = Frame::HelloAck {
        peer: peer("bob"),
        mode: AuthenticationMode::Signed.code(),
        nonce: [2; NONCE_LEN],
        signature: sign(&*f.server_key, CONTEXT_SERVER_HELLO, &open.0)?,
    };
    assert!(
        f.hello([1; NONCE_LEN])
            .on_hello_ack(cross, &f.client_credentials())
            .is_err()
    );
    Ok(())
}

#[test]
fn an_unknown_name_is_refused_without_a_signature() {
    let f = match fixture() {
        Ok(f) => f,
        Err(e) => unreachable!("key generation: {e}"),
    };
    let hello = ClientHello::with_nonce(
        AuthenticationMode::Signed,
        peer("mallory"),
        peer("bob"),
        [0; NONCE_LEN],
    );
    let mut asked = false;
    let outcome = on_hello(
        hello.frame(),
        AuthenticationMode::Signed,
        &peer("bob"),
        |name| {
            asked = true;
            f.lookup()(name)
        },
    );
    assert!(asked);
    // The refusal carries no frame at all, so nothing was signed.
    assert!(matches!(outcome, Err((RefuseReason::UnknownPeer, _))));
}

#[test]
fn the_wrong_key_fails_both_ways() -> TestResult {
    let f = fixture()?;
    let nonce = [5u8; NONCE_LEN];
    let (pending, ack) = on_hello(
        f.hello(nonce).frame(),
        AuthenticationMode::Signed,
        &peer("bob"),
        f.lookup(),
    )
    .map_err(|(reason, _)| format!("{reason:?}"))?;
    // Alice holds a wrong key for bob.
    let wrong = ClientCredentials::Signed {
        signer: Arc::clone(&f.client_key) as Arc<dyn Signer>,
        server_key: f.other_key.public_key().clone(),
    };
    assert!(matches!(
        f.hello(nonce).on_hello_ack(ack.clone(), &wrong),
        Err(HandshakeFailure::Authentication(_))
    ));
    // Alice signs with a key bob does not hold for her.
    let impostor = ClientCredentials::Signed {
        signer: Arc::clone(&f.other_key) as Arc<dyn Signer>,
        server_key: f.server_key.public_key().clone(),
    };
    let (_, auth) = f
        .hello(nonce)
        .on_hello_ack(ack, &impostor)
        .map_err(|e| e.to_string())?;
    let auth = auth.ok_or("no CLIENT_AUTH")?;
    assert!(pending.on_client_auth(auth).is_err());
    Ok(())
}

#[test]
fn the_largest_signature_fits_the_frame_limits() {
    let longest = SignatureAlgorithm::ALL
        .iter()
        .map(|a| a.signature_len())
        .max()
        .unwrap_or(0);
    assert_eq!(MAX_SIGNATURE_LEN, SIGNATURE_HEADER_LEN + longest);
    assert_eq!(longest, 49_856);
    assert!(u16::try_from(MAX_SIGNATURE_LEN).is_ok());
    const { assert!(CONTROL_FRAME_LIMIT > MAX_SIGNATURE_LEN) };
}

#[test]
fn signature_header_length_matches_the_encoding() -> TestResult {
    let key = SigningKey::generate(SignatureAlgorithm::Ed25519)?;
    let signature = key.sign("legalis-core/transport/v2/test", b"m")?;
    assert_eq!(
        signature.to_bytes().len(),
        SIGNATURE_HEADER_LEN + SignatureAlgorithm::Ed25519.signature_len()
    );
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn mutated_handshake_answers_never_authenticate(
        edits in proptest::collection::vec((any::<usize>(), any::<u8>(), 0u8..3), 1..6),
    ) {
        let f = fixture().map_err(|e| TestCaseError::fail(e.to_string()))?;
        let run = handshake(&f).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let mut bytes = encode(&run.hello_ack).unwrap_or_default();
        let original = bytes.clone();
        for (position, byte, op) in edits {
            let at = position % (bytes.len() + 1);
            match op {
                0 => bytes.insert(at, byte),
                1 if at < bytes.len() => { bytes.remove(at); }
                _ => if let Some(slot) = bytes.get_mut(at) { *slot = byte; },
            }
        }
        prop_assume!(bytes != original);
        if let Ok(frame) = read_frame(&mut bytes.as_slice(), CONTROL_FRAME_LIMIT, &mut || {}) {
            prop_assert!(f.hello(run.nonce).on_hello_ack(frame, &f.client_credentials()).is_err());
        }
    }
}
