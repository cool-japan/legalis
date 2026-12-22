//! Tests of the secure-aggregation protocol.

use std::collections::BTreeMap;

use proptest::prelude::*;

use super::*;
use crate::dp::Resolution;
use crate::error::{CryptoError, Result};
use crate::kem::KemAlgorithm;
use crate::rand::{DeterministicRng, SecureRandom, SystemRandom};
use crate::sign::{SignatureAlgorithm, SigningKey};

struct Fixture {
    keys: Vec<SigningKey>,
    ids: Vec<ClientId>,
    config: SessionConfig,
}

impl Fixture {
    fn new(n: u16, threshold: Option<usize>, modulus: Modulus, len: usize) -> Result<Self> {
        Self::with(
            n,
            threshold,
            modulus,
            len,
            KemAlgorithm::X25519,
            SignatureAlgorithm::Ed25519,
            [9; 32],
        )
    }

    fn with(
        n: u16,
        threshold: Option<usize>,
        modulus: Modulus,
        len: usize,
        kem: KemAlgorithm,
        sig: SignatureAlgorithm,
        session: [u8; 32],
    ) -> Result<Self> {
        let keys: Vec<SigningKey> = (0..n)
            .map(|_| SigningKey::generate(sig))
            .collect::<Result<_>>()?;
        let ids: Vec<ClientId> = (1..=n).map(ClientId::new).collect::<Result<_>>()?;
        let mut b = SessionConfig::builder(modulus, len)
            .kem(kem)
            .session_id(session);
        if let Some(t) = threshold {
            b = b.threshold(t);
        }
        for (id, k) in ids.iter().zip(&keys) {
            b = b.client(*id, k.public_key().clone());
        }
        Ok(Self {
            config: b.build()?,
            keys,
            ids,
        })
    }

    /// Same roster, another session id.
    fn other_session(&self, session: [u8; 32]) -> Result<SessionConfig> {
        let mut b = SessionConfig::builder(self.config.modulus(), self.config.vector_len())
            .kem(self.config.kem())
            .threshold(self.config.threshold())
            .session_id(session);
        for (id, k) in self.ids.iter().zip(&self.keys) {
            b = b.client(*id, k.public_key().clone());
        }
        b.build()
    }

    fn key(&self, id: ClientId) -> &SigningKey {
        &self.keys[usize::from(id.get()) - 1]
    }

    fn run(&self, inputs: &[Vec<u64>], plan: &DropoutPlan) -> Result<AggregateResult> {
        let participants: Vec<Participant<'_>> = self
            .ids
            .iter()
            .zip(&self.keys)
            .zip(inputs)
            .map(|((id, k), x)| Participant::new(*id, k, x.clone()))
            .collect();
        run_session(&self.config, &participants, plan, &mut SystemRandom)
    }
}

/// Everything up to the end of round 2, driven by hand.
struct AfterInputs {
    server: ServerCollectingSignatures,
    request: ConsistencyRequest,
    clients: BTreeMap<ClientId, ClientMasked>,
    masked: BTreeMap<ClientId, MaskedInput>,
}

fn drive_inputs(
    fx: &Fixture,
    inputs: &[Vec<u64>],
    skip_input: &[ClientId],
    rng: &mut dyn SecureRandom,
) -> Result<AfterInputs> {
    drive_inputs_in(fx, &fx.config, inputs, skip_input, rng)
}

