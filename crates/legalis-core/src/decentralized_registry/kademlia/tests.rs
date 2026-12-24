//! Kademlia tests. Golden identifiers were computed with python3 hashlib:
//! `sha256(b"legalis/core/kademlia/node/v1\0" + name)` and the bucket index
//! as `(a ^ b).bit_length() - 1` over the big-endian integers.

use super::node::KademliaNode;
use super::wire::{Body, Message};
use super::*;
use crate::clock::FixedClock;
use crate::decentralized_registry::ContentId;
use crate::transport::hub::{HubLimits, InProcessHub};
use crate::transport::tcp::TcpTransport;
use crate::transport::{PeerId, Transport, TransportError};
use proptest::prelude::*;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn key_hex(key: &KadKey) -> String {
    legalis_crypto::encoding::hex_encode(key.as_bytes())
}

fn peer(name: &str) -> PeerId {
    PeerId::new(name).unwrap_or_else(|_| unreachable!("valid test name"))
}

fn hello_cid() -> ContentId {
    ContentId::from_block(b"hello").unwrap_or_else(|_| unreachable!("sha-256 of bytes"))
}

#[test]
fn node_keys_and_bucket_indices_match_python() {
    let alice = KadKey::for_peer(&peer("alice"));
    let bob = KadKey::for_peer(&peer("bob"));
    assert_eq!(
        key_hex(&alice),
        "9576d5b0fc46427924e910407018fadec0ec03380f76a822697265f850ce86a5"
    );
    assert_eq!(
        key_hex(&bob),
        "8cd73ba7cb36e32cdfd1380c3f4ad7e1fe584908a25e20b38c0d351acf47f4b0"
    );
    assert_eq!(alice.bucket_index(&bob), Some(252));
    assert_eq!(alice.bucket_index(&alice), None);

    let zero = KadKey::from_bytes([0; 32]);
    let mut one = [0u8; 32];
    one[31] = 1;
    let mut top = [0u8; 32];
    top[0] = 0x80;
    let mut mid = [0u8; 32];
    mid[1] = 0x10;
    assert_eq!(zero.bucket_index(&KadKey::from_bytes(one)), Some(0));
    assert_eq!(zero.bucket_index(&KadKey::from_bytes(top)), Some(255));
    assert_eq!(zero.bucket_index(&KadKey::from_bytes(mid)), Some(244));
}

#[test]
fn content_key_matches_python() {
    assert_eq!(
        key_hex(&KadKey::for_content(&hello_cid())),
        "bf11c0a947a9e143636bc81858b3d7be4cb6a007fc24ed4e4f70331676be5ac9"
    );
}

#[test]
fn full_bucket_keeps_old_contacts_and_promotes_replacements() {
    let local = KadKey::from_bytes([0; 32]);
    let mut table = RoutingTable::new(local, 2);
    // Names whose keys land in the same bucket as each other.
    let mut by_bucket: std::collections::HashMap<usize, Vec<PeerId>> = Default::default();
    for i in 0..400 {
        let p = peer(&format!("p{i}"));
        if let Some(b) = local.bucket_index(&KadKey::for_peer(&p)) {
            by_bucket.entry(b).or_default().push(p);
        }
    }
    let same = by_bucket
        .values()
        .find(|v| v.len() >= 3)
        .cloned()
        .unwrap_or_default();
    assert!(same.len() >= 3);
    assert!(table.observe(Contact::new(same[0].clone(), None)));
    assert!(table.observe(Contact::new(same[1].clone(), None)));
    // Full: the newcomer waits in the replacement cache.
    assert!(!table.observe(Contact::new(same[2].clone(), None)));
    assert!(!table.contains(&same[2]));
    assert!(table.contains(&same[0]));
    // A failing contact is replaced.
    table.fail(&same[0]);
    assert!(!table.contains(&same[0]));
    assert!(table.contains(&same[2]));
    assert_eq!(table.len(), 2);
}

fn quick_config(k: usize) -> KademliaConfig {
    KademliaConfig {
        k,
        alpha: 3,
        rpc_timeout: Duration::from_millis(500),
        ..KademliaConfig::default()
    }
}

fn clock() -> Arc<FixedClock> {
    Arc::new(FixedClock::from_unix_seconds(1_800_000_000).unwrap_or_else(|| unreachable!("valid")))
}

