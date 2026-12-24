//! A Kademlia node: request handling on a background thread, iterative
//! lookups, provider records.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};

use super::key::KadKey;
use super::routing::{Contact, RoutingTable};
use super::wire::{Body, MAX_CONTACTS_PER_MESSAGE, Message};
use crate::clock::Clock;
use crate::decentralized_registry::{ContentId, DistributedHashTable};
use crate::transport::tcp::{PeerAddress, TcpTransport};
use crate::transport::{Envelope, PeerId, Transport, TransportError};

/// How often the receive thread checks whether to stop.
const POLL: Duration = Duration::from_millis(20);

/// Settings of a [`KademliaNode`].
#[derive(Debug, Clone)]
pub struct KademliaConfig {
    /// Bucket size and replication factor (the paper's `k`, 20).
    pub k: usize,
    /// Parallel requests of a lookup (the paper's `alpha`, 3).
    pub alpha: usize,
    /// How long to wait for one answer.
    pub rpc_timeout: Duration,
    /// How long a provider record lives without being announced again.
    pub provider_ttl: chrono::Duration,
    /// Most provider records this node stores for others.
    pub max_provider_records: usize,
    /// The address this node announces in every message (for peers that
    /// reach it over TCP), if any.
    pub advertised_address: Option<SocketAddr>,
    /// Act on messages whose sender name the transport did not authenticate
    /// (default `false`: they are dropped and recorded). Insecure: with it,
    /// anyone who can reach the node can speak under any name, announce
    /// itself as provider under any name, and bind any name to any address
    /// in the [`PeerDirectory`] (also from the contact lists of answers).
    /// Only for a closed network whose every host is trusted.
    pub insecure_trust_claimed_sender_names: bool,
}

impl Default for KademliaConfig {
    fn default() -> Self {
        Self {
            k: 20,
            alpha: 3,
            rpc_timeout: Duration::from_secs(2),
            provider_ttl: chrono::Duration::hours(24),
            max_provider_records: 65_536,
            advertised_address: None,
            insecure_trust_claimed_sender_names: false,
        }
    }
}

/// Most refused messages a [`KademliaNode`] remembers (the oldest are
/// dropped first).
pub const MAX_REMEMBERED_REFUSALS: usize = 1024;

/// A message a [`KademliaNode`] dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedMessage {
    /// The sender's name as announced (authenticated or not).
    pub from: String,
    /// Why it was dropped.
    pub reason: String,
}

/// Where a node records the addresses peers announce, so that its
/// transport can reach them.
///
/// A [`KademliaNode`] reports an address only when the name it belongs to
/// is the authenticated sender of the message that carried it (the
/// sender's own address), or when it was given as a bootstrap seed — and,
/// with [`KademliaConfig::insecure_trust_claimed_sender_names`], every
/// claimed address.
pub trait PeerDirectory: Send + Sync {
    /// `peer` is reachable at `address`.
    fn learned(&self, peer: &PeerId, address: SocketAddr);
}

/// A signed or TLS client-certificate transport only moves a peer that is
/// already registered (with its key or TLS name) to the new address: an
/// address never makes a peer known. An unauthenticated transport also
/// registers unknown names (plain TCP).
impl PeerDirectory for TcpTransport {
    fn learned(&self, peer: &PeerId, address: SocketAddr) {
        if self.update_peer_address(peer, address) {
            return;
        }
        if self.authentication_mode() == crate::transport::AuthenticationMode::Unauthenticated {
            // A refused registration only means the peer stays unreachable.
            let _ = self.add_peer(peer.clone(), PeerAddress::plain(address));
        }
    }
}

