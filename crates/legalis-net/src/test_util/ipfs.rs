//! A mock IPFS node: the Kubo RPC API under `/api/v0` and a trustless
//! gateway under `/ipfs` (features `test-util` and `ipfs`).
//!
//! The node keeps blocks in memory. `add` imports with this crate's
//! [`UnixFsImporter`] (so it agrees with [`crate::ipfs::compute_cid`] by
//! construction; agreement with Kubo itself is shown by the interop
//! tests). Faults ([`IpfsFault`]) make it lie in the ways the clients must
//! detect.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

use legalis_crypto::HashAlgorithm;
use legalis_crypto::multiformats::{Cid, CidVersion, Multicodec, Multihash};
use serde_json::json;

use super::http_server::{MockHttpServer, MockResponse, RecordedRequest};
use crate::error::NetError;
use crate::http::HttpClientOptions;
use crate::ipfs::{
    AddOptions, PbNode, UnixFsData, UnixFsImporter, UnixFsType, block_to_dag_json,
    encode_car_header, encode_car_section,
};

/// A way for the mock node to misbehave.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum IpfsFault {
    /// Flip a byte of every block served (`block/get`, CAR sections, raw
    /// gateway answers).
    CorruptBlocks,
    /// `cat` (RPC and gateway) returns other bytes than the file's.
    WrongCat,
    /// `add`, `block/put` and `dag/put` report a different CID.
    WrongCid,
    /// Every RPC call fails with this status and Kubo error message.
    ErrorReply {
        /// The HTTP status.
        status: u16,
        /// The message.
        message: String,
    },
    /// CARs carry an extra block outside the DAG.
    CarExtraBlock,
    /// CARs lack their last block.
    CarMissingBlock,
    /// CARs name another root.
    CarWrongRoot,
    /// CARs send the blocks in reverse order.
    CarReversed,
    /// The gateway's CARs omit repeated blocks and say `dups=n`.
    CarNoDuplicates,
    /// CARs without duplicates (`dag/export`, and gateway CARs with
    /// [`IpfsFault::CarNoDuplicates`]) end with the second block sent
    /// again this many times.
    CarRepeatedBlock {
        /// How many repeats.
        times: usize,
    },
    /// `block/stat` reports a size one larger than the block.
    WrongStatSize,
    /// Answer every request (RPC and gateway) normally, after this delay.
    Delay(std::time::Duration),
}

/// Sleep for an [`IpfsFault::Delay`].
fn delay(fault: Option<&IpfsFault>) {
    if let Some(IpfsFault::Delay(pause)) = fault {
        std::thread::sleep(*pause);
    }
}

#[derive(Default)]
struct NodeState {
    blocks: HashMap<Vec<u8>, (Cid, Vec<u8>)>,
    pins: BTreeMap<String, String>,
    fault: Option<IpfsFault>,
    auth: Option<String>,
}

fn lock(state: &Mutex<NodeState>) -> MutexGuard<'_, NodeState> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn key(cid: &Cid) -> Vec<u8> {
    cid.to_v1().to_bytes()
}

/// A mock Kubo node with a trustless gateway, on `127.0.0.1`.
pub struct MockIpfsNode {
    server: MockHttpServer,
    state: Arc<Mutex<NodeState>>,
}

impl fmt::Debug for MockIpfsNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockIpfsNode")
            .field("url", &self.server.base_url())
            .finish_non_exhaustive()
    }
}

