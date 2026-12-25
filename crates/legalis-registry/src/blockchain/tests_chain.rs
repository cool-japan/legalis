//! Tests of Ethereum anchoring (against legalis-net's `MockEthereumNode`) and
//! of NFT transfer verification (against a scripted JSON-RPC node).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::*;
use crate::ServiceError;
use legalis_core::clock::FixedClock;
use legalis_crypto::secp256k1::Secp256k1SigningKey;
use legalis_net::http::HttpClient;
use legalis_net::test_util::MockHttpServer;
use legalis_net::test_util::MockResponse;
use legalis_net::test_util::ethereum::{EthFault, MockEthereumNode};
use serde_json::{Value, json};

const SEPOLIA: u64 = 11_155_111;

fn connection_for(node: &MockEthereumNode) -> EthereumConnection {
    let http = HttpClient::new(&node.client_options()).unwrap_or_else(|e| panic!("{e}"));
    EthereumConnection::new(http, &node.url()).unwrap_or_else(|e| panic!("{e}"))
}

fn key() -> Secp256k1SigningKey {
    Secp256k1SigningKey::from_bytes(&[42u8; 32]).unwrap_or_else(|e| panic!("{e}"))
}

fn digest_text(content: &[u8]) -> String {
    format!("sha256:{}", legalis_crypto::hash::sha256(content).to_hex())
}

#[test]
fn anchors_go_on_chain_and_verify_against_it() {
    let node = MockEthereumNode::start(SEPOLIA).unwrap_or_else(|e| panic!("{e}"));
    node.auto_mine(true);
    let clock =
        Arc::new(FixedClock::from_unix_seconds(1_700_000_000).unwrap_or_else(|| panic!("clock")));
    let mut manager = EthereumAnchorManager::new(EthereumNetwork::Sepolia)
        .with_connection(connection_for(&node))
        .with_clock(clock);
    let hash = digest_text(b"statute S-1 v1");
    let anchor = manager
        .anchor(&key(), "S-1", 1, &hash, None)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(anchor.block_number, 1);
    assert_eq!(anchor.anchored_at.timestamp(), 1_700_000_000);
    assert!(anchor.gas_used > 21_000);
    assert_eq!(node.mined_transactions().len(), 1);
    assert_eq!(
        node.mined_transactions()[0].hash().to_string(),
        anchor.tx_hash.as_str()
    );

    assert!(manager.verify_anchor("S-1", 1, &hash));
    let verified = manager.try_verify_anchor("S-1", 1, &hash);
    assert!(
        verified
            .as_ref()
            .is_ok_and(|v| v.sender() == key().ethereum_address())
    );
    // Another digest is not what was anchored.
    assert!(!manager.verify_anchor("S-1", 1, &digest_text(b"other")));
    // No anchor recorded for this version.
    assert!(!manager.verify_anchor("S-1", 2, &hash));

    // A record that names the transaction but another digest: the chain
    // disagrees.
    let mut forged = anchor.clone();
    forged.version = 2;
    forged.content_hash = digest_text(b"forged");
    manager.add_anchor(forged);
    assert!(matches!(
        manager.try_verify_anchor("S-1", 2, &digest_text(b"forged")),
        Err(ServiceError::Integrity(_))
    ));
    // A record with the wrong block.
    let mut moved = anchor.clone();
    moved.version = 3;
    moved.block_number = 7;
    manager.add_anchor(moved);
    assert!(matches!(
        manager.try_verify_anchor("S-1", 3, &hash),
        Err(ServiceError::Integrity(_))
    ));
    // A transaction the chain does not know.
    let mut unknown = anchor.clone();
    unknown.version = 4;
    unknown.tx_hash = EthTxHash::new(format!("0x{}", "ab".repeat(32)));
    manager.add_anchor(unknown);
    assert!(!manager.verify_anchor("S-1", 4, &hash));

    // More confirmations than the chain has, until it has them.
    let strict = EthereumAnchorManager::new(EthereumNetwork::Sepolia)
        .with_connection(connection_for(&node).min_confirmations(3));
    let mut strict = strict;
    strict.add_anchor(anchor.clone());
    assert!(!strict.verify_anchor("S-1", 1, &hash));
    node.advance_blocks(2);
    assert!(strict.verify_anchor("S-1", 1, &hash));
}

