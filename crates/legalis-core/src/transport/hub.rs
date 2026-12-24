//! In-process transport: endpoints joined to a hub, connected by bounded
//! channels.
//!
//! [`InProcessHub::join`] registers a name and returns a [`HubEndpoint`]
//! implementing [`Transport`]. A send places the message in the
//! recipient's bounded inbox or fails at once with
//! [`TransportError::InboxFull`]; it never blocks. Dropping an endpoint
//! removes its name from the hub. Messages from one sender to one recipient
//! arrive in the order sent; the inbox holds messages from all senders in
//! the order they were accepted.
//!
//! Sender names are authenticated by construction
//! ([`super::SenderAuthentication::Authenticated`]): a name is given out by
//! [`InProcessHub::join`] only while no endpoint holds it, and an endpoint
//! sends only under its own name (there is no way to set the sender of a
//! hub message). A name freed by a dropped endpoint can be joined again.

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use super::{Envelope, PeerId, Transport, TransportError};

/// Limits of an [`InProcessHub`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HubLimits {
    /// Messages an inbox holds before sends to it fail with
    /// [`TransportError::InboxFull`].
    pub inbox_capacity: usize,
    /// Largest payload in bytes.
    pub max_payload: usize,
}

impl Default for HubLimits {
    /// 1,024 messages per inbox, 1 MiB per payload (the defaults of
    /// [`super::tcp::TcpConfig`]).
    fn default() -> Self {
        Self {
            inbox_capacity: 1024,
            max_payload: 1 << 20,
        }
    }
}

#[derive(Debug)]
struct HubInner {
    limits: HubLimits,
    mailboxes: Mutex<BTreeMap<PeerId, SyncSender<Envelope>>>,
}

impl HubInner {
    fn mailboxes(&self) -> MutexGuard<'_, BTreeMap<PeerId, SyncSender<Envelope>>> {
        // A panic while holding the lock leaves the map consistent (every
        // operation is a single insert, remove or lookup).
        self.mailboxes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// A set of in-process endpoints that can message each other.
#[derive(Debug, Clone)]
pub struct InProcessHub {
    inner: Arc<HubInner>,
}

impl InProcessHub {
    /// An empty hub.
    #[must_use]
    pub fn new(limits: HubLimits) -> Self {
        Self {
            inner: Arc::new(HubInner {
                limits,
                mailboxes: Mutex::new(BTreeMap::new()),
            }),
        }
    }

    /// Registers `peer` and returns its endpoint.
    ///
    /// # Errors
    ///
    /// [`TransportError::DuplicatePeer`] if the name is taken.
    pub fn join(&self, peer: PeerId) -> Result<HubEndpoint, TransportError> {
        let (sender, receiver) = mpsc::sync_channel(self.inner.limits.inbox_capacity.max(1));
        let mut mailboxes = self.inner.mailboxes();
        if mailboxes.contains_key(&peer) {
            return Err(TransportError::DuplicatePeer(peer.to_string()));
        }
        mailboxes.insert(peer.clone(), sender);
        Ok(HubEndpoint {
            local: peer,
            hub: Arc::clone(&self.inner),
            inbox: Mutex::new(receiver),
        })
    }

    /// The names currently joined, in order.
    #[must_use]
    pub fn peers(&self) -> Vec<PeerId> {
        self.inner.mailboxes().keys().cloned().collect()
    }
}

/// One endpoint of an [`InProcessHub`].
#[derive(Debug)]
pub struct HubEndpoint {
    local: PeerId,
    hub: Arc<HubInner>,
    inbox: Mutex<Receiver<Envelope>>,
}

impl HubEndpoint {
    fn inbox(&self) -> MutexGuard<'_, Receiver<Envelope>> {
        self.inbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Drop for HubEndpoint {
    fn drop(&mut self) {
        self.hub.mailboxes().remove(&self.local);
    }
}

impl Transport for HubEndpoint {
    fn local_peer(&self) -> &PeerId {
        &self.local
    }

    fn max_payload(&self) -> usize {
        self.hub.limits.max_payload
    }

    /// The hub hands out each name once and stamps every message with the
    /// sending endpoint's own name.
    fn authenticates_peers(&self) -> bool {
        true
    }

    fn send(&self, to: &PeerId, payload: &[u8]) -> Result<(), TransportError> {
        let limit = self.hub.limits.max_payload;
        if payload.len() > limit {
            return Err(TransportError::PayloadTooLarge {
                size: payload.len(),
                limit,
            });
        }
        let sender = self
            .hub
            .mailboxes()
            .get(to)
            .cloned()
            .ok_or_else(|| TransportError::UnknownPeer(to.to_string()))?;
        let envelope = Envelope::authenticated(self.local.clone(), payload.to_vec());
        match sender.try_send(envelope) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err(TransportError::InboxFull {
                peer: to.to_string(),
            }),
            Err(TrySendError::Disconnected(_)) => Err(TransportError::UnknownPeer(to.to_string())),
        }
    }