/// Why a Kademlia operation failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum KademliaError {
    /// The transport failed.
    #[error("transport: {0}")]
    Transport(#[from] TransportError),
    /// A peer did not answer in time.
    #[error("{0} did not answer in time")]
    Timeout(String),
    /// A peer answered with the wrong kind of message.
    #[error("protocol error with {peer}: {reason}")]
    Protocol {
        /// The peer.
        peer: String,
        /// What was wrong.
        reason: String,
    },
    /// The routing table is empty: bootstrap first.
    #[error("no contacts: the node has not been bootstrapped")]
    NoContacts,
    /// None of the bootstrap peers answered.
    #[error("no bootstrap peer answered")]
    BootstrapFailed,
    /// No contact answered during a lookup: the network gave no answer,
    /// which is not the same as an empty one.
    #[error("no contact answered the lookup")]
    NoAnswer,
    /// The content identifier is not a CID (a 0.1.6 identifier or an empty
    /// one), so peers cannot be asked about it.
    #[error("{0:?} is not a CID and cannot be looked up")]
    InvalidContent(String),
    /// The receive thread could not be started.
    #[error("I/O: {0}")]
    Io(String),
}

/// The result of [`KademliaNode::announce`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AnnounceReport {
    /// The nodes that stored the provider record (closest first).
    pub stored_on: Vec<PeerId>,
    /// The nodes that refused or did not answer, with the reason.
    pub failed: Vec<(PeerId, String)>,
}

/// The result of [`KademliaNode::find_providers_detailed`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderLookup {
    /// The providers found (a hint where to fetch; verify the content).
    pub providers: Vec<Contact>,
    /// The nodes that answered during the lookup, in the order asked.
    pub queried: Vec<PeerId>,
}

struct ProviderRecord {
    expires: DateTime<Utc>,
    address: Option<SocketAddr>,
}

struct State {
    table: RoutingTable,
    /// Which peers provide which content (the index of `records`).
    index: DistributedHashTable,
    records: HashMap<(ContentId, String), ProviderRecord>,
}

type Waiter = (PeerId, Sender<Message>);

struct Inner {
    transport: Arc<dyn Transport>,
    local: Contact,
    config: KademliaConfig,
    clock: Arc<dyn Clock>,
    directory: Option<Arc<dyn PeerDirectory>>,
    state: Mutex<State>,
    pending: Mutex<HashMap<u64, Waiter>>,
    next_request: AtomicU64,
    stop: AtomicBool,
    refused: Mutex<VecDeque<RefusedMessage>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A Kademlia node over a transport endpoint whose local name is the
/// node's name. Requests from other nodes are answered on a background
/// thread from [`KademliaNode::start`] until the node is dropped.
///
/// The transport endpoint must be used by this node only.
pub struct KademliaNode {
    inner: Arc<Inner>,
    handle: Option<JoinHandle<()>>,
}

impl KademliaNode {
    /// Starts a node on `transport`.
    ///
    /// `directory` receives the addresses peers announce (pass the
    /// [`TcpTransport`] for TCP deployments, `None` for the in-process
    /// hub).
    ///
    /// # Errors
    ///
    /// [`KademliaError::Io`] when the receive thread cannot be started.
    pub fn start(
        transport: Arc<dyn Transport>,
        config: KademliaConfig,
        clock: Arc<dyn Clock>,
        directory: Option<Arc<dyn PeerDirectory>>,
    ) -> Result<Self, KademliaError> {
        let local = Contact::new(transport.local_peer().clone(), config.advertised_address);
        let k = config.k.max(1);
        let inner = Arc::new(Inner {
            state: Mutex::new(State {
                table: RoutingTable::new(local.key, k),
                index: DistributedHashTable::new(),
                records: HashMap::new(),
            }),
            transport,
            local,
            config,
            clock,
            directory,
            pending: Mutex::new(HashMap::new()),
            next_request: AtomicU64::new(1),
            stop: AtomicBool::new(false),
            refused: Mutex::new(VecDeque::new()),
        });
        let worker = Arc::clone(&inner);
        let handle = std::thread::Builder::new()
            .name(format!("legalis-kademlia-{}", inner.local.peer))
            .spawn(move || worker.run())
            .map_err(|e| KademliaError::Io(e.to_string()))?;
        Ok(Self {
            inner,
            handle: Some(handle),
        })
    }

    /// This node's contact.
    #[must_use]
    pub fn local(&self) -> &Contact {
        &self.inner.local
    }

