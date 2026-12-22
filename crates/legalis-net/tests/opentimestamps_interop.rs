//! Interoperability with independent implementations and live services.
//! All tests here are `#[ignore]`d:
//!
//! - the reference implementation (python-opentimestamps from
//!   `pip install opentimestamps-client`): `python3` must be on `PATH` and
//!   able to import `opentimestamps` and `bitcoin`, otherwise the tests
//!   skip (and pass);
//! - live calendars: `LEGALIS_TEST_OTS_CALENDARS` (comma-separated URLs);
//!   only the SHA-256 of a random nonce is submitted, with a generic user
//!   agent;
//! - a live Esplora API: `LEGALIS_TEST_ESPLORA_URL` (for example
//!   `https://blockstream.info/api`).
//!
//! With `LEGALIS_TEST_REQUIRE_INTEROP=1` a missing prerequisite is a
//! failure instead of a skip, so that a green run is evidence that the
//! tests ran.
//!
//! Run with `cargo nextest run -p legalis-net --features
//! test-util,opentimestamps --run-ignored ignored-only -E
//! 'binary(opentimestamps_interop)'`.

#![cfg(feature = "opentimestamps")]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use legalis_net::http::{HttpClient, OsRandom, RandomSource, RetryPolicy};

type TestResult = Result<(), Box<dyn std::error::Error>>;
use legalis_net::opentimestamps::{
    Attestation, BitcoinNetwork, CalendarClient, DetachedTimestamp, FileHashOp, HeaderSource, Op,
    Verifier,
};
use legalis_net::test_util::opentimestamps::{
    HELLO_WORLD_OTS, MockCalendar, MockEsplora, mine_regtest_header,
};
use legalis_net::{HttpClientOptions, NetError};

fn script() -> PathBuf {
    [
        env!("CARGO_MANIFEST_DIR"),
        "tests",
        "data",
        "opentimestamps",
        "reference_interop.py",
    ]
    .iter()
    .collect()
}

/// A missing prerequisite: the test skips (and passes), unless
/// `LEGALIS_TEST_REQUIRE_INTEROP=1`, which makes it a failure, so that a
/// green run of the ignored tests is evidence that they ran.
fn missing(what: &str) -> Result<(), NetError> {
    if std::env::var("LEGALIS_TEST_REQUIRE_INTEROP").is_ok_and(|v| v == "1") {
        return Err(NetError::not_configured(format!(
            "{what} (LEGALIS_TEST_REQUIRE_INTEROP=1 requires it)"
        )));
    }
    eprintln!("skipped: {what}");
    Ok(())
}

fn reference_available() -> bool {
    Command::new("python3")
        .args([
            "-I",
            "-c",
            "import opentimestamps.core.timestamp, bitcoin.core",
        ])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn run_reference(args: &[&str]) -> Result<String, String> {
    let output = Command::new("python3")
        .arg("-I")
        .arg(script())
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if output.status.success() {
        Ok(stdout)
    } else {
        Err(format!(
            "{stdout} {}",
            String::from_utf8_lossy(&output.stderr)
        ))
    }
}

fn temp_dir() -> Result<PathBuf, NetError> {
    let dir = std::env::temp_dir().join(format!(
        "legalis-net-ots-interop-{}-{}",
        std::process::id(),
        unique_suffix()
    ));
    std::fs::create_dir_all(&dir).map_err(|e| NetError::io("creating a temp dir", e))?;
    Ok(dir)
}

fn unique_suffix() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default()
}