impl MockIpfsNode {
    /// Start the node (plain HTTP).
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] when the server cannot start.
    pub fn start() -> Result<Self, NetError> {
        let server = MockHttpServer::start()?;
        let state = Arc::new(Mutex::new(NodeState::default()));
        let rpc_state = Arc::clone(&state);
        server
            .on_prefix("POST", "/api/v0/")
            .respond_with(move |request| rpc(&rpc_state, request));
        let gateway_state = Arc::clone(&state);
        server
            .on_prefix("GET", "/ipfs/")
            .respond_with(move |request| gateway(&gateway_state, request));
        Ok(Self { server, state })
    }

    /// The RPC base URL (`http://127.0.0.1:port`).
    pub fn rpc_url(&self) -> String {
        self.server.base_url().trim_end_matches('/').to_string()
    }

    /// The gateway base URL (the same server).
    pub fn gateway_url(&self) -> String {
        self.rpc_url()
    }

    /// Client options that reach the server directly.
    pub fn client_options(&self) -> HttpClientOptions {
        self.server.client_options()
    }

    /// Misbehave from now on (`None`: behave).
    pub fn set_fault(&self, fault: Option<IpfsFault>) {
        lock(&self.state).fault = fault;
    }

    /// Require `Authorization: <value>` on every request.
    pub fn require_authorization(&self, value: &str) {
        lock(&self.state).auth = Some(value.to_string());
    }

    /// Import `data` as a file and keep its blocks.
    ///
    /// # Errors
    ///
    /// The importer's errors.
    pub fn add_file(&self, data: &[u8], options: &AddOptions) -> Result<Cid, NetError> {
        let mut importer = UnixFsImporter::new(options)?.collect_blocks();
        importer.push(data)?;
        let imported = importer.finish()?;
        let mut state = lock(&self.state);
        for block in imported.blocks {
            state
                .blocks
                .insert(key(&block.cid), (block.cid, block.data));
        }
        Ok(imported.root)
    }

    /// Store `data` under `cid` without checking (to serve a lie).
    pub fn put_raw(&self, cid: &Cid, data: &[u8]) {
        lock(&self.state)
            .blocks
            .insert(key(cid), (cid.clone(), data.to_vec()));
    }

    /// Whether the node holds the block.
    pub fn has_block(&self, cid: &Cid) -> bool {
        lock(&self.state).blocks.contains_key(&key(cid))
    }

    /// The pins as (CID text, type).
    pub fn pins(&self) -> Vec<(String, String)> {
        lock(&self.state)
            .pins
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// The recorded requests.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.server.requests()
    }
}

fn decode_component(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let Ok(value) = u8::from_str_radix(&text[index + 1..index + 3], 16)
        {
            out.push(value);
            index += 3;
            continue;
        }
        out.push(if bytes[index] == b'+' {
            b' '
        } else {
            bytes[index]
        });
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query(request: &RecordedRequest) -> Vec<(String, String)> {
    request
        .query()
        .unwrap_or_default()
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (decode_component(name), decode_component(value))
        })
        .collect()
}

fn param(request: &RecordedRequest, name: &str) -> Option<String> {
    query(request)
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v)
}

fn hash_named(name: &str) -> Result<HashAlgorithm, MockResponse> {
    Ok(match name {
        "sha2-256" => HashAlgorithm::Sha256,
        "sha2-512" => HashAlgorithm::Sha512,
        "sha3-256" => HashAlgorithm::Sha3_256,
        "keccak-256" => HashAlgorithm::Keccak256,
        "blake3" => HashAlgorithm::Blake3,
        other => {
            return Err(kubo_error(
                500,
                &format!("unrecognized hash function: {other}"),
            ));
        }
    })
}

fn kubo_error(status: u16, message: &str) -> MockResponse {
    MockResponse::json(
        status,
        &json!({"Message": message, "Code": 0, "Type": "error"}),
    )
}

fn not_found(cid: &Cid) -> MockResponse {
    kubo_error(
        500,
        &format!("block was not found locally (offline): ipld: could not find {cid}"),
    )
}

fn arg_cid(request: &RecordedRequest) -> Result<Cid, MockResponse> {
    let arg =
        param(request, "arg").ok_or_else(|| kubo_error(400, "argument \"key\" is required"))?;
    Cid::parse_allowing_identity(&arg).map_err(|e| kubo_error(500, &format!("invalid CID: {e}")))
}