fn swarm(
    hub: &InProcessHub,
    count: usize,
    k: usize,
    clock: &Arc<FixedClock>,
) -> Result<Vec<KademliaNode>, Box<dyn std::error::Error>> {
    let mut nodes: Vec<KademliaNode> = Vec::new();
    for i in 0..count {
        let endpoint = hub.join(PeerId::new(format!("kad-{i:02}"))?)?;
        let node = KademliaNode::start(
            Arc::new(endpoint),
            quick_config(k),
            Arc::clone(clock) as Arc<dyn crate::clock::Clock>,
            None,
        )?;
        if let Some(previous) = nodes.last() {
            // A chain: each node knows only its predecessor at first.
            node.bootstrap(&[(previous.local().peer.clone(), None)])?;
        }
        nodes.push(node);
    }
    Ok(nodes)
}

#[test]
fn providers_are_found_across_a_twenty_node_swarm() -> TestResult {
    let hub = InProcessHub::new(HubLimits::default());
    let clock = clock();
    let k = 4;
    let nodes = swarm(&hub, 20, k, &clock)?;
    let cid = hello_cid();
    let key = KadKey::for_content(&cid);

    let report = nodes[0].announce(&cid)?;
    assert!(report.failed.is_empty(), "{:?}", report.failed);

    // The record must sit on the k nodes truly closest to the key
    // (brute force over all names, an independent use of the XOR order).
    let mut by_distance: Vec<(KadKey, PeerId)> = nodes
        .iter()
        .filter(|n| n.local().peer.as_str() != "kad-00")
        .map(|n| {
            (
                KadKey::for_peer(&n.local().peer).distance(&key),
                n.local().peer.clone(),
            )
        })
        .collect();
    by_distance.sort();
    let expected: Vec<PeerId> = by_distance.iter().take(k).map(|(_, p)| p.clone()).collect();
    let mut stored = report.stored_on.clone();
    stored.sort();
    let mut expected_sorted = expected.clone();
    expected_sorted.sort();
    assert_eq!(stored, expected_sorted);

    // A node that holds no record finds the provider through the network.
    let seeker = nodes
        .iter()
        .rev()
        .find(|n| !expected.contains(&n.local().peer) && n.local().peer.as_str() != "kad-00")
        .ok_or("no seeker")?;
    assert!(seeker.stored_providers(&cid).is_empty());
    let lookup = seeker.find_providers_detailed(&cid)?;
    assert_eq!(
        lookup
            .providers
            .iter()
            .map(|c| c.peer.as_str())
            .collect::<Vec<_>>(),
        vec!["kad-00"]
    );
    assert!(!lookup.queried.is_empty());

    // Lookups agree with brute force too.
    let closest: Vec<PeerId> = nodes[7]
        .find_closest(&key)?
        .into_iter()
        .map(|c| c.peer)
        .collect();
    let mut all: Vec<(KadKey, PeerId)> = nodes
        .iter()
        .filter(|n| n.local().peer.as_str() != "kad-07")
        .map(|n| {
            (
                KadKey::for_peer(&n.local().peer).distance(&key),
                n.local().peer.clone(),
            )
        })
        .collect();
    all.sort();
    let truth: Vec<PeerId> = all.into_iter().take(k).map(|(_, p)| p).collect();
    assert_eq!(closest, truth);
    Ok(())
}

#[test]
fn records_expire_after_their_ttl() -> TestResult {
    let hub = InProcessHub::new(HubLimits::default());
    let clock = clock();
    let nodes = swarm(&hub, 3, 20, &clock)?;
    let cid = hello_cid();
    nodes[0].announce(&cid)?;
    assert_eq!(nodes[2].find_providers(&cid)?, vec![peer("kad-00")]);
    clock.advance(chrono::Duration::hours(25));
    assert!(nodes[2].find_providers(&cid)?.is_empty());
    assert!(nodes[1].stored_providers(&cid).is_empty());
    Ok(())
}

