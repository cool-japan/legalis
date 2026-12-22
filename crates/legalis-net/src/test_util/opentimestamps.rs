//! Mock OpenTimestamps calendar, Esplora API and Bitcoin Core node
//! (features `test-util` and `opentimestamps`).
//!
//! - [`MockCalendar`]: `POST /digest` and `GET /timestamp/{hex}` like a
//!   real calendar. [`MockCalendar::mine_block`] commits every pending
//!   submission into a block header with real (regtest-difficulty) proof of
//!   work, after which the calendar serves complete proofs.
//! - [`MockEsplora`]: `/block-height/{h}`, `/block/{hash}/header` and
//!   `/blocks/tip/height` under `/api`.
//! - [`MockBitcoind`]: Bitcoin Core's `getblockhash`, `getblockheader` and
//!   `getblockcount` over JSON-RPC 2.0, with optional basic
//!   authentication.
//!
//! Each serves headers it is given ([`MockEsplora::add_header`]) and can be
//! told to lie ([`MockEsplora::add_raw`]) to exercise the verifier's
//! checks. The real headers and example proofs of the OpenTimestamps
//! project are available as constants.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};

use super::http_server::{MockHttpServer, MockResponse, RecordedRequest};
use crate::error::NetError;
use crate::http::HttpClientOptions;
use crate::opentimestamps::{Attestation, BlockHeader, Op, Timestamp};

/// The OpenTimestamps project's `examples/hello-world.txt`.
pub const HELLO_WORLD_TXT: &[u8] =
    include_bytes!("../../tests/data/opentimestamps/hello-world.txt");
/// Its proof, attested in Bitcoin block 358391.
pub const HELLO_WORLD_OTS: &[u8] =
    include_bytes!("../../tests/data/opentimestamps/hello-world.txt.ots");
/// The real header of Bitcoin block 358391 (hash
/// `000000000000000003e892881a8cdcdc117c06d444057c98b6f04a9ee75a2319`).
pub const HEADER_358391: &str = "02000000b96394585a281b7e5f438fd1c9ed492645a1fd61cb3802040000000000000000007ee445d23ad061af4a36b809501fab1ac4f2d7e7a739817dd0cbb7ec661b8a1e376755f58616186272def6";

/// `height hash header` lines of the real Bitcoin blocks the example
/// proofs attest to (see `tests/data/opentimestamps/SOURCE.txt`).
const MAINNET_HEADERS: &str = include_str!("../../tests/data/opentimestamps/mainnet_headers.txt");

/// The frozen real header of the mainnet block at `height`, for the
/// heights the OpenTimestamps example proofs use (129405, 358391, 455605,
/// 465751, 466906, 912095).
pub fn mainnet_header(height: u32) -> Option<BlockHeader> {
    MAINNET_HEADERS.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let h: u32 = parts.next()?.parse().ok()?;
        let _hash = parts.next()?;
        let header = parts.next()?;
        if h == height {
            BlockHeader::from_hex(header).ok()
        } else {
            None
        }
    })
}

/// The heights [`mainnet_header`] knows.
pub fn mainnet_header_heights() -> Vec<u32> {
    MAINNET_HEADERS
        .lines()
        .filter_map(|line| line.split_whitespace().next()?.parse().ok())
        .collect()
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A scripted misbehaviour of [`MockCalendar`]; applies to every request
/// until cleared.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CalendarFault {
    /// Answer with this HTTP status.
    Status(u16),
    /// Answer 200 with bytes that are not a timestamp.
    Garbage,
    /// Answer 200 with a body larger than the client's limit.
    Oversized,
    /// Answer 200 with a well-formed tree that does not lead anywhere
    /// useful (a pending attestation on the submitted message itself; the
    /// format cannot tell, the proof simply never completes).
    Useless,
    /// Answer normally after this delay.
    Delay(Duration),
    /// Answer normally, plus this many distinct unknown attestations on the
    /// answer's first message (distinct between calendars, too). With a few
    /// hundred the answer is still under the client's reply limit, but two
    /// such answers together exceed the proof's attestation limit.
    ExtraAttestations(usize),
}