/// The file field of a multipart body.
fn multipart_file(request: &RecordedRequest) -> Option<Vec<u8>> {
    let content_type = request.header("content-type")?;
    let boundary = content_type.split("boundary=").nth(1)?.trim_matches('"');
    let body = request.body();
    let start_marker = format!("--{boundary}\r\n");
    let start = find(body, start_marker.as_bytes())? + start_marker.len();
    let headers_end = find(&body[start..], b"\r\n\r\n")? + start + 4;
    let end_marker = format!("\r\n--{boundary}");
    let end = find(&body[headers_end..], end_marker.as_bytes())? + headers_end;
    Some(body[headers_end..end].to_vec())
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn corrupt(mut data: Vec<u8>) -> Vec<u8> {
    match data.first_mut() {
        Some(first) => *first ^= 0x01,
        None => data.push(0),
    }
    data
}

/// A CID of other data (for the lying faults).
fn other_cid(data: &[u8]) -> Result<Cid, MockResponse> {
    let mut different = data.to_vec();
    different.push(0xff);
    Multihash::compute(HashAlgorithm::Sha256, &different)
        .map(|hash| Cid::v1(Multicodec::Raw, hash))
        .map_err(|e| kubo_error(500, &e.to_string()))
}

fn rpc(state: &Arc<Mutex<NodeState>>, request: &RecordedRequest) -> MockResponse {
    let (fault, auth) = {
        let state = lock(state);
        (state.fault.clone(), state.auth.clone())
    };
    if let Some(required) = auth
        && request.header("authorization") != Some(required.as_str())
    {
        return MockResponse::text(401, "401 Unauthorized");
    }
    if let Some(IpfsFault::ErrorReply { status, message }) = &fault {
        return kubo_error(*status, message);
    }
    delay(fault.as_ref());
    let command = request.path().trim_start_matches("/api/v0/");
    let result = match command {
        "version" => Ok(MockResponse::json(
            200,
            &json!({"Version": "0.0.0-mock", "Commit": "", "Repo": "16", "System": "mock", "Golang": "go"}),
        )),
        "id" => Ok(MockResponse::json(
            200,
            &json!({"ID": "12D3KooWMock", "PublicKey": "", "Addresses": ["/ip4/127.0.0.1/tcp/4001"], "AgentVersion": "kubo/mock", "Protocols": []}),
        )),
        "add" => add(state, request, fault.as_ref()),
        "block/get" => block_get(state, request, fault.as_ref()),
        "block/put" => block_put(state, request, fault.as_ref()),
        "block/stat" => block_stat(state, request, fault.as_ref()),
        "dag/get" => dag_get(state, request),
        "dag/put" => dag_put(state, request, fault.as_ref()),
        "dag/export" => arg_cid(request).map(|cid| car(state, &cid, fault.as_ref(), false)),
        "cat" => arg_cid(request).map(|cid| cat(state, &cid, fault.as_ref())),
        "pin/add" => pin(state, request, true),
        "pin/rm" => pin(state, request, false),
        "pin/ls" => pin_ls(state, request),
        _ => Err(kubo_error(404, &format!("unknown command {command:?}"))),
    };
    result.unwrap_or_else(|response| response)
}

fn add(
    state: &Arc<Mutex<NodeState>>,
    request: &RecordedRequest,
    fault: Option<&IpfsFault>,
) -> Result<MockResponse, MockResponse> {
    let data = multipart_file(request)
        .ok_or_else(|| kubo_error(400, "file argument 'path' is required"))?;
    let mut options = AddOptions::new();
    if param(request, "cid-version").as_deref() == Some("1") {
        options = options.cid_version(CidVersion::V1);
    }
    if let Some(raw) = param(request, "raw-leaves") {
        options = options.raw_leaves(raw == "true");
    }
    if let Some(hash) = param(request, "hash") {
        options = options.hash(hash_named(&hash)?);
    }
    if let Some(chunker) = param(request, "chunker") {
        let size = chunker
            .strip_prefix("size-")
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or_else(|| kubo_error(500, "unrecognized chunker"))?;
        options = options
            .chunk_size(size)
            .map_err(|e| kubo_error(500, &e.to_string()))?;
    }
    let mut importer = UnixFsImporter::new(&options)
        .map_err(|e| kubo_error(500, &e.to_string()))?
        .collect_blocks();
    importer
        .push(&data)
        .map_err(|e| kubo_error(500, &e.to_string()))?;
    let imported = importer
        .finish()
        .map_err(|e| kubo_error(500, &e.to_string()))?;
    let mut guard = lock(state);
    for block in imported.blocks {
        guard
            .blocks
            .insert(key(&block.cid), (block.cid, block.data));
    }
    if param(request, "pin").as_deref() != Some("false") {
        guard
            .pins
            .insert(imported.root.to_string(), "recursive".to_string());
    }
    let reported = if fault == Some(&IpfsFault::WrongCid) {
        other_cid(&data)?
    } else {
        imported.root
    };
    let line = json!({"Name": "file", "Hash": reported.to_string(), "Size": imported.cumulative_size.to_string()});
    Ok(MockResponse::new(200)
        .header("content-type", "application/json")
        .body(format!("{line}\n")))
}

fn stored(state: &Arc<Mutex<NodeState>>, cid: &Cid) -> Option<Vec<u8>> {
    if cid.hash().is_identity() {
        return Some(cid.hash().digest().to_vec());
    }
    lock(state)
        .blocks
        .get(&key(cid))
        .map(|(_, data)| data.clone())
}

fn block_get(
    state: &Arc<Mutex<NodeState>>,
    request: &RecordedRequest,
    fault: Option<&IpfsFault>,
) -> Result<MockResponse, MockResponse> {
    let cid = arg_cid(request)?;
    let data = stored(state, &cid).ok_or_else(|| not_found(&cid))?;
    let data = if fault == Some(&IpfsFault::CorruptBlocks) {
        corrupt(data)
    } else {
        data
    };
    Ok(MockResponse::new(200)
        .header("content-type", "application/octet-stream")
        .body(data))
}

fn block_put(
    state: &Arc<Mutex<NodeState>>,
    request: &RecordedRequest,
    fault: Option<&IpfsFault>,
) -> Result<MockResponse, MockResponse> {
    let data =
        multipart_file(request).ok_or_else(|| kubo_error(400, "file argument is required"))?;
    let codec = match param(request, "cid-codec").as_deref().unwrap_or("raw") {
        "raw" => Multicodec::Raw,
        "dag-pb" => Multicodec::DagPb,
        "dag-cbor" => Multicodec::DagCbor,
        "dag-json" => Multicodec::DagJson,
        other => return Err(kubo_error(500, &format!("unknown codec {other}"))),
    };
    let hash = hash_named(&param(request, "mhtype").unwrap_or_else(|| "sha2-256".to_string()))?;
    let cid = Cid::compute_v1(codec, hash, &data).map_err(|e| kubo_error(500, &e.to_string()))?;
    let size = data.len();
    lock(state)
        .blocks
        .insert(key(&cid), (cid.clone(), data.clone()));
    let reported = if fault == Some(&IpfsFault::WrongCid) {
        other_cid(&data)?
    } else {
        cid
    };
    Ok(MockResponse::json(
        200,
        &json!({"Key": reported.to_string(), "Size": size}),
    ))
}

fn block_stat(
    state: &Arc<Mutex<NodeState>>,
    request: &RecordedRequest,
    fault: Option<&IpfsFault>,
) -> Result<MockResponse, MockResponse> {
    let cid = arg_cid(request)?;
    let data = stored(state, &cid).ok_or_else(|| not_found(&cid))?;
    let extra = usize::from(fault == Some(&IpfsFault::WrongStatSize));
    Ok(MockResponse::json(
        200,
        &json!({"Key": cid.to_string(), "Size": data.len() + extra}),
    ))
}

fn dag_get(
    state: &Arc<Mutex<NodeState>>,
    request: &RecordedRequest,
) -> Result<MockResponse, MockResponse> {
    let cid = arg_cid(request)?;
    let data = stored(state, &cid).ok_or_else(|| not_found(&cid))?;
    let json = block_to_dag_json(&cid, &data).map_err(|e| kubo_error(500, &e.to_string()))?;
    Ok(MockResponse::new(200)
        .header("content-type", "application/json")
        .body(json))
}

fn dag_put(
    state: &Arc<Mutex<NodeState>>,
    request: &RecordedRequest,
    fault: Option<&IpfsFault>,
) -> Result<MockResponse, MockResponse> {
    let data =
        multipart_file(request).ok_or_else(|| kubo_error(400, "file argument is required"))?;
    let codec = match param(request, "store-codec")
        .as_deref()
        .unwrap_or("dag-cbor")
    {
        "dag-cbor" => Multicodec::DagCbor,
        "dag-json" => Multicodec::DagJson,
        "raw" => Multicodec::Raw,
        other => return Err(kubo_error(500, &format!("unknown codec {other}"))),
    };
    let hash = hash_named(&param(request, "hash").unwrap_or_else(|| "sha2-256".to_string()))?;
    let cid = Cid::compute_v1(codec, hash, &data).map_err(|e| kubo_error(500, &e.to_string()))?;
    lock(state)
        .blocks
        .insert(key(&cid), (cid.clone(), data.clone()));
    let reported = if fault == Some(&IpfsFault::WrongCid) {
        other_cid(&data)?
    } else {
        cid
    };
    Ok(MockResponse::json(
        200,
        &json!({"Cid": {"/": reported.to_string()}}),
    ))
}

fn pin(
    state: &Arc<Mutex<NodeState>>,
    request: &RecordedRequest,
    add: bool,
) -> Result<MockResponse, MockResponse> {
    let cid = arg_cid(request)?;
    let mut guard = lock(state);
    if add {
        if !guard.blocks.contains_key(&key(&cid)) {
            return Err(not_found(&cid));
        }
        let kind = if param(request, "recursive").as_deref() == Some("false") {
            "direct"
        } else {
            "recursive"
        };
        guard.pins.insert(cid.to_string(), kind.to_string());
    } else if guard.pins.remove(&cid.to_string()).is_none() {
        return Err(kubo_error(500, "not pinned or pinned indirectly"));
    }
    Ok(MockResponse::json(200, &json!({"Pins": [cid.to_string()]})))
}

fn pin_ls(
    state: &Arc<Mutex<NodeState>>,
    request: &RecordedRequest,
) -> Result<MockResponse, MockResponse> {
    let guard = lock(state);
    let wanted = param(request, "type").unwrap_or_else(|| "all".to_string());
    let mut keys = serde_json::Map::new();
    let filter = match param(request, "arg") {
        Some(_) => Some(arg_cid(request)?.to_string()),
        None => None,
    };
    for (cid, kind) in &guard.pins {
        if filter.as_ref().is_some_and(|f| f != cid) || (wanted != "all" && &wanted != kind) {
            continue;
        }
        keys.insert(cid.clone(), json!({"Type": kind, "Name": ""}));
    }
    if let Some(filter) = filter
        && keys.is_empty()
    {
        return Err(kubo_error(500, &format!("path '{filter}' is not pinned")));
    }
    Ok(MockResponse::json(200, &json!({"Keys": keys})))
}

/// The blocks of the DAG under `root`, depth first.
fn dfs(
    state: &Arc<Mutex<NodeState>>,
    root: &Cid,
    duplicates: bool,
) -> Result<Vec<(Cid, Vec<u8>)>, Cid> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut stack = vec![root.clone()];
    while let Some(cid) = stack.pop() {
        if cid.hash().is_identity() {
            continue;
        }
        if !duplicates && !seen.insert(key(&cid)) {
            continue;
        }
        let data = stored(state, &cid).ok_or_else(|| cid.clone())?;
        if cid.multicodec() == Some(Multicodec::DagPb)
            && let Ok(node) = PbNode::decode(&data)
        {
            for link in node.links.iter().rev() {
                stack.push(link.hash.clone());
            }
        }
        out.push((cid, data));
    }
    Ok(out)
}