#[test]
fn a_node_cannot_announce_another_node() -> TestResult {
    let hub = InProcessHub::new(HubLimits::default());
    let clock = clock();
    let nodes = swarm(&hub, 2, 20, &clock)?;
    // A raw endpoint sends ADD_PROVIDER; the record names the sender, never
    // a third party, because the message carries no provider field.
    let raw = hub.join(PeerId::new("mallory")?)?;
    let message = Message {
        request: 9,
        sender_address: None,
        body: Body::AddProvider(hello_cid()),
    };
    raw.send(&peer("kad-01"), &message.encode())?;
    let answer = raw.recv_timeout(Duration::from_secs(2))?;
    let decoded = Message::decode(answer.payload())?;
    assert_eq!(decoded.body, Body::AddProviderAck(true));
    let stored: Vec<String> = nodes[1]
        .stored_providers(&hello_cid())
        .into_iter()
        .map(|c| c.peer.to_string())
        .collect();
    assert_eq!(stored, vec!["mallory".to_string()]);
    Ok(())
}

#[test]
fn unanswered_peers_leave_the_routing_table() -> TestResult {
    let hub = InProcessHub::new(HubLimits::default());
    let clock = clock();
    let mut nodes = swarm(&hub, 3, 20, &clock)?;
    let gone = nodes.pop().ok_or("node")?;
    let gone_name = gone.local().peer.clone();
    assert!(nodes[1].routing_table().contains(&gone_name));
    drop(gone);
    assert!(nodes[1].ping(&gone_name).is_err());
    assert!(!nodes[1].routing_table().contains(&gone_name));
    Ok(())
}

#[test]
fn a_lookup_nobody_answers_is_an_error_not_an_empty_result() -> TestResult {
    let hub = InProcessHub::new(HubLimits::default());
    let clock = clock();
    let mut nodes = swarm(&hub, 2, 20, &clock)?;
    let gone = nodes.pop().ok_or("node")?;
    drop(gone);
    assert!(matches!(
        nodes[0].find_providers(&hello_cid()),
        Err(KademliaError::NoAnswer)
    ));
    Ok(())
}

#[test]
fn non_cid_identifiers_are_refused_without_touching_the_table() -> TestResult {
    let hub = InProcessHub::new(HubLimits::default());
    let clock = clock();
    let nodes = swarm(&hub, 3, 20, &clock)?;
    let before = nodes[2].routing_table().len();
    let legacy = ContentId::parse_legacy_v016("bafk5d082fbe3ae4467db492025e8b061b4b6278db91")?;
    assert!(matches!(
        nodes[2].find_providers(&legacy),
        Err(KademliaError::InvalidContent(_))
    ));
    assert!(matches!(
        nodes[2].announce(&legacy),
        Err(KademliaError::InvalidContent(_))
    ));
    assert_eq!(nodes[2].routing_table().len(), before);
    Ok(())
}

#[test]
fn lookup_before_bootstrap_is_an_error() -> TestResult {
    let hub = InProcessHub::new(HubLimits::default());
    let node = KademliaNode::start(
        Arc::new(hub.join(PeerId::new("lonely")?)?),
        quick_config(20),
        clock(),
        None,
    )?;
    assert!(matches!(
        node.find_providers(&hello_cid()),
        Err(KademliaError::NoContacts)
    ));
    assert!(matches!(
        node.bootstrap(&[(peer("nobody"), None)]),
        Err(KademliaError::BootstrapFailed)
    ));
    Ok(())
}