/// Add `count` unknown attestations, salted with the calendar's URI so that
/// two calendars never send the same ones.
fn add_extra_attestations(timestamp: &mut Timestamp, uri: &str, count: usize) {
    let salt = uri.bytes().fold(0u16, |acc, b| {
        acc.wrapping_mul(31).wrapping_add(u16::from(b))
    });
    for index in 0..count {
        let mut payload = salt.to_be_bytes().to_vec();
        payload.extend_from_slice(&(index as u16).to_be_bytes());
        timestamp.add_attestation(Attestation::Unknown {
            tag: [0xee; 8],
            payload,
        });
    }
}

#[derive(Debug, Default)]
struct CalendarState {
    counter: u64,
    /// Every commitment submitted, in order.
    submitted: Vec<Vec<u8>>,
    /// Calendar tips (the messages of its pending attestations) not yet in
    /// a block.
    pending: Vec<Vec<u8>>,
    /// tip -> complete timestamp from the tip to a Bitcoin attestation
    complete: HashMap<Vec<u8>, Timestamp>,
    fault: Option<CalendarFault>,
    uri: String,
}

/// A mock OpenTimestamps calendar server.
///
/// Each submitted commitment `c` gets the answer
/// `c -> prepend(8-byte counter) -> sha256 = tip -> pending(<base URL>)`.
/// [`Self::mine_block`] puts every pending tip into one Merkle tree whose
/// root becomes the Merkle root of a new block header (regtest difficulty,
/// real proof of work), and from then on `GET /timestamp/{tip}` returns the
/// path from the tip to that root with a Bitcoin attestation at the given
/// height; before that it answers `404`.
pub struct MockCalendar {
    server: MockHttpServer,
    state: Arc<Mutex<CalendarState>>,
}

impl fmt::Debug for MockCalendar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockCalendar")
            .field("url", &self.server.base_url())
            .finish_non_exhaustive()
    }
}

impl MockCalendar {
    /// Start a calendar on `127.0.0.1` (plain HTTP).
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] when the server cannot start.
    pub fn start() -> Result<Self, NetError> {
        let server = MockHttpServer::start()?;
        let state = Arc::new(Mutex::new(CalendarState {
            uri: server.base_url().trim_end_matches('/').to_string(),
            ..CalendarState::default()
        }));
        let submit_state = Arc::clone(&state);
        server
            .on("POST", "/digest")
            .respond_with(move |request| submit(&submit_state, request));
        let fetch_state = Arc::clone(&state);
        server
            .on_prefix("GET", "/timestamp/")
            .respond_with(move |request| fetch(&fetch_state, request));
        Ok(Self { server, state })
    }

    /// The calendar URL (also the URI of its pending attestations).
    pub fn url(&self) -> String {
        lock(&self.state).uri.clone()
    }

    /// Client options that reach the server directly.
    pub fn client_options(&self) -> HttpClientOptions {
        self.server.client_options()
    }

    /// Misbehave from now on (`None` to stop).
    pub fn set_fault(&self, fault: Option<CalendarFault>) {
        lock(&self.state).fault = fault;
    }

    /// The commitments submitted so far.
    pub fn submissions(&self) -> Vec<Vec<u8>> {
        lock(&self.state).submitted.clone()
    }

    /// Every request received.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.server.requests()
    }

    /// Commit every pending submission into a new block at `height` and
    /// return its header (add it to a [`MockEsplora`] or [`MockBitcoind`]).
    /// `None` when nothing is pending.
    ///
    /// # Errors
    ///
    /// [`NetError::Protocol`] if a proof cannot be built (not expected).
    pub fn mine_block(&self, height: u32, time_unix: u32) -> Result<Option<BlockHeader>, NetError> {
        let mut state = lock(&self.state);
        if state.pending.is_empty() {
            return Ok(None);
        }
        let pending = std::mem::take(&mut state.pending);
        // Merkle tree over the tips, as in the reference implementation.
        let mut paths: Vec<Vec<Op>> = vec![Vec::new(); pending.len()];
        let mut level: Vec<(Vec<u8>, Vec<usize>)> = pending
            .iter()
            .enumerate()
            .map(|(i, tip)| (tip.clone(), vec![i]))
            .collect();
        while level.len() > 1 {
            let mut next = Vec::new();
            let mut items = level.into_iter();
            while let Some((left, ll)) = items.next() {
                let Some((right, rl)) = items.next() else {
                    next.push((left, ll));
                    break;
                };
                for i in &ll {
                    paths[*i].extend([Op::append(right.clone())?, Op::Sha256]);
                }
                for i in &rl {
                    paths[*i].extend([Op::prepend(left.clone())?, Op::Sha256]);
                }
                let parent = Op::Sha256.apply(&[left, right].concat())?;
                next.push((parent, [ll, rl].concat()));
            }
            level = next;
        }
        let root = level
            .pop()
            .map(|(root, _)| root)
            .ok_or_else(|| NetError::protocol("empty calendar tree"))?;
        let mut merkle_root = [0u8; 32];
        merkle_root.copy_from_slice(&root);
        let header = mine_regtest_header(merkle_root, time_unix)?;
        for (tip, path) in pending.into_iter().zip(paths) {
            let mut timestamp = Timestamp::new(tip.clone())?;
            let mut node = &mut timestamp;
            for op in path {
                node = node.add_op(op)?;
            }
            node.add_attestation(Attestation::Bitcoin { height });
            state.complete.insert(tip, timestamp);
        }
        Ok(Some(header))
    }
}

