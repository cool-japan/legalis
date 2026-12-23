//! Shards evaluated by another process, over a [`Transport`].
//!
//! A [`ShardServer`] answers store and query requests for an
//! [`EntailmentShard`] it holds; a [`RemoteShard`] is the client, and is an
//! [`EntailmentShard`] itself, so a [`super::DistributedEntailmentEngine`]
//! uses local and remote shards alike. Messages are the shard kinds of the
//! [`super::wire`] format. Answers are matched to requests by request id and
//! accepted only from the server's peer name (a claim of the peer, see the
//! module documentation on trust).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::shards::{EntailmentShard, ShardQuery, ShardResult};
use super::wire::WireMessage;
use super::{DistributedError, lock};
use crate::Statute;
use crate::transport::{PeerId, Transport, TransportError};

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
}

impl RemoteShard {
    /// A client of the shard server `server`, waiting at most `timeout` for
    /// each answer.
    pub fn new(transport: Arc<dyn Transport>, server: PeerId, timeout: Duration) -> Self {
        Self {
            transport,
            server,
            timeout,
            next_request: AtomicU64::new(1),
            in_flight: Mutex::new(()),
        }
    }

    fn call(&self, build: impl FnOnce(u64) -> WireMessage) -> Result<Vec<ShardResult>, String> {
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
            if envelope.from != self.server {
                continue;
            }
            match WireMessage::decode(&envelope.payload) {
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
                Ok(_) => continue,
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

/// Serves an [`EntailmentShard`] over a transport endpoint on a background
/// thread until it is stopped or dropped.
pub struct ShardServer {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl ShardServer {
    /// Starts serving `shard` on `transport`.
    ///
    /// # Errors
    ///
    /// [`DistributedError::Transport`] with [`TransportError::Io`] when the
    /// thread cannot be started.
    pub fn spawn(
        transport: Arc<dyn Transport>,
        shard: Arc<dyn EntailmentShard>,
    ) -> Result<Self, DistributedError> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let handle = std::thread::Builder::new()
            .name(format!("legalis-shard-server-{}", transport.local_peer()))
            .spawn(move || serve(&*transport, &*shard, &flag))
            .map_err(|e| DistributedError::Transport(TransportError::Io(e.to_string())))?;
        Ok(Self {
            stop,
            handle: Some(handle),
        })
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

fn serve(transport: &dyn Transport, shard: &dyn EntailmentShard, stop: &AtomicBool) {
    while !stop.load(Ordering::Relaxed) {
        let envelope = match transport.recv_timeout(SERVER_POLL) {
            Ok(envelope) => envelope,
            Err(TransportError::Timeout) => continue,
            Err(_) => return,
        };
        let (request, outcome) = match WireMessage::decode(&envelope.payload) {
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
            Ok(_) | Err(_) => continue,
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
        let _ = transport.send(&envelope.from, &payload);
    }
}
