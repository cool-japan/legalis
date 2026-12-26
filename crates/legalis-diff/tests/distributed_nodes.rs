//! `distributed` between endpoints that speak TLS and signed handshakes over
//! sockets of this machine.

use legalis_core::transport::tcp::{PeerAddress, TcpConfig, TcpTransport, TlsSettings};
use legalis_core::transport::{PeerAuthentication, PeerId};
use legalis_core::{Effect, EffectType, Statute};
use legalis_crypto::sign::SigningKey;
use legalis_diff::distributed::{
    DiffTask, DiffWorker, DispatchOptions, DistributedCoordinator, NodeConfig, register_nodes,
};
use legalis_net::test_util::TestPki;
use legalis_net::tls::TlsServerOptions;
use std::sync::Arc;
use std::time::Duration;

fn key(seed: u8) -> SigningKey {
    SigningKey::from_ed25519_seed(&[seed; 32]).expect("key")
}

fn endpoint(pki: &TestPki, name: &str, key: SigningKey) -> TcpTransport {
    let server = TlsServerOptions::from_pem(
        pki.server_cert_pem().as_bytes(),
        pki.server_key_pem().as_bytes(),
    )
    .expect("server");
    let tls = TlsSettings::from_options(&pki.tls_options(), &server).expect("settings");
    TcpTransport::bind_tls(
        PeerId::new(name).expect("name"),
        "127.0.0.1:0".parse().expect("address"),
        TcpConfig::default(),
        tls,
        PeerAuthentication::signed(Arc::new(key)),
    )
    .expect("listening")
}

/// A node with this key, which serves the coordinator.
fn node(
    pki: &TestPki,
    id: &str,
    key: SigningKey,
    coordinator: &TcpTransport,
) -> (NodeConfig, DiffWorker) {
    let name = PeerId::new("coordinator").expect("name");
    let transport = endpoint(pki, id, key);
    transport
        .add_signed_peer(
            name.clone(),
            PeerAddress::tls(coordinator.local_addr(), "localhost"),
            self::key(1).public_key().clone(),
        )
        .expect("registered");
    let config = NodeConfig {
        node_id: id.to_string(),
        address: format!("127.0.0.1:{}", transport.local_addr().port()),
        max_concurrent_tasks: 2,
        capacity: 1,
    };
    let worker = DiffWorker::spawn(Arc::new(transport), [name], 2).expect("started");
    (config, worker)
}

fn task(id: usize) -> DiffTask {
    let law = |title: &str| {
        let effect = Effect::new(EffectType::Grant, "Benefit");
        Statute::new(format!("law-{id}"), title, effect)
    };
    DiffTask {
        task_id: id.to_string(),
        old_statute: law("Old"),
        new_statute: law("New"),
        priority: 0,
    }
}

#[test]
fn two_nodes_compute_over_tls() {
    let pki = TestPki::generate().expect("certificates");
    let transport = endpoint(&pki, "coordinator", key(1));
    let (first, first_worker) = node(&pki, "first", key(2), &transport);
    let (second, second_worker) = node(&pki, "second", key(3), &transport);
    // It has a certificate, but not the key that the coordinator expects.
    let (impostor, impostor_worker) = node(&pki, "third", key(9), &transport);
    let nodes = [
        (first, key(2).public_key().clone()),
        (second, key(3).public_key().clone()),
        (impostor, key(4).public_key().clone()),
    ];
    register_nodes(&transport, &nodes).expect("registered");
    let mut options = DispatchOptions::default();
    options.task_timeout = Duration::from_secs(20);
    let configs = nodes.into_iter().map(|(config, _)| config).collect();
    let coordinator = DistributedCoordinator::connected(configs, Arc::new(transport), options)
        .expect("connected");
    coordinator.submit_batch((0..20).map(task).collect());
    coordinator.process_on_nodes().expect("computed");

    let per_node = coordinator.get_statistics().tasks_per_node;
    assert_eq!(per_node.values().sum::<usize>(), 20);
    assert_eq!(per_node["first"] as u64, first_worker.computed());
    assert_eq!(per_node["second"] as u64, second_worker.computed());
    assert!(first_worker.computed() > 0 && second_worker.computed() > 0);
    assert_eq!(impostor_worker.computed(), 0);
}

#[test]
fn an_address_must_be_one() {
    let pki = TestPki::generate().expect("certificates");
    let transport = endpoint(&pki, "coordinator", key(1));
    for address in ["", "localhost", "127.0.0.1:port"] {
        let config = NodeConfig {
            node_id: "node".to_string(),
            address: address.to_string(),
            max_concurrent_tasks: 1,
            capacity: 1,
        };
        let nodes = [(config, key(2).public_key().clone())];
        assert!(register_nodes(&transport, &nodes).is_err(), "{address:?}");
    }
}
