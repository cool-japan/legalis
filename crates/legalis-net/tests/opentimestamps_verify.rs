//! Verification of the OpenTimestamps example proofs against the real
//! Bitcoin block headers (frozen in tests/data/opentimestamps, cross-checked
//! between two explorers), served by the Esplora and Bitcoin Core mocks;
//! and the verifier's refusal of lying or disagreeing header sources.

#![cfg(feature = "opentimestamps")]

use std::path::PathBuf;

use legalis_net::NetError;
use legalis_net::http::HttpClient;
use legalis_net::jsonrpc::JsonRpcClient;
use legalis_net::opentimestamps::{
    Attestation, AttestationOutcome, BitcoinNetwork, BlockHeader, DetachedTimestamp, HeaderSource,
    OtsError, Timestamp, VerificationStatus, Verifier, WorkFloor,
};
use legalis_net::test_util::opentimestamps::{
    MockBitcoind, MockEsplora, mainnet_header, mainnet_header_heights, mine_regtest_header,
};

fn data(name: &str) -> Vec<u8> {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "tests",
        "data",
        "opentimestamps",
        name,
    ]
    .iter()
    .collect();
    std::fs::read(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

fn header(height: u32) -> BlockHeader {
    mainnet_header(height).unwrap_or_else(|| panic!("no frozen header for {height}"))
}

fn esplora_with_all() -> Result<(MockEsplora, HeaderSource), NetError> {
    let esplora = MockEsplora::start()?;
    for height in mainnet_header_heights() {
        esplora.add_header(height, header(height));
    }
    let http = HttpClient::new(&esplora.client_options())?;
    let source = HeaderSource::esplora(http, &esplora.base_url())?;
    Ok((esplora, source))
}

fn bitcoind_with_all() -> Result<(MockBitcoind, HeaderSource), NetError> {
    let node = MockBitcoind::start(Some(("user", "secret")))?;
    for height in mainnet_header_heights() {
        node.add_header(height, header(height));
    }
    let rpc = JsonRpcClient::new(HttpClient::new(&node.client_options())?, &node.url())?
        .header("authorization", "Basic dXNlcjpzZWNyZXQ=")?;
    Ok((node, HeaderSource::bitcoin_core(rpc, "mock")))
}

#[test]
fn frozen_headers_hash_to_their_recorded_block_hashes() -> Result<(), NetError> {
    let text = String::from_utf8(data("mainnet_headers.txt")).unwrap_or_default();
    let mut count = 0;
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        let header = BlockHeader::from_hex(parts[2])?;
        assert_eq!(header.block_hash().to_string(), parts[1]);
        let height: u32 = parts[0].parse().unwrap_or_default();
        header.check_proof_of_work(BitcoinNetwork::Mainnet, height, WorkFloor::Checkpoints)?;
        count += 1;
    }
    assert_eq!(count, 6);
    Ok(())
}

#[tokio::test]
async fn hello_world_is_confirmed_in_block_358391() -> Result<(), NetError> {
    let (_esplora, source) = esplora_with_all()?;
    let verifier = Verifier::new().source(source);
    let proof = DetachedTimestamp::parse(&data("hello-world.txt.ots"))?;
    proof.check_document(&data("hello-world.txt"))?;
    let verification = verifier.verify(&proof).await?;
    let Some(confirmation) = verification.confirmation() else {
        panic!("not confirmed: {verification:?}");
    };
    assert_eq!(confirmation.height, 358_391);
    assert_eq!(confirmation.block_time_unix, 1_432_827_678);
    assert_eq!(
        confirmation.block_hash.to_string(),
        "000000000000000003e892881a8cdcdc117c06d444057c98b6f04a9ee75a2319"
    );
    assert_eq!(confirmation.sources.len(), 1);
    Ok(())
}

