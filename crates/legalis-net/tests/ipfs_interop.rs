//! Interoperability with a real Kubo node (ignored by default).
//!
//! Needs `LEGALIS_TEST_KUBO_RPC_ADDR` (`host:port` of the RPC API) and,
//! for the gateway test, `LEGALIS_TEST_KUBO_GATEWAY_ADDR`. The `ipfs`
//! command line is found on `PATH` (talking to the same node through
//! `--api`), or, when `LEGALIS_TEST_KUBO_CONTAINER` names a container,
//! run with `docker exec`. A test whose prerequisites are missing skips
//! (and passes), unless `LEGALIS_TEST_REQUIRE_INTEROP=1`, which makes a
//! missing prerequisite a failure: set it when the run is meant as
//! evidence. For example:
//!
//! ```text
//! docker run --rm -d --name legalis-2c-kubo -p 127.0.0.1::5001 -p 127.0.0.1::8080 ipfs/kubo:latest daemon --offline
//! LEGALIS_TEST_KUBO_RPC_ADDR=127.0.0.1:<port> LEGALIS_TEST_KUBO_GATEWAY_ADDR=127.0.0.1:<port> \
//! LEGALIS_TEST_KUBO_CONTAINER=legalis-2c-kubo LEGALIS_TEST_REQUIRE_INTEROP=1 cargo nextest run -p legalis-net --features test-util,ipfs \
//!     --test ipfs_interop --run-ignored only
//! ```
#![cfg(feature = "ipfs")]

use std::io::Write as _;
use std::process::{Command, Stdio};

use legalis_crypto::HashAlgorithm;
use legalis_crypto::multiformats::{CidVersion, Multicodec};
use legalis_net::http::{OsRandom, RandomSource};
use legalis_net::ipfs::{
    AddOptions, GatewayClient, KuboClient, PinKind, ReadLimits, Verification, compute_cid,
    parse_cid,
};
use legalis_net::{HttpClientOptions, NetError};

type TestResult = Result<(), Box<dyn std::error::Error>>;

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

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn on_path(tool: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(tool).is_file()))
        .unwrap_or(false)
}

/// The `ipfs` command line for the node under test.
struct Cli {
    program: String,
    prefix: Vec<String>,
}

impl Cli {
    fn find(rpc_addr: &str) -> Option<Self> {
        if on_path("ipfs") {
            let (host, port) = rpc_addr.rsplit_once(':')?;
            return Some(Self {
                program: "ipfs".to_string(),
                prefix: vec!["--api".to_string(), format!("/ip4/{host}/tcp/{port}")],
            });
        }
        let container = env("LEGALIS_TEST_KUBO_CONTAINER")?;
        if !on_path("docker") {
            return None;
        }
        Some(Self {
            program: "docker".to_string(),
            prefix: vec![
                "exec".to_string(),
                "-i".to_string(),
                container,
                "ipfs".to_string(),
            ],
        })
    }

    fn run(&self, args: &[&str], stdin: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut child = Command::new(&self.program)
            .args(&self.prefix)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        if let Some(mut input) = child.stdin.take() {
            input.write_all(stdin)?;
        }
        let output = child.wait_with_output()?;
        if !output.status.success() {
            return Err(
                format!("ipfs {args:?}: {}", String::from_utf8_lossy(&output.stderr)).into(),
            );
        }
        Ok(output.stdout)
    }

    fn text(&self, args: &[&str], stdin: &[u8]) -> Result<String, Box<dyn std::error::Error>> {
        Ok(String::from_utf8(self.run(args, stdin)?)?
            .trim()
            .to_string())
    }
}

fn random_bytes(len: usize) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        out.extend_from_slice(&OsRandom.next_u64().ok_or("no randomness")?.to_le_bytes());
    }
    out.truncate(len);
    Ok(out)
}

fn setup() -> Option<(KuboClient, Cli)> {
    let addr = env("LEGALIS_TEST_KUBO_RPC_ADDR")?;
    let cli = Cli::find(&addr)?;
    let kubo = KuboClient::new(
        &HttpClientOptions::new().no_proxy(),
        &format!("http://{addr}"),
    )
    .ok()?;
    Some((kubo, cli))
}