    fn recv_timeout(&self, timeout: Duration) -> Result<Envelope, TransportError> {
        match self.inbox().recv_timeout(timeout) {
            Ok(envelope) => Ok(envelope),
            Err(RecvTimeoutError::Timeout) => Err(TransportError::Timeout),
            Err(RecvTimeoutError::Disconnected) => Err(TransportError::Closed),
        }
    }

    fn try_recv(&self) -> Result<Option<Envelope>, TransportError> {
        match self.inbox().try_recv() {
            Ok(envelope) => Ok(Some(envelope)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(TransportError::Closed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), TransportError>;

    #[test]
    fn hub_delivers_in_order_and_reports_failures() -> TestResult {
        let hub = InProcessHub::new(HubLimits {
            inbox_capacity: 2,
            max_payload: 8,
        });
        let alice = hub.join(PeerId::new("alice")?)?;
        let bob = hub.join(PeerId::new("bob")?)?;
        assert!(matches!(
            hub.join(PeerId::new("bob")?),
            Err(TransportError::DuplicatePeer(_))
        ));
        alice.send(bob.local_peer(), b"1")?;
        alice.send(bob.local_peer(), b"2")?;
        assert!(matches!(
            alice.send(bob.local_peer(), b"3"),
            Err(TransportError::InboxFull { .. })
        ));
        assert!(matches!(
            alice.send(bob.local_peer(), b"123456789"),
            Err(TransportError::PayloadTooLarge { size: 9, limit: 8 })
        ));
        assert_eq!(
            bob.try_recv()?.map(Envelope::into_payload),
            Some(b"1".to_vec())
        );
        assert_eq!(bob.recv_timeout(Duration::from_millis(50))?.payload(), b"2");
        assert!(matches!(
            bob.recv_timeout(Duration::from_millis(10)),
            Err(TransportError::Timeout)
        ));
        let bob_id = bob.local_peer().clone();
        drop(bob);
        assert!(matches!(
            alice.send(&bob_id, b"x"),
            Err(TransportError::UnknownPeer(_))
        ));
        assert_eq!(hub.peers(), vec![PeerId::new("alice")?]);
        // The name is free again.
        let again = hub.join(bob_id)?;
        alice.send(again.local_peer(), b"back")?;
        assert_eq!(
            again
                .try_recv()?
                .and_then(|e| e.authenticated_sender().cloned()),
            Some(PeerId::new("alice")?)
        );
        Ok(())
    }

    #[test]
    fn no_endpoint_can_send_under_another_name() -> TestResult {
        let hub = InProcessHub::new(HubLimits::default());
        let alice = hub.join(PeerId::new("alice")?)?;
        let mallory = hub.join(PeerId::new("mallory")?)?;
        let bob = hub.join(PeerId::new("bob")?)?;
        assert!(alice.authenticates_peers());
        // The only way to obtain an endpoint named "alice" is join, which
        // refuses while alice's endpoint lives.
        assert!(matches!(
            hub.join(PeerId::new("alice")?),
            Err(TransportError::DuplicatePeer(_))
        ));
        mallory.send(bob.local_peer(), b"I am alice")?;
        alice.send(bob.local_peer(), b"really alice")?;
        let first = bob.recv_timeout(Duration::from_millis(50))?;
        let second = bob.recv_timeout(Duration::from_millis(50))?;
        assert_eq!(
            first.authenticated_sender().map(PeerId::as_str),
            Some("mallory")
        );
        assert_eq!(first.payload(), b"I am alice");
        assert_eq!(
            second.authenticated_sender().map(PeerId::as_str),
            Some("alice")
        );
        assert_eq!(
            second.authentication(),
            crate::transport::SenderAuthentication::Authenticated
        );
        Ok(())
    }

    #[test]
    fn hub_endpoints_work_across_threads() -> TestResult {
        let hub = InProcessHub::new(HubLimits::default());
        let sink = hub.join(PeerId::new("sink")?)?;
        let sink_id = sink.local_peer().clone();
        std::thread::scope(|scope| {
            for n in 0..4 {
                let hub = hub.clone();
                let sink_id = sink_id.clone();
                scope.spawn(move || {
                    let endpoint = PeerId::new(format!("w{n}")).and_then(|id| hub.join(id));
                    assert!(endpoint.is_ok());
                    if let Ok(endpoint) = endpoint {
                        for i in 0..25u8 {
                            assert!(endpoint.send(&sink_id, &[i]).is_ok());
                        }
                    }
                });
            }
        });
        let mut received = 0;
        while sink.try_recv()?.is_some() {
            received += 1;
        }
        assert_eq!(received, 100);
        Ok(())
    }
}
