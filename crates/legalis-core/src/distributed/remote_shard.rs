//! Shards evaluated by another process, over a [`Transport`].
//!
//! A [`ShardServer`] answers store and query requests for an
//! [`EntailmentShard`] it holds; a [`RemoteShard`] is the client, and is an
//! [`EntailmentShard`] itself, so a [`super::DistributedEntailmentEngine`]
//! uses local and remote shards alike. Messages are the shard kinds of the
//! [`super::wire`] format.
//!
//! Authentication and authorisation:
//!
//! * a [`ShardServer`] serves only its coordinators
//!   ([`ShardServerPolicy::coordinators`]), identified by the sender name
//!   the transport authenticated
//!   ([`crate::transport::Envelope::authenticated_sender`]). Requests from
//!   unauthenticated senders and from authenticated peers that are not
//!   coordinators get no answer and change nothing; they are recorded
//!   ([`ShardServer::take_rejections`]);
//! * a [`RemoteShard`] accepts an answer only when the transport
//!   authenticated it as coming from its server, and matches it to the
//!   request by request id; anything else is recorded
//!   ([`RemoteShard::take_rejections`]).
//!
//! On a closed network whose transport does not authenticate (TCP in
//! [`crate::transport::PeerAuthentication::Unauthenticated`] mode), both
//! sides can be told to trust claimed names
//! ([`ShardServerPolicy::insecure_trust_claimed_sender_names`],
//! [`RemoteShard::insecure_trust_claimed_sender_names`]): then any host that
//! reaches the port can store statutes and forge answers under those names.

