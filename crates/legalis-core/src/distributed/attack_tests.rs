//! Attacks on the shard and replication protocols: a host that can reach a
//! port claims the name of a trusted peer (raw protocol version 1 bytes, as
//! the 0.1.6 transport accepted them), an authenticated peer that is not
//! allowed, and unauthenticated envelopes with and without the insecure
//! opt-ins.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use super::*;
use crate::transport::hub::{HubLimits, InProcessHub};
use crate::transport::tcp::{PeerAddress, TcpTransport};
use crate::transport::test_support::{introduce, loopback, quick, signed_node};
use crate::transport::{Envelope, PeerAuthentication};
use crate::{AttributeBasedContext, Effect, EffectType, EntailmentEngine};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A version 1 HELLO under `name`, encoded by hand.
fn v1_hello(name: &str) -> Vec<u8> {
    let mut body = vec![1u8];
    body.extend_from_slice(b"LGTP");
    body.push(1);
    body.push(u8::try_from(name.len()).unwrap_or(u8::MAX));
    body.extend_from_slice(name.as_bytes());
    framed(&body)
}

/// A version 1 DATA frame, encoded by hand.
fn v1_data(seq: u64, payload: &[u8]) -> Vec<u8> {
    let mut body = vec![3u8];
    body.extend_from_slice(&seq.to_be_bytes());
    body.extend_from_slice(payload);
    framed(&body)
}

fn framed(body: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(body.len())
        .unwrap_or(u32::MAX)
        .to_be_bytes()
        .to_vec();
    out.extend_from_slice(body);
    out
}

/// Connects to `target`, says HELLO as `claimed`, sends `payload` as DATA
/// and reads whatever comes back until the connection closes or 1 s passes.
fn raw_attack(target: SocketAddr, claimed: &str, payload: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut raw = TcpStream::connect_timeout(&target, Duration::from_secs(2))?;
    raw.set_read_timeout(Some(Duration::from_secs(1)))?;
    raw.write_all(&v1_hello(claimed))?;
    // Writes after a refusal may fail; the assertions are on the victim.
    let _ = raw.write_all(&v1_data(1, payload));
    let mut answer = Vec::new();
    let _ = raw.read_to_end(&mut answer);
    Ok(answer)
}

fn statute(id: &str) -> Statute {
    Statute::new(id, id, Effect::new(EffectType::Grant, "Benefit"))
}

fn store(id: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    Ok(wire::WireMessage::ShardStore {
        request: 1,
        sequence: 1,
        statute: Box::new(statute(id)),
    }
    .encode()?)
}

fn forged_answer(request: u64) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let forged = EntailmentEngine::new(vec![statute("forged")])
        .entail(&AttributeBasedContext::new(HashMap::new()));
    let first = forged.first().ok_or("no result")?.clone();
    Ok(wire::WireMessage::ShardAnswer {
        request,
        outcome: Ok(vec![(7, first)]),
    }
    .encode()?)
}

fn query() -> ShardQuery {
    ShardQuery {
        attributes: HashMap::new(),
        max_depth: 10,
    }
}