#[tokio::test]
async fn every_bitcoin_example_verifies_through_two_agreeing_sources() -> Result<(), NetError> {
    let (_esplora, esplora) = esplora_with_all()?;
    let (_node, bitcoind) = bitcoind_with_all()?;
    let verifier = Verifier::new().source(esplora).source(bitcoind);
    for (name, height, time) in [
        ("hello-world.txt.ots", 358_391, 1_432_827_678),
        ("bitcoin.pdf.ots", 465_751, 1_494_420_461),
        ("different-blockchains.txt.ots", 455_605, 1_488_561_937),
        ("empty.ots", 129_405, 1_307_549_734),
        ("gdp2q25-2nd.pdf.ots", 912_095, 1_756_386_670),
        ("sha1/a-or-b.ots", 466_906, 1_495_071_945),
    ] {
        let proof = DetachedTimestamp::parse(&data(name))?;
        let verification = verifier.verify(&proof).await?;
        let Some(confirmation) = verification.confirmation() else {
            panic!("{name} not confirmed: {verification:?}");
        };
        assert_eq!(
            (confirmation.height, confirmation.block_time_unix),
            (height, time),
            "{name}"
        );
        assert_eq!(confirmation.sources.len(), 2, "{name}");
    }
    Ok(())
}

#[tokio::test]
async fn bad_stamp_is_invalid() -> Result<(), NetError> {
    let (_esplora, source) = esplora_with_all()?;
    let verification = Verifier::new()
        .source(source)
        .verify(&DetachedTimestamp::parse(&data("bad-stamp.txt.ots"))?)
        .await?;
    assert!(
        matches!(verification.status(), VerificationStatus::Invalid { .. }),
        "{verification:?}"
    );
    Ok(())
}

#[tokio::test]
async fn pending_and_unverifiable_proofs_need_no_source() -> Result<(), NetError> {
    let verifier = Verifier::new();
    let pending = verifier
        .verify(&DetachedTimestamp::parse(&data("incomplete.txt.ots"))?)
        .await?;
    assert_eq!(pending.status(), &VerificationStatus::Pending);
    assert!(matches!(
        pending.outcomes(),
        [AttestationOutcome::Pending { .. }]
    ));
    let unknown = verifier
        .verify(&DetachedTimestamp::parse(&data("unknown-notary.txt.ots"))?)
        .await?;
    assert_eq!(unknown.status(), &VerificationStatus::Unverifiable);
    // A Bitcoin attestation without any source configured.
    let missing = verifier
        .verify(&DetachedTimestamp::parse(&data("hello-world.txt.ots"))?)
        .await;
    assert!(
        matches!(missing, Err(ref e) if e.is_not_configured()),
        "{missing:?}"
    );
    Ok(())
}

#[tokio::test]
async fn disagreeing_sources_are_an_error() -> Result<(), NetError> {
    let (_esplora, good) = esplora_with_all()?;
    // A second source that serves a different (real, valid) header at
    // height 358391.
    let other = MockEsplora::start()?;
    other.add_header(358_391, header(465_751));
    let http = HttpClient::new(&other.client_options())?;
    let other_source = HeaderSource::esplora(http, &other.base_url())?;
    let result = Verifier::new()
        .source(good)
        .source(other_source)
        .verify(&DetachedTimestamp::parse(&data("hello-world.txt.ots"))?)
        .await;
    assert!(
        matches!(
            result.as_ref().err().and_then(NetError::as_opentimestamps),
            Some(OtsError::SourcesDisagree {
                height: 358_391,
                ..
            })
        ),
        "{result:?}"
    );
    Ok(())
}

async fn verify_hello_with(esplora: &MockEsplora) -> Result<VerificationStatus, NetError> {
    let http = HttpClient::new(&esplora.client_options())?;
    Ok(Verifier::new()
        .source(HeaderSource::esplora(http, &esplora.base_url())?)
        .verify(&DetachedTimestamp::parse(&data("hello-world.txt.ots"))?)
        .await?
        .status()
        .clone())
}

fn header_source_error(result: &Result<VerificationStatus, NetError>, reason: &str) -> bool {
    matches!(
        result.as_ref().err().and_then(NetError::as_opentimestamps),
        Some(error @ OtsError::HeaderSource { .. }) if error.to_string().contains(reason)
    )
}