fn write(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, NetError> {
    let path = dir.join(name);
    std::fs::write(&path, bytes).map_err(|e| NetError::io("writing a fixture", e))?;
    Ok(path)
}

#[tokio::test]
#[ignore = "needs python3 with opentimestamps-client"]
async fn reference_client_reads_and_verifies_our_proofs() -> TestResult {
    if !reference_available() {
        return Ok(missing(
            "python3 with opentimestamps-client is not on PATH",
        )?);
    }
    let dir = temp_dir()?;
    // A proof made through two mock calendars, a batch Merkle tree and an
    // upgrade, plus a side branch with every operation kind.
    let alice = MockCalendar::start()?;
    let bob = MockCalendar::start()?;
    let http = HttpClient::builder(alice.client_options())
        .retry_policy(RetryPolicy::no_retries())
        .build()?;
    let calendars = CalendarClient::new(http)?.calendars([alice.url(), bob.url()])?;
    let documents: Vec<Vec<u8>> = (0..3u8).map(|i| vec![b'a' + i; 64]).collect();
    let mut proofs: Vec<DetachedTimestamp> = documents
        .iter()
        .map(|d| DetachedTimestamp::for_document(FileHashOp::Sha256, d))
        .collect();
    calendars.stamp_batch(&mut proofs).await?;
    let header = alice
        .mine_block(4242, 1_650_000_000)?
        .ok_or_else(|| NetError::not_configured("nothing mined"))?;
    for (index, (proof, document)) in proofs.iter_mut().zip(&documents).enumerate() {
        calendars.upgrade(proof).await?;
        proof
            .timestamp_mut()
            .add_op(Op::Ripemd160)?
            .add_op(Op::Sha1)?
            .add_op(Op::Keccak256)?
            .add_op(Op::Hexlify)?
            .add_op(Op::Reverse)?
            .add_op(Op::prepend(b"side".to_vec())?)?
            .add_attestation(Attestation::Unknown {
                tag: [9, 8, 7, 6, 5, 4, 3, 2],
                payload: b"kept".to_vec(),
            });
        let path = write(&dir, &format!("ours-{index}.ots"), &proof.to_bytes()?)?;
        let out = run_reference(&[
            "check",
            &path.to_string_lossy(),
            &hex::encode(header.as_bytes()),
            "4242",
        ])?;
        assert_eq!(
            out,
            format!(
                "ok {} 1650000000",
                hex::encode(FileHashOp::Sha256.digest(document))
            )
        );
    }
    // And the project's own example, as re-serialized by us.
    let hello = DetachedTimestamp::parse(HELLO_WORLD_OTS)?;
    let path = write(&dir, "hello.ots", &hello.to_bytes()?)?;
    let header = legalis_net::test_util::opentimestamps::mainnet_header(358_391)
        .ok_or_else(|| NetError::not_configured("frozen header"))?;
    let out = run_reference(&[
        "check",
        &path.to_string_lossy(),
        &hex::encode(header.as_bytes()),
        "358391",
    ])?;
    assert!(out.ends_with(" 1432827678"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
#[ignore = "needs python3 with opentimestamps-client"]
async fn we_read_and_verify_reference_proofs() -> TestResult {
    if !reference_available() {
        return Ok(missing(
            "python3 with opentimestamps-client is not on PATH",
        )?);
    }
    let dir = temp_dir()?;
    let document = b"a document timestamped by the reference implementation\n";
    let doc_path = write(&dir, "doc.txt", document)?;
    let out_path = dir.join("theirs.ots");
    let tip_hex = run_reference(&[
        "make",
        &out_path.to_string_lossy(),
        &doc_path.to_string_lossy(),
    ])?;
    let bytes = std::fs::read(&out_path).map_err(|e| NetError::io("reading", e))?;
    let proof = DetachedTimestamp::parse(&bytes)?;
    assert_eq!(proof.to_bytes()?, bytes, "byte-identical re-serialization");
    proof.check_document(document)?;
    let kinds: Vec<Attestation> = proof
        .timestamp()
        .all_attestations()
        .into_iter()
        .map(|(_, a)| a.clone())
        .collect();
    assert!(kinds.contains(&Attestation::Unknown {
        tag: [1, 2, 3, 4, 5, 6, 7, 8],
        payload: b"payload".to_vec()
    }));
    // A regtest block whose Merkle root is the attested message.
    let mut root = [0u8; 32];
    hex::decode_to_slice(&tip_hex, &mut root)?;
    let header = mine_regtest_header(root, 1_234_567_890)?;
    let esplora = MockEsplora::start()?;
    esplora.add_header(777, header);
    let verification = Verifier::new()
        .network(BitcoinNetwork::Regtest)
        .source(HeaderSource::esplora(
            HttpClient::new(&esplora.client_options())?,
            &esplora.base_url(),
        )?)
        .verify(&proof)
        .await?;
    let Some(confirmation) = verification.confirmation() else {
        panic!("not confirmed: {verification:?}");
    };
    assert_eq!(
        (confirmation.height, confirmation.block_time_unix),
        (777, 1_234_567_890)
    );
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

fn generic_http() -> Result<HttpClient, NetError> {
    HttpClient::builder(
        HttpClientOptions::new()
            .no_proxy()
            .user_agent("ots-interop-test"),
    )
    .attempt_timeout(Duration::from_secs(30))
    .total_timeout(Duration::from_secs(90))
    .build()
}

#[tokio::test]
#[ignore = "needs LEGALIS_TEST_OTS_CALENDARS"]
async fn live_calendars_accept_a_random_digest() -> Result<(), NetError> {
    let Ok(urls) = std::env::var("LEGALIS_TEST_OTS_CALENDARS") else {
        return missing("LEGALIS_TEST_OTS_CALENDARS is not set");
    };
    let urls: Vec<&str> = urls
        .split(',')
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .collect();
    let calendars = CalendarClient::new(generic_http()?)?
        .calendars(&urls)?
        .min_accepted(urls.len());
    // The digest of a random nonce: nothing about this project is sent.
    let mut nonce = [0u8; 32];
    for chunk in nonce.chunks_mut(8) {
        let value = OsRandom
            .next_u64()
            .ok_or_else(|| NetError::not_configured("random"))?;
        chunk.copy_from_slice(&value.to_be_bytes());
    }
    let mut proof = DetachedTimestamp::for_document(FileHashOp::Sha256, &nonce);
    let report = calendars.stamp(&mut proof).await?;
    assert_eq!(report.accepted.len(), urls.len(), "{report:?}");
    let proof = DetachedTimestamp::parse(&proof.to_bytes()?)?;
    assert!(!proof.timestamp().pending_commitments().is_empty());
    let mut proof = proof;
    let upgrade = calendars.upgrade(&mut proof).await?;
    eprintln!("live upgrade right after stamping: {upgrade:?}");
    assert!(!upgrade.has_bitcoin_attestation);
    Ok(())
}

#[tokio::test]
#[ignore = "needs LEGALIS_TEST_ESPLORA_URL"]
async fn live_esplora_confirms_hello_world() -> Result<(), NetError> {
    let Ok(url) = std::env::var("LEGALIS_TEST_ESPLORA_URL") else {
        return missing("LEGALIS_TEST_ESPLORA_URL is not set");
    };
    let verification = Verifier::new()
        .source(HeaderSource::esplora(generic_http()?, &url)?)
        .min_confirmations(6)
        .verify(&DetachedTimestamp::parse(HELLO_WORLD_OTS)?)
        .await?;
    let Some(confirmation) = verification.confirmation() else {
        panic!("not confirmed: {verification:?}");
    };
    assert_eq!(confirmation.height, 358_391);
    assert_eq!(confirmation.block_time_unix, 1_432_827_678);
    assert!(confirmation.confirmations.is_some_and(|c| c > 500_000));
    Ok(())
}
