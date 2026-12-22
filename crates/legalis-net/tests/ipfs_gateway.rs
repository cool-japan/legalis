//! The trustless-gateway client against the mock gateway.
#![cfg(feature = "ipfs")]

use legalis_crypto::multiformats::CidVersion;
use legalis_net::ipfs::{AddOptions, GatewayClient, IpfsAuth, IpfsError, ReadLimits, Verification};
use legalis_net::test_util::ipfs::{IpfsFault, MockIpfsNode};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn pattern(n: usize) -> Vec<u8> {
    (0..n).map(|i| ((i * 31 + 7) % 251) as u8).collect()
}

#[tokio::test]
async fn raw_blocks_and_car_files_are_verified() -> TestResult {
    let node = MockIpfsNode::start()?;
    let gateway = GatewayClient::new(&node.client_options(), &node.gateway_url())?;
    let data = pattern(100_000);
    let cid = node.add_file(
        &data,
        &AddOptions::new()
            .chunk_size(4096)?
            .cid_version(CidVersion::V1),
    )?;
    assert_eq!(gateway.cat_bytes(&cid).await?, data);
    assert_eq!(gateway.cat_blocks(&cid).read_to_end().await?, data);
    assert_eq!(
        gateway
            .cat(&cid, Verification::TrustNode)
            .await?
            .read_to_end()
            .await?,
        data
    );
    let requests = node.requests();
    let car = requests
        .iter()
        .find(|r| r.query() == Some("format=car"))
        .ok_or("no CAR request")?;
    assert_eq!(
        car.header("accept"),
        Some("application/vnd.ipld.car; version=1; order=dfs; dups=y")
    );
    assert!(requests.iter().any(|r| r.query() == Some("format=raw")
        && r.header("accept") == Some("application/vnd.ipld.raw")));

    // Streaming: pieces arrive in order and add up.
    let mut reader = gateway.cat(&cid, Verification::Verify).await?;
    let mut joined = Vec::new();
    let mut pieces = 0;
    while let Some(piece) = reader.next_chunk().await? {
        joined.extend_from_slice(&piece);
        pieces += 1;
    }
    assert_eq!(joined, data);
    assert!(pieces > 1);

    node.set_fault(Some(IpfsFault::CorruptBlocks));
    for result in [gateway.cat_bytes(&cid).await, gateway.block(&cid).await] {
        let error = result.err().ok_or("accepted corrupt data")?;
        assert!(
            matches!(error.as_ipfs(), Some(IpfsError::CidMismatch { .. })),
            "{error}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn repeated_blocks_with_and_without_duplicates() -> TestResult {
    let node = MockIpfsNode::start()?;
    let gateway = GatewayClient::new(&node.client_options(), &node.gateway_url())?;
    // Identical 1 KiB chunks: the DAG links the same leaf many times.
    let data = vec![0x5a; 10 * 1024];
    let cid = node.add_file(&data, &AddOptions::new().chunk_size(1024)?)?;
    assert_eq!(gateway.cat_bytes(&cid).await?, data);
    let raw_before = node
        .requests()
        .iter()
        .filter(|r| r.query() == Some("format=raw"))
        .count();
    assert_eq!(raw_before, 0, "dups=y: nothing fetched separately");
    // A gateway that sends each block once: the repeats are served from the
    // reader's cache of verified blocks, not fetched again.
    node.set_fault(Some(IpfsFault::CarNoDuplicates));
    assert_eq!(gateway.cat_bytes(&cid).await?, data);
    let raw_after = node
        .requests()
        .iter()
        .filter(|r| r.query() == Some("format=raw"))
        .count();
    assert_eq!(raw_after, 0);
    // Without the cache they are fetched as raw blocks and verified.
    let uncached = gateway.limits(ReadLimits::new().block_cache(0));
    assert_eq!(uncached.cat_bytes(&cid).await?, data);
    let raw_uncached = node
        .requests()
        .iter()
        .filter(|r| r.query() == Some("format=raw"))
        .count();
    assert_eq!(raw_uncached, 9);
    Ok(())
}

#[tokio::test]
async fn gateway_faults_limits_and_auth() -> TestResult {
    let node = MockIpfsNode::start()?;
    let data = pattern(20_000);
    let cid = node.add_file(&data, &AddOptions::new().chunk_size(1024)?)?;
    let gateway = GatewayClient::new(&node.client_options(), &node.gateway_url())?;
    for fault in [
        IpfsFault::CarExtraBlock,
        IpfsFault::CarMissingBlock,
        IpfsFault::CarWrongRoot,
    ] {
        node.set_fault(Some(fault.clone()));
        let error = gateway
            .cat_bytes(&cid)
            .await
            .err()
            .ok_or(format!("{fault:?} accepted"))?;
        assert!(
            matches!(
                error.as_ipfs(),
                Some(IpfsError::Malformed { .. } | IpfsError::CidMismatch { .. })
            ),
            "{fault:?}: {error}"
        );
    }
    node.set_fault(None);
    let small = gateway
        .clone()
        .limits(ReadLimits::new().max_file_size(10_000));
    let error = small
        .cat_bytes(&cid)
        .await
        .err()
        .ok_or("file limit ignored")?;
    assert!(
        matches!(error.as_ipfs(), Some(IpfsError::LimitExceeded { .. })),
        "{error}"
    );

    node.require_authorization("Basic dXNlcjpwdw==");
    let error = gateway
        .cat_bytes(&cid)
        .await
        .err()
        .ok_or("no auth needed")?;
    assert!(
        matches!(error.as_ipfs(), Some(IpfsError::Api { status: 401, .. })),
        "{error}"
    );
    let authed = gateway.auth(IpfsAuth::basic("user", "pw")?);
    assert_eq!(authed.cat_bytes(&cid).await?, data);
    Ok(())
}