use std::collections::{BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::shards::{EntailmentShard, ShardQuery, ShardResult};
use super::wire::WireMessage;
use super::{DistributedError, MAX_REMEMBERED_REJECTIONS, RejectedMessage, lock};
use crate::Statute;
use crate::transport::{Envelope, PeerId, Transport, TransportError};

/// A bounded record of refused messages (the oldest are dropped first).
#[derive(Default)]
pub(crate) struct Rejections(Mutex<VecDeque<RejectedMessage>>);

impl Rejections {
    pub(crate) fn record(&self, from: &PeerId, reason: impl Into<String>) {
        let mut rejected = lock(&self.0);
        if rejected.len() >= MAX_REMEMBERED_REJECTIONS {
            rejected.pop_front();
        }
        rejected.push_back(RejectedMessage {
            from: from.as_str().to_string(),
            reason: reason.into(),
        });
    }

    pub(crate) fn take(&self) -> Vec<RejectedMessage> {
        lock(&self.0).drain(..).collect()
    }
}

/// The sender of `envelope` this consumer may act on: the authenticated
/// name, or (only when the consumer was told to trust claims) the claimed
/// one. `Err` explains a refusal.
pub(crate) fn trusted_sender(envelope: &Envelope, trust_claims: bool) -> Result<&PeerId, String> {
    match envelope.authenticated_sender() {
        Some(sender) => Ok(sender),
        None if trust_claims => Ok(envelope.claimed_sender()),
        None => Err("the transport did not authenticate the sender".to_string()),
    }
}

/// How often a [`ShardServer`] checks whether it was asked to stop.
const SERVER_POLL: Duration = Duration::from_millis(20);

/// The client side of a shard held by a [`ShardServer`].
///
/// The transport endpoint must be used by this client only: every message
/// arriving on it is read as an answer (and ignored unless it answers the
/// request in progress). Requests are sent one at a time.
pub struct RemoteShard {
    transport: Arc<dyn Transport>,
    server: PeerId,
    timeout: Duration,
    next_request: AtomicU64,
    in_flight: Mutex<()>,
    trust_claims: bool,
    rejected: Rejections,
}

impl RemoteShard {
    /// A client of the shard server `server`, waiting at most `timeout` for
    /// each answer. Answers count only when the transport authenticated
    /// them as coming from `server`; over a transport that does not
    /// authenticate peers every call fails (see
    /// [`RemoteShard::insecure_trust_claimed_sender_names`]).
    pub fn new(transport: Arc<dyn Transport>, server: PeerId, timeout: Duration) -> Self {
        Self {
            transport,
            server,
            timeout,
            next_request: AtomicU64::new(1),
            in_flight: Mutex::new(()),
            trust_claims: false,
            rejected: Rejections::default(),
        }
    }

    /// Accepts answers whose sender name is only claimed (a transport
    /// without peer authentication). Insecure: anyone who can reach this
    /// node's transport can then answer in the server's name, and a forged
    /// answer is a wrong legal conclusion. Only for a closed network whose
    /// every member is trusted.
    #[must_use]
    pub fn insecure_trust_claimed_sender_names(mut self) -> Self {
        self.trust_claims = true;
        self
    }

    /// The messages ignored since the last call (unauthenticated senders,
    /// senders other than the server, undecodable or unexpected messages),
    /// at most [`MAX_REMEMBERED_REJECTIONS`].
    pub fn take_rejections(&self) -> Vec<RejectedMessage> {
        self.rejected.take()
    }

    fn call(&self, build: impl FnOnce(u64) -> WireMessage) -> Result<Vec<ShardResult>, String> {
        if !self.trust_claims && !self.transport.authenticates_peers() {
            return Err(format!(
                "the transport does not authenticate peers, so no answer from {} could be trusted \
                 (use an authenticating transport, or insecure_trust_claimed_sender_names on a closed network)",
                self.server
            ));
        }
        let _one_at_a_time = lock(&self.in_flight);
        let request = self.next_request.fetch_add(1, Ordering::Relaxed);
        let payload = build(request).encode().map_err(|e| e.to_string())?;
        self.transport
            .send(&self.server, &payload)
            .map_err(|e| match e {
                TransportError::OutcomeUnknown { .. } => {
                    format!("outcome unknown (the request may have arrived): {e}")
                }
                other => other.to_string(),
            })?;
        let deadline = Instant::now() + self.timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(format!(
                    "no answer from {} within {} ms",
                    self.server,
                    self.timeout.as_millis()
                ));
            }
            let envelope = match self.transport.recv_timeout(deadline - now) {
                Ok(envelope) => envelope,
                Err(TransportError::Timeout) => continue,
                Err(e) => return Err(e.to_string()),
            };
            match trusted_sender(&envelope, self.trust_claims) {
                Ok(sender) if *sender == self.server => {}
                Ok(sender) => {
                    self.rejected
                        .record(sender, "an answer from a peer that is not the shard server");
                    continue;
                }
                Err(reason) => {
                    self.rejected.record(envelope.claimed_sender(), reason);
                    continue;
                }
            }
            match WireMessage::decode(envelope.payload()) {
                Ok(WireMessage::ShardAnswer {
                    request: answered,
                    outcome,
                }) if answered == request => {
                    return outcome.map(|results| {
                        results
                            .into_iter()
                            .map(|(sequence, result)| ShardResult { sequence, result })
                            .collect()
                    });
                }
                // A late answer to an earlier request, or not an answer.
                Ok(_) => {
                    self.rejected
                        .record(&self.server, "not an answer to the request in progress");
                    continue;
                }
                Err(e) => return Err(format!("malformed answer from {}: {e}", self.server)),
            }
        }
    }
}

impl EntailmentShard for RemoteShard {
    fn store(&self, sequence: u64, statute: Statute) -> Result<(), String> {
        self.call(|request| WireMessage::ShardStore {
            request,
            sequence,
            statute: Box::new(statute),
        })
        .map(|_| ())
    }

    fn entail(&self, query: &ShardQuery) -> Result<Vec<ShardResult>, String> {
        self.call(|request| WireMessage::ShardQuery {
            request,
            attributes: query.attributes.clone(),
            max_depth: query.max_depth,
        })
    }
}

/// Whom a [`ShardServer`] serves.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShardServerPolicy {
    coordinators: BTreeSet<PeerId>,
    trust_claims: bool,
}

impl ShardServerPolicy {
    /// Serve exactly these peers (the coordinators that place statutes on
    /// the shard and query it), identified by authenticated sender names.
    pub fn coordinators(coordinators: impl IntoIterator<Item = PeerId>) -> Self {
        Self {
            coordinators: coordinators.into_iter().collect(),
            trust_claims: false,
        }
    }

    /// Accepts requests whose sender name is only claimed (a transport
    /// without peer authentication). Insecure: anyone who can reach the
    /// server's transport can then store statutes and query the shard
    /// under a coordinator's name. Only for a closed network whose every
    /// member is trusted.
    #[must_use]
    pub fn insecure_trust_claimed_sender_names(mut self) -> Self {
        self.trust_claims = true;
        self
    }

