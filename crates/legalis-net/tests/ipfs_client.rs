//! The Kubo RPC client against the mock node: normal operation, and every
//! way the node can lie.
#![cfg(feature = "ipfs")]

use legalis_crypto::HashAlgorithm;
use legalis_crypto::multiformats::{Cid, CidVersion, Multicodec};
use legalis_net::NetError;
use legalis_net::ipfs::{
    AddOptions, IpfsAuth, IpfsError, KuboClient, PbLink, PbNode, PinKind, ReadLimits, UnixFsData,
    UnixFsType, Verification, compute_cid, parse_cid,
};
use legalis_net::test_util::ipfs::{IpfsFault, MockIpfsNode};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn pattern(n: usize) -> Vec<u8> {
    (0..n).map(|i| ((i * 31 + 7) % 251) as u8).collect()
}

fn client(node: &MockIpfsNode) -> Result<KuboClient, NetError> {
    KuboClient::new(&node.client_options(), &node.rpc_url())
}

fn ipfs_error(result: &NetError) -> Option<&IpfsError> {
    result.as_ipfs()
}

#[tokio::test]
async fn add_and_cat_round_trip_with_every_layout() -> TestResult {
    let node = MockIpfsNode::start()?;
    let kubo = client(&node)?;
    let data = pattern(200_000);
    for options in [
        AddOptions::new(),
        AddOptions::new().cid_version(CidVersion::V1),
        AddOptions::new().chunk_size(1024)?,
        AddOptions::new()
            .chunk_size(512)?
            .cid_version(CidVersion::V1)
            .raw_leaves(false),
        AddOptions::new()
            .cid_version(CidVersion::V1)
            .hash(HashAlgorithm::Sha3_256)
            .chunk_size(1000)?,
        AddOptions::new()
            .cid_version(CidVersion::V1)
            .hash(HashAlgorithm::Blake3),
    ] {
        let added = kubo.add(&data, &options).await?;
        assert_eq!(added.cid, compute_cid(&data, &options)?);
        assert_eq!(added.file_size, 200_000);
        assert_eq!(kubo.cat_bytes(&added.cid).await?, data);
        assert_eq!(kubo.cat_blocks(&added.cid).read_to_end().await?, data);
        let trusted = kubo.cat(&added.cid, Verification::TrustNode).await?;
        assert!(!trusted.is_verified());
        assert_eq!(trusted.read_to_end().await?, data);
    }
    // Empty files and the default pin.
    let empty = kubo.add(b"", &AddOptions::new()).await?;
    assert_eq!(
        empty.cid.to_string(),
        "QmbFMke1KXqnYyBBWxB74N4c5SBnJMVAiMNRcGu6x1AwQH"
    );
    assert!(kubo.cat_bytes(&empty.cid).await?.is_empty());
    assert!(
        node.pins()
            .iter()
            .any(|(cid, kind)| cid == &empty.cid.to_string() && kind == "recursive")
    );
    Ok(())
}

#[tokio::test]
async fn streamed_add_sends_while_writing() -> TestResult {
    let node = MockIpfsNode::start()?;
    let kubo = client(&node)?;
    let data = pattern(700_001);
    let options = AddOptions::new().pin(false);
    let mut upload = kubo.add_stream(&options)?;
    for piece in data.chunks(10_007) {
        upload.write(piece).await?;
    }
    let added = upload.finish().await?;
    assert_eq!(added.cid, compute_cid(&data, &options)?);
    assert!(node.pins().is_empty());
    let request = node
        .requests()
        .into_iter()
        .find(|r| r.path() == "/api/v0/add")
        .ok_or("no add request")?;
    let query = request.query().unwrap_or_default().to_string();
    for expected in [
        "cid-version=0",
        "raw-leaves=false",
        "hash=sha2-256",
        "chunker=size-262144",
        "pin=false",
        "trickle=false",
    ] {
        assert!(query.contains(expected), "{query}");
    }
    assert!(
        request
            .header("content-type")
            .unwrap_or_default()
            .starts_with("multipart/form-data; boundary=")
    );
    Ok(())
}