fn drive_inputs_in(
    fx: &Fixture,
    config: &SessionConfig,
    inputs: &[Vec<u64>],
    skip_input: &[ClientId],
    rng: &mut dyn SecureRandom,
) -> Result<AfterInputs> {
    let mut server = ServerCollectingKeys::new(config);
    let mut adv = BTreeMap::new();
    for &id in &fx.ids {
        let (s, m) = ClientAdvertised::start_with(config, id, fx.key(id), rng)?;
        server.receive(m)?;
        adv.insert(id, s);
    }
    let (mut server, dir) = server.finish()?;
    let mut shared = BTreeMap::new();
    for (id, s) in adv {
        let (s, m) = s.share_keys_with(&dir, fx.key(id), rng)?;
        server.receive(m)?;
        shared.insert(id, s);
    }
    let (mut server, fwd) = server.finish()?;
    let mut clients = BTreeMap::new();
    let mut masked = BTreeMap::new();
    for f in fwd {
        let id = f.recipient();
        if skip_input.contains(&id) {
            continue;
        }
        let s = shared
            .remove(&id)
            .ok_or(CryptoError::Internal { context: "test" })?;
        let x = &inputs[usize::from(id.get()) - 1];
        let (s, m) = s.masked_input(&f, x, fx.key(id))?;
        server.receive(m.clone())?;
        clients.insert(id, s);
        masked.insert(id, m);
    }
    let (server, request) = server.finish()?;
    Ok(AfterInputs {
        server,
        request,
        clients,
        masked,
    })
}

fn plain_sum(modulus: Modulus, inputs: &[Vec<u64>], who: &[ClientId]) -> Vec<u64> {
    let mut out = vec![0u64; inputs.first().map_or(0, Vec::len)];
    for id in who {
        for (acc, &v) in out.iter_mut().zip(&inputs[usize::from(id.get()) - 1]) {
            *acc = modulus.add(*acc, v);
        }
    }
    out
}

fn random_inputs(
    modulus: Modulus,
    n: usize,
    len: usize,
    rng: &mut dyn SecureRandom,
) -> Result<Vec<Vec<u64>>> {
    (0..n)
        .map(|_| {
            (0..len)
                .map(|_| {
                    let mut b = [0u8; 8];
                    rng.fill_bytes(&mut b)?;
                    let v = u64::from_be_bytes(b);
                    Ok(u64::try_from(u128::from(v) % modulus.size()).unwrap_or(0))
                })
                .collect()
        })
        .collect()
}

#[test]
fn sum_without_dropouts_power_of_two_and_prime() -> Result<()> {
    let mut rng = DeterministicRng::from_seed([1; 32]);
    for modulus in [
        Modulus::power_of_two(64)?,
        Modulus::power_of_two(13)?,
        Modulus::prime(18_446_744_073_709_551_557)?,
        Modulus::prime(65_521)?,
    ] {
        let fx = Fixture::new(5, None, modulus, 6)?;
        let inputs = random_inputs(modulus, 5, 6, &mut rng)?;
        let result = fx.run(&inputs, &DropoutPlan::new())?;
        assert_eq!(result.contributors(), fx.ids.as_slice());
        assert_eq!(
            result.sum(),
            plain_sum(modulus, &inputs, &fx.ids).as_slice()
        );
    }
    Ok(())
}

#[test]
fn sum_with_post_quantum_defaults() -> Result<()> {
    // Hybrid X25519 + ML-KEM-768 masks, hybrid Ed25519 + ML-DSA-65 roster.
    let modulus = Modulus::power_of_two(32)?;
    let fx = Fixture::with(
        4,
        Some(3),
        modulus,
        3,
        KemAlgorithm::default(),
        SignatureAlgorithm::default(),
        [3; 32],
    )?;
    assert_eq!(fx.config.kem(), KemAlgorithm::X25519MlKem768);
    let inputs = vec![
        vec![1, 2, 3],
        vec![10, 20, 30],
        vec![100, 200, 300],
        vec![1000, 2000, 3000],
    ];
    let result = fx.run(&inputs, &DropoutPlan::new())?;
    assert_eq!(result.sum(), &[1111, 2222, 3333]);
    // Client 2 drops out after sharing keys: the server re-derives the
    // encapsulations 2 -> 3 and 2 -> 4 and decapsulates 1 -> 2 from its
    // reconstructed mask seed.
    let plan = DropoutPlan::new().drop_before(Round::MaskedInput, fx.ids[1]);
    let result = fx.run(&inputs, &plan)?;
    assert_eq!(result.sum(), &[1101, 2202, 3303]);
    Ok(())
}