fn submit(state: &Arc<Mutex<CalendarState>>, request: &RecordedRequest) -> MockResponse {
    let mut state = lock(state);
    if let Some(response) = fault_response(&state) {
        return response;
    }
    let commitment = request.body().to_vec();
    if commitment.is_empty() || commitment.len() > 64 {
        return MockResponse::text(400, "digest too long");
    }
    state.counter += 1;
    let counter = state.counter.to_be_bytes();
    let build = || -> Result<(Timestamp, Vec<u8>), NetError> {
        let mut timestamp = Timestamp::new(commitment.clone())?;
        let tip_node = timestamp
            .add_op(Op::prepend(counter.to_vec())?)?
            .add_op(Op::Sha256)?;
        let tip = tip_node.msg().to_vec();
        tip_node.add_attestation(Attestation::pending(state.uri.clone())?);
        Ok((timestamp, tip))
    };
    let (mut timestamp, tip) = match build() {
        Ok(built) => built,
        Err(e) => return MockResponse::text(500, e.to_string()),
    };
    if matches!(state.fault, Some(CalendarFault::Useless)) {
        match Timestamp::new(commitment.clone()).and_then(|mut t| {
            t.add_attestation(Attestation::pending(state.uri.clone())?);
            Ok(t)
        }) {
            Ok(other) => timestamp = other,
            Err(e) => return MockResponse::text(500, e.to_string()),
        }
    }
    if let Some(CalendarFault::ExtraAttestations(count)) = state.fault {
        add_extra_attestations(&mut timestamp, &state.uri, count);
    }
    state.submitted.push(commitment);
    state.pending.push(tip);
    match timestamp.serialize() {
        Ok(bytes) => MockResponse::new(200)
            .header("content-type", "application/octet-stream")
            .body(bytes),
        Err(e) => MockResponse::text(500, e.to_string()),
    }
}

fn fetch(state: &Arc<Mutex<CalendarState>>, request: &RecordedRequest) -> MockResponse {
    let state = lock(state);
    if let Some(response) = fault_response(&state) {
        return response;
    }
    let hex_part = request.path().trim_start_matches("/timestamp/");
    let Ok(commitment) = hex::decode(hex_part) else {
        return MockResponse::text(400, "bad commitment");
    };
    if let Some(timestamp) = state.complete.get(&commitment) {
        let mut timestamp = timestamp.clone();
        if let Some(CalendarFault::ExtraAttestations(count)) = state.fault {
            add_extra_attestations(&mut timestamp, &state.uri, count);
        }
        return match timestamp.serialize() {
            Ok(bytes) => MockResponse::new(200).body(bytes),
            Err(e) => MockResponse::text(500, e.to_string()),
        };
    }
    if state.pending.contains(&commitment) {
        return MockResponse::text(404, "Pending confirmation in Bitcoin blockchain");
    }
    MockResponse::text(404, "Commitment not found")
}

fn fault_response(state: &CalendarState) -> Option<MockResponse> {
    match &state.fault {
        Some(CalendarFault::Status(status)) => Some(MockResponse::text(*status, "calendar fault")),
        Some(CalendarFault::Garbage) => Some(MockResponse::new(200).body(vec![0xf0, 0x00])),
        Some(CalendarFault::Oversized) => Some(MockResponse::new(200).body(vec![0u8; 20_000])),
        Some(CalendarFault::Delay(delay)) => {
            std::thread::sleep(*delay);
            None
        }
        _ => None,
    }
}