#[tokio::test]
async fn lying_sources_are_caught() -> Result<(), NetError> {
    let real = header(358_391);
    let hello = DetachedTimestamp::parse(&data("hello-world.txt.ots"))?;
    let root: Vec<u8> = hello
        .timestamp()
        .all_attestations()
        .iter()
        .find(|(_, a)| matches!(a, Attestation::Bitcoin { .. }))
        .map(|(m, _)| m.to_vec())
        .unwrap_or_default();
    let mut root32 = [0u8; 32];
    root32.copy_from_slice(&root);

    // 1. The header does not hash to the block hash the source names.
    let esplora = MockEsplora::start()?;
    esplora.add_raw(
        358_391,
        &header(465_751).block_hash().to_string(),
        &hex::encode(real.as_bytes()),
    );
    let result = verify_hello_with(&esplora).await;
    assert!(header_source_error(&result, "hashes to"), "{result:?}");

    // 2. A forged header committing to the proof's root with almost no
    //    work (regtest bits, far above the mainnet limit).
    let forged = mine_regtest_header(root32, real.time_unix())?;
    let esplora = MockEsplora::start()?;
    esplora.add_header(358_391, forged);
    let result = verify_hello_with(&esplora).await;
    assert!(
        header_source_error(&result, "above the mainnet limit"),
        "{result:?}"
    );

    // 3. A real header of an older, easier era presented at a height whose
    //    checkpoint floor it does not meet.
    let esplora = MockEsplora::start()?;
    esplora.add_header(358_391, header(129_405));
    let result = verify_hello_with(&esplora).await;
    assert!(header_source_error(&result, "work floor"), "{result:?}");

    // 4. Garbage instead of a header.
    let esplora = MockEsplora::start()?;
    esplora.add_raw(358_391, &real.block_hash().to_string(), "zz");
    let result = verify_hello_with(&esplora).await;
    assert!(header_source_error(&result, "header"), "{result:?}");
    Ok(())
}

#[tokio::test]
async fn confirmations_are_counted_when_required() -> Result<(), NetError> {
    let (esplora, source) = esplora_with_all()?;
    let proof = DetachedTimestamp::parse(&data("hello-world.txt.ots"))?;
    esplora.set_tip(358_391 + 2);
    let three = Verifier::new().source(source.clone()).min_confirmations(3);
    let verification = three.verify(&proof).await?;
    assert_eq!(
        verification.confirmation().and_then(|c| c.confirmations),
        Some(3)
    );
    let six = Verifier::new().source(source).min_confirmations(6);
    let verification = six.verify(&proof).await?;
    assert_eq!(verification.status(), &VerificationStatus::Pending);
    assert!(matches!(
        verification.outcomes(),
        [AttestationOutcome::TooFewConfirmations { required: 6, .. }]
    ));
    Ok(())
}

#[tokio::test]
async fn an_attestation_on_a_short_message_is_invalid() -> Result<(), NetError> {
    let mut timestamp = Timestamp::new(vec![1u8; 20])?;
    timestamp.add_attestation(Attestation::Bitcoin { height: 358_391 });
    let (_esplora, source) = esplora_with_all()?;
    let verification = Verifier::new()
        .source(source)
        .verify_timestamp(&timestamp)
        .await?;
    assert!(matches!(
        verification.status(),
        VerificationStatus::Invalid { .. }
    ));
    Ok(())
}

#[tokio::test]
async fn bitcoind_requires_its_credentials() -> Result<(), NetError> {
    let node = MockBitcoind::start(Some(("user", "secret")))?;
    node.add_header(358_391, header(358_391));
    let rpc = JsonRpcClient::new(HttpClient::new(&node.client_options())?, &node.url())?;
    let result = Verifier::new()
        .source(HeaderSource::bitcoin_core(rpc, "mock"))
        .verify(&DetachedTimestamp::parse(&data("hello-world.txt.ots"))?)
        .await;
    assert_eq!(
        result.as_ref().err().and_then(NetError::status),
        Some(401),
        "{result:?}"
    );
    Ok(())
}

/// The document-binding entry points: a confirmed proof is not an anchor
/// for any other document.
#[tokio::test]
async fn verify_document_binds_the_proof_to_the_record() -> Result<(), NetError> {
    let (esplora, source) = esplora_with_all()?;
    let verifier = Verifier::new().source(source);
    let proof = DetachedTimestamp::parse(&data("hello-world.txt.ots"))?;
    let document = data("hello-world.txt");
    let confirmed = verifier.verify_document(&proof, &document).await?;
    assert!(confirmed.is_confirmed(), "{confirmed:?}");
    let digest = proof.file_hash().digest(&document);
    assert!(
        verifier
            .verify_digest(&proof, &digest)
            .await?
            .is_confirmed()
    );

    let requests_before = esplora.requests().len();
    for result in [
        verifier.verify_document(&proof, b"not the document").await,
        verifier.verify_digest(&proof, &[0u8; 32]).await,
        verifier.verify_digest(&proof, &digest[..31]).await,
    ] {
        assert!(
            matches!(
                result.as_ref().err().and_then(NetError::as_opentimestamps),
                Some(OtsError::DigestMismatch)
            ),
            "{result:?}"
        );
    }
    assert_eq!(
        esplora.requests().len(),
        requests_before,
        "a wrong document is refused before any header is fetched"
    );
    Ok(())
}