#[test]
fn dropouts_up_to_the_threshold_at_every_round() -> Result<()> {
    let modulus = Modulus::power_of_two(40)?;
    // n = 7, default t = 5: two clients may drop out.
    let fx = Fixture::new(7, None, modulus, 4)?;
    assert_eq!(fx.config.threshold(), 5);
    let mut rng = DeterministicRng::from_seed([2; 32]);
    let inputs = random_inputs(modulus, 7, 4, &mut rng)?;
    let (a, b) = (fx.ids[1], fx.ids[5]);
    for round in [
        Round::AdvertiseKeys,
        Round::ShareKeys,
        Round::MaskedInput,
        Round::ConsistencyCheck,
        Round::Unmasking,
    ] {
        let plan = DropoutPlan::new()
            .drop_before(round, a)
            .drop_before(round, b);
        let result = fx.run(&inputs, &plan)?;
        // Clients that sent their masked input are counted even if they
        // vanish afterwards.
        let counted = round >= Round::ConsistencyCheck;
        let expected: Vec<ClientId> = fx
            .ids
            .iter()
            .copied()
            .filter(|id| counted || (*id != a && *id != b))
            .collect();
        assert_eq!(result.contributors(), expected.as_slice(), "{round:?}");
        assert_eq!(
            result.sum(),
            plain_sum(modulus, &inputs, &expected).as_slice(),
            "{round:?}"
        );
    }
    // Mixed: one gone before its masked input (its pairwise masks must be
    // removed), one gone before unmasking.
    let plan = DropoutPlan::new()
        .drop_before(Round::MaskedInput, fx.ids[0])
        .drop_before(Round::Unmasking, fx.ids[6]);
    let result = fx.run(&inputs, &plan)?;
    let expected = &fx.ids[1..];
    assert_eq!(result.contributors(), expected);
    assert_eq!(
        result.sum(),
        plain_sum(modulus, &inputs, expected).as_slice()
    );
    Ok(())
}

#[test]
fn beyond_the_threshold_is_a_typed_error_without_a_sum() -> Result<()> {
    let modulus = Modulus::power_of_two(32)?;
    let fx = Fixture::new(7, None, modulus, 2)?;
    let inputs = vec![vec![1, 1]; 7];
    for round in [
        Round::AdvertiseKeys,
        Round::ShareKeys,
        Round::MaskedInput,
        Round::ConsistencyCheck,
        Round::Unmasking,
    ] {
        let plan = DropoutPlan::new()
            .drop_before(round, fx.ids[0])
            .drop_before(round, fx.ids[3])
            .drop_before(round, fx.ids[4]);
        match fx.run(&inputs, &plan) {
            Err(CryptoError::QuorumNotReached {
                required,
                available,
                ..
            }) => {
                assert_eq!((required, available), (5, 4), "{round:?}");
            }
            other => panic!("{round:?}: expected QuorumNotReached, got {other:?}"),
        }
    }
    Ok(())
}

#[test]
fn masked_input_hides_the_input_and_changes_between_sessions() -> Result<()> {
    let modulus = Modulus::power_of_two(64)?;
    let fx = Fixture::new(4, None, modulus, 8)?;
    let inputs = vec![vec![42u64; 8]; 4];
    let first = drive_inputs(&fx, &inputs, &[], &mut SystemRandom)?;
    let second = drive_inputs(&fx, &inputs, &[], &mut SystemRandom)?;
    let other = fx.other_session([77; 32])?;
    let third = drive_inputs_in(&fx, &other, &inputs, &[], &mut SystemRandom)?;
    for id in &fx.ids {
        let a = first
            .masked
            .get(id)
            .map(MaskedInput::values)
            .unwrap_or_default();
        let b = second
            .masked
            .get(id)
            .map(MaskedInput::values)
            .unwrap_or_default();
        let c = third
            .masked
            .get(id)
            .map(MaskedInput::values)
            .unwrap_or_default();
        assert_eq!(a.len(), 8);
        assert_ne!(a, inputs[0].as_slice());
        assert!(a.iter().all(|&v| v != 42), "an element left unmasked");
        assert_ne!(a, b, "same session re-run must use fresh masks");
        assert_ne!(a, c, "another round must use other masks");
    }
    Ok(())
}