#[test]
fn the_wrong_network_or_no_node_is_refused() {
    let node = MockEthereumNode::start(SEPOLIA).unwrap_or_else(|e| panic!("{e}"));
    node.auto_mine(true);
    let mut mainnet =
        EthereumAnchorManager::new(EthereumNetwork::Mainnet).with_connection(connection_for(&node));
    let hash = digest_text(b"x");
    assert!(matches!(
        mainnet.anchor(&key(), "S", 1, &hash, None),
        Err(ServiceError::Refused(_))
    ));
    assert!(node.mined_transactions().is_empty());

    let mut offline = EthereumAnchorManager::new(EthereumNetwork::Sepolia);
    let err = offline.anchor(&key(), "S", 1, &hash, None).err();
    assert!(
        err.as_ref().is_some_and(ServiceError::is_not_configured),
        "{err:?}"
    );
    offline.add_anchor(EthereumAnchor::new(
        "S",
        1,
        hash.clone(),
        EthereumNetwork::Sepolia,
        EthTxHash::new(format!("0x{}", "11".repeat(32))),
        1,
    ));
    assert!(offline.matches_local_record("S", 1, &hash));
    assert!(!offline.verify_anchor("S", 1, &hash));
    assert!(
        offline
            .try_verify_anchor("S", 1, &hash)
            .is_err_and(|e| e.is_not_configured())
    );
}

#[test]
fn a_reverted_anchor_is_not_recorded() {
    let node = MockEthereumNode::start(SEPOLIA).unwrap_or_else(|e| panic!("{e}"));
    node.auto_mine(true);
    node.set_fault(EthFault::RevertTransactions);
    let mut manager =
        EthereumAnchorManager::new(EthereumNetwork::Sepolia).with_connection(connection_for(&node));
    assert!(matches!(
        manager.anchor(&key(), "S", 1, &digest_text(b"y"), None),
        Err(ServiceError::Integrity(_))
    ));
    assert_eq!(manager.total_anchors(), 0);
    // A digest the calldata format cannot carry.
    node.clear_fault();
    assert!(manager.anchor(&key(), "S", 1, "abcd", None).is_err());
    assert!(manager.anchor(&key(), "S", 1, "not hex", None).is_err());
}

#[test]
fn anchoring_a_registry_entry_uses_its_canonical_digest() {
    use legalis_core::{Effect, EffectType, Statute};
    let node = MockEthereumNode::start(SEPOLIA).unwrap_or_else(|e| panic!("{e}"));
    node.auto_mine(true);
    let mut manager =
        EthereumAnchorManager::new(EthereumNetwork::Sepolia).with_connection(connection_for(&node));
    let entry = crate::StatuteEntry::new(
        Statute::new("JP-1", "Title", Effect::new(EffectType::Grant, "g")),
        "JP",
    );
    let anchor = manager
        .anchor_entry(&key(), &entry)
        .unwrap_or_else(|e| panic!("{e}"));
    let expected = crate::crypto_contexts::statute_content_digest(&entry)
        .map(|d| d.to_string())
        .unwrap_or_default();
    assert_eq!(anchor.content_hash, expected);
    assert!(manager.verify_anchor("JP-1", entry.version, &expected));
}

// ---------------------------------------------------------------------------
// NFT transfers
// ---------------------------------------------------------------------------

const ALICE: &str = "0xaaaa1111aaaa1111aaaa1111aaaa1111aaaa1111";
const BOB: &str = "0x2222222222222222222222222222222222222222";
const MALLORY: &str = "0x9999999999999999999999999999999999999999";
const CONTRACT: &str = "0x3333333333333333333333333333333333333333";
const OTHER_CONTRACT: &str = "0x4444444444444444444444444444444444444444";

fn tx(n: u8) -> String {
    format!("0x{}", format!("{n:02x}").repeat(32))
}

fn address_topic(address: &str) -> String {
    format!("0x{}{}", "0".repeat(24), &address[2..])
}

fn word_hex(value: u64) -> String {
    format!("{value:064x}")
}

