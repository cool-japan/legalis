use super::*;
use legalis_crypto::hash::sha256;
use legalis_net::http::RetryPolicy;
use legalis_net::test_util::ethereum::{EthFault, MockEthereumNode};
use legalis_net::test_util::{MockHttpServer, MockResponse};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const CHAIN: u64 = 31_337;
const CONTRACT: &str = "0x00000000000000000000000000000000000000AA";
/// The time of block 0; every block is 12 seconds later.
const GENESIS: u64 = 1_700_000_000;

type BlockChange = fn(&mut Value);

/// A block answer that the server turns into the HTTP status 500.
const DOWN: BlockChange = |block| *block = json!("down");

/// The mock node of legalis-net has no blocks to ask for. This server
/// answers `eth_getBlockByHash` and hands every other call to that node,
/// which checks and mines real transactions.
struct Node {
    chain: Arc<MockEthereumNode>,
    server: MockHttpServer,
    /// Changes the answer about a block.
    block: Arc<Mutex<Option<BlockChange>>>,
}

impl Node {
    fn start() -> Self {
        let chain = Arc::new(MockEthereumNode::start(CHAIN).unwrap());
        chain.auto_mine(true);
        let server = MockHttpServer::start().unwrap();
        let block = Arc::new(Mutex::new(None::<BlockChange>));
        let (inner, change) = (Arc::clone(&chain), Arc::clone(&block));
        server.on("POST", "/").respond_with(move |request| {
            let call: Value = request.json().unwrap();
            if call["method"] != "eth_getBlockByHash" {
                return forward(&inner.url(), request.body());
            }
            let asked = call["params"][0].as_str().unwrap();
            // The hashes are those that the receipts of the node have.
            let number = inner.mined_transactions().iter().find_map(|tx| {
                let ask = json!({"jsonrpc": "2.0", "id": 1, "method": "eth_getTransactionReceipt",
                    "params": [tx.hash().to_string()]});
                let (_, reply) = post(&inner.url(), ask.to_string().as_bytes());
                let reply: Value = serde_json::from_slice(&reply).unwrap();
                let receipt = &reply["result"];
                (receipt["blockHash"] == asked)
                    .then(|| quantity(receipt["blockNumber"].as_str().unwrap()).unwrap())
            });
            let mut result = number.map_or(Value::Null, |number| {
                json!({
                    "hash": asked,
                    "number": format!("0x{number:x}"),
                    "timestamp": format!("0x{:x}", GENESIS + 12 * number),
                })
            });
            if let Some(change) = *change.lock().unwrap() {
                change(&mut result);
            }
            MockResponse::json(
                200,
                &json!({"jsonrpc": "2.0", "id": call["id"], "result": result}),
            )
        });
        Self {
            chain,
            server,
            block,
        }
    }

    fn config(&self) -> EthereumLedgerConfig {
        let http = HttpClient::builder(self.server.client_options())
            .retry_policy(RetryPolicy::new().max_attempts(1))
            .build()
            .unwrap();
        EthereumLedgerConfig::new()
            .endpoint(http, self.server.url("/"))
            .chain_id(CHAIN)
            .wait(confirmations(1))
    }

    fn ledger(&self) -> EthereumLedger {
        self.config().key(key(42)).build().unwrap()
    }

    fn contract_ledger(&self) -> EthereumLedger {
        let contract = AnchorContract::new(CONTRACT, network_name(CHAIN));
        self.config()
            .key(key(42))
            .contract(contract)
            .build()
            .unwrap()
    }

    fn sent(&self) -> usize {
        let methods = self.chain.methods();
        let sent = methods.iter().filter(|m| *m == "eth_sendRawTransaction");
        sent.count()
    }
}

fn confirmations(count: u64) -> WaitOptions {
    WaitOptions::new()
        .confirmations(count)
        .poll_interval(Duration::from_millis(1))
        .timeout(Duration::from_millis(5))
}

