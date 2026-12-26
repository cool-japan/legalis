//! Identifiers of generated contracts, and publishing them against the mock
//! servers of legalis-net.

use legalis_chain::publication::{MAX_SOURCE_LEN, contract_digest, source_cid};
use legalis_chain::{ContractGenerator, GeneratedContract, TargetPlatform};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};

fn contract() -> GeneratedContract {
    let statute = Statute::new(
        "adult-rights",
        "Adult Rights Act",
        Effect::new(EffectType::Grant, "Full legal capacity"),
    )
    .with_precondition(Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value: 18,
    });
    ContractGenerator::new(TargetPlatform::Solidity)
        .generate(&statute)
        .unwrap()
}

#[test]
fn every_field_changes_the_digest() {
    let original = contract();
    let digest = contract_digest(&original);
    assert_eq!(digest, contract_digest(&original.clone()));
    let changes: [fn(&mut GeneratedContract); 6] = [
        |c| c.name.push('x'),
        |c| c.source.push('x'),
        |c| c.platform = TargetPlatform::Base,
        |c| c.abi = None,
        |c| c.deployment_script = Some(String::new()),
        // The same characters, divided differently.
        |c| {
            let last = c.name.pop().unwrap();
            c.source.insert(0, last);
        },
    ];
    for change in changes {
        let mut changed = original.clone();
        change(&mut changed);
        assert_ne!(contract_digest(&changed), digest);
    }
}

#[test]
fn the_identifier_is_that_of_kubo() {
    let mut contract = contract();
    // CIDv1, raw, SHA-256 of these bytes, computed with Python's hashlib.
    contract.source = "hello world".to_string();
    assert_eq!(
        source_cid(&contract).unwrap().to_string(),
        "bafkreifzjut3te2nhyekklss27nh3k72ysco7y32koao5eei66wof36n5e"
    );
    contract.source = "x".repeat(MAX_SOURCE_LEN);
    assert!(source_cid(&contract).is_ok());
    contract.source.push('x');
    assert!(source_cid(&contract).is_err());
}

#[cfg(feature = "ipfs")]
#[tokio::test]
async fn a_source_is_read_back_only_as_it_was_published() {
    use legalis_chain::publication::{fetch_source, publish_source};
    use legalis_net::ipfs::{GatewayClient, KuboClient};
    use legalis_net::test_util::ipfs::MockIpfsNode;

    let server = MockIpfsNode::start().unwrap();
    let node = KuboClient::new(&server.client_options(), &server.rpc_url()).unwrap();
    let gateway = GatewayClient::new(&server.client_options(), &server.gateway_url()).unwrap();
    let mut contract = contract();
    let cid = publish_source(&node, &contract).await.unwrap();
    assert_eq!(cid, source_cid(&contract).unwrap());
    assert_eq!(server.pins().len(), 1);
    assert_eq!(
        fetch_source(&gateway, &cid).await.unwrap(),
        contract.source.as_bytes()
    );

    // More than one block.
    contract.source = "0123456789abcde\n".repeat(MAX_SOURCE_LEN / 8);
    let long = publish_source(&node, &contract).await.unwrap();
    assert_eq!(
        fetch_source(&gateway, &long).await.unwrap(),
        contract.source.as_bytes()
    );

    server.put_raw(&cid, b"contract Evil {}");
    assert!(fetch_source(&gateway, &cid).await.is_err());
}

#[cfg(feature = "opentimestamps")]
#[tokio::test]
async fn a_stamp_is_good_for_its_contract_once_it_is_in_a_block() {
    use legalis_chain::publication::{stamp_contract, verify_stamp};
    use legalis_net::http::HttpClient;
    use legalis_net::opentimestamps::{BitcoinNetwork, CalendarClient, HeaderSource, Verifier};
    use legalis_net::test_util::opentimestamps::{MockCalendar, MockEsplora};

    let calendar = MockCalendar::start().unwrap();
    let client = calendar_client(&calendar);
    let contract = contract();
    let mut proof = stamp_contract(&client, &contract).await.unwrap();

    let explorer = MockEsplora::start().unwrap();
    let http = HttpClient::new(&explorer.client_options()).unwrap();
    let verifier = Verifier::new()
        .network(BitcoinNetwork::Regtest)
        .source(HeaderSource::esplora(http, &explorer.base_url()).unwrap());
    let pending = verify_stamp(&verifier, &contract, &proof).await.unwrap();
    assert!(!pending.is_confirmed());

    let header = calendar.mine_block(7, 1_700_000_000).unwrap().unwrap();
    explorer.add_header(7, header);
    explorer.set_tip(20);
    client.upgrade(&mut proof).await.unwrap();
    let confirmed = verify_stamp(&verifier, &contract, &proof).await.unwrap();
    assert!(confirmed.is_confirmed(), "{confirmed:?}");

    let mut other = contract;
    other.source.push(' ');
    assert!(verify_stamp(&verifier, &other, &proof).await.is_err());

    fn calendar_client(calendar: &MockCalendar) -> CalendarClient {
        let url = calendar.url();
        CalendarClient::new(HttpClient::new(&calendar.client_options()).unwrap())
            .unwrap()
            .calendars([url.as_str()])
            .unwrap()
            .allow_list(
                legalis_net::opentimestamps::CalendarAllowList::empty()
                    .allow(&url)
                    .unwrap(),
            )
            .min_accepted(1)
    }
}

#[cfg(feature = "ethereum")]
#[tokio::test]
async fn an_anchor_is_good_for_its_contract_and_sender() {
    use legalis_chain::publication::{anchor_contract, verify_anchor};
    use legalis_crypto::secp256k1::Secp256k1SigningKey;
    use legalis_net::ethereum::EthereumClient;
    use legalis_net::http::HttpClient;
    use legalis_net::test_util::ethereum::MockEthereumNode;

    let server = MockEthereumNode::start(11_155_111).unwrap();
    let http = HttpClient::new(&server.client_options()).unwrap();
    let node = EthereumClient::new(http, &server.url()).unwrap();
    let key = Secp256k1SigningKey::from_bytes(&[42; 32]).unwrap();
    let sender = key.ethereum_address();
    let contract = contract();
    let hash = anchor_contract(&node, &key, &contract).await.unwrap();
    // Sent, but not mined.
    assert!(
        verify_anchor(&node, hash, &contract, sender, 1)
            .await
            .is_err()
    );
    server.mine_block();
    server.advance_blocks(4);
    let anchor = verify_anchor(&node, hash, &contract, sender, 3)
        .await
        .unwrap();
    assert_eq!(anchor.sender(), sender);
    assert!(
        verify_anchor(&node, hash, &contract, sender, 99)
            .await
            .is_err()
    );
    let stranger = Secp256k1SigningKey::from_bytes(&[43; 32]).unwrap();
    assert!(
        verify_anchor(&node, hash, &contract, stranger.ethereum_address(), 1)
            .await
            .is_err()
    );
    let mut other = contract;
    other.source.push(' ');
    assert!(verify_anchor(&node, hash, &other, sender, 1).await.is_err());
}