fn erc721_log(contract: &str, from: &str, to: &str, token: u64) -> Value {
    json!({
        "address": contract,
        "topics": [
            format!("0x{}", legalis_crypto::encoding::hex_encode(&ERC721_TRANSFER_TOPIC)),
            address_topic(from),
            address_topic(to),
            format!("0x{}", word_hex(token)),
        ],
        "data": "0x",
        "removed": false,
    })
}

fn receipt(hash: &str, block: u64, success: bool, logs: Vec<Value>) -> Value {
    json!({
        "transactionHash": hash,
        "blockHash": tx(0xb1),
        "blockNumber": format!("0x{block:x}"),
        "from": ALICE,
        "gasUsed": "0x5208",
        "status": if success { "0x1" } else { "0x0" },
        "logs": logs,
    })
}

/// A JSON-RPC node with scripted receipts, chain id and head.
struct ScriptedNode {
    server: MockHttpServer,
    receipts: Arc<Mutex<HashMap<String, Value>>>,
}

impl ScriptedNode {
    fn start(chain_id: u64, head: u64) -> Self {
        let server = MockHttpServer::start().unwrap_or_else(|e| panic!("{e}"));
        let receipts: Arc<Mutex<HashMap<String, Value>>> = Arc::default();
        let shared = Arc::clone(&receipts);
        server.on("POST", "/").respond_with(move |request| {
            let call: Value = request.json().unwrap_or_default();
            let result = match call["method"].as_str() {
                Some("eth_chainId") => json!(format!("0x{chain_id:x}")),
                Some("eth_blockNumber") => json!(format!("0x{head:x}")),
                Some("eth_getTransactionReceipt") => {
                    let hash = call["params"][0].as_str().unwrap_or_default().to_string();
                    shared
                        .lock()
                        .map(|r| r.get(&hash).cloned().unwrap_or(Value::Null))
                        .unwrap_or(Value::Null)
                }
                _ => Value::Null,
            };
            MockResponse::json(
                200,
                &json!({"jsonrpc": "2.0", "id": call["id"], "result": result}),
            )
        });
        Self { server, receipts }
    }

    fn add(&self, hash: &str, value: Value) {
        if let Ok(mut receipts) = self.receipts.lock() {
            receipts.insert(hash.to_string(), value);
        }
    }

    fn connection(&self) -> EthereumConnection {
        let http = HttpClient::new(&self.server.client_options()).unwrap_or_else(|e| panic!("{e}"));
        EthereumConnection::new(http, &self.server.url("/")).unwrap_or_else(|e| panic!("{e}"))
    }
}

fn nft(standard: NftStandard, owner: &str) -> StatuteNft {
    StatuteNft::new(
        "S-1",
        Some(1),
        standard,
        NftContractAddress::new(CONTRACT),
        "7",
        WalletAddress::new(owner),
        EthereumNetwork::Mainnet,
        "ipfs://meta",
        EthTxHash::new(tx(0xaa)),
    )
}

fn manager_with(node: &ScriptedNode, standard: NftStandard) -> NftOwnershipManager {
    let mut manager = NftOwnershipManager::new().with_connection(node.connection());
    manager.add_nft(nft(standard, ALICE));
    manager
}

#[test]
fn a_verified_transfer_takes_the_new_owner_from_the_chain() {
    let node = ScriptedNode::start(1, 0x10);
    node.add(
        &tx(1),
        receipt(
            &tx(1),
            0x10,
            true,
            vec![erc721_log(CONTRACT, ALICE, BOB, 7)],
        ),
    );
    let clock =
        Arc::new(FixedClock::from_unix_seconds(1_800_000_000).unwrap_or_else(|| panic!("clock")));
    let mut manager = manager_with(&node, NftStandard::Erc721).with_clock(clock);
    let transfer = manager
        .record_verified_transfer("7", &EthTxHash::new(tx(1)))
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(transfer.to.as_str().eq_ignore_ascii_case(BOB));
    assert_eq!(transfer.transferred_at.timestamp(), 1_800_000_000);
    let owner = manager.get_nft_by_token_id("7").map(|n| n.owner.clone());
    assert!(owner.is_some_and(|o| o.as_str().eq_ignore_ascii_case(BOB)));
    assert!(manager.is_transfer_verified(&EthTxHash::new(tx(1))));
    // The same transaction cannot be recorded twice.
    assert!(matches!(
        manager.record_verified_transfer("7", &EthTxHash::new(tx(1))),
        Err(ServiceError::Integrity(_))
    ));
}