/// (options here, the same as `ipfs add` flags).
/// Options here and the equivalent `ipfs add` flags.
type OptionSet = (AddOptions, Vec<&'static str>);

fn option_sets() -> Result<Vec<OptionSet>, Box<dyn std::error::Error>> {
    Ok(vec![
        (AddOptions::new(), vec![]),
        (
            AddOptions::new().cid_version(CidVersion::V1),
            vec!["--cid-version=1"],
        ),
        (AddOptions::new().raw_leaves(true), vec!["--raw-leaves"]),
        (
            AddOptions::new()
                .cid_version(CidVersion::V1)
                .raw_leaves(false)
                .chunk_size(65_536)?,
            vec![
                "--cid-version=1",
                "--raw-leaves=false",
                "--chunker=size-65536",
            ],
        ),
        (
            AddOptions::new()
                .cid_version(CidVersion::V1)
                .hash(HashAlgorithm::Sha512)
                .chunk_size(4096)?,
            vec!["--cid-version=1", "--hash=sha2-512", "--chunker=size-4096"],
        ),
        (
            AddOptions::new()
                .cid_version(CidVersion::V1)
                .hash(HashAlgorithm::Blake3),
            vec!["--cid-version=1", "--hash=blake3"],
        ),
    ])
}

#[tokio::test]
#[ignore = "needs a Kubo node (LEGALIS_TEST_KUBO_RPC_ADDR) and its CLI"]
async fn kubo_added_here_read_with_cli() -> TestResult {
    let Some((kubo, cli)) = setup() else {
        return Ok(missing(
            "LEGALIS_TEST_KUBO_RPC_ADDR or the ipfs CLI is missing",
        )?);
    };
    let data = random_bytes(1_300_007)?;
    for (options, flags) in option_sets()? {
        let added = kubo.add(&data, &options).await?;
        let cid = added.cid.to_string();
        assert_eq!(cli.run(&["cat", &cid], b"")?, data, "{flags:?}");
        let mut args = vec!["add", "-Q", "--only-hash"];
        args.extend(flags.iter().copied());
        assert_eq!(cli.text(&args, &data)?, cid, "{flags:?}");
        // Our verified read of what we added.
        assert_eq!(kubo.cat_bytes(&added.cid).await?, data);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "needs a Kubo node (LEGALIS_TEST_KUBO_RPC_ADDR) and its CLI"]
async fn kubo_cli_added_read_and_verified_here() -> TestResult {
    let Some((kubo, cli)) = setup() else {
        return Ok(missing(
            "LEGALIS_TEST_KUBO_RPC_ADDR or the ipfs CLI is missing",
        )?);
    };
    let data = random_bytes(2_000_003)?;
    // Layouts and chunkers this crate cannot reproduce are still read and
    // verified, because reading walks whatever DAG the CID names.
    for flags in [
        vec![],
        vec!["--cid-version=1"],
        vec!["--trickle"],
        vec!["--chunker=rabin"],
        vec!["--chunker=buzhash", "--cid-version=1"],
        vec!["--chunker=size-1000", "--raw-leaves"],
        vec!["--inline", "--inline-limit=32"],
    ] {
        let mut args = vec!["add", "-Q", "--pin=false"];
        args.extend(flags.iter().copied());
        let cid = parse_cid(&cli.text(&args, &data)?)?;
        assert_eq!(
            kubo.cat_bytes(&cid).await?,
            data,
            "{flags:?} via dag/export"
        );
        assert_eq!(
            kubo.cat_blocks(&cid).read_to_end().await?,
            data,
            "{flags:?} via block/get"
        );
        assert_eq!(
            kubo.cat(&cid, Verification::TrustNode)
                .await?
                .read_to_end()
                .await?,
            data
        );
    }
    // Repeated chunks: dag/export sends the shared leaf once; the reader
    // serves the repeats from its cache of verified blocks, and without the
    // cache fetches them again with block/get.
    let repeated = vec![0u8; 2 * 1024 * 1024];
    for flags in [
        vec!["--chunker=size-1024"],
        vec!["--chunker=size-1024", "--raw-leaves"],
    ] {
        let mut args = vec!["add", "-Q", "--pin=false"];
        args.extend(flags.iter().copied());
        let cid = parse_cid(&cli.text(&args, &repeated)?)?;
        assert_eq!(kubo.cat_bytes(&cid).await?, repeated, "{flags:?} cached");
        assert_eq!(
            kubo.cat_blocks(&cid).read_to_end().await?,
            repeated,
            "{flags:?} blocks"
        );
        let uncached = kubo.clone().limits(ReadLimits::new().block_cache(0));
        assert_eq!(
            uncached.cat_bytes(&cid).await?,
            repeated,
            "{flags:?} uncached"
        );
    }
    // A small inlined (identity) file.
    let tiny = b"tiny";
    let cid = parse_cid(&cli.text(&["add", "-Q", "--inline", "--cid-version=1"], tiny)?)?;
    assert!(cid.hash().is_identity());
    assert_eq!(kubo.cat_bytes(&cid).await?, tiny);
    Ok(())
}

#[tokio::test]
#[ignore = "needs a Kubo node (LEGALIS_TEST_KUBO_RPC_ADDR) and its CLI"]
async fn kubo_importer_matches_on_deep_trees() -> TestResult {
    let Some((_, cli)) = setup() else {
        return Ok(missing(
            "LEGALIS_TEST_KUBO_RPC_ADDR or the ipfs CLI is missing",
        )?);
    };
    // 174 * 174 + 3 chunks of 64 bytes: three levels of the balanced layout.
    for (len, chunk) in [
        (174 * 174 * 64 + 3 * 64 - 5, 64),
        (174 * 64, 64),
        (174 * 64 + 1, 64),
        (1, 64),
        (262_144 * 3, 262_144),
    ] {
        let data = random_bytes(len)?;
        for v1 in [false, true] {
            let mut options = AddOptions::new().chunk_size(chunk)?;
            let size_flag = format!("--chunker=size-{chunk}");
            let mut args = vec!["add", "-Q", "--only-hash", size_flag.as_str()];
            if v1 {
                options = options.cid_version(CidVersion::V1);
                args.push("--cid-version=1");
            }
            assert_eq!(
                compute_cid(&data, &options)?.to_string(),
                cli.text(&args, &data)?,
                "len {len} v1 {v1}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "needs a Kubo node (LEGALIS_TEST_KUBO_RPC_ADDR) and its CLI"]
async fn kubo_blocks_dags_pins_and_info() -> TestResult {
    let Some((kubo, cli)) = setup() else {
        return Ok(missing(
            "LEGALIS_TEST_KUBO_RPC_ADDR or the ipfs CLI is missing",
        )?);
    };
    let nonce = random_bytes(32)?;
    let cid = kubo
        .block_put(&nonce, Multicodec::Raw, HashAlgorithm::Sha256)
        .await?;
    assert_eq!(cli.run(&["block", "get", &cid.to_string()], b"")?, nonce);
    assert_eq!(kubo.block_get(&cid).await?, nonce);
    assert_eq!(kubo.block_stat(&cid).await?.size, 32);

    let cli_block = cli.text(&["block", "put", "--cid-codec=raw"], b"from the cli")?;
    assert_eq!(
        kubo.block_get(&parse_cid(&cli_block)?).await?,
        b"from the cli"
    );

    // dag-cbor {"n": <nonce bytes>} put here, read by the CLI.
    let mut doc = vec![0xa1, 0x61, b'n', 0x58, 32];
    doc.extend_from_slice(&nonce);
    let doc_cid = kubo
        .dag_put(&doc, Multicodec::DagCbor, HashAlgorithm::Sha256)
        .await?;
    let cli_json = cli.text(&["dag", "get", &doc_cid.to_string()], b"")?;
    assert_eq!(
        kubo.dag_get_json(&doc_cid, Verification::Verify).await?,
        cli_json
    );
    assert_eq!(
        kubo.dag_get_json(&doc_cid, Verification::TrustNode)
            .await?
            .trim(),
        cli_json
    );

    // A dag-json document put with the CLI, transcoded here like Kubo does.
    let cli_doc = cli.text(&["dag", "put"], br#"{"b":[1,-2,true,null,"s"],"a":{"/":{"bytes":"AQID"}},"l":{"/":"bafkreifjjcie6lypi6ny7amxnfftagclbuxndqonfipmb64f2km2devei4"}}"#)?;
    let cli_doc = parse_cid(&cli_doc)?;
    assert_eq!(
        kubo.dag_get_json(&cli_doc, Verification::Verify).await?,
        cli.text(&["dag", "get", &cli_doc.to_string()], b"")?
    );
    // The same document stored as a dag-json block: checked here and
    // returned verbatim, which must be what Kubo prints.
    let json_doc = cli.text(&["dag", "put", "--store-codec=dag-json"], br#"{"b":[1,-2,true,null,"s"],"a":{"/":{"bytes":"AQID"}},"l":{"/":"bafkreifjjcie6lypi6ny7amxnfftagclbuxndqonfipmb64f2km2devei4"}}"#)?;
    let json_doc = parse_cid(&json_doc)?;
    assert_eq!(json_doc.multicodec(), Some(Multicodec::DagJson));
    assert_eq!(
        kubo.dag_get_json(&json_doc, Verification::Verify).await?,
        cli.text(&["dag", "get", &json_doc.to_string()], b"")?
    );

    kubo.pin_add(&cid, true).await?;
    let listed = cli.text(&["pin", "ls", "--type=recursive", "-q"], b"")?;
    assert!(listed.lines().any(|l| l == cid.to_string()));
    assert!(
        kubo.pin_ls(Some(&cid), PinKind::All)
            .await?
            .iter()
            .any(|p| p.cid == cid)
    );
    kubo.pin_rm(&cid, true).await?;
    assert!(kubo.pin_ls(Some(&cid), PinKind::All).await.is_err());

    let version = kubo.version().await?;
    assert!(
        cli.text(&["version", "--number"], b"")?
            .starts_with(&version.version)
    );
    let id = kubo.id().await?;
    assert_eq!(cli.text(&["id", "-f=<id>"], b"")?, id.id);
    Ok(())
}

#[tokio::test]
#[ignore = "needs a Kubo gateway (LEGALIS_TEST_KUBO_GATEWAY_ADDR) and the CLI"]
async fn kubo_gateway_raw_and_car() -> TestResult {
    let (Some((_, cli)), Some(gateway_addr)) = (setup(), env("LEGALIS_TEST_KUBO_GATEWAY_ADDR"))
    else {
        return Ok(missing("the Kubo gateway, RPC address or CLI is missing")?);
    };
    let gateway = GatewayClient::new(
        &HttpClientOptions::new().no_proxy(),
        &format!("http://{gateway_addr}"),
    )?;
    let data = random_bytes(1_000_003)?;
    for flags in [
        vec!["--chunker=size-4096"],
        vec!["--cid-version=1", "--trickle"],
    ] {
        let mut args = vec!["add", "-Q"];
        args.extend(flags.iter().copied());
        let cid = parse_cid(&cli.text(&args, &data)?)?;
        assert_eq!(gateway.cat_bytes(&cid).await?, data, "{flags:?} CAR");
        assert_eq!(
            gateway.cat_blocks(&cid).read_to_end().await?,
            data,
            "{flags:?} raw blocks"
        );
        assert_eq!(
            gateway
                .cat(&cid, Verification::TrustNode)
                .await?
                .read_to_end()
                .await?,
            data
        );
    }
    // Repeated chunks: Kubo's CAR with dups=y.
    let repeated = vec![7u8; 64 * 1024];
    let cid = parse_cid(&cli.text(&["add", "-Q", "--chunker=size-1024"], &repeated)?)?;
    assert_eq!(gateway.cat_bytes(&cid).await?, repeated);
    Ok(())
}