fn wait_for<T>(mut probe: impl FnMut() -> Option<T>) -> Option<T> {
    for _ in 0..200 {
        if let Some(found) = probe() {
            return Some(found);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

#[test]
fn a_raw_client_claiming_the_coordinator_cannot_store_a_statute() -> TestResult {
    let (server, ks) = signed_node("shard-server", quick())?;
    let (coordinator, kc) = signed_node("coordinator", quick())?;
    introduce(&[(&server, &ks), (&coordinator, &kc)])?;
    let address = server.local_addr();
    let server = Arc::new(server);
    let shard = Arc::new(LocalShard::new());
    let serving = ShardServer::spawn(
        Arc::clone(&server) as Arc<dyn Transport>,
        Arc::clone(&shard) as Arc<dyn EntailmentShard>,
        ShardServerPolicy::coordinators([PeerId::new("coordinator")?]),
    )?;
    raw_attack(address, "coordinator", &store("planted-by-attacker")?)?;
    std::thread::sleep(Duration::from_millis(200));
    assert!(shard.is_empty(), "the attacker stored a statute");
    assert!(server.security_counters().refused_handshakes >= 1);
    // The real coordinator still can.
    let remote = RemoteShard::new(
        Arc::new(coordinator),
        PeerId::new("shard-server")?,
        Duration::from_secs(5),
    );
    remote.store(1, statute("legitimate"))?;
    assert_eq!(shard.len(), 1);
    assert!(serving.take_rejections().is_empty());
    Ok(())
}

#[test]
fn a_raw_client_claiming_the_server_cannot_answer_a_waiting_remote_shard() -> TestResult {
    // A server that accepts the request but never answers.
    let (silent, ks) = signed_node("shard-server", quick())?;
    let (client, kc) = signed_node("coordinator", quick())?;
    introduce(&[(&silent, &ks), (&client, &kc)])?;
    let client_address = client.local_addr();
    let remote = RemoteShard::new(
        Arc::new(client),
        PeerId::new("shard-server")?,
        Duration::from_millis(1500),
    );
    let answer = forged_answer(1)?;
    let attacker = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        raw_attack(client_address, "shard-server", &answer)
    });
    let result = remote.entail(&query());
    let _ = attacker.join();
    assert!(result.is_err(), "a forged answer was accepted: {result:?}");
    // The silent server did receive the real request.
    assert!(silent.try_recv()?.is_some());
    Ok(())
}

#[test]
fn an_authenticated_stranger_is_not_served() -> TestResult {
    let (server, ks) = signed_node("shard-server", quick())?;
    let (coordinator, kc) = signed_node("coordinator", quick())?;
    let (stranger, kx) = signed_node("stranger", quick())?;
    introduce(&[(&server, &ks), (&coordinator, &kc), (&stranger, &kx)])?;
    let shard = Arc::new(LocalShard::new());
    let serving = ShardServer::spawn(
        Arc::new(server),
        Arc::clone(&shard) as Arc<dyn EntailmentShard>,
        ShardServerPolicy::coordinators([PeerId::new("coordinator")?]),
    )?;
    // The stranger's transport authenticates fine; it is not a coordinator.
    stranger.send(&PeerId::new("shard-server")?, &store("from-a-stranger")?)?;
    let rejections = wait_for(|| {
        let taken = serving.take_rejections();
        (!taken.is_empty()).then_some(taken)
    })
    .ok_or("no rejection recorded")?;
    assert_eq!(rejections[0].from, "stranger");
    assert!(shard.is_empty());
    // And it gets no answer to a query either.
    let as_remote = RemoteShard::new(
        Arc::new(stranger),
        PeerId::new("shard-server")?,
        Duration::from_millis(500),
    );
    assert!(as_remote.entail(&query()).is_err());
    let _ = coordinator;
    Ok(())
}

#[test]
fn a_remote_shard_ignores_answers_from_anyone_but_its_server() -> TestResult {
    let (server, ks) = signed_node("shard-server", quick())?;
    let (client, kc) = signed_node("coordinator", quick())?;
    let (mallory, km) = signed_node("mallory", quick())?;
    introduce(&[(&server, &ks), (&client, &kc), (&mallory, &km)])?;
    let remote = RemoteShard::new(
        Arc::new(client),
        PeerId::new("shard-server")?,
        Duration::from_millis(1500),
    );
    let answer = forged_answer(1)?;
    let attacker = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        PeerId::new("coordinator").and_then(|to| mallory.send(&to, &answer))
    });
    let result = remote.entail(&query());
    let sent = attacker.join().map_err(|_| "attacker panicked")?;
    assert!(sent.is_ok(), "{sent:?}");
    assert!(result.is_err(), "mallory's answer was accepted: {result:?}");
    let rejections = remote.take_rejections();
    assert!(
        rejections.iter().any(|r| r.from == "mallory"),
        "{rejections:?}"
    );
    let _ = server;
    Ok(())
}

#[test]
fn a_non_member_cannot_replicate_into_a_node() -> TestResult {
    let hub = InProcessHub::new(HubLimits::default());
    let a = LocalNode::connected(Arc::new(hub.join(PeerId::new("a")?)?), [NodeId::new("b")]);
    let b = LocalNode::connected(Arc::new(hub.join(PeerId::new("b")?)?), [NodeId::new("a")]);
    let outsider = LocalNode::connected(
        Arc::new(hub.join(PeerId::new("outsider")?)?),
        [NodeId::new("b")],
    );
    let v = VersionedStatute::new_at(statute("law-x"), NodeId::new("a"), 1);
    // The outsider even claims the version was made by member "a".
    outsider.send_statute(&NodeId::new("b"), &v)?;
    assert!(b.receive_statutes().is_empty());
    let rejections = b.take_rejections();
    assert_eq!(rejections.len(), 1);
    assert_eq!(rejections[0].from, "outsider");
    assert!(rejections[0].reason.contains("member"), "{rejections:?}");
    // A member still can.
    a.send_statute(&NodeId::new("b"), &v)?;
    assert_eq!(b.receive_statutes(), vec![v]);
    Ok(())
}

