//! A Kinesis Data Streams mock (feature `test-util` with `kinesis`).
//!
//! [`MockKinesis`] serves the JSON protocol's `PutRecord` and `PutRecords`
//! on plain HTTP at `127.0.0.1:0` and checks every request as the service
//! does: the SigV4 signature is recomputed with [`crate::sigv4`] for the
//! configured access key, region and service `kinesis` (a mismatch is
//! `403 InvalidSignatureException`, an unknown key
//! `UnrecognizedClientException`), `X-Amz-Target` and the content type
//! must be those of the protocol, and record limits are enforced
//! (`ValidationException`). Unknown streams are
//! `ResourceNotFoundException`.
//!
//! Failures are injected with [`MockKinesis::fail_records`] (per-record
//! error codes in a `PutRecords` answer), [`MockKinesis::fail_requests`]
//! (a whole-request error) and [`MockKinesis::drop_after_store`] (records
//! stored, then the connection is reset without an answer).
//!
//! Shards are chosen by a hash of the partition key (or the explicit hash
//! key) that is not the service's MD5: shard ids and sequence numbers have
//! the service's format but not its values.
//!
//! ```
//! # fn main() -> Result<(), legalis_net::NetError> {
//! use legalis_net::test_util::kinesis::MockKinesis;
//!
//! let mock = MockKinesis::start("us-east-1", "AKID", "secret")?;
//! mock.create_stream("events", 4);
//! assert!(mock.endpoint().starts_with("http://127.0.0.1:"));
//! assert!(mock.records("events").is_empty());
//! # Ok(())
//! # }
//! ```

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;

use super::http_server::{MockHttpServer, MockResponse, RecordedRequest};
use crate::error::NetError;
use crate::http::{Headers, HttpClient, Method};
use crate::sigv4::{Credentials, SigV4Signer};

/// The largest accepted clock difference, as the service allows.
const MAX_SKEW: Duration = Duration::from_secs(300);

/// A record stored by the mock.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct MockKinesisRecord {
    /// The stream.
    stream: String,
    /// The shard it was written to.
    shard_id: String,
    /// Its sequence number.
    sequence_number: String,
    /// The partition key.
    partition_key: String,
    /// The explicit hash key, if one was given.
    explicit_hash_key: Option<String>,
    /// The data.
    data: Vec<u8>,
}

impl MockKinesisRecord {
    /// The stream.
    pub fn stream(&self) -> &str {
        &self.stream
    }

    /// The shard it was written to.
    pub fn shard_id(&self) -> &str {
        &self.shard_id
    }

    /// Its sequence number.
    pub fn sequence_number(&self) -> &str {
        &self.sequence_number
    }

    /// The partition key.
    pub fn partition_key(&self) -> &str {
        &self.partition_key
    }

    /// The explicit hash key, if one was given.
    pub fn explicit_hash_key(&self) -> Option<&str> {
        self.explicit_hash_key.as_deref()
    }

    /// The data.
    pub fn data(&self) -> &[u8] {
        &self.data
    }
}

#[derive(Debug, Default)]
struct State {
    streams: BTreeMap<String, u32>,
    records: Vec<MockKinesisRecord>,
    sequence: u64,
    failing_records: VecDeque<String>,
    failing_requests: VecDeque<(u16, String)>,
    /// Requests answered normally before `failing_requests` apply.
    pass_before_failing: usize,
    drop_after_store: usize,
    calls: Vec<String>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A running Kinesis mock; stops when dropped.
pub struct MockKinesis {
    server: MockHttpServer,
    state: Arc<Mutex<State>>,
}

impl std::fmt::Debug for MockKinesis {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockKinesis")
            .field("endpoint", &self.endpoint())
            .finish_non_exhaustive()
    }
}

struct Identity {
    access_key: String,
    secret: String,
    region: String,
}

fn error(status: u16, code: &str, message: &str) -> MockResponse {
    MockResponse::json(
        status,
        &serde_json::json!({ "__type": code, "message": message }),
    )
    .header("content-type", "application/x-amz-json-1.1")
}