#[test]
fn deterministic_under_an_injected_generator() -> Result<()> {
    let modulus = Modulus::power_of_two(64)?;
    let fx = Fixture::new(3, None, modulus, 4)?;
    let inputs = vec![vec![5u64; 4]; 3];
    let a = drive_inputs(&fx, &inputs, &[], &mut DeterministicRng::from_seed([4; 32]))?;
    let b = drive_inputs(&fx, &inputs, &[], &mut DeterministicRng::from_seed([4; 32]))?;
    let c = drive_inputs(&fx, &inputs, &[], &mut DeterministicRng::from_seed([5; 32]))?;
    assert_eq!(a.masked, b.masked);
    assert_ne!(a.masked, c.masked);
    Ok(())
}

/// Drives to round 4 with `gone` silent from round 2 on, and returns the
/// survivors' client states with the honest unmask request.
fn drive_to_unmask(
    fx: &Fixture,
    gone: &[ClientId],
) -> Result<(
    BTreeMap<ClientId, ClientConsistent>,
    UnmaskRequest,
    ServerCollectingUnmask,
)> {
    let inputs = vec![vec![1u64; 2]; fx.ids.len()];
    let mut after = drive_inputs(fx, &inputs, gone, &mut SystemRandom)?;
    let mut consistent = BTreeMap::new();
    for (id, c) in std::mem::take(&mut after.clients) {
        let (c, sig) = c.sign_survivors(&after.request, fx.key(id))?;
        after.server.receive(sig)?;
        consistent.insert(id, c);
    }
    let (server, request) = after.server.finish()?;
    Ok((consistent, request, server))
}

#[test]
fn a_client_is_never_unmasked_both_ways() -> Result<()> {
    let fx = Fixture::new(5, Some(3), Modulus::power_of_two(32)?, 2)?;
    let gone = fx.ids[4];
    let (mut clients, honest, _) = drive_to_unmask(&fx, &[gone])?;
    assert_eq!(honest.dropped(), &[gone]);
    let target = fx.ids[0];
    // The server lists client 1 both as survivor (asking for its self-mask
    // share) and as dropped (asking for its mask-seed share).
    let both = UnmaskRequest::new(
        &fx.config,
        honest.survivors().to_vec(),
        vec![target, gone],
        honest.signatures().to_vec(),
    )?;
    let c = clients
        .remove(&fx.ids[1])
        .ok_or(CryptoError::Internal { context: "test" })?;
    let err = c.unmask(&both, fx.key(fx.ids[1])).err();
    assert!(
        err.as_ref().is_some_and(CryptoError::is_malformed),
        "{err:?}"
    );
    // Claiming a survivor dropped while leaving it out of the survivors is
    // refused too: the survivor set must be the one the client signed.
    let shrunk = UnmaskRequest::new(
        &fx.config,
        honest.survivors()[1..].to_vec(),
        vec![target, gone],
        honest.signatures().to_vec(),
    )?;
    let c = clients
        .remove(&fx.ids[2])
        .ok_or(CryptoError::Internal { context: "test" })?;
    assert!(c.unmask(&shrunk, fx.key(fx.ids[2])).is_err());
    // Too few consistency signatures.
    let thin = UnmaskRequest::new(
        &fx.config,
        honest.survivors().to_vec(),
        honest.dropped().to_vec(),
        honest.signatures()[..2].to_vec(),
    )?;
    let c = clients
        .remove(&fx.ids[3])
        .ok_or(CryptoError::Internal { context: "test" })?;
    let err = c.unmask(&thin, fx.key(fx.ids[3])).err();
    assert!(
        err.as_ref().is_some_and(CryptoError::is_quorum_not_reached),
        "{err:?}"
    );
    // The honest request is answered, with the shares of the right kind.
    let c = clients
        .remove(&target)
        .ok_or(CryptoError::Internal { context: "test" })?;
    let response = c.unmask(&honest, fx.key(target))?;
    assert_eq!(response.mask_share_owners(), vec![gone]);
    assert_eq!(response.self_share_owners(), honest.survivors());
    Ok(())
}

