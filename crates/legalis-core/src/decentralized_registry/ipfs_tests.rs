//! IPFS replication against legalis-net's in-process mock Kubo node.

use super::*;
use crate::{Effect, EffectType, Statute};
use legalis_crypto::multiformats::Cid;
use legalis_net::test_util::ipfs::{IpfsFault, MockIpfsNode};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn runtime() -> Result<tokio::runtime::Runtime, std::io::Error> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

fn statute(id: &str) -> Statute {
    Statute::new(
        id,
        format!("Title {id}"),
        Effect::new(EffectType::Grant, "benefit"),
    )
}

fn client(node: &MockIpfsNode) -> Result<KuboClient, NetError> {
    KuboClient::new(&node.client_options(), &node.rpc_url())
}

#[test]
fn two_registries_replicate_through_the_node() -> TestResult {
    let node = MockIpfsNode::start()?;
    let kubo = client(&node)?;
    let rt = runtime()?;
    let mut a = DecentralizedRegistry::new("a");
    let cid1 = a.add_statute(statute("s-1"))?;
    let cid2 = a.add_statute(statute("s-2"))?;
    let mut b = DecentralizedRegistry::new("b");
    let cid3 = b.add_statute(statute("s-3"))?;

    let pushed = rt.block_on(a.publish_to_ipfs(&kubo));
    assert!(pushed.is_success(), "{:?}", pushed.rejected);
    assert_eq!(pushed.pushed.len(), 2);
    let pin_texts: Vec<String> = node.pins().into_iter().map(|(cid, _)| cid).collect();
    assert!(pin_texts.contains(&cid1.to_string()));

    let report = rt.block_on(b.sync_with_ipfs(&kubo));
    assert!(report.is_success(), "{:?}", report.rejected);
    assert_eq!(report.pulled.len(), 2);
    assert_eq!(report.pushed, vec![cid3.clone()]);
    assert_eq!(b.len(), 3);
    assert_eq!(b.get_statute(&cid2).map(|s| s.id.as_str()), Some("s-2"));

    let back = rt.block_on(a.sync_with_ipfs(&kubo));
    assert_eq!(back.pulled, vec![cid3]);
    assert_eq!(back.already_present, 2);
    assert_eq!(a.len(), 3);
    Ok(())
}

#[test]
fn corrupted_blocks_are_rejected() -> TestResult {
    let node = MockIpfsNode::start()?;
    let kubo = client(&node)?;
    let rt = runtime()?;
    let mut a = DecentralizedRegistry::new("a");
    let cid = a.add_statute(statute("s-1"))?;
    assert!(rt.block_on(a.publish_to_ipfs(&kubo)).is_success());

    node.set_fault(Some(IpfsFault::CorruptBlocks));
    let mut b = DecentralizedRegistry::new("b");
    let report = rt.block_on(b.fetch_from_ipfs(&kubo, std::slice::from_ref(&cid)));
    assert!(report.pulled.is_empty());
    assert!(matches!(
        report.rejected.as_slice(),
        [(_, e)] if e.is_cid_mismatch()
    ));
    assert!(b.is_empty());
    Ok(())
}

#[test]
fn a_node_reporting_another_cid_is_rejected() -> TestResult {
    let node = MockIpfsNode::start()?;
    let kubo = client(&node)?;
    let rt = runtime()?;
    node.set_fault(Some(IpfsFault::WrongCid));
    let mut a = DecentralizedRegistry::new("a");
    a.add_statute(statute("s-1"))?;
    let report = rt.block_on(a.publish_to_ipfs(&kubo));
    assert!(report.pushed.is_empty());
    assert!(matches!(
        report.rejected.as_slice(),
        [(_, e)] if e.is_cid_mismatch()
    ));
    assert!(node.pins().is_empty());
    Ok(())
}

#[test]
fn foreign_and_non_canonical_blocks_are_rejected() -> TestResult {
    let node = MockIpfsNode::start()?;
    let kubo = client(&node)?;
    let rt = runtime()?;
    // A raw block that is not a statute, and a statute spelled
    // non-canonically (pretty JSON-LD): both hash to their CIDs.
    let foreign = b"just some bytes".to_vec();
    let pretty = crate::formats::JsonLdConverter::to_json_ld(&statute("s-9"))?.into_bytes();
    for block in [&foreign, &pretty] {
        let cid = rt.block_on(kubo.block_put(block, STATUTE_BLOCK_CODEC, STATUTE_BLOCK_HASH))?;
        rt.block_on(kubo.pin_add(&cid, false))?;
    }
    let mut b = DecentralizedRegistry::new("b");
    let report = rt.block_on(b.sync_with_ipfs(&kubo));
    assert_eq!(report.rejected.len(), 2);
    assert!(report.rejected.iter().all(|(_, e)| e.is_encoding()));
    assert!(b.is_empty());
    Ok(())
}

#[test]
fn a_block_served_under_a_lying_cid_is_rejected_by_the_client() -> TestResult {
    let node = MockIpfsNode::start()?;
    let kubo = client(&node)?;
    let rt = runtime()?;
    let honest = statute("s-1");
    let cid = ContentId::try_from_statute(&honest)?;
    let other = ContentId::canonical_block(&statute("s-2"))?;
    let parsed: Cid = cid.to_cid().ok_or("cid")?;
    node.put_raw(&parsed, &other);
    let mut b = DecentralizedRegistry::new("b");
    let report = rt.block_on(b.fetch_from_ipfs(&kubo, &[cid]));
    assert!(matches!(
        report.rejected.as_slice(),
        [(_, e)] if e.is_cid_mismatch()
    ));
    assert!(b.is_empty());
    Ok(())
}