impl MockKinesis {
    /// Start a mock accepting requests signed with this key for `region`.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if binding fails.
    pub fn start(region: &str, access_key: &str, secret: &str) -> Result<Self, NetError> {
        let server = MockHttpServer::start()?;
        let state = Arc::new(Mutex::new(State::default()));
        let identity = Arc::new(Identity {
            access_key: access_key.to_string(),
            secret: secret.to_string(),
            region: region.to_string(),
        });
        let handler_state = Arc::clone(&state);
        server
            .on("POST", "/")
            .respond_with(move |request| handle(&identity, &handler_state, request));
        Ok(Self { server, state })
    }

    /// The endpoint for [`crate::kinesis::KinesisClientBuilder::endpoint`].
    pub fn endpoint(&self) -> String {
        self.server.base_url()
    }

    /// An HTTP client for this mock (proxies disabled).
    ///
    /// # Errors
    ///
    /// HTTP client construction errors.
    pub fn http_client(&self) -> Result<HttpClient, NetError> {
        HttpClient::new(&self.server.client_options())
    }

    /// Create a stream with `shards` shards.
    pub fn create_stream(&self, name: &str, shards: u32) {
        lock(&self.state)
            .streams
            .insert(name.to_string(), shards.max(1));
    }

    /// The records stored for `stream`, in the order written.
    pub fn records(&self, stream: &str) -> Vec<MockKinesisRecord> {
        lock(&self.state)
            .records
            .iter()
            .filter(|r| r.stream == stream)
            .cloned()
            .collect()
    }

    /// Refuse the next records of `PutRecords` requests, one per code, with
    /// these per-record error codes (for example
    /// `ProvisionedThroughputExceededException`).
    pub fn fail_records(&self, codes: &[&str]) {
        lock(&self.state)
            .failing_records
            .extend(codes.iter().map(|c| (*c).to_string()));
    }

    /// Answer the next `times` requests with this HTTP status and error
    /// type.
    pub fn fail_requests(&self, status: u16, code: &str, times: usize) {
        let mut state = lock(&self.state);
        for _ in 0..times {
            state.failing_requests.push_back((status, code.to_string()));
        }
    }

    /// Answer the next `passing` requests normally, then the `times`
    /// after them with this HTTP status and error type.
    pub fn fail_requests_after(&self, passing: usize, status: u16, code: &str, times: usize) {
        let mut state = lock(&self.state);
        state.pass_before_failing = passing;
        for _ in 0..times {
            state.failing_requests.push_back((status, code.to_string()));
        }
    }

    /// Store the records of the next `times` requests, then reset the
    /// connection without answering.
    pub fn drop_after_store(&self, times: usize) {
        lock(&self.state).drop_after_store += times;
    }

    /// The `X-Amz-Target` actions received (signature failures included).
    pub fn calls(&self) -> Vec<String> {
        lock(&self.state).calls.clone()
    }
}