fn post(url: &str, body: &[u8]) -> (u16, Vec<u8>) {
    let host = url.trim_start_matches("http://").trim_end_matches('/');
    let mut stream = TcpStream::connect(host).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let head = format!(
        "POST / HTTP/1.1\r\nhost: {host}\r\ncontent-type: application/json\r\n\
         content-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(&[head.as_bytes(), body].concat()).unwrap();
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).unwrap();
    let end = reply.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let status = std::str::from_utf8(&reply[9..12]).unwrap().parse().unwrap();
    (status, reply.split_off(end + 4))
}

fn forward(url: &str, body: &[u8]) -> MockResponse {
    let (status, reply) = post(url, body);
    MockResponse::new(status)
        .header("content-type", "application/json")
        .body(reply)
}

fn key(byte: u8) -> Secp256k1SigningKey {
    Secp256k1SigningKey::from_bytes(&[byte; 32]).unwrap()
}

fn time(block: u64) -> DateTime<Utc> {
    DateTime::from_timestamp((GENESIS + 12 * block) as i64, 0).unwrap()
}

fn cid(content: &[u8]) -> Cid {
    Cid::from_bytes(content, "dag-json")
}

#[tokio::test]
async fn a_missing_part_is_not_configured() {
    let node = Node::start();
    let empty = EthereumLedgerConfig::new().build().unwrap_err();
    assert!(empty.is_not_configured(), "{empty}");
    let http = HttpClient::new(&node.server.client_options()).unwrap();
    let no_chain = EthereumLedgerConfig::new()
        .endpoint(http, node.server.url("/"))
        .build()
        .unwrap_err();
    assert!(no_chain.is_not_configured());

    let reader = node.config().build().unwrap();
    let root = sha256(b"a");
    assert!(reader.prepare(&root).await.unwrap_err().is_not_configured());
    let no_contract = reader.contract_confirms(&root).await.unwrap_err();
    assert!(no_contract.is_not_configured());
    assert_eq!(node.sent(), 0);

    for (at, network) in [("0x12", "eip155:31337"), (CONTRACT, "ethereum")] {
        let config = node.config().contract(AnchorContract::new(at, network));
        assert!(config.build().is_err(), "{at} on {network}");
    }
}

#[tokio::test]
async fn an_anchor_is_a_mined_transaction_with_the_time_of_its_block() {
    let node = Node::start();
    node.chain.advance_blocks(4);
    let ledger = node.ledger();
    let anchor = ledger.anchor(&cid(b"a")).await.unwrap();
    let mined = node.chain.mined_transactions();
    assert_eq!(mined.len(), 1);
    assert_eq!(anchor.tx_hash, mined[0].hash().to_string());
    assert_eq!((anchor.block_number, anchor.timestamp), (5, time(5)));
    assert_eq!(anchor.network, "eip155:31337");
    assert_eq!(anchor.contract_address, None);
    let data = mined[0].transaction().data_value();
    assert_eq!(
        parse_anchor_calldata(data).unwrap(),
        sha256(b"a").as_bytes()
    );

    // Whoever checks it needs no key.
    let reader = node.config().build().unwrap();
    reader.verify_anchor(&anchor).await.unwrap();
    let mut shouted = anchor.clone();
    shouted.tx_hash = format!("0x{}", anchor.tx_hash[2..].to_uppercase());
    reader.verify_anchor(&shouted).await.unwrap();

    let changes: [fn(&mut BlockchainAnchor); 7] = [
        |a| a.cid = cid(b"b"),
        |a| a.block_number += 1,
        |a| a.timestamp += chrono::Duration::seconds(1),
        |a| a.tx_hash = format!("0x{}", "11".repeat(32)),
        |a| a.tx_hash = "0xabc123".to_string(),
        |a| a.network = "ethereum".to_string(),
        |a| a.contract_address = Some(CONTRACT.to_string()),
    ];
    for (index, change) in changes.iter().enumerate() {
        let mut forged = anchor.clone();
        change(&mut forged);
        assert!(reader.verify_anchor(&forged).await.is_err(), "{index}");
    }
}