#[test]
fn nodes_find_each_other_over_loopback_tcp() -> TestResult {
    use crate::transport::test_support::{introduce, quick, signed_node};
    // A permissioned DHT: every node's key is registered with every
    // transport beforehand.
    let mut transports = Vec::new();
    for name in ["tcp-a", "tcp-b", "tcp-c"] {
        transports.push(signed_node(name, quick())?);
    }
    let pairs: Vec<(&TcpTransport, &legalis_crypto::sign::PublicKey)> =
        transports.iter().map(|(t, k)| (t, k)).collect();
    introduce(&pairs)?;
    // tcp-c holds a stale address for tcp-b (a port nobody listens on).
    let stale = std::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))?.local_addr()?;
    assert!(transports[2].0.update_peer_address(&peer("tcp-b"), stale));
    let mut nodes = Vec::new();
    let mut first_address = None;
    for (transport, _) in transports {
        let transport = Arc::new(transport);
        let address = transport.local_addr();
        let name = transport.local_peer().clone();
        let node = KademliaNode::start(
            Arc::clone(&transport) as Arc<dyn Transport>,
            KademliaConfig {
                advertised_address: Some(address),
                ..quick_config(20)
            },
            clock(),
            Some(transport as Arc<dyn PeerDirectory>),
        )?;
        if let Some(seed) = first_address {
            node.bootstrap(&[(peer("tcp-a"), Some(seed))])?;
        } else {
            first_address = Some(address);
        }
        assert_eq!(node.local().peer, name);
        nodes.push(node);
    }
    // tcp-c cannot reach tcp-b at the stale address...
    assert!(nodes[2].ping(&peer("tcp-b")).is_err());
    // ...until tcp-b itself (authenticated) tells tcp-c its address.
    nodes[1].ping(&peer("tcp-c"))?;
    nodes[2].ping(&peer("tcp-b"))?;
    let cid = hello_cid();
    nodes[1].announce(&cid)?;
    assert_eq!(nodes[2].find_providers(&cid)?, vec![peer("tcp-b")]);
    for node in &nodes {
        assert!(node.take_refusals().is_empty());
    }
    Ok(())
}

/// Records every address the node reports.
#[derive(Default)]
struct RecordingDirectory(std::sync::Mutex<Vec<(PeerId, SocketAddr)>>);

impl PeerDirectory for RecordingDirectory {
    fn learned(&self, peer: &PeerId, address: SocketAddr) {
        if let Ok(mut seen) = self.0.lock() {
            seen.push((peer.clone(), address));
        }
    }
}

/// A raw hub endpoint that answers every request with a NODES list naming
/// `victim_target` at `evil`, and announces `own` as its own address.
fn lying_peer(
    endpoint: crate::transport::hub::HubEndpoint,
    own: SocketAddr,
    evil: SocketAddr,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        while let Ok(envelope) = endpoint.recv_timeout(Duration::from_secs(2)) {
            let Ok(request) = Message::decode(envelope.payload()) else {
                continue;
            };
            let body = match request.body {
                Body::Ping => Body::Pong,
                _ => Body::Nodes(vec![Contact::new(peer("kad-00"), Some(evil))]),
            };
            let answer = Message {
                request: request.request,
                sender_address: Some(own),
                body,
            };
            let _ = endpoint.send(envelope.claimed_sender(), &answer.encode());
        }
    })
}

#[test]
fn relayed_contacts_never_bind_a_name_to_an_address() -> TestResult {
    let own = SocketAddr::from(([10, 0, 0, 9], 4001));
    let evil = SocketAddr::from(([10, 6, 6, 6], 4001));
    for trust_claims in [false, true] {
        let hub = InProcessHub::new(HubLimits::default());
        let _honest = hub.join(PeerId::new("kad-00")?)?;
        let mallory = lying_peer(hub.join(PeerId::new("mallory")?)?, own, evil);
        let directory = Arc::new(RecordingDirectory::default());
        let victim = KademliaNode::start(
            Arc::new(hub.join(PeerId::new("victim")?)?),
            KademliaConfig {
                insecure_trust_claimed_sender_names: trust_claims,
                ..quick_config(20)
            },
            clock(),
            Some(Arc::clone(&directory) as Arc<dyn PeerDirectory>),
        )?;
        let _ = victim.bootstrap(&[(peer("mallory"), None)]);
        let seen = directory.0.lock().map_err(|_| "poisoned")?.clone();
        // Mallory's own (authenticated) address is recorded under its name.
        assert!(seen.contains(&(peer("mallory"), own)), "{seen:?}");
        // Its claim about kad-00 is not, unless claims are trusted.
        assert_eq!(
            seen.contains(&(peer("kad-00"), evil)),
            trust_claims,
            "trust_claims = {trust_claims}: {seen:?}"
        );
        drop(victim);
        let _ = mallory.join();
    }
    Ok(())
}