    /// The messages dropped since the last call (unauthenticated senders,
    /// answers from a peer other than the one asked, undecodable
    /// messages), at most [`MAX_REMEMBERED_REFUSALS`].
    pub fn take_refusals(&self) -> Vec<RefusedMessage> {
        lock(&self.inner.refused).drain(..).collect()
    }

    /// A copy of the routing table.
    #[must_use]
    pub fn routing_table(&self) -> RoutingTable {
        lock(&self.inner.state).table.clone()
    }

    /// The unexpired provider records this node stores for `cid`.
    #[must_use]
    pub fn stored_providers(&self, cid: &ContentId) -> Vec<Contact> {
        self.inner.local_providers(cid)
    }

    /// Joins the network through `seeds`: pings each (adding those that
    /// answer to the routing table and making this node known to them),
    /// then looks up this node's own identifier, which fills the buckets
    /// along the way (section 2.3). Returns the size of the routing table.
    ///
    /// # Errors
    ///
    /// [`KademliaError::BootstrapFailed`] when no seed answered.
    pub fn bootstrap(
        &self,
        seeds: &[(PeerId, Option<SocketAddr>)],
    ) -> Result<usize, KademliaError> {
        let mut answered = 0;
        for (peer, address) in seeds {
            if peer == &self.inner.local.peer {
                continue;
            }
            if let (Some(directory), Some(address)) = (&self.inner.directory, address) {
                directory.learned(peer, *address);
            }
            if self.ping(peer).is_ok() {
                answered += 1;
            }
        }
        if answered == 0 {
            return Err(KademliaError::BootstrapFailed);
        }
        let own = self.inner.local.key;
        self.inner.lookup(&own, None)?;
        Ok(lock(&self.inner.state).table.len())
    }

    /// Sends a PING and waits for the PONG.
    ///
    /// # Errors
    ///
    /// [`KademliaError::Timeout`], [`KademliaError::Transport`] or
    /// [`KademliaError::Protocol`].
    pub fn ping(&self, peer: &PeerId) -> Result<(), KademliaError> {
        match self.inner.call(peer, Body::Ping)? {
            Body::Pong => Ok(()),
            other => Err(self.inner.unexpected(peer, &other)),
        }
    }

    /// The `k` nodes closest to `target` in the network (an iterative
    /// FIND_NODE lookup), closest first.
    ///
    /// # Errors
    ///
    /// [`KademliaError::NoContacts`] before bootstrapping,
    /// [`KademliaError::NoAnswer`] when no contact answered,
    /// [`KademliaError::InvalidContent`] for an identifier that is not a CID
    /// (where a CID is taken).
    pub fn find_closest(&self, target: &KadKey) -> Result<Vec<Contact>, KademliaError> {
        Ok(self.inner.lookup(target, None)?.closest)
    }

    /// Announces this node as a provider of `cid`: stores the record on
    /// the `k` nodes closest to the content key (and locally).
    ///
    /// # Errors
    ///
    /// [`KademliaError::NoContacts`] before bootstrapping,
    /// [`KademliaError::NoAnswer`] when no contact answered,
    /// [`KademliaError::InvalidContent`] for an identifier that is not a CID
    /// (where a CID is taken).
    pub fn announce(&self, cid: &ContentId) -> Result<AnnounceReport, KademliaError> {
        require_cid(cid)?;
        let key = KadKey::for_content(cid);
        let closest = self.inner.lookup(&key, None)?.closest;
        let mut report = AnnounceReport::default();
        self.inner.store_record(cid, &self.inner.local.clone());
        for contact in closest {
            match self
                .inner
                .call(&contact.peer, Body::AddProvider(cid.clone()))
            {
                Ok(Body::AddProviderAck(true)) => report.stored_on.push(contact.peer),
                Ok(Body::AddProviderAck(false)) => report
                    .failed
                    .push((contact.peer, "the node refused the record".to_string())),
                Ok(other) => {
                    let e = self.inner.unexpected(&contact.peer, &other);
                    report.failed.push((contact.peer, e.to_string()));
                }
                Err(e) => report.failed.push((contact.peer, e.to_string())),
            }
        }
        Ok(report)
    }