#[tokio::test]
async fn corrupt_blocks_are_caught() -> TestResult {
    let node = MockIpfsNode::start()?;
    let kubo = client(&node)?;
    let data = pattern(5000);
    let options = AddOptions::new().chunk_size(1024)?;
    let cid = kubo.add(&data, &options).await?.cid;
    node.set_fault(Some(IpfsFault::CorruptBlocks));
    let error = kubo
        .block_get(&cid)
        .await
        .err()
        .ok_or("accepted a corrupt block")?;
    assert!(
        matches!(ipfs_error(&error), Some(IpfsError::CidMismatch { .. })),
        "{error}"
    );
    let error = kubo
        .cat_bytes(&cid)
        .await
        .err()
        .ok_or("accepted a corrupt CAR")?;
    assert!(
        matches!(ipfs_error(&error), Some(IpfsError::CidMismatch { .. })),
        "{error}"
    );
    let error = kubo
        .cat_blocks(&cid)
        .read_to_end()
        .await
        .err()
        .ok_or("accepted corrupt blocks")?;
    assert!(
        matches!(ipfs_error(&error), Some(IpfsError::CidMismatch { .. })),
        "{error}"
    );
    // The node's own cat is not checked: that is what TrustNode means.
    node.set_fault(Some(IpfsFault::WrongCat));
    let trusted = kubo
        .cat(&cid, Verification::TrustNode)
        .await?
        .read_to_end()
        .await?;
    assert_ne!(trusted, data);
    assert_eq!(kubo.cat_bytes(&cid).await?, data);
    Ok(())
}