fn handle(identity: &Identity, state: &Mutex<State>, request: &RecordedRequest) -> MockResponse {
    let target = request
        .header("x-amz-target")
        .unwrap_or_default()
        .to_string();
    lock(state).calls.push(target.clone());
    if let Err(response) = verify(identity, request) {
        return response;
    }
    if request.header("content-type") != Some("application/x-amz-json-1.1") {
        return error(400, "SerializationException", "wrong content type");
    }
    let injected = {
        let mut state = lock(state);
        if state.pass_before_failing > 0 {
            state.pass_before_failing -= 1;
            None
        } else {
            state.failing_requests.pop_front()
        }
    };
    if let Some((status, code)) = injected {
        return error(status, &code, "injected failure");
    }
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(request.body()) else {
        return error(400, "SerializationException", "the body is not JSON");
    };
    let stream = body
        .get("StreamName")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            body.get("StreamARN")
                .and_then(serde_json::Value::as_str)
                .and_then(|arn| arn.rsplit('/').next())
        })
        .unwrap_or_default()
        .to_string();
    let mut state = lock(state);
    let Some(&shards) = state.streams.get(&stream) else {
        return error(
            400,
            "ResourceNotFoundException",
            &format!("Stream {stream} under account 000000000000 not found."),
        );
    };
    let response = match target.as_str() {
        "Kinesis_20131202.PutRecord" => match parse_record(&body) {
            Ok(entry) => {
                let (shard_id, sequence_number) = store(&mut state, &stream, shards, entry);
                MockResponse::json(
                    200,
                    &serde_json::json!({
                        "ShardId": shard_id,
                        "SequenceNumber": sequence_number,
                        "EncryptionType": "NONE",
                    }),
                )
            }
            Err(message) => error(400, "ValidationException", &message),
        },
        "Kinesis_20131202.PutRecords" => {
            let Some(entries) = body.get("Records").and_then(serde_json::Value::as_array) else {
                return error(400, "ValidationException", "Records is missing");
            };
            if entries.is_empty() || entries.len() > 500 {
                return error(
                    400,
                    "ValidationException",
                    "Records must have between 1 and 500 members",
                );
            }
            let parsed: Result<Vec<_>, String> = entries.iter().map(parse_record).collect();
            let parsed = match parsed {
                Ok(parsed) => parsed,
                Err(message) => return error(400, "ValidationException", &message),
            };
            let total: usize = parsed.iter().map(|(k, _, d)| k.len() + d.len()).sum();
            if total > 5 * 1024 * 1024 {
                return error(400, "InvalidArgumentException", "the request exceeds 5 MiB");
            }
            let mut failed = 0;
            let mut results = Vec::new();
            for entry in parsed {
                if let Some(code) = state.failing_records.pop_front() {
                    failed += 1;
                    results.push(serde_json::json!({
                        "ErrorCode": code,
                        "ErrorMessage": "injected per-record failure",
                    }));
                    continue;
                }
                let (shard_id, sequence_number) = store(&mut state, &stream, shards, entry);
                results.push(serde_json::json!({
                    "ShardId": shard_id,
                    "SequenceNumber": sequence_number,
                }));
            }
            MockResponse::json(
                200,
                &serde_json::json!({
                    "FailedRecordCount": failed,
                    "Records": results,
                    "EncryptionType": "NONE",
                }),
            )
        }
        _ => return error(400, "UnknownOperationException", "unknown target"),
    };
    if state.drop_after_store > 0 {
        state.drop_after_store -= 1;
        return MockResponse::reset();
    }
    response.header("content-type", "application/x-amz-json-1.1")
}

type Entry = (String, Option<String>, Vec<u8>);

fn parse_record(value: &serde_json::Value) -> Result<Entry, String> {
    let key = value
        .get("PartitionKey")
        .and_then(serde_json::Value::as_str)
        .ok_or("PartitionKey is missing")?;
    let chars = key.chars().count();
    if !(1..=256).contains(&chars) {
        return Err("PartitionKey must have 1 to 256 characters".to_string());
    }
    let data = value
        .get("Data")
        .and_then(serde_json::Value::as_str)
        .ok_or("Data is missing")?;
    let data = B64.decode(data).map_err(|_| "Data is not base64")?;
    if data.len() + key.len() > 1024 * 1024 {
        return Err("the record exceeds 1 MiB".to_string());
    }
    let explicit = value
        .get("ExplicitHashKey")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    if let Some(k) = &explicit
        && k.parse::<u128>().is_err()
    {
        return Err("ExplicitHashKey is not a number below 2^128".to_string());
    }
    Ok((key.to_string(), explicit, data))
}