    /// The providers of `cid` known to the network.
    ///
    /// # Errors
    ///
    /// As for [`KademliaNode::find_providers_detailed`].
    pub fn find_providers(&self, cid: &ContentId) -> Result<Vec<PeerId>, KademliaError> {
        Ok(self
            .find_providers_detailed(cid)?
            .providers
            .into_iter()
            .map(|c| c.peer)
            .collect())
    }

    /// The providers of `cid`: the local records and those of every node
    /// asked during an iterative GET_PROVIDERS lookup towards the content
    /// key (run until the `k` closest nodes known have answered).
    ///
    /// # Errors
    ///
    /// [`KademliaError::NoContacts`] before bootstrapping,
    /// [`KademliaError::NoAnswer`] when no contact answered,
    /// [`KademliaError::InvalidContent`] for an identifier that is not a CID
    /// (where a CID is taken).
    pub fn find_providers_detailed(
        &self,
        cid: &ContentId,
    ) -> Result<ProviderLookup, KademliaError> {
        require_cid(cid)?;
        let key = KadKey::for_content(cid);
        let outcome = self.inner.lookup(&key, Some(cid))?;
        let mut seen = HashSet::new();
        let mut providers = Vec::new();
        for contact in self
            .inner
            .local_providers(cid)
            .into_iter()
            .chain(outcome.providers)
        {
            if seen.insert(contact.peer.clone()) {
                providers.push(contact);
            }
        }
        Ok(ProviderLookup {
            providers,
            queried: outcome.queried,
        })
    }
}

impl Drop for KademliaNode {
    fn drop(&mut self) {
        self.inner.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct LookupOutcome {
    closest: Vec<Contact>,
    providers: Vec<Contact>,
    queried: Vec<PeerId>,
}

impl Inner {
    fn run(&self) {
        while !self.stop.load(Ordering::Relaxed) {
            match self.transport.recv_timeout(POLL) {
                Ok(envelope) => self.handle(envelope),
                Err(TransportError::Timeout) => {}
                Err(_) => return,
            }
        }
    }

    fn refuse(&self, from: &PeerId, reason: impl Into<String>) {
        let mut refused = lock(&self.refused);
        if refused.len() >= MAX_REMEMBERED_REFUSALS {
            refused.pop_front();
        }
        refused.push_back(RefusedMessage {
            from: from.as_str().to_string(),
            reason: reason.into(),
        });
    }

    /// The sender this node may act on, or `None` (recorded).
    fn sender_of<'e>(&self, envelope: &'e Envelope) -> Option<&'e PeerId> {
        match envelope.authenticated_sender() {
            Some(sender) => Some(sender),
            None if self.config.insecure_trust_claimed_sender_names => {
                Some(envelope.claimed_sender())
            }
            None => {
                self.refuse(
                    envelope.claimed_sender(),
                    "the transport did not authenticate the sender",
                );
                None
            }
        }
    }

    fn handle(&self, envelope: Envelope) {
        let Some(sender_name) = self.sender_of(&envelope) else {
            return;
        };
        let message = match Message::decode(envelope.payload()) {
            Ok(message) => message,
            Err(e) => {
                self.refuse(sender_name, e);
                return;
            }
        };
        // The sender's own address binds to its (authenticated) name.
        let sender = Contact::new(sender_name.clone(), message.sender_address);
        if let (Some(directory), Some(address)) = (&self.directory, message.sender_address) {
            directory.learned(&sender.peer, address);
        }
        lock(&self.state).table.observe(sender.clone());
        if !message.body.is_request() {
            let waiter = lock(&self.pending).remove(&message.request);
            match waiter {
                Some((expected, tx)) if expected == sender.peer => {
                    let _ = tx.send(message);
                }
                // An answer from someone else: put the waiter back.
                Some(waiter) => {
                    lock(&self.pending).insert(message.request, waiter);
                    self.refuse(&sender.peer, "an answer to a request sent to another node");
                }
                None => self.refuse(&sender.peer, "an answer to no pending request"),
            }
            return;
        }
        let reply = match message.body {
            Body::Ping => Body::Pong,
            Body::FindNode(target) => Body::Nodes(self.closest_except(&target, &sender.peer)),
            Body::GetProviders(cid) => {
                let key = KadKey::for_content(&cid);
                Body::Providers {
                    providers: self.local_providers(&cid),
                    closer: self.closest_except(&key, &sender.peer),
                }
            }
            // Only the (authenticated) sender itself can be announced as
            // provider.
            Body::AddProvider(cid) => Body::AddProviderAck(self.store_record(&cid, &sender)),
            _ => return,
        };
        let answer = Message {
            request: message.request,
            sender_address: self.local.address,
            body: reply,
        };
        let _ = self.transport.send(&sender.peer, &answer.encode());
    }