#[test]
fn transfers_the_chain_does_not_show_are_rejected() {
    let node = ScriptedNode::start(1, 0x10);
    let cases = [
        // From someone who is not the owner on record.
        (
            2,
            receipt(
                &tx(2),
                0x10,
                true,
                vec![erc721_log(CONTRACT, MALLORY, BOB, 7)],
            ),
        ),
        // Another token.
        (
            3,
            receipt(
                &tx(3),
                0x10,
                true,
                vec![erc721_log(CONTRACT, ALICE, BOB, 8)],
            ),
        ),
        // Another contract.
        (
            4,
            receipt(
                &tx(4),
                0x10,
                true,
                vec![erc721_log(OTHER_CONTRACT, ALICE, BOB, 7)],
            ),
        ),
        // Reverted.
        (
            5,
            receipt(
                &tx(5),
                0x10,
                false,
                vec![erc721_log(CONTRACT, ALICE, BOB, 7)],
            ),
        ),
        // An ERC-20 shaped Transfer (three topics, amount in data).
        (6, {
            let mut log = erc721_log(CONTRACT, ALICE, BOB, 7);
            if let Some(topics) = log["topics"].as_array_mut() {
                topics.pop();
            }
            log["data"] = json!(format!("0x{}", word_hex(7)));
            receipt(&tx(6), 0x10, true, vec![log])
        }),
        // Reorganised away.
        (7, {
            let mut log = erc721_log(CONTRACT, ALICE, BOB, 7);
            log["removed"] = json!(true);
            receipt(&tx(7), 0x10, true, vec![log])
        }),
        // The same token moved twice in one transaction.
        (
            8,
            receipt(
                &tx(8),
                0x10,
                true,
                vec![
                    erc721_log(CONTRACT, ALICE, BOB, 7),
                    erc721_log(CONTRACT, BOB, ALICE, 7),
                ],
            ),
        ),
        // The node answers with another transaction's receipt.
        (
            9,
            receipt(
                &tx(10),
                0x10,
                true,
                vec![erc721_log(CONTRACT, ALICE, BOB, 7)],
            ),
        ),
    ];
    for (n, value) in cases {
        node.add(&tx(n), value);
    }
    let mut manager = manager_with(&node, NftStandard::Erc721);
    for n in 2..=9u8 {
        let result = manager.record_verified_transfer("7", &EthTxHash::new(tx(n)));
        assert!(
            matches!(result, Err(ServiceError::Integrity(_))),
            "case {n}: {result:?}"
        );
    }
    // Unknown transaction.
    assert!(
        manager
            .record_verified_transfer("7", &EthTxHash::new(tx(0x77)))
            .is_err()
    );
    let owner = manager.get_nft_by_token_id("7").map(|n| n.owner.clone());
    assert_eq!(owner.map(|o| o.0), Some(ALICE.to_string()));
    assert_eq!(
        manager
            .get_nft_by_token_id("7")
            .map(StatuteNft::transfer_count),
        Some(0)
    );
}

#[test]
fn confirmations_and_the_network_are_checked() {
    let node = ScriptedNode::start(1, 0x10);
    node.add(
        &tx(1),
        receipt(
            &tx(1),
            0x10,
            true,
            vec![erc721_log(CONTRACT, ALICE, BOB, 7)],
        ),
    );
    let mut strict =
        NftOwnershipManager::new().with_connection(node.connection().min_confirmations(5));
    strict.add_nft(nft(NftStandard::Erc721, ALICE));
    assert!(matches!(
        strict.record_verified_transfer("7", &EthTxHash::new(tx(1))),
        Err(ServiceError::Integrity(_))
    ));

    let sepolia = ScriptedNode::start(SEPOLIA, 0x10);
    sepolia.add(
        &tx(1),
        receipt(
            &tx(1),
            0x10,
            true,
            vec![erc721_log(CONTRACT, ALICE, BOB, 7)],
        ),
    );
    let mut wrong = manager_with(&sepolia, NftStandard::Erc721);
    assert!(matches!(
        wrong.record_verified_transfer("7", &EthTxHash::new(tx(1))),
        Err(ServiceError::Refused(_))
    ));
}