fn car(
    state: &Arc<Mutex<NodeState>>,
    root: &Cid,
    fault: Option<&IpfsFault>,
    gateway: bool,
) -> MockResponse {
    let duplicates = gateway && fault != Some(&IpfsFault::CarNoDuplicates);
    let mut blocks = match dfs(state, root, duplicates) {
        Ok(blocks) => blocks,
        Err(missing) => return not_found(&missing),
    };
    match fault {
        Some(IpfsFault::CarExtraBlock) => {
            let extra = b"not part of the file".to_vec();
            if let Ok(cid) = Cid::compute_v1(Multicodec::Raw, HashAlgorithm::Sha256, &extra) {
                blocks.push((cid, extra));
            }
        }
        Some(IpfsFault::CarMissingBlock) => {
            blocks.pop();
        }
        Some(IpfsFault::CarReversed) => blocks.reverse(),
        Some(IpfsFault::CarRepeatedBlock { times }) => {
            if let Some(second) = blocks.get(1).cloned() {
                for _ in 0..*times {
                    blocks.push(second.clone());
                }
            }
        }
        Some(IpfsFault::CorruptBlocks) => {
            for block in &mut blocks {
                block.1 = corrupt(std::mem::take(&mut block.1));
            }
        }
        _ => {}
    }
    let header_root = if fault == Some(&IpfsFault::CarWrongRoot) {
        match other_cid(&root.to_bytes()) {
            Ok(cid) => cid,
            Err(response) => return response,
        }
    } else {
        root.clone()
    };
    let mut body = encode_car_header(&[header_root]);
    for (cid, data) in &blocks {
        body.extend_from_slice(&encode_car_section(cid, data));
    }
    let content_type = if duplicates {
        "application/vnd.ipld.car; version=1; order=dfs; dups=y"
    } else {
        "application/vnd.ipld.car; version=1; order=dfs; dups=n"
    };
    MockResponse::new(200)
        .header("content-type", content_type)
        .body(body)
}