    fn closest_except(&self, target: &KadKey, except: &PeerId) -> Vec<Contact> {
        let k = self.config.k.clamp(1, MAX_CONTACTS_PER_MESSAGE);
        lock(&self.state)
            .table
            .closest(target, k + 1)
            .into_iter()
            .filter(|c| &c.peer != except)
            .take(k)
            .collect()
    }

    /// Stores a provider record; `false` when the store is full.
    fn store_record(&self, cid: &ContentId, provider: &Contact) -> bool {
        let now = self.clock.now();
        let expires = now + self.config.provider_ttl;
        let mut state = lock(&self.state);
        purge_expired(&mut state, now);
        let key = (cid.clone(), provider.peer.as_str().to_string());
        if !state.records.contains_key(&key)
            && state.records.len() >= self.config.max_provider_records
        {
            return false;
        }
        state.index.announce(cid, provider.peer.as_str());
        state.records.insert(
            key,
            ProviderRecord {
                expires,
                address: provider.address,
            },
        );
        true
    }

    fn local_providers(&self, cid: &ContentId) -> Vec<Contact> {
        let now = self.clock.now();
        let mut state = lock(&self.state);
        purge_expired(&mut state, now);
        let mut names = state.index.find_providers(cid);
        names.sort();
        names
            .into_iter()
            .take(MAX_CONTACTS_PER_MESSAGE)
            .filter_map(|name| {
                let peer = PeerId::new(name.clone()).ok()?;
                let address = state
                    .records
                    .get(&(cid.clone(), name))
                    .and_then(|r| r.address);
                Some(Contact::new(peer, address))
            })
            .collect()
    }

    fn unexpected(&self, peer: &PeerId, body: &Body) -> KademliaError {
        KademliaError::Protocol {
            peer: peer.to_string(),
            reason: format!("unexpected answer {body:?}"),
        }
    }

    /// Sends a request and registers its waiter.
    fn send_request(
        &self,
        peer: &PeerId,
        body: Body,
    ) -> Result<(u64, Receiver<Message>), KademliaError> {
        let request = self.next_request.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        lock(&self.pending).insert(request, (peer.clone(), tx));
        let message = Message {
            request,
            sender_address: self.local.address,
            body,
        };
        if let Err(e) = self.transport.send(peer, &message.encode()) {
            lock(&self.pending).remove(&request);
            lock(&self.state).table.fail(peer);
            return Err(e.into());
        }
        Ok((request, rx))
    }

    /// Waits for the answer to `request` until `deadline`; a peer that does
    /// not answer is removed from the routing table.
    fn await_answer(
        &self,
        peer: &PeerId,
        request: u64,
        rx: &Receiver<Message>,
        deadline: Instant,
    ) -> Result<Body, KademliaError> {
        let wait = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(wait) {
            Ok(message) => Ok(message.body),
            Err(_) => {
                lock(&self.pending).remove(&request);
                lock(&self.state).table.fail(peer);
                Err(KademliaError::Timeout(peer.to_string()))
            }
        }
    }

    fn call(&self, peer: &PeerId, body: Body) -> Result<Body, KademliaError> {
        let (request, rx) = self.send_request(peer, body)?;
        self.await_answer(peer, request, &rx, Instant::now() + self.config.rpc_timeout)
    }

