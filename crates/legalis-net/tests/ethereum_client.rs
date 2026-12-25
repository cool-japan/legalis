//! EthereumClient against the mock node: typed calls, transaction
//! submission, receipt waiting with an injected clock, anchoring, and the
//! failure modes (auth, timeout, server error, malformed reply, node
//! contradictions).

use std::sync::Arc;
use std::time::Duration;

use legalis_crypto::secp256k1::Secp256k1SigningKey;
use legalis_net::NetError;
use legalis_net::ethereum::{
    AnchorExpectation, BlockTag, CallRequest, EthereumClient, EthereumError, WaitOptions,
};
use legalis_net::http::{HttpClient, RetryPolicy};
use legalis_net::test_util::ManualClock;
use legalis_net::test_util::ethereum::{EthFault, MockEthereumNode};

const CHAIN: u64 = 11155111;

fn key() -> Secp256k1SigningKey {
    Secp256k1SigningKey::from_bytes(&[0x11; 32]).expect("key")
}

fn client(node: &MockEthereumNode, clock: Arc<ManualClock>) -> EthereumClient {
    let http = HttpClient::builder(node.client_options())
        .clock(clock)
        .retry_policy(RetryPolicy::no_retries())
        .attempt_timeout(Duration::from_secs(5))
        .build()
        .expect("http");
    EthereumClient::new(http, &node.url()).expect("client")
}

#[tokio::test]
async fn typed_calls_return_node_state() -> Result<(), NetError> {
    let node = MockEthereumNode::start(CHAIN)?;
    node.advance_blocks(7);
    let eth = client(&node, Arc::new(ManualClock::new()));
    let me = key().ethereum_address();
    assert_eq!(eth.chain_id().await?, CHAIN);
    assert_eq!(eth.block_number().await?, 7);
    assert_eq!(eth.transaction_count(me, BlockTag::Latest).await?, 0);
    assert_eq!(
        eth.estimate_gas(&CallRequest::new().from(me).to(me).data(vec![1, 0]))
            .await?,
        21_000 + 16 + 4
    );
    assert_eq!(eth.max_priority_fee_per_gas().await?, 100_000_000);
    let history = eth.fee_history(1, BlockTag::Latest, &[50.0]).await?;
    assert_eq!(history.next_base_fee(), Some(1_000_000_000));
    assert_eq!(history.reward(), &[vec![100_000_000]]);

    node.on_call(me, &[0xaa], &[0x00, 0x2a]);
    let out = eth
        .call(
            &CallRequest::new().to(me).data(vec![0xaa]),
            BlockTag::Latest,
        )
        .await?;
    assert_eq!(out, vec![0x00, 0x2a]);
    // A revert is a typed JSON-RPC error.
    let revert = eth
        .call(
            &CallRequest::new().to(me).data(vec![0xbb]),
            BlockTag::Latest,
        )
        .await;
    assert!(
        matches!(revert, Err(NetError::Rpc { code: 3, .. })),
        "{revert:?}"
    );
    Ok(())
}

#[tokio::test]
async fn transactions_are_validated_sent_and_awaited() -> Result<(), Box<dyn std::error::Error>> {
    let node = MockEthereumNode::start(CHAIN)?;
    node.mine_every(3);
    let clock = Arc::new(ManualClock::new());
    let eth = client(&node, clock.clone());
    let key = key();
    let tx = eth
        .prepare_transaction(
            key.ethereum_address(),
            Some(key.ethereum_address()),
            5,
            vec![9; 4],
        )
        .await?;
    assert_eq!(tx.chain_id_value(), CHAIN);
    assert_eq!(tx.max_fee_per_gas_value(), 2 * 1_000_000_000 + 100_000_000);
    let signed = tx.sign(&key)?;
    let hash = eth.send_raw_transaction(&signed).await?;
    assert_eq!(hash, signed.hash());

    let receipt = eth
        .wait_for_receipt(hash, &WaitOptions::new().confirmations(3))
        .await?;
    assert!(receipt.is_success());
    assert!(eth.block_number().await? >= receipt.block_number() + 2);
    // The pauses went through the injected clock.
    assert!(!clock.sleeps().is_empty());
    assert_eq!(node.mined_transactions()[0].hash(), hash);

    // The same transaction again is refused by the node.
    let again = eth.send_raw_transaction(&signed).await;
    assert!(
        matches!(again, Err(NetError::Rpc { code: -32000, .. })),
        "{again:?}"
    );
    Ok(())
}