/// Build a header with this Merkle root and find a nonce that meets the
/// regtest target (about two attempts on average).
///
/// # Errors
///
/// [`NetError::Protocol`] if no nonce works (practically impossible).
pub fn mine_regtest_header(merkle_root: [u8; 32], time_unix: u32) -> Result<BlockHeader, NetError> {
    let mut bytes = [0u8; 80];
    bytes[..4].copy_from_slice(&0x2000_0000u32.to_le_bytes());
    bytes[36..68].copy_from_slice(&merkle_root);
    bytes[68..72].copy_from_slice(&time_unix.to_le_bytes());
    bytes[72..76].copy_from_slice(&0x207f_ffffu32.to_le_bytes());
    for nonce in 0..u32::MAX {
        bytes[76..80].copy_from_slice(&nonce.to_le_bytes());
        let header = BlockHeader::from_bytes(&bytes)?;
        if header
            .check_proof_of_work(
                crate::opentimestamps::BitcoinNetwork::Regtest,
                0,
                crate::opentimestamps::WorkFloor::NetworkLimitOnly,
            )
            .is_ok()
        {
            return Ok(header);
        }
    }
    Err(NetError::protocol("no regtest nonce found"))
}

#[derive(Debug, Default)]
struct ChainState {
    /// height -> (hash text, header hex)
    blocks: BTreeMap<u32, (String, String)>,
    tip: Option<u64>,
}

impl ChainState {
    fn tip(&self) -> u64 {
        self.tip
            .or_else(|| self.blocks.keys().next_back().map(|h| u64::from(*h)))
            .unwrap_or(0)
    }

    fn header_by_hash(&self, hash: &str) -> Option<String> {
        self.blocks
            .values()
            .find(|(h, _)| h == hash)
            .map(|(_, header)| header.clone())
    }
}

/// A mock Esplora REST API under `/api`.
pub struct MockEsplora {
    server: MockHttpServer,
    state: Arc<Mutex<ChainState>>,
}

impl fmt::Debug for MockEsplora {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockEsplora")
            .field("url", &self.server.base_url())
            .finish_non_exhaustive()
    }
}

impl MockEsplora {
    /// Start the API on `127.0.0.1` (plain HTTP).
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] when the server cannot start.
    pub fn start() -> Result<Self, NetError> {
        let server = MockHttpServer::start()?;
        let state = Arc::new(Mutex::new(ChainState::default()));
        let routes = Arc::clone(&state);
        server
            .on_prefix("GET", "/api/")
            .respond_with(move |request| esplora(&routes, request));
        Ok(Self { server, state })
    }

    /// The base URL to give [`crate::opentimestamps::HeaderSource::esplora`].
    pub fn base_url(&self) -> String {
        self.server.url("/api")
    }

    /// Client options that reach the server directly.
    pub fn client_options(&self) -> HttpClientOptions {
        self.server.client_options()
    }

    /// Serve `header` at `height`.
    pub fn add_header(&self, height: u32, header: BlockHeader) {
        self.add_raw(
            height,
            &header.block_hash().to_display_hex(),
            &hex::encode(header.as_bytes()),
        );
    }

    /// Serve this block-hash text and header text at `height`, whatever
    /// they contain (to simulate a lying or broken source).
    pub fn add_raw(&self, height: u32, hash_text: &str, header_text: &str) {
        lock(&self.state)
            .blocks
            .insert(height, (hash_text.to_string(), header_text.to_string()));
    }

    /// Report this tip height (default: the highest block served).
    pub fn set_tip(&self, tip: u64) {
        lock(&self.state).tip = Some(tip);
    }

    /// Every request received.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.server.requests()
    }
}