    /// The iterative lookup of section 2.3. With `providers_of`, asks
    /// GET_PROVIDERS instead of FIND_NODE and collects providers.
    fn lookup(
        &self,
        target: &KadKey,
        providers_of: Option<&ContentId>,
    ) -> Result<LookupOutcome, KademliaError> {
        let k = self.config.k.max(1);
        let alpha = self.config.alpha.max(1);
        // Shortlist ordered by distance; value: (contact, queried).
        let mut shortlist: BTreeMap<KadKey, (Contact, bool)> = BTreeMap::new();
        for c in lock(&self.state).table.closest(target, k) {
            shortlist.insert(c.key.distance(target), (c, false));
        }
        if shortlist.is_empty() {
            return Err(KademliaError::NoContacts);
        }
        let mut failed: HashSet<PeerId> = HashSet::new();
        let mut queried = Vec::new();
        let mut providers: Vec<Contact> = Vec::new();
        let mut provider_names: HashSet<PeerId> = HashSet::new();
        loop {
            // The k closest live contacts; stop when all of them answered.
            let frontier: Vec<Contact> = shortlist
                .values()
                .take(k)
                .filter(|(_, asked)| !asked)
                .map(|(c, _)| c.clone())
                .take(alpha)
                .collect();
            if frontier.is_empty() {
                break;
            }
            let deadline = Instant::now() + self.config.rpc_timeout;
            let mut in_flight = Vec::new();
            for contact in &frontier {
                if let Some(entry) = shortlist.get_mut(&contact.key.distance(target)) {
                    entry.1 = true;
                }
                let body = match providers_of {
                    Some(cid) => Body::GetProviders(cid.clone()),
                    None => Body::FindNode(*target),
                };
                match self.send_request(&contact.peer, body) {
                    Ok((request, rx)) => in_flight.push((contact.clone(), request, rx)),
                    Err(_) => {
                        failed.insert(contact.peer.clone());
                    }
                }
            }
            for (contact, request, rx) in in_flight {
                let answer = self.await_answer(&contact.peer, request, &rx, deadline);
                let learned = match answer {
                    Ok(Body::Nodes(nodes)) if providers_of.is_none() => nodes,
                    Ok(Body::Providers {
                        providers: found,
                        closer,
                    }) if providers_of.is_some() => {
                        for p in found {
                            if provider_names.insert(p.peer.clone()) {
                                providers.push(p);
                            }
                        }
                        closer
                    }
                    _ => {
                        failed.insert(contact.peer.clone());
                        continue;
                    }
                };
                queried.push(contact.peer.clone());
                for node in learned {
                    if node.peer == self.local.peer || failed.contains(&node.peer) {
                        continue;
                    }
                    // A contact in an answer is the answering node's claim
                    // about a third party: its address binds to the name
                    // only on a network that trusts claims.
                    if self.config.insecure_trust_claimed_sender_names
                        && let (Some(directory), Some(address)) = (&self.directory, node.address)
                    {
                        directory.learned(&node.peer, address);
                    }
                    shortlist
                        .entry(node.key.distance(target))
                        .or_insert((node, false));
                }
            }
            shortlist.retain(|_, (c, _)| !failed.contains(&c.peer));
            // Keep the list bounded: everything beyond 2k is out of reach.
            while shortlist.len() > 2 * k {
                let last = shortlist.keys().next_back().copied();
                match last {
                    Some(key) => {
                        shortlist.remove(&key);
                    }
                    None => break,
                }
            }
        }
        if queried.is_empty() {
            return Err(KademliaError::NoAnswer);
        }
        Ok(LookupOutcome {
            closest: shortlist.into_values().map(|(c, _)| c).take(k).collect(),
            providers,
            queried,
        })
    }
}

fn require_cid(cid: &ContentId) -> Result<(), KademliaError> {
    match cid.to_cid() {
        Some(_) => Ok(()),
        None => Err(KademliaError::InvalidContent(cid.as_str().to_string())),
    }
}

fn purge_expired(state: &mut State, now: DateTime<Utc>) {
    let expired: Vec<(ContentId, String)> = state
        .records
        .iter()
        .filter(|(_, r)| r.expires <= now)
        .map(|(key, _)| key.clone())
        .collect();
    for (cid, peer) in expired {
        state.records.remove(&(cid.clone(), peer.clone()));
        state.index.remove_provider(&cid, &peer);
    }
}