#[tokio::test]
async fn receipts_carry_the_logs_of_the_transaction() -> Result<(), Box<dyn std::error::Error>> {
    let node = MockEthereumNode::start(CHAIN)?;
    let eth = client(&node, Arc::new(ManualClock::new()));
    let key = key();
    let signed = eth
        .prepare_transaction(key.ethereum_address(), None, 0, vec![1])
        .await?
        .sign(&key)?;
    let hash = eth.send_raw_transaction(&signed).await?;
    let log = legalis_net::ethereum::ReceiptLog::new(
        key.ethereum_address(),
        vec![[7; 32]],
        vec![1, 2, 3],
    );
    node.set_receipt_logs(hash, vec![log.clone(), log]);
    node.mine_block();
    let receipt = eth.transaction_receipt(hash).await?.ok_or("mined")?;
    assert_eq!(receipt.logs().len(), 2);
    let second = &receipt.logs()[1];
    assert_eq!(second.address(), key.ethereum_address());
    assert_eq!(second.topics(), &[[7; 32]]);
    assert_eq!(second.data(), &[1, 2, 3]);
    assert_eq!(second.log_index(), Some(1));
    assert!(!second.is_removed());
    Ok(())
}

#[tokio::test]
async fn waiting_times_out_on_the_injected_clock() -> Result<(), Box<dyn std::error::Error>> {
    let node = MockEthereumNode::start(CHAIN)?;
    let clock = Arc::new(ManualClock::new());
    let eth = client(&node, clock.clone());
    let key = key();
    let signed = eth
        .prepare_transaction(key.ethereum_address(), None, 0, vec![1])
        .await?
        .sign(&key)?;
    let hash = eth.send_raw_transaction(&signed).await?;
    let wait = WaitOptions::new()
        .poll_interval(Duration::from_secs(10))
        .timeout(Duration::from_secs(60));
    let result = eth.wait_for_receipt(hash, &wait).await;
    assert!(matches!(result, Err(ref e) if e.is_timeout()), "{result:?}");
    assert_eq!(clock.elapsed(), Duration::from_secs(60));
    Ok(())
}

#[tokio::test]
async fn anchors_are_sent_and_verified() -> Result<(), Box<dyn std::error::Error>> {
    let node = MockEthereumNode::start(CHAIN)?;
    node.auto_mine(true);
    let eth = client(&node, Arc::new(ManualClock::new()));
    let key = key();
    let digest = legalis_crypto::hash::sha256(b"statute v1").into_bytes();
    let hash = eth.anchor(&key, &digest, None).await?;
    node.advance_blocks(5);

    let expect = AnchorExpectation::new()
        .sender(key.ethereum_address())
        .recipient(key.ethereum_address())
        .min_confirmations(6);
    let anchor = eth.verify_anchor(hash, &digest, &expect).await?;
    assert_eq!(anchor.confirmations(), 6);
    assert_eq!(anchor.transaction_hash(), hash);

    // Each check is enforced.
    let mismatch = |r: Result<_, NetError>| {
        matches!(
            r.as_ref().err().and_then(NetError::as_ethereum),
            Some(EthereumError::AnchorMismatch { .. })
        )
    };
    let other_digest = [0u8; 32];
    assert!(mismatch(
        eth.verify_anchor(hash, &other_digest, &expect).await
    ));
    let stranger = Secp256k1SigningKey::from_bytes(&[0x22; 32])?.ethereum_address();
    assert!(mismatch(
        eth.verify_anchor(hash, &digest, &AnchorExpectation::new().sender(stranger))
            .await
    ));
    assert!(mismatch(
        eth.verify_anchor(
            hash,
            &digest,
            &AnchorExpectation::new().min_confirmations(7)
        )
        .await
    ));
    let unknown = legalis_net::ethereum::TxHash::from_bytes([3; 32]);
    assert!(mismatch(eth.verify_anchor(unknown, &digest, &expect).await));
    Ok(())
}