/// The file's bytes, from the stored DAG (no verification: the mock trusts
/// itself).
fn file_bytes(state: &Arc<Mutex<NodeState>>, root: &Cid) -> Result<Vec<u8>, Cid> {
    let mut out = Vec::new();
    for (cid, data) in dfs(state, root, true)? {
        if cid.multicodec() == Some(Multicodec::Raw) {
            out.extend_from_slice(&data);
        } else if let Ok(node) = PbNode::decode(&data)
            && let Some(unixfs) = node
                .data
                .as_deref()
                .and_then(|d| UnixFsData::decode(d).ok())
            && matches!(unixfs.kind, UnixFsType::File | UnixFsType::Raw)
            && let Some(bytes) = unixfs.data
        {
            out.extend_from_slice(&bytes);
        }
    }
    Ok(out)
}

fn cat(state: &Arc<Mutex<NodeState>>, cid: &Cid, fault: Option<&IpfsFault>) -> MockResponse {
    match file_bytes(state, cid) {
        Ok(bytes) => {
            let bytes = if fault == Some(&IpfsFault::WrongCat) {
                corrupt(bytes)
            } else {
                bytes
            };
            MockResponse::new(200)
                .header("content-type", "text/plain")
                .body(bytes)
        }
        Err(missing) => not_found(&missing),
    }
}

fn gateway(state: &Arc<Mutex<NodeState>>, request: &RecordedRequest) -> MockResponse {
    let (fault, auth) = {
        let state = lock(state);
        (state.fault.clone(), state.auth.clone())
    };
    if let Some(required) = auth
        && request.header("authorization") != Some(required.as_str())
    {
        return MockResponse::text(401, "401 Unauthorized");
    }
    delay(fault.as_ref());
    let text = request.path().trim_start_matches("/ipfs/");
    let cid = match Cid::parse_allowing_identity(text) {
        Ok(cid) => cid,
        Err(_) => return MockResponse::text(400, "invalid CID"),
    };
    match param(request, "format").as_deref() {
        Some("raw") => match stored(state, &cid) {
            Some(data) => {
                let data = if fault == Some(IpfsFault::CorruptBlocks) {
                    corrupt(data)
                } else {
                    data
                };
                MockResponse::new(200)
                    .header("content-type", "application/vnd.ipld.raw")
                    .body(data)
            }
            None => MockResponse::text(404, "not found"),
        },
        Some("car") => car(state, &cid, fault.as_ref(), true),
        _ => cat(state, &cid, fault.as_ref()),
    }
}