#[tokio::test]
async fn wrong_cids_from_the_node_are_caught() -> TestResult {
    let node = MockIpfsNode::start()?;
    let kubo = client(&node)?;
    node.set_fault(Some(IpfsFault::WrongCid));
    for result in [
        kubo.add(b"abc", &AddOptions::new()).await.map(|a| a.cid),
        kubo.block_put(b"abc", Multicodec::Raw, HashAlgorithm::Sha256)
            .await,
        kubo.dag_put(b"\xa1\x61a\x01", Multicodec::DagCbor, HashAlgorithm::Sha256)
            .await,
    ] {
        let error = result.err().ok_or("accepted a wrong CID")?;
        assert!(
            matches!(ipfs_error(&error), Some(IpfsError::CidMismatch { .. })),
            "{error}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn car_faults() -> TestResult {
    let node = MockIpfsNode::start()?;
    let kubo = client(&node)?;
    let data = pattern(5000);
    let cid = kubo
        .add(&data, &AddOptions::new().chunk_size(1024)?)
        .await?
        .cid;
    for (fault, expect_ok) in [
        (IpfsFault::CarExtraBlock, false),
        (IpfsFault::CarMissingBlock, false),
        (IpfsFault::CarWrongRoot, false),
        (IpfsFault::CarReversed, true),
    ] {
        node.set_fault(Some(fault.clone()));
        let result = kubo.cat_bytes(&cid).await;
        if expect_ok {
            assert_eq!(result?, data, "{fault:?}: out-of-order blocks are buffered");
        } else {
            let error = result.err().ok_or(format!("{fault:?} accepted"))?;
            assert!(
                matches!(
                    ipfs_error(&error),
                    Some(IpfsError::Malformed { .. } | IpfsError::CidMismatch { .. })
                ),
                "{fault:?}: {error}"
            );
        }
    }
    // Out-of-order data beyond the cache limit.
    node.set_fault(Some(IpfsFault::CarReversed));
    let limited = client(&node)?.limits(ReadLimits::new().car_cache(2048));
    let error = limited
        .cat_bytes(&cid)
        .await
        .err()
        .ok_or("cache limit ignored")?;
    assert!(
        matches!(ipfs_error(&error), Some(IpfsError::LimitExceeded { .. })),
        "{error}"
    );
    // A block re-sent in an archive without duplicates is dropped, but
    // endless repeats hit the limit.
    node.set_fault(Some(IpfsFault::CarRepeatedBlock { times: 1 }));
    assert_eq!(kubo.cat_bytes(&cid).await?, data);
    node.set_fault(Some(IpfsFault::CarRepeatedBlock { times: 50 }));
    let error = limited
        .cat_bytes(&cid)
        .await
        .err()
        .ok_or("repeats not bounded")?;
    assert!(
        matches!(ipfs_error(&error), Some(IpfsError::LimitExceeded { .. })),
        "{error}"
    );
    Ok(())
}

#[tokio::test]
async fn lying_dag_structure_is_caught() -> TestResult {
    let node = MockIpfsNode::start()?;
    let kubo = client(&node)?;
    let leaf_a = kubo
        .block_put(b"aaaa", Multicodec::Raw, HashAlgorithm::Sha256)
        .await?;
    let leaf_b = kubo
        .block_put(b"bbbbbb", Multicodec::Raw, HashAlgorithm::Sha256)
        .await?;
    let link = |cid: &Cid, size| PbLink {
        hash: cid.clone(),
        name: Some(String::new()),
        tsize: Some(size),
    };
    let store = |blocksizes: Vec<u64>, filesize: u64| -> Result<Cid, Box<dyn std::error::Error>> {
        let node_bytes = PbNode {
            links: vec![link(&leaf_a, 4), link(&leaf_b, 6)],
            data: Some(UnixFsData::file(None, filesize, blocksizes).encode()),
        }
        .encode();
        let cid = Cid::compute_v1(Multicodec::DagPb, HashAlgorithm::Sha256, &node_bytes)?;
        node.put_raw(&cid, &node_bytes);
        Ok(cid)
    };
    let honest = store(vec![4, 6], 10)?;
    assert_eq!(kubo.cat_bytes(&honest).await?, b"aaaabbbbbb");
    for liar in [
        store(vec![5, 5], 10)?,
        store(vec![4, 6], 11)?,
        store(vec![4], 4)?,
    ] {
        for result in [
            kubo.cat_bytes(&liar).await,
            kubo.cat_blocks(&liar).read_to_end().await,
        ] {
            let error = result.err().ok_or("accepted inconsistent sizes")?;
            assert!(
                matches!(ipfs_error(&error), Some(IpfsError::Malformed { .. })),
                "{error}"
            );
        }
    }
    // A directory is not a file.
    let mut directory = UnixFsData::file(None, 0, Vec::new());
    directory.kind = UnixFsType::Directory;
    directory.filesize = None;
    let dir_bytes = PbNode {
        links: Vec::new(),
        data: Some(directory.encode()),
    }
    .encode();
    let dir = Cid::compute_v1(Multicodec::DagPb, HashAlgorithm::Sha256, &dir_bytes)?;
    node.put_raw(&dir, &dir_bytes);
    let error = kubo
        .cat_blocks(&dir)
        .read_to_end()
        .await
        .err()
        .ok_or("read a directory")?;
    assert!(
        matches!(ipfs_error(&error), Some(IpfsError::NotAFile { .. })),
        "{error}"
    );
    // So is a dag-cbor block.
    let cbor = kubo
        .dag_put(b"\xa1\x61a\x01", Multicodec::DagCbor, HashAlgorithm::Sha256)
        .await?;
    let error = kubo
        .cat_blocks(&cbor)
        .read_to_end()
        .await
        .err()
        .ok_or("read dag-cbor")?;
    assert!(
        matches!(ipfs_error(&error), Some(IpfsError::NotAFile { .. })),
        "{error}"
    );
    Ok(())
}

#[tokio::test]
async fn limits_are_enforced() -> TestResult {
    let node = MockIpfsNode::start()?;
    let kubo = client(&node)?;
    let data = pattern(300_000);
    let cid = kubo
        .add(&data, &AddOptions::new().chunk_size(1024)?)
        .await?
        .cid;
    for (limits, what) in [
        (ReadLimits::new().max_file_size(100_000), "file"),
        (ReadLimits::new().max_depth(0), "depth"),
        (ReadLimits::new().max_blocks(10), "blocks"),
        (ReadLimits::new().max_block_size(512), "block"),
    ] {
        let limited = client(&node)?.limits(limits);
        for result in [
            limited.cat_bytes(&cid).await,
            limited.cat_blocks(&cid).read_to_end().await,
        ] {
            let error = result.err().ok_or(format!("{what} limit ignored"))?;
            assert!(
                matches!(ipfs_error(&error), Some(IpfsError::LimitExceeded { .. })),
                "{what}: {error}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn blocks_dags_and_pins() -> TestResult {
    let node = MockIpfsNode::start()?;
    let kubo = client(&node)?;
    let cid = kubo
        .block_put(b"block data", Multicodec::Raw, HashAlgorithm::Sha256)
        .await?;
    assert_eq!(
        cid,
        Cid::compute_v1(Multicodec::Raw, HashAlgorithm::Sha256, b"block data")?
    );
    assert_eq!(kubo.block_get(&cid).await?, b"block data");
    let stat = kubo.block_stat(&cid).await?;
    assert_eq!(stat.size, 10);
    node.set_fault(Some(IpfsFault::WrongStatSize));
    let error = kubo
        .block_stat(&cid)
        .await
        .err()
        .ok_or("accepted a wrong size")?;
    assert!(
        matches!(ipfs_error(&error), Some(IpfsError::Malformed { .. })),
        "{error}"
    );
    node.set_fault(None);

    // dag-cbor {"a": 1}
    let doc = kubo
        .dag_put(b"\xa1\x61a\x01", Multicodec::DagCbor, HashAlgorithm::Sha256)
        .await?;
    assert_eq!(kubo.dag_get(&doc).await?.data, b"\xa1\x61a\x01");
    assert_eq!(
        kubo.dag_get_json(&doc, Verification::Verify).await?,
        r#"{"a":1}"#
    );
    assert_eq!(
        kubo.dag_get_json(&doc, Verification::TrustNode).await?,
        r#"{"a":1}"#
    );
    // A raw block as dag-json.
    assert!(
        kubo.dag_get_json(&cid, Verification::Verify)
            .await?
            .starts_with(r#"{"/":{"bytes":"#)
    );

    // Identity CIDs are answered locally.
    let identity = parse_cid("bafkqaddimvwgy3zao5xxe3debi")?;
    assert_eq!(kubo.block_get(&identity).await?, b"hello world\n");
    let requests_before = node.requests().len();
    let _ = kubo.block_get(&identity).await?;
    assert_eq!(node.requests().len(), requests_before);

    // Pins.
    let pinned = kubo.pin_add(&cid, true).await?;
    assert_eq!(pinned, vec![cid.clone()]);
    let pins = kubo.pin_ls(None, PinKind::Recursive).await?;
    assert!(
        pins.iter()
            .any(|p| p.cid == cid && p.kind == PinKind::Recursive)
    );
    assert_eq!(kubo.pin_ls(Some(&cid), PinKind::All).await?.len(), 1);
    kubo.pin_rm(&cid, true).await?;
    let error = kubo
        .pin_ls(Some(&cid), PinKind::All)
        .await
        .err()
        .ok_or("still pinned")?;
    assert!(
        matches!(ipfs_error(&error), Some(IpfsError::Api { status: 500, .. })),
        "{error}"
    );

    // Node information.
    assert_eq!(kubo.version().await?.version, "0.0.0-mock");
    assert_eq!(kubo.id().await?.id, "12D3KooWMock");
    Ok(())
}

#[tokio::test]
async fn api_errors_and_authentication() -> TestResult {
    let node = MockIpfsNode::start()?;
    let kubo = client(&node)?;
    let missing = Cid::compute_v1(Multicodec::Raw, HashAlgorithm::Sha256, b"absent")?;
    let error = kubo
        .block_get(&missing)
        .await
        .err()
        .ok_or("found a missing block")?;
    match ipfs_error(&error) {
        Some(IpfsError::Api {
            status,
            message,
            code,
            ..
        }) => {
            assert_eq!(*status, 500);
            assert!(message.contains("not found"), "{message}");
            assert_eq!(*code, Some(0));
        }
        other => return Err(format!("unexpected {other:?}").into()),
    }
    node.set_fault(Some(IpfsFault::ErrorReply {
        status: 503,
        message: "node is shutting down".to_string(),
    }));
    let error = kubo.version().await.err().ok_or("no error")?;
    assert!(
        matches!(ipfs_error(&error), Some(IpfsError::Api { status: 503, .. })),
        "{error}"
    );
    node.set_fault(None);

    node.require_authorization("Bearer s3cret-token");
    let error = kubo.version().await.err().ok_or("no auth needed")?;
    assert!(
        matches!(ipfs_error(&error), Some(IpfsError::Api { status: 401, .. })),
        "{error}"
    );
    let authed = client(&node)?.auth(IpfsAuth::bearer("s3cret-token")?);
    assert_eq!(authed.version().await?.version, "0.0.0-mock");
    assert!(!format!("{authed:?}").contains("s3cret"));
    let added = authed.add(b"with auth", &AddOptions::new()).await?;
    assert_eq!(authed.cat_bytes(&added.cid).await?, b"with auth");
    let basic = IpfsAuth::basic("user", "pw")?;
    assert!(!format!("{basic:?}").contains("pw"));
    assert!(IpfsAuth::basic("us:er", "pw").is_err());
    assert!(IpfsAuth::header("bad header", "x").is_err());
    Ok(())
}

#[test]
fn base_urls_are_checked() -> TestResult {
    let options = legalis_net::HttpClientOptions::new();
    for bad in [
        "ftp://host",
        "http://user:pw@host",
        "http://host/?x=1",
        "http://",
        "host:5001",
    ] {
        assert!(KuboClient::new(&options, bad).is_err(), "{bad}");
    }
    assert!(KuboClient::new(&options, "http://127.0.0.1:5001/").is_ok());
    Ok(())
}

/// Regression: `ReadLimits::total_timeout(Duration::MAX)` (no deadline)
/// made every read compute `Instant::now() + Duration::MAX`, which panics.
/// A deadline beyond what `Instant` can hold now means "no deadline".
#[tokio::test]
async fn regression_unbounded_total_timeout_does_not_overflow_the_deadline() -> TestResult {
    let node = MockIpfsNode::start()?;
    let limits = ReadLimits::new().total_timeout(std::time::Duration::MAX);
    let kubo = client(&node)?.limits(limits.clone());
    let data = pattern(3000);
    let added = kubo.add(&data, &AddOptions::new()).await?;
    for verification in [Verification::Verify, Verification::TrustNode] {
        let reader = kubo.cat(&added.cid, verification).await?;
        assert_eq!(reader.read_to_end().await?, data);
    }
    assert_eq!(kubo.cat_blocks(&added.cid).read_to_end().await?, data);
    let identity = parse_cid("bafkqaddimvwgy3zao5xxe3debi")?;
    let reader = kubo.cat(&identity, Verification::Verify).await?;
    assert_eq!(reader.read_to_end().await?, b"hello world\n");
    let gateway =
        legalis_net::ipfs::GatewayClient::new(&node.client_options(), &node.gateway_url())?
            .limits(limits);
    assert_eq!(gateway.cat_bytes(&added.cid).await?, data);
    assert_eq!(gateway.cat_blocks(&added.cid).read_to_end().await?, data);
    for verification in [Verification::Verify, Verification::TrustNode] {
        let reader = gateway.cat(&added.cid, verification).await?;
        assert_eq!(reader.read_to_end().await?, data);
    }
    Ok(())
}