#[test]
fn erc1155_single_transfers_of_one_token_are_accepted() {
    let node = ScriptedNode::start(1, 0x20);
    let single = |hash: &str, value: u64| {
        receipt(
            hash,
            0x10,
            true,
            vec![json!({
                "address": CONTRACT,
                "topics": [
                    format!("0x{}", legalis_crypto::encoding::hex_encode(&ERC1155_TRANSFER_SINGLE_TOPIC)),
                    address_topic(MALLORY),
                    address_topic(ALICE),
                    address_topic(BOB),
                ],
                "data": format!("0x{}{}", word_hex(7), word_hex(value)),
            })],
        )
    };
    node.add(&tx(1), single(&tx(1), 1));
    node.add(&tx(2), single(&tx(2), 2));
    node.add(
        &tx(3),
        receipt(
            &tx(3),
            0x10,
            true,
            vec![json!({
                "address": CONTRACT,
                "topics": [
                    format!("0x{}", legalis_crypto::encoding::hex_encode(&ERC1155_TRANSFER_BATCH_TOPIC)),
                    address_topic(ALICE),
                    address_topic(ALICE),
                    address_topic(BOB),
                ],
                "data": "0x",
            })],
        ),
    );
    let mut manager = manager_with(&node, NftStandard::Erc1155);
    assert!(matches!(
        manager.record_verified_transfer("7", &EthTxHash::new(tx(2))),
        Err(ServiceError::Integrity(_))
    ));
    assert!(
        manager
            .record_verified_transfer("7", &EthTxHash::new(tx(3)))
            .is_err_and(|e| e.is_unsupported())
    );
    // The operator (Mallory) is not the sender; Alice is.
    assert!(
        manager
            .record_verified_transfer("7", &EthTxHash::new(tx(1)))
            .is_ok()
    );
}

#[test]
fn transfer_nft_checks_the_owner_and_with_a_node_the_chain() {
    // Without a node: a non-owner is refused, an owner is not configured,
    // and only the explicit bookkeeping method records anything.
    let mut local = NftOwnershipManager::new();
    local.add_nft(nft(NftStandard::Erc721, ALICE));
    let claim = |from: &str| {
        (
            WalletAddress::new(from),
            WalletAddress::new(BOB),
            EthTxHash::new(tx(1)),
        )
    };
    let (from, to, hash) = claim(MALLORY);
    assert!(matches!(
        local.try_transfer_nft("7", from, to, hash),
        Err(ServiceError::Refused(_))
    ));
    let (from, to, hash) = claim(ALICE);
    assert!(
        local
            .try_transfer_nft("7", from, to, hash)
            .is_err_and(|e| e.is_not_configured())
    );
    let (from, to, hash) = claim(ALICE);
    assert!(!local.transfer_nft("7", from, to, hash));
    assert_eq!(
        local
            .get_nft_by_token_id("7")
            .map(StatuteNft::transfer_count),
        Some(0)
    );
    let (from, to, hash) = claim(MALLORY);
    assert!(matches!(
        local.record_unverified_transfer("7", from, to, hash),
        Err(ServiceError::Refused(_))
    ));
    // Letter case does not matter for the owner check.
    let (from, to, hash) = claim(&ALICE.to_uppercase().replacen("0X", "0x", 1));
    assert!(
        local
            .record_unverified_transfer("7", from, to, hash)
            .is_ok()
    );
    assert!(!local.is_transfer_verified(&EthTxHash::new(tx(1))));
    assert!(!local.transfer_nft(
        "nope",
        WalletAddress::new(BOB),
        WalletAddress::new(ALICE),
        EthTxHash::new(tx(2))
    ));

    // With a node: the claimed recipient must be the chain's.
    let node = ScriptedNode::start(1, 0x10);
    node.add(
        &tx(1),
        receipt(
            &tx(1),
            0x10,
            true,
            vec![erc721_log(CONTRACT, ALICE, BOB, 7)],
        ),
    );
    let mut chained = manager_with(&node, NftStandard::Erc721);
    assert!(!chained.transfer_nft(
        "7",
        WalletAddress::new(ALICE),
        WalletAddress::new(MALLORY),
        EthTxHash::new(tx(1))
    ));
    assert!(chained.transfer_nft(
        "7",
        WalletAddress::new(ALICE),
        WalletAddress::new(BOB),
        EthTxHash::new(tx(1))
    ));
    assert!(chained.is_transfer_verified(&EthTxHash::new(tx(1))));
}