    /// The coordinators.
    #[must_use]
    pub fn coordinator_names(&self) -> Vec<PeerId> {
        self.coordinators.iter().cloned().collect()
    }
}

/// Serves an [`EntailmentShard`] over a transport endpoint on a background
/// thread until it is stopped or dropped, to the coordinators of its
/// [`ShardServerPolicy`] only.
pub struct ShardServer {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    rejected: Arc<Rejections>,
}

impl ShardServer {
    /// Starts serving `shard` on `transport` to the peers `policy` names.
    ///
    /// # Errors
    ///
    /// [`DistributedError::Transport`] with
    /// [`TransportError::Configuration`] when the transport does not
    /// authenticate peers and the policy does not trust claimed names, and
    /// with [`TransportError::Io`] when the thread cannot be started.
    pub fn spawn(
        transport: Arc<dyn Transport>,
        shard: Arc<dyn EntailmentShard>,
        policy: ShardServerPolicy,
    ) -> Result<Self, DistributedError> {
        if !policy.trust_claims && !transport.authenticates_peers() {
            return Err(DistributedError::Transport(TransportError::Configuration(
                "the transport does not authenticate peers, so the shard server could not tell \
                 its coordinators from anyone else (use an authenticating transport, or \
                 ShardServerPolicy::insecure_trust_claimed_sender_names on a closed network)"
                    .to_string(),
            )));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let rejected = Arc::new(Rejections::default());
        let record = Arc::clone(&rejected);
        let handle = std::thread::Builder::new()
            .name(format!("legalis-shard-server-{}", transport.local_peer()))
            .spawn(move || serve(&*transport, &*shard, &policy, &record, &flag))
            .map_err(|e| DistributedError::Transport(TransportError::Io(e.to_string())))?;
        Ok(Self {
            stop,
            handle: Some(handle),
            rejected,
        })
    }

    /// The requests refused since the last call (unauthenticated senders,
    /// peers that are not coordinators, undecodable messages), at most
    /// [`MAX_REMEMBERED_REJECTIONS`].
    pub fn take_rejections(&self) -> Vec<RejectedMessage> {
        self.rejected.take()
    }

    /// Stops serving and waits for the thread.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ShardServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn serve(
    transport: &dyn Transport,
    shard: &dyn EntailmentShard,
    policy: &ShardServerPolicy,
    rejected: &Rejections,
    stop: &AtomicBool,
) {
    while !stop.load(Ordering::Relaxed) {
        let envelope = match transport.recv_timeout(SERVER_POLL) {
            Ok(envelope) => envelope,
            Err(TransportError::Timeout) => continue,
            Err(_) => return,
        };
        let sender = match trusted_sender(&envelope, policy.trust_claims) {
            Ok(sender) if policy.coordinators.contains(sender) => sender.clone(),
            Ok(sender) => {
                rejected.record(sender, "not a coordinator of this shard");
                continue;
            }
            Err(reason) => {
                rejected.record(envelope.claimed_sender(), reason);
                continue;
            }
        };
        let (request, outcome) = match WireMessage::decode(envelope.payload()) {
            Ok(WireMessage::ShardStore {
                request,
                sequence,
                statute,
            }) => (
                request,
                shard.store(sequence, *statute).map(|()| Vec::new()),
            ),
            Ok(WireMessage::ShardQuery {
                request,
                attributes,
                max_depth,
            }) => (
                request,
                shard
                    .entail(&ShardQuery {
                        attributes,
                        max_depth,
                    })
                    .map(|results| {
                        results
                            .into_iter()
                            .map(|r| (r.sequence, r.result))
                            .collect()
                    }),
            ),
            // Not a request: nothing to answer.
            Ok(_) => {
                rejected.record(&sender, "not a shard request");
                continue;
            }
            Err(e) => {
                rejected.record(&sender, e.to_string());
                continue;
            }
        };
        let answer = WireMessage::ShardAnswer { request, outcome };
        let payload = match answer.encode() {
            Ok(payload) => payload,
            Err(e) => match (WireMessage::ShardAnswer {
                request,
                outcome: Err(format!("the answer cannot be encoded: {e}")),
            })
            .encode()
            {
                Ok(payload) => payload,
                Err(_) => continue,
            },
        };
        // A failed answer is seen by the client as a timeout.
        let _ = transport.send(&sender, &payload);
    }
}