fn store(state: &mut State, stream: &str, shards: u32, entry: Entry) -> (String, String) {
    let (partition_key, explicit_hash_key, data) = entry;
    let hash = match explicit_hash_key
        .as_deref()
        .and_then(|k| k.parse::<u128>().ok())
    {
        Some(h) => h,
        // FNV-1a, spread over 128 bits.
        None => {
            let mut h: u64 = 0xcbf2_9ce4_8422_2325;
            for b in partition_key.bytes() {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
            u128::from(h) << 64
        }
    };
    // Equal hash-key ranges per shard, as a new stream has.
    let shard = (((hash >> 64) * u128::from(shards)) >> 64) as u32;
    state.sequence += 1;
    let shard_id = format!("shardId-{shard:012}");
    let sequence_number = format!("4961{:052}", state.sequence);
    state.records.push(MockKinesisRecord {
        stream: stream.to_string(),
        shard_id: shard_id.clone(),
        sequence_number: sequence_number.clone(),
        partition_key,
        explicit_hash_key,
        data,
    });
    (shard_id, sequence_number)
}

/// `YYYYMMDDTHHMMSSZ` to a time.
fn parse_amz_date(stamp: &str) -> Option<SystemTime> {
    let bytes = stamp.as_bytes();
    if bytes.len() != 16 || bytes[8] != b'T' || bytes[15] != b'Z' {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i64> { stamp.get(range)?.parse().ok() };
    let (y, m, d) = (number(0..4)?, number(4..6)?, number(6..8)?);
    // Days from civil (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let seconds = days * 86_400 + number(9..11)? * 3600 + number(11..13)? * 60 + number(13..15)?;
    Some(UNIX_EPOCH + Duration::from_secs(u64::try_from(seconds).ok()?))
}

/// Recompute the SigV4 signature of `request`.
fn verify(identity: &Identity, request: &RecordedRequest) -> Result<(), MockResponse> {
    let denied = |message: &str| error(403, "InvalidSignatureException", message);
    let authorization = request
        .header("authorization")
        .ok_or_else(|| error(400, "MissingAuthenticationTokenException", "no signature"))?;
    let rest = authorization
        .strip_prefix("AWS4-HMAC-SHA256 ")
        .ok_or_else(|| denied("unsupported algorithm"))?;
    let mut credential = None;
    let mut signed_headers = None;
    let mut signature = None;
    for part in rest.split(',') {
        let part = part.trim();
        if let Some(v) = part.strip_prefix("Credential=") {
            credential = Some(v);
        } else if let Some(v) = part.strip_prefix("SignedHeaders=") {
            signed_headers = Some(v);
        } else if let Some(v) = part.strip_prefix("Signature=") {
            signature = Some(v);
        }
    }
    let (Some(credential), Some(signed_headers), Some(signature)) =
        (credential, signed_headers, signature)
    else {
        return Err(denied("malformed Authorization header"));
    };
    let scope: Vec<&str> = credential.split('/').collect();
    if scope.first() != Some(&identity.access_key.as_str()) {
        return Err(error(
            400,
            "UnrecognizedClientException",
            "The security token included in the request is invalid.",
        ));
    }
    if scope.get(2) != Some(&identity.region.as_str()) || scope.get(3) != Some(&"kinesis") {
        return Err(denied("wrong credential scope"));
    }
    let stamp = request
        .header("x-amz-date")
        .ok_or_else(|| denied("x-amz-date missing"))?;
    let time = parse_amz_date(stamp).ok_or_else(|| denied("bad x-amz-date"))?;
    let skew = match SystemTime::now().duration_since(time) {
        Ok(behind) => behind,
        Err(ahead) => ahead.duration(),
    };
    if skew > MAX_SKEW {
        return Err(denied("Signature expired"));
    }
    if !signed_headers.split(';').any(|h| h == "x-amz-target") {
        return Err(denied("x-amz-target must be signed"));
    }
    let mut headers = Headers::new();
    for name in signed_headers.split(';') {
        let value = request
            .header(name)
            .ok_or_else(|| denied("a signed header is missing"))?;
        headers
            .insert(name, value)
            .map_err(|_| denied("bad signed header"))?;
    }
    let host = request.header("host").ok_or_else(|| denied("no host"))?;
    let url = format!("http://{host}{}", request.path());
    let signer = SigV4Signer::new(
        Credentials::new(&identity.access_key, &identity.secret),
        &identity.region,
        "kinesis",
    )
    .map_err(|_| denied("signer"))?;
    let details = signer
        .sign_headers(Method::Post, &url, &mut headers, request.body(), time)
        .map_err(|_| denied("cannot recompute the signature"))?;
    let same = details.signed_headers() == signed_headers
        && details.signature().len() == signature.len()
        && details
            .signature()
            .bytes()
            .zip(signature.bytes())
            .fold(0_u8, |acc, (a, b)| acc | (a ^ b))
            == 0;
    if same {
        Ok(())
    } else {
        Err(denied(
            "The request signature we calculated does not match the signature you provided.",
        ))
    }
}