/// Two unauthenticated (plain, claims only) TCP transports, `from` knowing
/// `to`.
fn open_pair(from: &str, to: &str) -> Result<(TcpTransport, TcpTransport), TransportError> {
    let a = TcpTransport::bind(
        PeerId::new(from)?,
        loopback(),
        quick(),
        PeerAuthentication::Unauthenticated,
    )?;
    let b = TcpTransport::bind(
        PeerId::new(to)?,
        loopback(),
        quick(),
        PeerAuthentication::Unauthenticated,
    )?;
    a.add_peer(PeerId::new(to)?, PeerAddress::plain(b.local_addr()))?;
    b.add_peer(PeerId::new(from)?, PeerAddress::plain(a.local_addr()))?;
    Ok((a, b))
}

#[test]
fn unauthenticated_envelopes_are_refused_by_the_shard_server_unless_opted_in() -> TestResult {
    let (coordinator, server) = open_pair("coordinator", "shard-server")?;
    let server = Arc::new(server);
    let shard = Arc::new(LocalShard::new());
    let policy = ShardServerPolicy::coordinators([PeerId::new("coordinator")?]);
    // Without the opt-in the server does not start on such a transport.
    assert!(matches!(
        ShardServer::spawn(
            Arc::clone(&server) as Arc<dyn Transport>,
            Arc::clone(&shard) as Arc<dyn EntailmentShard>,
            policy.clone()
        ),
        Err(DistributedError::Transport(TransportError::Configuration(
            _
        )))
    ));
    // A server on an authenticating transport refuses claimed envelopes
    // too: covered by the policy check on every envelope.
    let serving = ShardServer::spawn(
        server,
        Arc::clone(&shard) as Arc<dyn EntailmentShard>,
        policy.insecure_trust_claimed_sender_names(),
    )?;
    coordinator.send(&PeerId::new("shard-server")?, &store("claimed")?)?;
    assert!(wait_for(|| (shard.len() == 1).then_some(())).is_some());
    assert!(serving.take_rejections().is_empty());
    Ok(())
}

#[test]
fn unauthenticated_envelopes_are_refused_by_a_remote_shard_unless_opted_in() -> TestResult {
    let (client, server) = open_pair("coordinator", "shard-server")?;
    let client = Arc::new(client);
    let server = Arc::new(server);
    let strict = RemoteShard::new(
        Arc::clone(&client) as Arc<dyn Transport>,
        PeerId::new("shard-server")?,
        Duration::from_secs(2),
    );
    let refused = strict.entail(&query());
    assert!(
        matches!(&refused, Err(e) if e.contains("authenticate")),
        "{refused:?}"
    );
    // Nothing was even sent.
    assert!(server.try_recv()?.is_none());
    let shard = Arc::new(LocalShard::new());
    let _serving = ShardServer::spawn(
        server,
        shard,
        ShardServerPolicy::coordinators([PeerId::new("coordinator")?])
            .insecure_trust_claimed_sender_names(),
    )?;
    let trusting = RemoteShard::new(client, PeerId::new("shard-server")?, Duration::from_secs(2))
        .insecure_trust_claimed_sender_names();
    assert_eq!(trusting.entail(&query())?, Vec::new());
    Ok(())
}

#[test]
fn unauthenticated_envelopes_are_refused_by_a_replication_node_unless_opted_in() -> TestResult {
    let (ta, tb) = open_pair("a", "b")?;
    let a = LocalNode::connected(Arc::new(ta), [NodeId::new("b")]);
    let tb = Arc::new(tb);
    let strict = LocalNode::connected(Arc::clone(&tb) as Arc<dyn Transport>, [NodeId::new("a")]);
    let v = VersionedStatute::new_at(statute("law-1"), NodeId::new("a"), 1);
    a.send_statute(&NodeId::new("b"), &v)?;
    // receive_statutes drains the transport; nothing is accepted.
    let rejections = wait_for(|| {
        assert!(strict.receive_statutes().is_empty());
        let taken = strict.take_rejections();
        (!taken.is_empty()).then_some(taken)
    })
    .ok_or("no rejection")?;
    assert!(
        rejections[0].reason.contains("authenticate"),
        "{rejections:?}"
    );
    drop(strict);
    let trusting =
        LocalNode::connected(tb, [NodeId::new("a")]).insecure_trust_claimed_sender_names();
    a.send_statute(&NodeId::new("b"), &v)?;
    let received = wait_for(|| {
        let got = trusting.receive_statutes();
        (!got.is_empty()).then_some(got)
    })
    .ok_or("nothing received")?;
    assert_eq!(received, vec![v]);
    Ok(())
}