#[tokio::test]
async fn a_contract_is_called_with_the_digest() {
    let node = Node::start();
    let ledger = node.contract_ledger();
    let anchor = ledger.anchor(&cid(b"a")).await.unwrap();
    assert_eq!(anchor.contract_address.as_deref(), Some(CONTRACT));
    let mined = node.chain.mined_transactions();
    let transaction = mined[0].transaction();
    assert_eq!(transaction.to_value(), Some(CONTRACT.parse().unwrap()));
    let expected = [&[0xee, 0xcd, 0xf9, 0x27], &sha256(b"a").as_bytes()[..]].concat();
    assert_eq!(transaction.data_value(), expected);

    let reader = node.config().build().unwrap();
    reader.verify_anchor(&anchor).await.unwrap();
    for contract in [None, Some("0x00000000000000000000000000000000000000ab")] {
        let mut forged = anchor.clone();
        forged.contract_address = contract.map(str::to_string);
        assert!(reader.verify_anchor(&forged).await.is_err());
    }

    let root = sha256(b"a");
    let at: EthereumAddress = CONTRACT.parse().unwrap();
    let ask = AnchorContract::new(CONTRACT, "").verify_calldata(&root);
    // Nothing there, or not a bool.
    assert!(ledger.contract_confirms(&root).await.is_err());
    let mut answer = [0u8; 32];
    for (last, says) in [(0, Some(false)), (1, Some(true)), (2, None)] {
        answer[31] = last;
        node.chain.on_call(at, &ask, &answer);
        assert_eq!(ledger.contract_confirms(&root).await.ok(), says);
    }
    node.chain.on_call(at, &ask, &[]);
    assert!(ledger.contract_confirms(&root).await.is_err());
}

#[tokio::test]
async fn another_call_of_the_contract_records_nothing() {
    let node = Node::start();
    let client = EthereumClient::new(
        HttpClient::new(&node.chain.client_options()).unwrap(),
        &node.chain.url(),
    )
    .unwrap();
    let contract = AnchorContract::new(CONTRACT, network_name(CHAIN));
    let root = sha256(b"a");
    let long = [contract.anchor_calldata(&root), vec![0]].concat();
    let reader = node.config().build().unwrap();
    for data in [
        contract.verify_calldata(&root),
        long,
        vec![0xee],
        Vec::new(),
    ] {
        let to = Some(CONTRACT.parse().unwrap());
        let account = key(42).ethereum_address();
        let transaction = client
            .prepare_transaction(account, to, 0, data)
            .await
            .unwrap();
        let signed = transaction.sign(&key(42)).unwrap();
        let hash = client
            .send_raw_transaction(&signed)
            .await
            .unwrap()
            .to_string();
        assert!(reader.recorded(&hash, Some(CONTRACT)).await.is_err());
        assert!(reader.recorded(&hash, None).await.is_err());
    }
}

#[tokio::test]
async fn digests_are_stamped_together() {
    let node = Node::start();
    for ledger in [node.ledger(), node.contract_ledger()] {
        let before = node.chain.mined_transactions().len();
        let hashes: Vec<_> = (0..5u8).map(|i| sha256(&[i])).collect();
        let proofs = ledger.timestamp(&hashes).await.unwrap();
        assert_eq!(proofs.len(), 5);
        assert_eq!(node.chain.mined_transactions().len(), before + 1);
        for proof in &proofs {
            ledger.verify_timestamp(proof).await.unwrap();
        }
        assert_eq!(proofs[0].block_timestamp, time(proofs[0].block_number));

        let mut forged = proofs[0].clone();
        forged.hash = sha256(b"forged").to_hex();
        assert!(ledger.verify_timestamp(&forged).await.is_err());
        let mut backdated = proofs[0].clone();
        backdated.block_timestamp = time(0);
        assert!(ledger.verify_timestamp(&backdated).await.is_err());
        let mut without = proofs[0].clone();
        without.merkle_proof = None;
        assert!(ledger.verify_timestamp(&without).await.is_err());
    }
    // A stamp made with the contract is none without it.
    let proofs = node.contract_ledger().timestamp(&[sha256(b"a")]).await;
    let ledger = node.ledger();
    assert!(ledger.verify_timestamp(&proofs.unwrap()[0]).await.is_err());
}