#[tokio::test]
async fn reverted_transactions_are_errors() -> Result<(), Box<dyn std::error::Error>> {
    let node = MockEthereumNode::start(CHAIN)?;
    node.auto_mine(true);
    node.set_fault(EthFault::RevertTransactions);
    let eth = client(&node, Arc::new(ManualClock::new()));
    let key = key();
    let hash = eth.anchor(&key, &[1; 32], None).await?;
    let result = eth.wait_for_receipt(hash, &WaitOptions::new()).await;
    assert!(matches!(
        result.as_ref().err().and_then(NetError::as_ethereum),
        Some(EthereumError::TransactionReverted { .. })
    ));
    Ok(())
}

#[tokio::test]
async fn a_wrong_returned_hash_is_detected() -> Result<(), Box<dyn std::error::Error>> {
    let node = MockEthereumNode::start(CHAIN)?;
    let eth = client(&node, Arc::new(ManualClock::new()));
    node.set_fault(EthFault::WrongTransactionHash);
    let result = eth.anchor(&key(), &[1; 32], None).await;
    assert!(matches!(
        result.as_ref().err().and_then(NetError::as_ethereum),
        Some(EthereumError::HashMismatch { .. })
    ));
    Ok(())
}

#[tokio::test]
async fn a_chain_id_mismatch_is_rejected_by_the_node() -> Result<(), Box<dyn std::error::Error>> {
    let node = MockEthereumNode::start(CHAIN)?;
    node.set_fault(EthFault::ReportChainId(1));
    let eth = client(&node, Arc::new(ManualClock::new()));
    let result = eth.anchor(&key(), &[1; 32], None).await;
    assert!(
        matches!(result, Err(NetError::Rpc { code: -32000, .. })),
        "{result:?}"
    );
    assert!(node.pending_transactions().is_empty());
    Ok(())
}

#[tokio::test]
async fn authentication_failure_is_a_status_error_without_the_key() -> Result<(), NetError> {
    let node = MockEthereumNode::start(CHAIN)?;
    node.require_header("x-api-key", "s3cret-api-key");
    let eth = client(&node, Arc::new(ManualClock::new()));
    let denied = eth.chain_id().await;
    assert_eq!(denied.as_ref().err().and_then(NetError::status), Some(401));
    let shown = format!(
        "{denied:?} {}",
        denied
            .as_ref()
            .err()
            .map(ToString::to_string)
            .unwrap_or_default()
    );
    assert!(!shown.contains("s3cret"), "{shown}");

    let eth = eth.header("x-api-key", "s3cret-api-key")?;
    assert_eq!(eth.chain_id().await?, CHAIN);
    assert!(!format!("{eth:?}").contains("s3cret"));
    Ok(())
}

#[tokio::test]
async fn server_errors_timeouts_and_malformed_replies_are_typed() -> Result<(), NetError> {
    let node = MockEthereumNode::start(CHAIN)?;
    let eth = client(&node, Arc::new(ManualClock::new()));

    node.set_fault(EthFault::Status(500));
    let status = eth.block_number().await;
    assert_eq!(status.as_ref().err().and_then(NetError::status), Some(500));

    node.set_fault(EthFault::MalformedReply);
    let malformed = eth.block_number().await;
    assert!(
        matches!(
            malformed,
            Err(NetError::Decode { .. } | NetError::Protocol { .. })
        ),
        "{malformed:?}"
    );

    node.set_fault(EthFault::InvalidEnvelope);
    let envelope = eth.block_number().await;
    assert!(
        matches!(envelope, Err(NetError::Protocol { .. })),
        "{envelope:?}"
    );

    node.set_fault(EthFault::RpcError {
        code: -32005,
        message: "limit exceeded".into(),
    });
    let rpc = eth.block_number().await;
    assert!(
        matches!(rpc, Err(NetError::Rpc { code: -32005, .. })),
        "{rpc:?}"
    );

    node.set_fault(EthFault::Delay(Duration::from_secs(3)));
    let http = HttpClient::builder(node.client_options())
        .retry_policy(RetryPolicy::no_retries())
        .attempt_timeout(Duration::from_millis(200))
        .build()?;
    let slow = EthereumClient::new(http, &node.url())?;
    let timeout = slow.block_number().await;
    assert!(
        matches!(timeout, Err(ref e) if e.is_timeout()),
        "{timeout:?}"
    );
    Ok(())
}
