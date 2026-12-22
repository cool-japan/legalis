//! An in-process harness: n clients and a server exchanging the encoded
//! messages of a session, with clients dropping out before chosen rounds.
//! It moves bytes between the state machines exactly as a transport
//! would, so every message goes through its encoding and parser.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use zeroize::Zeroizing;

use super::client::{ClientAdvertised, ClientConsistent, ClientMasked, ClientSharedKeys};
use super::config::{ClientId, SessionConfig};
use super::messages::{
    AdvertiseKeys, ConsistencyRequest, ConsistencySignature, ForwardedShares, KeyDirectory,
    MaskedInput, ShareKeys, UnmaskRequest, UnmaskResponse,
};
use super::server::{AggregateResult, ServerCollectingKeys};
use crate::error::{CryptoError, Result};
use crate::rand::SecureRandom;
use crate::sign::Signer;

/// A round of the protocol, as a point at which a client can drop out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Round {
    /// Before sending its keys.
    AdvertiseKeys,
    /// Before sending its shares.
    ShareKeys,
    /// Before sending its masked input.
    MaskedInput,
    /// Before signing the survivor set.
    ConsistencyCheck,
    /// Before answering the unmask request.
    Unmasking,
}

/// Which clients drop out, and before which round.
///
/// # Example
///
/// ```
/// use legalis_crypto::secagg::{ClientId, DropoutPlan, Round};
/// let plan = DropoutPlan::new().drop_before(Round::MaskedInput, ClientId::new(3)?);
/// assert!(plan.drops(Round::MaskedInput, ClientId::new(3)?));
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DropoutPlan {
    drops: BTreeMap<ClientId, Round>,
}

impl DropoutPlan {
    /// Nobody drops out.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// `client` goes silent before `round` (and stays silent).
    #[must_use]
    pub fn drop_before(mut self, round: Round, client: ClientId) -> Self {
        self.drops.insert(client, round);
        self
    }

    /// Whether `client` is silent in `round`.
    #[must_use]
    pub fn drops(&self, round: Round, client: ClientId) -> bool {
        self.drops.get(&client).is_some_and(|&r| r <= round)
    }
}

/// One participant of [`run_session`]: its id, its roster signer and its
/// input residues (zeroised on drop).
pub struct Participant<'a> {
    id: ClientId,
    signer: &'a dyn Signer,
    input: Zeroizing<Vec<u64>>,
}

impl fmt::Debug for Participant<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Participant({:?}, input redacted)", self.id)
    }
}

impl<'a> Participant<'a> {
    /// A participant with its roster signer and its input (residues of the
    /// session's modulus, see [`super::SignedEncoding`]).
    #[must_use]
    pub fn new(id: ClientId, signer: &'a dyn Signer, input: Vec<u64>) -> Self {
        Self {
            id,
            signer,
            input: Zeroizing::new(input),
        }
    }

    /// The client id.
    #[must_use]
    pub const fn id(&self) -> ClientId {
        self.id
    }
}