/// Protocol version 2 against a signed listener under a trusted name:
/// HELLO in `mode`, then (if the server answered) a CLIENT_AUTH signed
/// with an attacker key over the real transcript, then `payload` as DATA
/// signed with the same key. Returns the frames the server sent.
fn v2_attack(
    target: SocketAddr,
    claimed: &str,
    expected_server: &str,
    mode: crate::transport::AuthenticationMode,
    payload: &[u8],
) -> Result<Vec<crate::transport::frame::Frame>, Box<dyn std::error::Error>> {
    use crate::transport::auth::{
        CONTEXT_CLIENT_AUTH, CONTEXT_DATA, ClientHello, data_digest, handshake_digest, sign,
    };
    use crate::transport::frame::{self, Frame};
    let attacker_key = crate::transport::test_support::key()?;
    let client_nonce = [0x5Au8; crate::transport::auth::NONCE_LEN];
    let hello = ClientHello::with_nonce(
        mode,
        PeerId::new(claimed)?,
        PeerId::new(expected_server)?,
        client_nonce,
    );
    let mut raw = TcpStream::connect_timeout(&target, Duration::from_secs(2))?;
    raw.set_read_timeout(Some(Duration::from_secs(2)))?;
    raw.write_all(&frame::encode(&hello.frame())?)?;
    let mut answers = Vec::new();
    let read = |raw: &mut TcpStream| -> Option<Frame> {
        let mut header = [0u8; 4];
        raw.read_exact(&mut header).ok()?;
        let length = usize::try_from(u32::from_be_bytes(header)).ok()?;
        if length > frame::CONTROL_FRAME_LIMIT {
            return None;
        }
        let mut body = vec![0u8; length];
        raw.read_exact(&mut body).ok()?;
        frame::decode(&body).ok()
    };
    let Some(answer) = read(&mut raw) else {
        return Ok(answers);
    };
    answers.push(answer.clone());
    let Frame::HelloAck {
        nonce: server_nonce,
        ..
    } = answer
    else {
        return Ok(answers);
    };
    let digest = handshake_digest(
        mode,
        &PeerId::new(claimed)?,
        &PeerId::new(expected_server)?,
        &client_nonce,
        &server_nonce,
    )?;
    let auth = Frame::ClientAuth {
        signature: sign(&attacker_key, CONTEXT_CLIENT_AUTH, &digest.0)?,
    };
    // Writes after a refusal may fail; the assertions are on the victim.
    let _ = raw.write_all(&frame::encode(&auth)?);
    let data_signature = sign(
        &attacker_key,
        CONTEXT_DATA,
        &data_digest(&digest, 1, payload)?,
    )?;
    let mut data = Vec::new();
    frame::write_data(&mut data, 1, &data_signature, payload)?;
    let _ = raw.write_all(&data);
    while let Some(answer) = read(&mut raw) {
        answers.push(answer);
    }
    Ok(answers)
}

fn refused(answers: &[crate::transport::frame::Frame]) -> bool {
    answers
        .iter()
        .any(|f| matches!(f, crate::transport::frame::Frame::Refuse { .. }))
        && !answers.iter().any(|f| {
            matches!(
                f,
                crate::transport::frame::Frame::AuthOk | crate::transport::frame::Frame::Ack { .. }
            )
        })
}

#[test]
fn a_v2_client_claiming_the_coordinator_without_its_key_cannot_store_a_statute() -> TestResult {
    use crate::transport::AuthenticationMode;
    let (server, ks) = signed_node("shard-server", quick())?;
    let (coordinator, kc) = signed_node("coordinator", quick())?;
    introduce(&[(&server, &ks), (&coordinator, &kc)])?;
    let address = server.local_addr();
    let server = Arc::new(server);
    let shard = Arc::new(LocalShard::new());
    let _serving = ShardServer::spawn(
        Arc::clone(&server) as Arc<dyn Transport>,
        Arc::clone(&shard) as Arc<dyn EntailmentShard>,
        ShardServerPolicy::coordinators([PeerId::new("coordinator")?]),
    )?;
    let payload = store("planted-by-attacker")?;
    // Signed mode with the attacker's key: refused after CLIENT_AUTH.
    let answers = v2_attack(
        address,
        "coordinator",
        "shard-server",
        AuthenticationMode::Signed,
        &payload,
    )?;
    assert!(refused(&answers), "{answers:?}");
    // Downgrade attempt: the unauthenticated mode is refused at HELLO.
    let answers = v2_attack(
        address,
        "coordinator",
        "shard-server",
        AuthenticationMode::Unauthenticated,
        &payload,
    )?;
    assert!(refused(&answers), "{answers:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert!(shard.is_empty(), "the attacker stored a statute");
    assert_eq!(server.security_counters().refused_handshakes, 2);
    let _ = coordinator;
    Ok(())
}

#[test]
fn a_v2_client_claiming_the_server_without_its_key_cannot_answer_a_remote_shard() -> TestResult {
    use crate::transport::AuthenticationMode;
    let (silent, ks) = signed_node("shard-server", quick())?;
    let (client, kc) = signed_node("coordinator", quick())?;
    introduce(&[(&silent, &ks), (&client, &kc)])?;
    let client_address = client.local_addr();
    let client = Arc::new(client);
    let remote = RemoteShard::new(
        Arc::clone(&client) as Arc<dyn Transport>,
        PeerId::new("shard-server")?,
        Duration::from_millis(1500),
    );
    let answer = forged_answer(1)?;
    let attacker = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        v2_attack(
            client_address,
            "shard-server",
            "coordinator",
            AuthenticationMode::Signed,
            &answer,
        )
        .map_err(|e| e.to_string())
    });
    let result = remote.entail(&query());
    let answers = attacker.join().map_err(|_| "attacker panicked")??;
    assert!(refused(&answers), "{answers:?}");
    assert!(result.is_err(), "a forged answer was accepted: {result:?}");
    assert_eq!(client.security_counters().refused_handshakes, 1);
    Ok(())
}