#[test]
fn unmask_request_constructor_checks_structure() -> Result<()> {
    let fx = Fixture::new(3, None, Modulus::power_of_two(8)?, 1)?;
    let (one, two) = (fx.ids[0], fx.ids[1]);
    assert!(UnmaskRequest::new(&fx.config, vec![two, one], vec![], vec![]).is_err());
    assert!(UnmaskRequest::new(&fx.config, vec![one], vec![two, two], vec![]).is_err());
    let ok = UnmaskRequest::new(&fx.config, vec![one, two], vec![], vec![])?;
    assert_eq!(UnmaskRequest::from_bytes(&ok.to_bytes())?, ok);
    Ok(())
}

#[test]
fn a_survivor_set_with_a_stranger_is_refused() -> Result<()> {
    let fx = Fixture::new(4, Some(3), Modulus::power_of_two(32)?, 2)?;
    let inputs = vec![vec![1u64; 2]; 4];
    let mut after = drive_inputs(&fx, &inputs, &[fx.ids[3]], &mut SystemRandom)?;
    let forged = ConsistencyRequest::from_bytes(&{
        let mut r = after.request.clone();
        r.survivors.push(ClientId::new(200)?);
        r.to_bytes()
    })?;
    let id = fx.ids[0];
    let c = after
        .clients
        .remove(&id)
        .ok_or(CryptoError::Internal { context: "test" })?;
    assert!(c.sign_survivors(&forged, fx.key(id)).is_err());
    Ok(())
}

#[test]
fn replayed_and_relabelled_messages_are_rejected() -> Result<()> {
    let fx = Fixture::new(4, None, Modulus::power_of_two(32)?, 2)?;
    let (a, b) = (fx.ids[0], fx.ids[1]);
    let mut server = ServerCollectingKeys::new(&fx.config);
    let (_, msg) = ClientAdvertised::start(&fx.config, a, fx.key(a))?;
    server.receive(msg.clone())?;
    // Replay in the same round.
    assert!(
        server
            .receive(msg.clone())
            .err()
            .is_some_and(|e| e.is_malformed())
    );
    // Re-labelled: client 1's advertisement presented as client 2's.
    let mut bytes = msg.to_bytes();
    let at = 4 + 1 + 32;
    bytes[at..at + 2].copy_from_slice(&b.get().to_be_bytes());
    let relabelled = AdvertiseKeys::from_bytes(&bytes)?;
    assert!(
        server
            .receive(relabelled)
            .err()
            .is_some_and(|e| e.is_verification_failure())
    );
    // Replayed into another session with the same roster.
    let other = fx.other_session([1; 32])?;
    let mut other_server = ServerCollectingKeys::new(&other);
    assert!(
        other_server
            .receive(msg)
            .err()
            .is_some_and(|e| e.is_verification_failure())
    );

    // Masked inputs: replay, and replay into another session.
    let inputs = vec![vec![3u64; 2]; 4];
    let mut first = drive_inputs(&fx, &inputs, &[fx.ids[3]], &mut SystemRandom)?;
    let late = first
        .masked
        .get(&a)
        .cloned()
        .ok_or(CryptoError::Internal { context: "test" })?;
    let mut tampered = late.to_bytes();
    let last = tampered.len() - 1;
    tampered[last] ^= 1;
    let tampered = MaskedInput::from_bytes(&tampered)?;
    let sig = first
        .clients
        .remove(&a)
        .ok_or(CryptoError::Internal { context: "test" })?;
    let (_, sig) = sig.sign_survivors(&first.request, fx.key(a))?;
    first.server.receive(sig.clone())?;
    assert!(
        first
            .server
            .receive(sig)
            .err()
            .is_some_and(|e| e.is_malformed())
    );
    assert!(tampered.verify(&fx.config).is_err());
    assert!(
        late.verify(&other)
            .err()
            .is_some_and(|e| e.is_verification_failure())
    );
    Ok(())
}

