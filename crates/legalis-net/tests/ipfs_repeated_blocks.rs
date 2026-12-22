//! DAGs that link the same block many times ("diamonds"), and the deadline
//! of a whole read: a small DAG must not cost a request per link, and no
//! read may outlive `ReadLimits::total_timeout`.
#![cfg(feature = "ipfs")]

use std::time::{Duration, Instant};

use legalis_crypto::HashAlgorithm;
use legalis_crypto::multiformats::{Cid, Multicodec};
use legalis_net::NetError;
use legalis_net::ipfs::{
    FileReader, GatewayClient, KuboClient, PbLink, PbNode, ReadLimits, UnixFsData, Verification,
};
use legalis_net::test_util::ipfs::{IpfsFault, MockIpfsNode};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// No test waits longer than this, whatever the code under test does.
const TEST_DEADLINE: Duration = Duration::from_secs(30);

/// Store a two-level diamond: a root with `fanout` links to one middle
/// node, which has `fanout` links to one 1-byte leaf. Three distinct
/// blocks; the file is `fanout * fanout` bytes of `x`.
fn diamond(node: &MockIpfsNode, fanout: usize) -> Result<Cid, Box<dyn std::error::Error>> {
    deep_diamond(node, fanout, 2)
}

/// A diamond of `levels` nodes above the leaf, each with `fanout` links to
/// the one below: `levels + 1` distinct blocks, `fanout ^ levels` bytes.
fn deep_diamond(
    node: &MockIpfsNode,
    fanout: usize,
    levels: u32,
) -> Result<Cid, Box<dyn std::error::Error>> {
    let leaf = Cid::compute_v1(Multicodec::Raw, HashAlgorithm::Sha256, b"x")?;
    node.put_raw(&leaf, b"x");
    let store = |child: &Cid, child_size: u64| -> Result<Cid, Box<dyn std::error::Error>> {
        let link = PbLink {
            hash: child.clone(),
            name: Some(String::new()),
            tsize: Some(child_size),
        };
        let bytes = PbNode {
            links: vec![link; fanout],
            data: Some(
                UnixFsData::file(None, child_size * fanout as u64, vec![child_size; fanout])
                    .encode(),
            ),
        }
        .encode();
        let cid = Cid::compute_v1(Multicodec::DagPb, HashAlgorithm::Sha256, &bytes)?;
        node.put_raw(&cid, &bytes);
        Ok(cid)
    };
    let mut top = leaf;
    let mut size = 1u64;
    for _ in 0..levels {
        top = store(&top, size)?;
        size *= fanout as u64;
    }
    Ok(top)
}

async fn read_bounded(reader: FileReader) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    Ok(tokio::time::timeout(TEST_DEADLINE, reader.read_to_end())
        .await
        .map_err(|_| "the read did not end within the test deadline")??)
}

fn block_requests(node: &MockIpfsNode) -> usize {
    node.requests()
        .iter()
        .filter(|r| r.path().ends_with("/block/get") || r.query() == Some("format=raw"))
        .count()
}