/// A transport that says it authenticates peers but delivers every
/// envelope as a claim: the consumers must check each envelope, not only
/// the transport's promise.
struct ClaimingTransport(crate::transport::hub::HubEndpoint);

impl Transport for ClaimingTransport {
    fn local_peer(&self) -> &PeerId {
        self.0.local_peer()
    }

    fn max_payload(&self) -> usize {
        self.0.max_payload()
    }

    fn authenticates_peers(&self) -> bool {
        true
    }

    fn send(&self, to: &PeerId, payload: &[u8]) -> Result<(), TransportError> {
        self.0.send(to, payload)
    }

    fn recv_timeout(&self, timeout: Duration) -> Result<Envelope, TransportError> {
        self.0.recv_timeout(timeout).map(claimed)
    }

    fn try_recv(&self) -> Result<Option<Envelope>, TransportError> {
        self.0.try_recv().map(|envelope| envelope.map(claimed))
    }
}

fn claimed(envelope: Envelope) -> Envelope {
    let from = envelope.claimed_sender().clone();
    Envelope::claimed(from, envelope.into_payload())
}

#[test]
fn claimed_envelopes_are_refused_one_by_one_by_the_shard_pair() -> TestResult {
    let hub = InProcessHub::new(HubLimits::default());
    let server = Arc::new(ClaimingTransport(hub.join(PeerId::new("shard-server")?)?));
    let coordinator = hub.join(PeerId::new("coordinator")?)?;
    let shard = Arc::new(LocalShard::new());
    let serving = ShardServer::spawn(
        server,
        Arc::clone(&shard) as Arc<dyn EntailmentShard>,
        ShardServerPolicy::coordinators([PeerId::new("coordinator")?]),
    )?;
    coordinator.send(&PeerId::new("shard-server")?, &store("claimed")?)?;
    let rejections = wait_for(|| {
        let taken = serving.take_rejections();
        (!taken.is_empty()).then_some(taken)
    })
    .ok_or("no rejection")?;
    assert_eq!(rejections[0].from, "coordinator");
    assert!(
        rejections[0].reason.contains("authenticate"),
        "{rejections:?}"
    );
    assert!(shard.is_empty());
    serving.stop();

    // A remote shard whose answers arrive as claims.
    let client = Arc::new(ClaimingTransport(hub.join(PeerId::new("client")?)?));
    let honest_server = hub.join(PeerId::new("honest-server")?)?;
    let remote = RemoteShard::new(
        client,
        PeerId::new("honest-server")?,
        Duration::from_millis(800),
    );
    let answering = std::thread::spawn(move || -> Result<(), String> {
        let request = honest_server
            .recv_timeout(Duration::from_secs(2))
            .map_err(|e| e.to_string())?;
        let answer = forged_answer(1).map_err(|e| e.to_string())?;
        honest_server
            .send(request.claimed_sender(), &answer)
            .map_err(|e| e.to_string())
    });
    let result = remote.entail(&query());
    answering.join().map_err(|_| "server panicked")??;
    assert!(result.is_err(), "a claimed answer was accepted: {result:?}");
    let rejections = remote.take_rejections();
    assert!(
        rejections
            .iter()
            .any(|r| r.from == "honest-server" && r.reason.contains("authenticate")),
        "{rejections:?}"
    );
    Ok(())
}