#[test]
fn event_topics_are_the_published_keccak_hashes() {
    // Published values (EIP-721, EIP-1155) and keccak256 of the signatures.
    let cases: [(&str, [u8; 32], &str); 3] = [
        (
            "Transfer(address,address,uint256)",
            ERC721_TRANSFER_TOPIC,
            "ddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef",
        ),
        (
            "TransferSingle(address,address,address,uint256,uint256)",
            ERC1155_TRANSFER_SINGLE_TOPIC,
            "c3d58168c5ae7397731d063d5bbf3d657854427343f4c083240f7aacaa2d0f62",
        ),
        (
            "TransferBatch(address,address,address,uint256[],uint256[])",
            ERC1155_TRANSFER_BATCH_TOPIC,
            "4a39dc06d4c0dbc64b70af90fd698a233a518aa5d07e595d983b8c0526c8f7fb",
        ),
    ];
    for (signature, constant, published) in cases {
        assert_eq!(legalis_crypto::encoding::hex_encode(&constant), published);
        assert_eq!(
            legalis_crypto::hash::keccak256(signature.as_bytes()).into_bytes(),
            constant
        );
    }
}

#[test]
fn token_ids_are_uint256() {
    let word = |text: &str| {
        token_id_word(text)
            .ok()
            .map(|w| legalis_crypto::encoding::hex_encode(&w))
    };
    assert_eq!(word("1"), Some(format!("{}01", "00".repeat(31))));
    assert_eq!(word("256"), Some(format!("{}0100", "00".repeat(30))));
    assert_eq!(word("0x1"), Some(format!("{}01", "00".repeat(31))));
    assert_eq!(
        word("115792089237316195423570985008687907853269984665640564039457584007913129639935"),
        Some("ff".repeat(32))
    );
    for bad in [
        "115792089237316195423570985008687907853269984665640564039457584007913129639936",
        "",
        "0x",
        "-1",
        "+1",
        "1e3",
        "token1",
        "0x1g",
    ] {
        assert!(token_id_word(bad).is_err(), "{bad}");
    }
    assert!(token_id_word(&format!("0x{}", "f".repeat(65))).is_err());
}

proptest::proptest! {
    #[test]
    fn decimal_token_ids_match_u128(value in proptest::prelude::any::<u128>()) {
        let word = token_id_word(&value.to_string());
        let mut expected = [0u8; 32];
        expected[16..].copy_from_slice(&value.to_be_bytes());
        proptest::prop_assert_eq!(word.ok(), Some(expected));
    }
}

#[test]
fn an_address_topic_with_non_zero_padding_is_refused() {
    use legalis_net::ethereum::ReceiptLog;

    let contract = CONTRACT.parse().unwrap_or_else(|_| panic!("address"));
    let token = token_id_word("7").unwrap_or_default();
    let find = |from: [u8; 32], to: [u8; 32]| {
        let log = ReceiptLog::new(
            contract,
            vec![ERC721_TRANSFER_TOPIC, from, to, token],
            vec![],
        );
        super::nft_chain::find_transfer(&[log], NftStandard::Erc721, contract, &token)
    };
    let mut padded = [0u8; 32];
    padded[31] = 1;
    assert!(find(padded, padded).is_ok());
    padded[0] = 1;
    assert!(find(padded, [0; 32]).is_err());
}