/// A timestamp whose `count` branches all end in a Bitcoin attestation;
/// `height(i)` names the block of branch `i`.
fn many_bitcoin_attestations(count: u8, height: impl Fn(u8) -> u32) -> Result<Timestamp, NetError> {
    use legalis_net::opentimestamps::Op;
    let mut timestamp = Timestamp::new(vec![7; 32])?;
    for i in 0..count {
        timestamp
            .add_op(Op::append(vec![i])?)?
            .add_op(Op::Sha256)?
            .add_attestation(Attestation::Bitcoin { height: height(i) });
    }
    Ok(timestamp)
}

/// One verification asks the header sources once per distinct height,
/// however many attestations name it, and refuses a proof naming more
/// heights than [`MAX_VERIFIED_HEIGHTS`] before sending any request.
#[tokio::test]
async fn header_lookups_are_cached_and_capped_per_verification() -> Result<(), NetError> {
    use legalis_net::opentimestamps::MAX_VERIFIED_HEIGHTS;
    let (esplora, source) = esplora_with_all()?;
    let verifier = Verifier::new().source(source);

    let one = many_bitcoin_attestations(1, |_| 358_391)?;
    verifier.verify_timestamp(&one).await?;
    let per_lookup = esplora.requests().len();
    assert!(per_lookup > 0);

    let repeated = many_bitcoin_attestations(40, |_| 358_391)?;
    let verification = verifier.verify_timestamp(&repeated).await?;
    assert_eq!(verification.outcomes().len(), 40);
    assert_eq!(
        esplora.requests().len(),
        2 * per_lookup,
        "40 attestations of one height cost one lookup"
    );

    let limit = u8::try_from(MAX_VERIFIED_HEIGHTS).unwrap_or(u8::MAX);
    let spread = many_bitcoin_attestations(limit + 1, |i| 358_391 + u32::from(i))?;
    let before = esplora.requests().len();
    let Err(error) = verifier.verify_timestamp(&spread).await else {
        panic!("verified a proof naming too many blocks");
    };
    assert!(
        matches!(
            error.as_opentimestamps(),
            Some(OtsError::LimitExceeded { .. })
        ),
        "{error:?}"
    );
    assert_eq!(esplora.requests().len(), before, "no request was sent");
    Ok(())
}

/// Regression: a header source that reports the largest possible tip
/// height (`u64::MAX`) for an attestation in the genesis block made the
/// confirmation count `tip - 0 + 1` overflow (a panic with overflow checks,
/// zero confirmations without). It is now saturated.
#[tokio::test]
async fn regression_tip_height_u64_max_does_not_overflow_confirmations() -> Result<(), NetError> {
    let genesis = BlockHeader::from_hex(concat!(
        "0100000000000000000000000000000000000000000000000000000000000000",
        "000000003ba3edfd7a7b12b27ac72c3e67768f617fc81bc3888a51323a9fb8aa",
        "4b1e5e4a29ab5f49ffff001d1dac2b7c",
    ))?;
    let mut timestamp = Timestamp::new(genesis.merkle_root().to_vec())?;
    timestamp.add_attestation(Attestation::Bitcoin { height: 0 });
    for (tip, expected) in [(u64::MAX, u64::MAX), (u64::MAX - 1, u64::MAX), (9, 10)] {
        let esplora = MockEsplora::start()?;
        esplora.add_header(0, genesis.clone());
        esplora.set_tip(tip);
        let http = HttpClient::new(&esplora.client_options())?;
        let verification = Verifier::new()
            .source(HeaderSource::esplora(http, &esplora.base_url())?)
            .min_confirmations(6)
            .verify_timestamp(&timestamp)
            .await?;
        assert_eq!(
            verification.confirmation().and_then(|c| c.confirmations),
            Some(expected),
            "tip {tip}: {:?}",
            verification.outcomes()
        );
    }
    Ok(())
}