#[tokio::test]
async fn a_diamond_costs_one_request_per_distinct_block() -> TestResult {
    let node = MockIpfsNode::start()?;
    let fanout = 40;
    let root = diamond(&node, fanout)?;
    let expected = vec![b'x'; fanout * fanout];
    let kubo = KuboClient::new(&node.client_options(), &node.rpc_url())?;
    let gateway = GatewayClient::new(&node.client_options(), &node.gateway_url())?;

    // Kubo: dag/export sends each block once; the repeats are served from
    // the verified-block cache, not fetched again.
    let before = node.requests().len();
    assert_eq!(
        read_bounded(kubo.cat(&root, Verification::Verify).await?).await?,
        expected
    );
    let used = node.requests().len() - before;
    assert_eq!(used, 1, "kubo cat: one dag/export, no block/get");

    // Kubo, one block/get per block: one request per distinct block.
    let before = block_requests(&node);
    assert_eq!(read_bounded(kubo.cat_blocks(&root)).await?, expected);
    assert_eq!(block_requests(&node) - before, 3, "kubo cat_blocks");

    // Gateway without duplicates (dups=n): one CAR, nothing fetched again.
    node.set_fault(Some(IpfsFault::CarNoDuplicates));
    let before = node.requests().len();
    assert_eq!(
        read_bounded(gateway.cat(&root, Verification::Verify).await?).await?,
        expected
    );
    assert_eq!(node.requests().len() - before, 1, "gateway dups=n");

    // Gateway, one raw block per request.
    let before = block_requests(&node);
    assert_eq!(read_bounded(gateway.cat_blocks(&root)).await?, expected);
    assert_eq!(block_requests(&node) - before, 3, "gateway cat_blocks");

    // Gateway with duplicates (dups=y): everything is in the one CAR.
    node.set_fault(None);
    let before = node.requests().len();
    assert_eq!(
        read_bounded(gateway.cat(&root, Verification::Verify).await?).await?,
        expected
    );
    assert_eq!(node.requests().len() - before, 1, "gateway dups=y");

    // Deeper: four distinct blocks, 8000 leaf visits.
    let deep = deep_diamond(&node, 20, 3)?;
    let before = node.requests().len();
    assert_eq!(
        read_bounded(kubo.cat(&deep, Verification::Verify).await?).await?,
        vec![b'x'; 8000]
    );
    assert_eq!(node.requests().len() - before, 1, "kubo cat, three levels");
    let before = block_requests(&node);
    assert_eq!(
        read_bounded(kubo.cat_blocks(&deep)).await?,
        vec![b'x'; 8000]
    );
    assert_eq!(
        block_requests(&node) - before,
        4,
        "kubo cat_blocks, three levels"
    );
    Ok(())
}

/// Without a cache every repeated link is a request; the whole read must
/// still end by `total_timeout` (not `total_timeout` per request).
#[tokio::test]
async fn the_whole_read_has_one_deadline() -> TestResult {
    let node = MockIpfsNode::start()?;
    let root = diamond(&node, 40)?;
    node.set_fault(Some(IpfsFault::Delay(Duration::from_millis(20))));
    let total = Duration::from_millis(600);
    let limits = ReadLimits::new().block_cache(0).total_timeout(total);
    let kubo = KuboClient::new(&node.client_options(), &node.rpc_url())?.limits(limits.clone());
    let gateway =
        GatewayClient::new(&node.client_options(), &node.gateway_url())?.limits(limits.clone());

    let mut outcomes = Vec::new();
    let started = Instant::now();
    outcomes.push((
        "kubo cat",
        read_bounded_or_error(kubo.cat(&root, Verification::Verify)).await,
    ));
    outcomes.push(("kubo cat_blocks", read_whole(kubo.cat_blocks(&root)).await));
    outcomes.push((
        "gateway cat_blocks",
        read_whole(gateway.cat_blocks(&root)).await,
    ));
    let elapsed = started.elapsed();
    for (what, outcome) in &outcomes {
        let error = match outcome {
            Ok(Err(error)) => error,
            Ok(Ok(bytes)) => {
                return Err(format!("{what}: read {} bytes in time", bytes.len()).into());
            }
            Err(message) => return Err(format!("{what}: {message}").into()),
        };
        assert!(matches!(error, NetError::Timeout { .. }), "{what}: {error}");
    }
    // Three reads, each bounded by `total` (plus scheduling slack).
    assert!(
        elapsed < total * 3 + Duration::from_secs(3),
        "took {elapsed:?}"
    );
    Ok(())
}

/// The outcome of a read: `Err` only when the test deadline passed.
async fn read_whole(reader: FileReader) -> Result<Result<Vec<u8>, NetError>, String> {
    tokio::time::timeout(TEST_DEADLINE, reader.read_to_end())
        .await
        .map_err(|_| "the read did not end within the test deadline".to_string())
}

async fn read_bounded_or_error(
    open: impl std::future::Future<Output = Result<FileReader, NetError>>,
) -> Result<Result<Vec<u8>, NetError>, String> {
    let read = async {
        match open.await {
            Ok(reader) => reader.read_to_end().await,
            Err(error) => Err(error),
        }
    };
    tokio::time::timeout(TEST_DEADLINE, read)
        .await
        .map_err(|_| "the read did not end within the test deadline".to_string())
}