#[tokio::test]
async fn a_chain_is_checked_with_its_links() {
    let node = Node::start();
    let ledger = node.ledger();
    let mut chain = ProvenanceChain::new();
    for content in [b"a", b"b", b"c"] {
        let cid = cid(content);
        let prepared = ledger.prepare(&chain.next_link(&cid).unwrap()).await;
        let prepared = prepared.unwrap();
        let recorded = ledger.complete(&prepared).await.unwrap();
        chain
            .add_recorded(cid, &recorded, prepared.contract_address())
            .unwrap();
    }
    ledger.verify_chain(&chain).await.unwrap();

    let mut shorter = chain.clone();
    shorter.anchors.remove(1);
    assert!(ledger.verify_chain(&shorter).await.is_err());
    let mut forged = chain.clone();
    forged.anchors[2].cid = cid(b"forged");
    assert!(ledger.verify_chain(&forged).await.is_err());
    // An anchor of its own is no part of a chain.
    let mut mixed = chain;
    mixed.anchors.push(ledger.anchor(&cid(b"d")).await.unwrap());
    assert!(ledger.verify_chain(&mixed).await.is_err());
    assert!(ledger.verify_chain(&ProvenanceChain::new()).await.is_err());
}

#[tokio::test]
async fn an_unconfirmed_transaction_is_pending_and_sent_once() {
    let node = Node::start();
    node.chain.auto_mine(false);
    let ledger = node
        .config()
        .key(key(42))
        .wait(confirmations(2))
        .build()
        .unwrap();
    let prepared = ledger.prepare(&sha256(b"a")).await.unwrap();
    let id = prepared.transaction_id().unwrap();
    assert_eq!(node.sent(), 0);
    assert!(ledger.recorded(&id, None).await.unwrap_err().is_pending());
    assert!(ledger.complete(&prepared).await.unwrap_err().is_pending());
    node.chain.mine_block();
    // One confirmation of two.
    assert!(ledger.recorded(&id, None).await.unwrap_err().is_pending());
    assert!(ledger.complete(&prepared).await.unwrap_err().is_pending());

    // Another process continues with what was stored.
    let stored = serde_json::to_string(&prepared).unwrap();
    let prepared = serde_json::from_str(&stored).unwrap();
    node.chain.advance_blocks(1);
    let recorded = ledger.complete(&prepared).await.unwrap();
    assert_eq!(
        (recorded.block_number, recorded.block_timestamp),
        (1, time(1))
    );
    assert_eq!(recorded.root, sha256(b"a"));
    assert_eq!(node.sent(), 1);
}

#[tokio::test]
async fn a_lost_answer_is_an_unknown_outcome() {
    let node = Node::start();
    let ledger = node.ledger();
    let prepared = ledger.prepare(&sha256(b"a")).await.unwrap();
    node.chain.set_fault(EthFault::WrongTransactionHash);
    let error = ledger.complete(&prepared).await.unwrap_err();
    assert!(error.is_outcome_unknown(), "{error}");
    node.chain.clear_fault();
    ledger.complete(&prepared).await.unwrap();
    assert_eq!(node.chain.mined_transactions().len(), 1);
    assert_eq!(node.sent(), 1);
}