#[test]
fn a_forged_forwarded_entry_is_refused() -> Result<()> {
    let fx = Fixture::new(3, None, Modulus::power_of_two(32)?, 1)?;
    let mut server = ServerCollectingKeys::new(&fx.config);
    let mut adv = BTreeMap::new();
    for &id in &fx.ids {
        let (s, m) = ClientAdvertised::start(&fx.config, id, fx.key(id))?;
        server.receive(m)?;
        adv.insert(id, s);
    }
    let (mut server, dir) = server.finish()?;
    let mut shared = BTreeMap::new();
    for (id, s) in adv {
        let (s, m) = s.share_keys(&dir, fx.key(id))?;
        server.receive(m)?;
        shared.insert(id, s);
    }
    let (_, fwd) = server.finish()?;
    let mut f = fwd[0].clone();
    // The server swaps in an entry addressed to someone else.
    let other = fwd[1].items[0].1.clone();
    f.items[0].1 = other;
    let id = f.recipient();
    let s = shared
        .remove(&id)
        .ok_or(CryptoError::Internal { context: "test" })?;
    assert!(s.masked_input(&f, &[1], fx.key(id)).is_err());
    Ok(())
}

#[test]
fn a_directory_that_alters_a_key_is_refused() -> Result<()> {
    let fx = Fixture::new(3, None, Modulus::power_of_two(32)?, 1)?;
    let mut server = ServerCollectingKeys::new(&fx.config);
    let mut states = Vec::new();
    let mut msgs = Vec::new();
    for &id in &fx.ids {
        let (s, m) = ClientAdvertised::start(&fx.config, id, fx.key(id))?;
        server.receive(m.clone())?;
        states.push(s);
        msgs.push(m);
    }
    let (_, dir) = server.finish()?;
    // Swap the channel key of client 2 for client 3's.
    let mut forged = dir.clone();
    forged.adverts[1].channel_key = msgs[2].channel_key().clone();
    let first = states.remove(0);
    let err = first.share_keys(&forged, fx.key(fx.ids[0])).err();
    assert!(err.is_some_and(|e| e.is_verification_failure()));
    Ok(())
}

#[test]
fn a_signer_that_is_not_the_roster_key_is_refused() -> Result<()> {
    let fx = Fixture::new(3, None, Modulus::power_of_two(32)?, 1)?;
    let stranger = SigningKey::generate(SignatureAlgorithm::Ed25519)?;
    assert!(ClientAdvertised::start(&fx.config, fx.ids[0], &stranger).is_err());
    assert!(ClientAdvertised::start(&fx.config, fx.ids[0], fx.key(fx.ids[1])).is_err());
    assert_ne!(stranger.key_id(), fx.key(fx.ids[0]).key_id());
    Ok(())
}