fn esplora(state: &Arc<Mutex<ChainState>>, request: &RecordedRequest) -> MockResponse {
    let state = lock(state);
    let path = request.path().trim_start_matches("/api");
    if path == "/blocks/tip/height" {
        return MockResponse::text(200, state.tip().to_string());
    }
    if let Some(height) = path.strip_prefix("/block-height/") {
        return match height
            .parse::<u32>()
            .ok()
            .and_then(|h| state.blocks.get(&h))
        {
            Some((hash, _)) => MockResponse::text(200, hash.clone()),
            None => MockResponse::text(404, "Block not found"),
        };
    }
    if let Some(rest) = path.strip_prefix("/block/")
        && let Some(hash) = rest.strip_suffix("/header")
    {
        return match state.header_by_hash(hash) {
            Some(header) => MockResponse::text(200, header),
            None => MockResponse::text(404, "Block not found"),
        };
    }
    MockResponse::text(404, "not found")
}

/// A mock Bitcoin Core JSON-RPC endpoint (`POST /`), answering in the
/// JSON-RPC 2.0 envelope of Bitcoin Core 28 and later.
pub struct MockBitcoind {
    server: MockHttpServer,
    state: Arc<Mutex<ChainState>>,
}

impl fmt::Debug for MockBitcoind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockBitcoind")
            .field("url", &self.server.base_url())
            .finish_non_exhaustive()
    }
}

impl MockBitcoind {
    /// Start the node; with `credentials` (`user`, `password`) every
    /// request must carry them as HTTP basic authentication.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] when the server cannot start.
    pub fn start(credentials: Option<(&str, &str)>) -> Result<Self, NetError> {
        let server = MockHttpServer::start()?;
        let state = Arc::new(Mutex::new(ChainState::default()));
        let expected = credentials.map(|(user, password)| {
            format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"))
            )
        });
        let routes = Arc::clone(&state);
        server.on("POST", "/").respond_with(move |request| {
            if let Some(expected) = &expected
                && request.header("authorization") != Some(expected.as_str())
            {
                return MockResponse::text(401, "");
            }
            bitcoind(&routes, request)
        });
        Ok(Self { server, state })
    }

    /// The JSON-RPC URL.
    pub fn url(&self) -> String {
        self.server.url("/")
    }

    /// Client options that reach the server directly.
    pub fn client_options(&self) -> HttpClientOptions {
        self.server.client_options()
    }

    /// Serve `header` at `height`.
    pub fn add_header(&self, height: u32, header: BlockHeader) {
        self.add_raw(
            height,
            &header.block_hash().to_display_hex(),
            &hex::encode(header.as_bytes()),
        );
    }

    /// Serve these texts at `height`, whatever they contain.
    pub fn add_raw(&self, height: u32, hash_text: &str, header_text: &str) {
        lock(&self.state)
            .blocks
            .insert(height, (hash_text.to_string(), header_text.to_string()));
    }

    /// Report this block count (default: the highest block served).
    pub fn set_tip(&self, tip: u64) {
        lock(&self.state).tip = Some(tip);
    }
}

fn bitcoind(state: &Arc<Mutex<ChainState>>, request: &RecordedRequest) -> MockResponse {
    let state = lock(state);
    let Ok(call) = request.json::<Value>() else {
        return MockResponse::json(
            200,
            &json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "Parse error"}}),
        );
    };
    let id = call.get("id").cloned().unwrap_or(Value::Null);
    let params = call.get("params").cloned().unwrap_or(Value::Null);
    let error = |code: i64, message: &str| {
        MockResponse::json(
            200,
            &json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}),
        )
    };
    let result = |value: Value| {
        MockResponse::json(200, &json!({"jsonrpc": "2.0", "id": id, "result": value}))
    };
    match call.get("method").and_then(Value::as_str) {
        Some("getblockcount") => result(json!(state.tip())),
        Some("getblockhash") => {
            let height = params.get(0).and_then(Value::as_u64);
            match height
                .and_then(|h| u32::try_from(h).ok())
                .and_then(|h| state.blocks.get(&h))
            {
                Some((hash, _)) => result(json!(hash)),
                None => error(-8, "Block height out of range"),
            }
        }
        Some("getblockheader") => {
            let hash = params.get(0).and_then(Value::as_str).unwrap_or("");
            let verbose = params.get(1).and_then(Value::as_bool).unwrap_or(true);
            if verbose {
                return error(-1, "the mock serves only getblockheader <hash> false");
            }
            match state.header_by_hash(hash) {
                Some(header) => result(json!(header)),
                None => error(-5, "Block not found"),
            }
        }
        _ => error(-32601, "Method not found"),
    }
}