#[test]
fn unauthenticated_messages_are_refused_unless_opted_in() -> TestResult {
    use crate::transport::PeerAuthentication;
    use crate::transport::tcp::PeerAddress;
    use crate::transport::test_support::{loopback, quick};
    for opt_in in [false, true] {
        let open = |name: &str| {
            TcpTransport::bind(
                PeerId::new(name)?,
                loopback(),
                quick(),
                PeerAuthentication::Unauthenticated,
            )
        };
        let node_transport = Arc::new(open("kad-node")?);
        let raw = open("raw")?;
        raw.add_peer(
            peer("kad-node"),
            PeerAddress::plain(node_transport.local_addr()),
        )?;
        node_transport.add_peer(peer("raw"), PeerAddress::plain(raw.local_addr()))?;
        let node = KademliaNode::start(
            Arc::clone(&node_transport) as Arc<dyn Transport>,
            KademliaConfig {
                insecure_trust_claimed_sender_names: opt_in,
                ..quick_config(20)
            },
            clock(),
            None,
        )?;
        let add = Message {
            request: 5,
            sender_address: None,
            body: Body::AddProvider(hello_cid()),
        };
        raw.send(&peer("kad-node"), &add.encode())?;
        let answer = raw.recv_timeout(Duration::from_millis(800));
        let stored = node.stored_providers(&hello_cid());
        if opt_in {
            let answer = Message::decode(answer?.payload())?;
            assert_eq!(answer.body, Body::AddProviderAck(true));
            assert_eq!(stored.len(), 1);
            assert!(node.take_refusals().is_empty());
        } else {
            assert!(matches!(answer, Err(TransportError::Timeout)), "{answer:?}");
            assert!(stored.is_empty());
            let refusals = node.take_refusals();
            assert_eq!(refusals.len(), 1);
            assert_eq!(refusals[0].from, "raw");
            assert!(refusals[0].reason.contains("authenticate"));
            assert!(node.routing_table().is_empty());
        }
    }
    Ok(())
}

fn sample_messages() -> Vec<Message> {
    let contacts = vec![
        Contact::new(peer("a"), None),
        Contact::new(peer("b"), Some(SocketAddr::from(([10, 0, 0, 1], 4001)))),
        Contact::new(
            peer("c"),
            Some("[::1]:9".parse().unwrap_or_else(|_| unreachable!("valid"))),
        ),
    ];
    let bodies = vec![
        Body::Ping,
        Body::Pong,
        Body::FindNode(KadKey::for_peer(&peer("x"))),
        Body::Nodes(contacts.clone()),
        Body::GetProviders(hello_cid()),
        Body::Providers {
            providers: contacts[..1].to_vec(),
            closer: contacts.clone(),
        },
        Body::AddProvider(hello_cid()),
        Body::AddProviderAck(true),
    ];
    bodies
        .into_iter()
        .enumerate()
        .map(|(i, body)| Message {
            request: i as u64 * 7919,
            sender_address: Some(SocketAddr::from(([127, 0, 0, 1], 5000))),
            body,
        })
        .collect()
}

#[test]
fn wire_round_trips_and_rejects_bad_input() {
    for message in sample_messages() {
        let bytes = message.encode();
        assert_eq!(Message::decode(&bytes).ok(), Some(message.clone()));
        let mut longer = bytes.clone();
        longer.push(0);
        assert!(Message::decode(&longer).is_err());
        assert!(Message::decode(&bytes[..bytes.len() - 1]).is_err());
    }
    assert!(Message::decode(b"LGK\x02\x01").is_err());
    // A contact count above the bound.
    let mut many = b"LGK\x01\x04".to_vec();
    many.extend_from_slice(&0u64.to_be_bytes());
    many.push(0);
    many.extend_from_slice(&65u16.to_be_bytes());
    assert!(Message::decode(&many).is_err());
}

proptest! {
    #[test]
    fn wire_decode_never_panics_on_mutated_messages(
        which in 0usize..8,
        edits in proptest::collection::vec((any::<usize>(), any::<u8>()), 1..6),
        cut in any::<usize>(),
    ) {
        let mut bytes = sample_messages()[which].encode();
        for (pos, byte) in edits {
            let len = bytes.len();
            bytes[pos % len] = byte;
        }
        let _ = Message::decode(&bytes);
        let len = bytes.len();
        let _ = Message::decode(&bytes[..cut % (len + 1)]);
    }
}

#[test]
fn transport_errors_are_typed() {
    let e: KademliaError = TransportError::Closed.into();
    assert!(matches!(
        e,
        KademliaError::Transport(TransportError::Closed)
    ));
}