/// Runs a whole session in one process and returns the server's result.
///
/// # Errors
///
/// The first error of any client or of the server: in particular
/// [`CryptoError::QuorumNotReached`] when more clients drop out than the
/// threshold allows (no partial sum is returned).
///
/// # Example
///
/// ```
/// use legalis_crypto::kem::KemAlgorithm;
/// use legalis_crypto::rand::SystemRandom;
/// use legalis_crypto::secagg::{
///     run_session, ClientId, DropoutPlan, Modulus, Participant, Round, SessionConfig, SignedEncoding,
/// };
/// use legalis_crypto::sign::{SignatureAlgorithm, SigningKey};
///
/// let keys: Vec<SigningKey> = (0..4)
///     .map(|_| SigningKey::generate(SignatureAlgorithm::Ed25519))
///     .collect::<Result<_, _>>()?;
/// let ids: Vec<ClientId> = (1..=4).map(ClientId::new).collect::<Result<_, _>>()?;
/// let mut b = SessionConfig::builder(Modulus::power_of_two(32)?, 2)
///     .kem(KemAlgorithm::X25519)
///     .threshold(3);
/// for (id, k) in ids.iter().zip(&keys) {
///     b = b.client(*id, k.public_key().clone());
/// }
/// let config = b.build()?;
/// let enc = SignedEncoding::for_session(&config, 1000)?;
/// let inputs = [[1, -2], [10, 20], [100, 200], [-5, 5]];
/// let participants = ids.iter().zip(&keys).zip(&inputs)
///     .map(|((id, k), x)| Ok(Participant::new(*id, k, enc.encode(x)?)))
///     .collect::<Result<Vec<_>, legalis_crypto::CryptoError>>()?;
/// // Client 4 drops out after sharing its keys: its input is not counted.
/// let plan = DropoutPlan::new().drop_before(Round::MaskedInput, ids[3]);
/// let result = run_session(&config, &participants, &plan, &mut SystemRandom)?;
/// assert_eq!(enc.decode(result.sum())?, vec![111, 218]);
/// assert_eq!(result.contributors(), &ids[..3]);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub fn run_session(
    config: &SessionConfig,
    participants: &[Participant<'_>],
    dropouts: &DropoutPlan,
    rng: &mut dyn SecureRandom,
) -> Result<AggregateResult> {
    let ids: BTreeSet<ClientId> = participants.iter().map(|p| p.id).collect();
    if ids.len() != participants.len() {
        return Err(CryptoError::malformed(
            "secure-aggregation harness",
            "a client appears twice",
        ));
    }
    let by_id: BTreeMap<ClientId, &Participant<'_>> =
        participants.iter().map(|p| (p.id, p)).collect();
    let alive = |round: Round, id: ClientId| !dropouts.drops(round, id);

    // Round 0.
    let mut server = ServerCollectingKeys::new(config);
    let mut advertised: BTreeMap<ClientId, ClientAdvertised> = BTreeMap::new();
    for p in participants {
        if !alive(Round::AdvertiseKeys, p.id) {
            continue;
        }
        let (state, msg) = ClientAdvertised::start_with(config, p.id, p.signer, rng)?;
        server.receive(AdvertiseKeys::from_bytes(&msg.to_bytes())?)?;
        advertised.insert(p.id, state);
    }
    let (mut server, directory) = server.finish()?;
    let directory = KeyDirectory::from_bytes(&directory.to_bytes())?;

    // Round 1.
    let mut shared: BTreeMap<ClientId, ClientSharedKeys> = BTreeMap::new();
    for (id, state) in advertised {
        if !alive(Round::ShareKeys, id) {
            continue;
        }
        let p = by_id
            .get(&id)
            .ok_or(CryptoError::Internal { context: "harness" })?;
        let (next, msg) = state.share_keys_with(&directory, p.signer, rng)?;
        server.receive(ShareKeys::from_bytes(&msg.to_bytes())?)?;
        shared.insert(id, next);
    }
    let (mut server, forwarded) = server.finish()?;

    // Round 2.
    let mut masked: BTreeMap<ClientId, ClientMasked> = BTreeMap::new();
    for fwd in forwarded {
        let id = fwd.recipient();
        let Some(state) = shared.remove(&id) else {
            continue;
        };
        if !alive(Round::MaskedInput, id) {
            continue;
        }
        let p = by_id
            .get(&id)
            .ok_or(CryptoError::Internal { context: "harness" })?;
        let fwd = ForwardedShares::from_bytes(&fwd.to_bytes())?;
        let (next, msg) = state.masked_input(&fwd, &p.input, p.signer)?;
        server.receive(MaskedInput::from_bytes(&msg.to_bytes())?)?;
        masked.insert(id, next);
    }
    let (mut server, request) = server.finish()?;
    let request = ConsistencyRequest::from_bytes(&request.to_bytes())?;

    // Round 3.
    let mut consistent: BTreeMap<ClientId, ClientConsistent> = BTreeMap::new();
    for (id, state) in masked {
        if !alive(Round::ConsistencyCheck, id) {
            continue;
        }
        let p = by_id
            .get(&id)
            .ok_or(CryptoError::Internal { context: "harness" })?;
        let (next, msg) = state.sign_survivors(&request, p.signer)?;
        server.receive(ConsistencySignature::from_bytes(&msg.to_bytes())?)?;
        consistent.insert(id, next);
    }
    let (mut server, unmask) = server.finish()?;
    let unmask = UnmaskRequest::from_bytes(&unmask.to_bytes())?;

    // Round 4.
    for (id, state) in consistent {
        if !alive(Round::Unmasking, id) {
            continue;
        }
        let p = by_id
            .get(&id)
            .ok_or(CryptoError::Internal { context: "harness" })?;
        let msg = state.unmask(&unmask, p.signer)?;
        server.receive(UnmaskResponse::from_bytes(msg.to_bytes().expose())?)?;
    }
    server.finish()
}