#[test]
fn unmask_responses_are_checked_by_the_server() -> Result<()> {
    let fx = Fixture::new(4, Some(3), Modulus::power_of_two(32)?, 2)?;
    let (clients, request, mut server) = drive_to_unmask(&fx, &[fx.ids[3]])?;
    let mut responses = Vec::new();
    for (id, c) in clients {
        responses.push(c.unmask(&request, fx.key(id))?);
    }
    server.receive(responses[0].clone())?;
    assert!(
        server
            .receive(responses[0].clone())
            .err()
            .is_some_and(|e| e.is_malformed())
    );
    server.receive(responses[1].clone())?;
    server.receive(responses[2].clone())?;
    let result = server.finish()?;
    assert_eq!(result.sum(), &[3, 3]);
    Ok(())
}

#[test]
fn signed_encoding_overflow_is_an_error() -> Result<()> {
    // 2 * 255 * 2^24 + 1 > 2^32.
    let err = SignedEncoding::new(Modulus::power_of_two(32)?, 1 << 24, 255).err();
    assert!(err.is_some_and(|e| e.is_limit_exceeded()));
    let enc = SignedEncoding::new(Modulus::power_of_two(32)?, 1000, 10)?;
    assert!(
        enc.encode(&[1001])
            .err()
            .is_some_and(|e| e.is_limit_exceeded())
    );
    assert!(
        enc.encode(&[i64::MIN])
            .err()
            .is_some_and(|e| e.is_limit_exceeded())
    );
    assert_eq!(
        enc.decode(&enc.encode(&[-1000, 0, 1000])?)?,
        vec![-1000, 0, 1000]
    );
    // A residue outside +-clients*bound cannot be a sum of valid inputs.
    assert!(
        enc.decode(&[1 << 31])
            .err()
            .is_some_and(|e| e.is_malformed())
    );
    // Fixed point: 0.01 resolution, values within +-10.
    let fixed = FixedPointEncoding::new(Resolution::new(2)?, enc);
    assert!(
        fixed
            .encode(&[10.01])
            .err()
            .is_some_and(|e| e.is_limit_exceeded())
    );
    assert!(fixed.encode(&[f64::NAN]).is_err());
    assert!(fixed.encode(&[f64::INFINITY]).is_err());
    let sum = {
        let a = fixed.encode(&[1.25, -3.5])?;
        let b = fixed.encode(&[0.75, 9.99])?;
        let m = Modulus::power_of_two(32)?;
        vec![m.add(a[0], b[0]), m.add(a[1], b[1])]
    };
    assert_eq!(fixed.decode(&sum)?, vec![2.0, 6.49]);
    Ok(())
}

#[test]
fn session_encoding_overflow_is_refused_for_the_session_size() -> Result<()> {
    let fx = Fixture::new(5, None, Modulus::prime(65_521)?, 1)?;
    // 2 * 5 * 6553 + 1 = 65531 > 65521.
    assert!(
        SignedEncoding::for_session(&fx.config, 6553)
            .err()
            .is_some_and(|e| e.is_limit_exceeded())
    );
    let enc = SignedEncoding::for_session(&fx.config, 6551)?;
    let inputs: Vec<Vec<u64>> = (0..5)
        .map(|_| enc.encode(&[-6551]))
        .collect::<Result<_>>()?;
    let result = fx.run(&inputs, &DropoutPlan::new())?;
    assert_eq!(enc.decode(result.sum())?, vec![-5 * 6551]);
    Ok(())
}

#[test]
fn inputs_must_be_reduced_and_of_the_right_length() -> Result<()> {
    let fx = Fixture::new(3, None, Modulus::power_of_two(8)?, 2)?;
    assert!(
        fx.run(&vec![vec![1, 256]; 3], &DropoutPlan::new())
            .err()
            .is_some_and(|e| e.is_malformed())
    );
    assert!(
        fx.run(&vec![vec![1]; 3], &DropoutPlan::new())
            .err()
            .is_some_and(|e| e.is_malformed())
    );
    Ok(())
}