#[tokio::test]
async fn a_mined_transaction_that_cannot_be_read_is_no_failure() {
    let node = Node::start();
    let ledger = node.ledger();
    let prepared = ledger.prepare(&sha256(b"a")).await.unwrap();
    let id = prepared.transaction_id().unwrap();
    // The node lags behind, or is down, once the transaction is mined.
    let faults: [BlockChange; 3] = [|b| *b = Value::Null, DOWN, |b| b["number"] = json!("0x9")];
    for fault in faults {
        *node.block.lock().unwrap() = Some(fault);
        let error = ledger.complete(&prepared).await.unwrap_err();
        assert!(error.is_outcome_unknown(), "{error}");
        assert!(error.to_string().contains(&id), "{error}");
        assert!(ledger.recorded(&id, None).await.is_err());
    }
    *node.block.lock().unwrap() = None;
    // Down before anything is asked, though it was sent by an earlier call.
    node.chain.set_fault(EthFault::Status(500));
    let error = ledger.complete(&prepared).await.unwrap_err();
    assert!(error.is_outcome_unknown(), "{error}");
    node.chain.clear_fault();
    ledger.complete(&prepared).await.unwrap();
    assert_eq!(node.sent(), 1);
}

#[tokio::test]
async fn what_would_not_count_is_not_sent() {
    let node = Node::start();
    let root = sha256(b"a");
    let plain = node.ledger().prepare(&root).await.unwrap();
    let call = node.contract_ledger().prepare(&root).await.unwrap();

    let sender = key(43).ethereum_address();
    let pinned = node.config().sender(sender).build().unwrap();
    assert!(pinned.complete(&plain).await.is_err());

    let mislabelled = [
        (&plain, Some(CONTRACT)),
        (&call, None),
        (&call, Some("0x00000000000000000000000000000000000000ab")),
        (&call, Some("no address")),
    ];
    for (prepared, contract) in mislabelled {
        let mut stored = prepared.clone();
        stored.contract = contract.map(str::to_string);
        let error = node.ledger().complete(&stored).await.unwrap_err();
        assert!(!error.is_outcome_unknown(), "{error}");
    }
    assert_eq!(node.sent(), 0);
}

#[tokio::test]
async fn a_failed_or_refused_transaction_records_nothing() {
    let node = Node::start();
    let ledger = node.ledger();
    let prepared = ledger.prepare(&sha256(b"a")).await.unwrap();
    // The base fee rose above what the transaction pays.
    node.chain.set_base_fee(u128::from(u64::MAX));
    let error = ledger.complete(&prepared).await.unwrap_err();
    assert!(
        !error.is_pending() && !error.is_outcome_unknown(),
        "{error}"
    );
    assert!(node.chain.mined_transactions().is_empty());

    node.chain.set_base_fee(1);
    node.chain.set_fault(EthFault::RevertTransactions);
    let error = ledger.complete(&prepared).await.unwrap_err();
    assert!(
        !error.is_pending() && !error.is_outcome_unknown(),
        "{error}"
    );
    node.chain.clear_fault();
    let id = prepared.transaction_id().unwrap();
    let error = ledger.recorded(&id, None).await.unwrap_err();
    assert!(!error.is_pending(), "{error}");
}

#[tokio::test]
async fn another_chain_or_account_is_refused() {
    let node = Node::start();
    let ledger = node.ledger();
    let anchor = ledger.anchor(&cid(b"a")).await.unwrap();
    let prepared = ledger.prepare(&sha256(b"b")).await.unwrap();

    let own = node.config().sender(key(42).ethereum_address());
    own.build().unwrap().verify_anchor(&anchor).await.unwrap();
    let other = node.config().sender(key(43).ethereum_address());
    assert!(other.build().unwrap().verify_anchor(&anchor).await.is_err());

    let elsewhere = node.config().chain_id(1).key(key(42)).build().unwrap();
    assert!(elsewhere.prepare(&sha256(b"b")).await.is_err());
    assert!(elsewhere.complete(&prepared).await.is_err());
    node.chain.set_fault(EthFault::ReportChainId(1));
    assert!(ledger.verify_anchor(&anchor).await.is_err());
    assert!(ledger.complete(&prepared).await.is_err());
    // The node claims the right chain, the transaction is for another one.
    assert!(elsewhere.complete(&prepared).await.is_err());
    assert_eq!(node.chain.mined_transactions().len(), 1);
}