#[test]
fn managers_keep_their_auto_traits_and_0_1_6_serde_form() {
    fn check<T: Send + Sync + Unpin + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    check::<EthereumAnchorManager>();
    check::<NftOwnershipManager>();
    check::<ZkProofManager>();
    check::<BitcoinTimestampManager>();
    let old_anchor = r#"{"anchors":{},"default_network":"Sepolia"}"#;
    assert!(serde_json::from_str::<EthereumAnchorManager>(old_anchor).is_ok());
    let old_nft = r#"{"nfts":{},"token_index":{}}"#;
    assert!(serde_json::from_str::<NftOwnershipManager>(old_nft).is_ok());
    // The connection is never serialized.
    let node = ScriptedNode::start(1, 1);
    let manager = NftOwnershipManager::new().with_connection(node.connection());
    let text = serde_json::to_string(&manager).unwrap_or_default();
    assert_eq!(text, r#"{"nfts":{},"token_index":{}}"#);
}

#[test]
fn one_transaction_may_move_two_tokens() {
    let node = ScriptedNode::start(1, 0x10);
    node.add(
        &tx(1),
        receipt(
            &tx(1),
            0x10,
            true,
            vec![
                erc721_log(CONTRACT, ALICE, BOB, 7),
                erc721_log(CONTRACT, ALICE, BOB, 8),
            ],
        ),
    );
    let mut manager = manager_with(&node, NftStandard::Erc721);
    let mut second = nft(NftStandard::Erc721, ALICE);
    second.token_id = "8".into();
    manager.add_nft(second);
    let hash = EthTxHash::new(tx(1));
    for token in ["7", "8"] {
        assert!(
            manager.record_verified_transfer(token, &hash).is_ok(),
            "token {token}"
        );
        assert!(manager.record_verified_transfer(token, &hash).is_err());
    }
}

#[test]
fn tokens_of_two_contracts_are_moved_by_their_full_name() {
    const OTHER: &str = "0x00000000000000000000000000000000000000Bb";
    let node = ScriptedNode::start(1, 0x10);
    node.add(
        &tx(1),
        receipt(
            &tx(1),
            0x10,
            true,
            vec![erc721_log(&OTHER.to_ascii_lowercase(), ALICE, BOB, 7)],
        ),
    );
    let mut manager = manager_with(&node, NftStandard::Erc721);
    let mut other = nft(NftStandard::Erc721, ALICE);
    other.contract_address = NftContractAddress::new(OTHER);
    manager.add_nft(other);
    let hash = EthTxHash::new(tx(1));
    // The id alone names two tokens.
    assert_eq!(manager.tokens_with_id("7").len(), 2);
    assert!(matches!(
        manager.record_verified_transfer("7", &hash),
        Err(ServiceError::InvalidInput(_))
    ));
    let named = |contract: &str, id: &str| {
        NftToken::new(
            EthereumNetwork::Mainnet,
            NftContractAddress::new(contract),
            id,
        )
    };
    // The transaction moved the token of the other contract.
    assert!(
        manager
            .record_verified_token_transfer(&named(CONTRACT, "7"), &hash)
            .is_err()
    );
    let moved = named(&OTHER.to_ascii_lowercase(), "0x07");
    assert!(
        manager
            .try_transfer_token(
                &moved,
                WalletAddress::new(ALICE),
                WalletAddress::new(BOB),
                hash.clone(),
            )
            .is_ok()
    );
    let owner = |manager: &NftOwnershipManager, token: &NftToken| {
        manager
            .get_nft(token)
            .map(|n| n.owner.as_str().to_lowercase())
    };
    assert_eq!(owner(&manager, &moved), Some(BOB.to_lowercase()));
    let stays = named(CONTRACT, "7");
    assert_eq!(owner(&manager, &stays), Some(ALICE.to_lowercase()));
    // Bookkeeping with the same transaction is not taken for verified.
    assert!(
        manager
            .record_unverified_token_transfer(
                &stays,
                WalletAddress::new(ALICE),
                WalletAddress::new(MALLORY),
                hash.clone(),
            )
            .is_ok()
    );
    assert!(manager.is_token_transfer_verified(&moved, &hash));
    assert!(!manager.is_token_transfer_verified(&stays, &hash));
    // The same after storing it.
    let text = serde_json::to_string(&manager).unwrap_or_default();
    let back: NftOwnershipManager = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(owner(&back, &moved), Some(BOB.to_lowercase()));
    assert!(back.is_token_transfer_verified(&moved, &hash));
    assert!(back.get_nft_by_token_id("7").is_none());
}