#[test]
fn configuration_round_trips_and_checks_thresholds() -> Result<()> {
    let fx = Fixture::new(6, None, Modulus::prime(65_521)?, 3)?;
    assert_eq!(fx.config.threshold(), 5);
    let back = SessionConfig::from_bytes(&fx.config.to_bytes())?;
    assert_eq!(back.digest(), fx.config.digest());
    assert_eq!(back.to_bytes(), fx.config.to_bytes());
    // t must exceed n/2.
    assert!(Fixture::new(6, Some(3), Modulus::power_of_two(8)?, 1).is_err());
    assert!(Fixture::new(6, Some(4), Modulus::power_of_two(8)?, 1).is_ok());
    assert!(Fixture::new(6, Some(7), Modulus::power_of_two(8)?, 1).is_err());
    assert!(Fixture::new(2, None, Modulus::power_of_two(8)?, 1).is_err());
    let mut trailing = fx.config.to_bytes();
    trailing.push(0);
    assert!(SessionConfig::from_bytes(&trailing).is_err());
    Ok(())
}

#[test]
fn messages_round_trip_through_their_encodings() -> Result<()> {
    let fx = Fixture::new(3, None, Modulus::power_of_two(16)?, 2)?;
    let (_, request, _) = drive_to_unmask(&fx, &[])?;
    assert_eq!(UnmaskRequest::from_bytes(&request.to_bytes())?, request);
    let text = request.to_string();
    assert_eq!(text.parse::<UnmaskRequest>()?, request);
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn parsers_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
        let _ = SessionConfig::from_bytes(&bytes);
        let _ = AdvertiseKeys::from_bytes(&bytes);
        let _ = KeyDirectory::from_bytes(&bytes);
        let _ = ShareEntry::from_bytes(&bytes);
        let _ = ShareManifest::from_bytes(&bytes);
        let _ = ShareKeys::from_bytes(&bytes);
        let _ = ForwardedShares::from_bytes(&bytes);
        let _ = MaskedInput::from_bytes(&bytes);
        let _ = ConsistencyRequest::from_bytes(&bytes);
        let _ = ConsistencySignature::from_bytes(&bytes);
        let _ = UnmaskRequest::from_bytes(&bytes);
        let _ = UnmaskResponse::from_bytes(&bytes);
    }

    #[test]
    fn prefixed_parsers_never_panic(
        tail in proptest::collection::vec(any::<u8>(), 0..256),
        which in 0usize..11,
    ) {
        let magics = [
            SESSION_CONFIG_MAGIC, ADVERTISE_KEYS_MAGIC, KEY_DIRECTORY_MAGIC, SHARE_ENTRY_MAGIC,
            SHARE_MANIFEST_MAGIC, SHARE_KEYS_MAGIC, FORWARDED_SHARES_MAGIC, MASKED_INPUT_MAGIC,
            CONSISTENCY_REQUEST_MAGIC, CONSISTENCY_SIGNATURE_MAGIC, UNMASK_REQUEST_MAGIC,
        ];
        let mut bytes = magics[which].to_vec();
        bytes.push(SECAGG_FORMAT_VERSION);
        bytes.extend_from_slice(&tail);
        let _ = SessionConfig::from_bytes(&bytes);
        let _ = AdvertiseKeys::from_bytes(&bytes);
        let _ = KeyDirectory::from_bytes(&bytes);
        let _ = ShareEntry::from_bytes(&bytes);
        let _ = ShareManifest::from_bytes(&bytes);
        let _ = ShareKeys::from_bytes(&bytes);
        let _ = ForwardedShares::from_bytes(&bytes);
        let _ = MaskedInput::from_bytes(&bytes);
        let _ = ConsistencyRequest::from_bytes(&bytes);
        let _ = ConsistencySignature::from_bytes(&bytes);
        let _ = UnmaskRequest::from_bytes(&bytes);
        let mut r = UNMASK_RESPONSE_MAGIC.to_vec();
        r.push(SECAGG_FORMAT_VERSION);
        r.extend_from_slice(&tail);
        let _ = UnmaskResponse::from_bytes(&r);
    }
}