#[tokio::test]
async fn a_block_that_does_not_fit_gives_no_time() {
    let node = Node::start();
    let ledger = node.ledger();
    let anchor = ledger.anchor(&cid(b"a")).await.unwrap();
    let changes: [BlockChange; 8] = [
        |b| *b = Value::Null,
        |b| b["hash"] = json!(format!("0x{}", "11".repeat(32))),
        |b| b["number"] = json!("0x2"),
        |b| b["number"] = json!(1),
        |b| b["timestamp"] = Value::Null,
        |b| b["timestamp"] = json!("0x+1"),
        |b| b["timestamp"] = json!("0xffffffffffffffff"),
        |b| b["timestamp"] = json!("0x06553f100"),
    ];
    for (index, change) in changes.into_iter().enumerate() {
        *node.block.lock().unwrap() = Some(change);
        assert!(ledger.verify_anchor(&anchor).await.is_err(), "{index}");
    }
    *node.block.lock().unwrap() = None;
    ledger.verify_anchor(&anchor).await.unwrap();
}

#[test]
fn names_of_networks_are_unique() {
    for id in [1, 137, 5, u64::MAX] {
        assert_eq!(chain_id_of(&network_name(id)), Some(id));
    }
    for name in ["bitcoin", "eip155:", "eip155:01", "eip155:+1", "Ethereum"] {
        assert_eq!(chain_id_of(name), None, "{name}");
    }
}

#[test]
fn nothing_secret_is_shown() {
    let node = Node::start();
    let config = node.config().key(key(42)).header("x-api-key", "s3cret");
    let shown = format!("{:?}", config.build().unwrap());
    assert!(shown.contains("eip155:31337"));
    assert!(!shown.contains("s3cret") && !shown.contains("127.0.0.1"));
    assert!(!shown.contains("2a2a2a"), "{shown}");
}

proptest::proptest! {
    #[test]
    fn no_answer_about_a_block_makes_a_panic(
        at in 0usize..200,
        new in proptest::char::any(),
        time in proptest::prelude::any::<u64>(),
        text in ".{0,40}",
    ) {
        let hash = TxHash::from_bytes([0x5a; 32]);
        let good = json!({"hash": hash.to_string(), "number": "0x10",
            "timestamp": format!("0x{time:x}")});
        let read = time_in_block(&good, hash, 16);
        proptest::prop_assert_eq!(
            read.ok().map(|t| t.timestamp()),
            i64::try_from(time).ok().filter(|t| DateTime::from_timestamp(*t, 0).is_some())
        );
        let changed: String = good.to_string().chars().enumerate()
            .map(|(i, c)| if i == at { new } else { c }).collect();
        for block in [changed, text.clone()] {
            let Ok(block) = serde_json::from_str::<Value>(&block) else { continue };
            if time_in_block(&block, hash, 16).is_ok() {
                proptest::prop_assert_eq!(&block["number"], "0x10");
                proptest::prop_assert!(quantity(block["timestamp"].as_str().unwrap()).is_some());
            }
        }
        for name in ["hash", "number", "timestamp"] {
            let mut other = good.clone();
            other[name] = json!(text);
            let _ = time_in_block(&other, hash, 16);
        }
    }

    #[test]
    fn no_stored_transaction_makes_a_panic(at in 0usize..200, byte in 0u8.., text in ".{0,40}") {
        let transaction = legalis_net::ethereum::Eip1559Transaction::new(CHAIN)
            .to(key(42).ethereum_address())
            .gas_limit(50_000)
            .max_fee_per_gas(2)
            .max_priority_fee_per_gas(1)
            .data(anchor_calldata(&[7; 32]).unwrap());
        let mut raw = transaction.sign(&key(42)).unwrap().raw().to_vec();
        let at = at % raw.len();
        raw[at] ^= byte;
        for raw in [hex_encode(&raw), text] {
            let prepared = PreparedAnchor { raw, contract: None };
            proptest::prop_assert!(prepared.transaction_id().is_ok_and(|id| id.len() == 66)
                || prepared.transaction_id().is_err());
        }
    }
}
