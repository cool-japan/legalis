//! The Kubo RPC client (`/api/v0`).

use std::sync::Arc;

use legalis_crypto::HashAlgorithm;
use legalis_crypto::multiformats::{Cid, Multicodec};
use serde::Deserialize;
use tokio::time::Instant;

use super::auth::IpfsAuth;
use super::body::{Body, Timing, build_url, normalize_base, send};
use super::dagjson::to_dag_json;
use super::error::{IpfsError, limit, malformed, mismatch};
use super::options::{ReadLimits, Verification, kubo_hash_name};
use super::reader::{CarStream, FileReader, Source, same_block, verify_block};
use crate::error::NetError;
use crate::http::{HttpClientOptions, OsRandom, RandomSource};

/// Largest Kubo error body read.
const MAX_ERROR_BODY: u64 = 64 * 1024;

/// A verified block fetched by [`KuboClient::dag_get`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DagBlock {
    /// The CID asked for.
    pub cid: Cid,
    /// The block's bytes, verified against `cid`.
    pub data: Vec<u8>,
}

impl DagBlock {
    /// The block as dag-json text, from the verified bytes: dag-cbor,
    /// dag-pb and raw blocks are transcoded locally to canonical dag-json;
    /// a dag-json block is returned verbatim after a check (valid JSON,
    /// nesting bounded by [`super::MAX_DAG_CBOR_DEPTH`], well-formed links
    /// and bytes), without re-encoding, so its key order and whitespace are
    /// whatever the block has.
    ///
    /// # Errors
    ///
    /// [`IpfsError::Malformed`] for a block that is not valid in its
    /// codec; [`IpfsError::Unsupported`] for other codecs.
    pub fn to_dag_json(&self) -> Result<String, NetError> {
        to_dag_json(&self.cid, &self.data)
    }
}

/// The size of a block, from [`KuboClient::block_stat`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BlockStat {
    /// The block's CID as the node reported it (the same block as asked).
    pub cid: Cid,
    /// The size in bytes, measured on the verified block.
    pub size: u64,
}

/// Which pins [`KuboClient::pin_ls`] lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum PinKind {
    /// Every pin.
    #[default]
    All,
    /// Pins of whole DAGs.
    Recursive,
    /// Pins of single blocks.
    Direct,
    /// Blocks pinned because a recursive pin covers them.
    Indirect,
}

impl PinKind {
    fn name(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Recursive => "recursive",
            Self::Direct => "direct",
            Self::Indirect => "indirect",
        }
    }

    fn parse(text: &str) -> Result<Self, NetError> {
        // Kubo writes "indirect through <cid>" for indirect pins.
        Ok(match text.split_whitespace().next().unwrap_or_default() {
            "recursive" => Self::Recursive,
            "direct" => Self::Direct,
            "indirect" => Self::Indirect,
            other => return Err(malformed("pin ls answer", format!("pin type {other:?}"))),
        })
    }
}

/// One entry of [`KuboClient::pin_ls`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Pin {
    /// The pinned CID.
    pub cid: Cid,
    /// How it is pinned.
    pub kind: PinKind,
}

/// The node's `version` answer (as reported; not verifiable).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NodeVersion {
    /// Kubo's version.
    pub version: String,
    /// The git commit.
    pub commit: String,
    /// The repository version.
    pub repo: String,
    /// The operating system and architecture.
    pub system: String,
    /// The Go version.
    pub golang: String,
}

/// The node's `id` answer (as reported; not verifiable).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NodeIdentity {
    /// The peer ID.
    pub id: String,
    /// The base64 public key.
    pub public_key: String,
    /// The listen addresses.
    pub addresses: Vec<String>,
    /// The agent string.
    pub agent_version: String,
}

#[derive(Deserialize)]
struct KuboErrorJson {
    #[serde(rename = "Message")]
    message: String,
    #[serde(rename = "Code")]
    code: Option<i64>,
}

#[derive(Deserialize)]
struct VersionJson {
    #[serde(rename = "Version", default)]
    version: String,
    #[serde(rename = "Commit", default)]
    commit: String,
    #[serde(rename = "Repo", default)]
    repo: String,
    #[serde(rename = "System", default)]
    system: String,
    #[serde(rename = "Golang", default)]
    golang: String,
}

#[derive(Deserialize)]
struct IdJson {
    #[serde(rename = "ID")]
    id: String,
    #[serde(rename = "PublicKey", default)]
    public_key: String,
    #[serde(rename = "Addresses", default)]
    addresses: Option<Vec<String>>,
    #[serde(rename = "AgentVersion", default)]
    agent_version: String,
}

#[derive(Deserialize)]
struct KeySizeJson {
    #[serde(rename = "Key")]
    key: String,
    #[serde(rename = "Size")]
    size: u64,
}

#[derive(Deserialize)]
struct PinsJson {
    #[serde(rename = "Pins", default)]
    pins: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct PinLsJson {
    #[serde(rename = "Keys", default)]
    keys: Option<std::collections::BTreeMap<String, PinTypeJson>>,
}

#[derive(Deserialize)]
struct PinTypeJson {
    #[serde(rename = "Type")]
    kind: String,
}

#[derive(Deserialize)]
struct DagPutJson {
    #[serde(rename = "Cid")]
    cid: DagLinkJson,
}

#[derive(Deserialize)]
struct DagLinkJson {
    #[serde(rename = "/")]
    link: String,
}

pub(crate) fn parse_cid(text: &str, what: &str) -> Result<Cid, NetError> {
    Cid::parse_allowing_identity(text).map_err(|e| super::dagpb::cid_error(what, e))
}

pub(crate) fn parse_json<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
    what: &str,
) -> Result<T, NetError> {
    serde_json::from_slice(bytes).map_err(|e| malformed(what, e.to_string()))
}

/// A client for a Kubo node's RPC API.
///
/// Every byte this client returns for a CID is checked against that CID:
/// blocks directly, files by walking their DAG ([`FileReader`]), and the
/// CIDs the node reports for `add`, `block put` and `dag put` are
/// recomputed locally. Only [`Verification::TrustNode`] (for
/// [`Self::cat`] and [`Self::dag_get_json`]) skips this.
///
/// The RPC API is administrative: anyone who can reach it controls the
/// node. Expose it only on loopback or behind authentication
/// ([`Self::auth`]).
///
/// ```no_run
/// # async fn run() -> Result<(), legalis_net::NetError> {
/// use legalis_net::HttpClientOptions;
/// use legalis_net::ipfs::{AddOptions, KuboClient, Verification};
///
/// let kubo = KuboClient::new(&HttpClientOptions::new(), "http://127.0.0.1:5001")?;
/// let added = kubo.add(b"statute text", &AddOptions::new()).await?;
/// let bytes = kubo.cat(&added.cid, Verification::Verify).await?.read_to_end().await?;
/// assert_eq!(bytes, b"statute text");
/// # Ok(()) }
/// ```
#[derive(Clone)]
pub struct KuboClient {
    pub(crate) http: reqwest::Client,
    pub(crate) base: String,
    pub(crate) auth: Option<IpfsAuth>,
    pub(crate) limits: ReadLimits,
    pub(crate) random: Arc<dyn RandomSource>,
    pub(crate) post_quantum_required: bool,
}

impl std::fmt::Debug for KuboClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KuboClient")
            .field("base", &crate::redact::redact_url(&self.base))
            .field("auth", &self.auth)
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

pub(crate) fn build_http(options: &HttpClientOptions) -> Result<(reqwest::Client, bool), NetError> {
    let options = options.clone().no_timeout().max_redirects(0);
    let config = options.rustls_config()?;
    let post_quantum_required = crate::tls::requires_post_quantum(&config);
    Ok((options.build()?, post_quantum_required))
}

impl KuboClient {
    /// A client for the node at `base_url` (for example
    /// `http://127.0.0.1:5001`).
    ///
    /// The transport comes from `options` (TLS, proxies, connect timeout);
    /// its whole-request timeout is replaced by [`ReadLimits`]' idle and
    /// total timeouts, and redirects are not followed.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] for an unusable URL, and the errors of
    /// [`HttpClientOptions::build`].
    pub fn new(options: &HttpClientOptions, base_url: &str) -> Result<Self, NetError> {
        let (http, post_quantum_required) = build_http(options)?;
        Ok(Self {
            http,
            base: normalize_base(base_url)?,
            auth: None,
            limits: ReadLimits::new(),
            random: Arc::new(OsRandom),
            post_quantum_required,
        })
    }

    /// Authenticate every request.
    pub fn auth(mut self, auth: IpfsAuth) -> Self {
        self.auth = Some(auth);
        self
    }

    /// Replace the read limits.
    pub fn limits(mut self, limits: ReadLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Randomness for multipart boundaries.
    pub fn random_source(mut self, random: Arc<dyn RandomSource>) -> Self {
        self.random = random;
        self
    }

    /// The read limits.
    pub fn read_limits(&self) -> &ReadLimits {
        &self.limits
    }

    pub(crate) fn timing(&self) -> Timing {
        Timing {
            idle: self.limits.idle_timeout_value(),
            total: self.limits.total_timeout_value(),
            post_quantum_required: self.post_quantum_required,
        }
    }

    pub(crate) fn url(&self, command: &str, query: &[(&str, String)]) -> String {
        build_url(&self.base, &format!("/api/v0/{command}"), query)
    }

    pub(crate) fn request(&self, url: &str) -> Result<reqwest::RequestBuilder, NetError> {
        let request = self.http.post(url);
        match &self.auth {
            Some(auth) => auth.apply(request),
            None => Ok(request),
        }
    }

    /// Send a prepared request and check the status.
    pub(crate) async fn execute(
        &self,
        request: reqwest::RequestBuilder,
        url: &str,
        limit_bytes: u64,
    ) -> Result<Body, NetError> {
        self.execute_timed(request, url, limit_bytes, &self.timing())
            .await
    }

    /// As [`Self::execute`], within `timing`.
    async fn execute_timed(
        &self,
        request: reqwest::RequestBuilder,
        url: &str,
        limit_bytes: u64,
        timing: &Timing,
    ) -> Result<Body, NetError> {
        let response = send(request, url, timing).await?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let mut body = Body::new(response, url, u64::MAX, timing)?;
            return Err(api_error(status, &mut body).await);
        }
        Body::new(response, url, limit_bytes, timing)
    }

    /// POST `command` without a body.
    pub(crate) async fn call(
        &self,
        command: &str,
        query: &[(&str, String)],
        limit_bytes: u64,
    ) -> Result<Body, NetError> {
        self.call_until(command, query, limit_bytes, None).await
    }

    /// POST `command` without a body, ending by `deadline` (the deadline
    /// of a whole read) when there is one.
    pub(crate) async fn call_until(
        &self,
        command: &str,
        query: &[(&str, String)],
        limit_bytes: u64,
        deadline: Option<Instant>,
    ) -> Result<Body, NetError> {
        let url = self.url(command, query);
        let timing = match deadline {
            Some(deadline) => self.timing().until(deadline, &url)?,
            None => self.timing(),
        };
        let request = self.request(&url)?;
        self.execute_timed(request, &url, limit_bytes, &timing)
            .await
    }

    async fn call_json<T: serde::de::DeserializeOwned>(
        &self,
        command: &str,
        query: &[(&str, String)],
    ) -> Result<T, NetError> {
        let mut body = self
            .call(command, query, self.limits.max_response_value())
            .await?;
        let bytes = body.read_all().await?;
        parse_json(&bytes, command)
    }

    /// `version`.
    ///
    /// # Errors
    ///
    /// Transport errors, [`IpfsError::Api`], [`IpfsError::Malformed`].
    pub async fn version(&self) -> Result<NodeVersion, NetError> {
        let json: VersionJson = self.call_json("version", &[]).await?;
        Ok(NodeVersion {
            version: json.version,
            commit: json.commit,
            repo: json.repo,
            system: json.system,
            golang: json.golang,
        })
    }

    /// `id`.
    ///
    /// # Errors
    ///
    /// As for [`Self::version`].
    pub async fn id(&self) -> Result<NodeIdentity, NetError> {
        let json: IdJson = self.call_json("id", &[]).await?;
        Ok(NodeIdentity {
            id: json.id,
            public_key: json.public_key,
            addresses: json.addresses.unwrap_or_default(),
            agent_version: json.agent_version,
        })
    }

    /// `block/get` without checking (the caller verifies), ending by
    /// `deadline` when there is one.
    pub(crate) async fn fetch_block(
        &self,
        cid: &Cid,
        deadline: Option<Instant>,
    ) -> Result<Vec<u8>, NetError> {
        let mut body = self
            .call_until(
                "block/get",
                &[("arg", cid.to_string())],
                self.limits.max_block_size_value(),
                deadline,
            )
            .await
            .map_err(|e| {
                too_large_as_limit(e, "block bytes", self.limits.max_block_size_value())
            })?;
        body.read_all()
            .await
            .map_err(|e| too_large_as_limit(e, "block bytes", self.limits.max_block_size_value()))
    }

    /// `block/get`: the block, verified against `cid`. Identity CIDs are
    /// answered locally.
    ///
    /// # Errors
    ///
    /// [`IpfsError::CidMismatch`] when the node sends other bytes,
    /// [`IpfsError::Unverifiable`] for a hash function this crate does not
    /// provide, [`IpfsError::LimitExceeded`] above
    /// [`ReadLimits::max_block_size`], and transport and API errors.
    pub async fn block_get(&self, cid: &Cid) -> Result<Vec<u8>, NetError> {
        if cid.hash().is_identity() {
            return Ok(cid.hash().digest().to_vec());
        }
        let data = self.fetch_block(cid, None).await?;
        verify_block(cid, &data)?;
        Ok(data)
    }

    /// `block/stat`, checked by fetching and verifying the block: the size
    /// is that of the verified block, and must equal what the node reports.
    ///
    /// # Errors
    ///
    /// As for [`Self::block_get`]; [`IpfsError::Malformed`] when the
    /// node's reported size or key disagree with the block.
    pub async fn block_stat(&self, cid: &Cid) -> Result<BlockStat, NetError> {
        let json: KeySizeJson = self
            .call_json("block/stat", &[("arg", cid.to_string())])
            .await?;
        let reported = parse_cid(&json.key, "block stat key")?;
        if !same_block(&reported, cid) {
            return Err(mismatch(
                cid.to_string(),
                format!("the node answered for {reported}"),
            ));
        }
        let data = self.block_get(cid).await?;
        if data.len() as u64 != json.size {
            return Err(malformed(
                "block stat answer",
                format!(
                    "the node reports {} bytes, the block has {}",
                    json.size,
                    data.len()
                ),
            ));
        }
        Ok(BlockStat {
            cid: reported,
            size: json.size,
        })
    }

    /// `block/put`: store `data` as a block of `codec`, hashed with `hash`.
    /// The CID the node returns must name the same block as the CID
    /// computed here (the CID version may differ).
    ///
    /// # Errors
    ///
    /// [`IpfsError::Unsupported`] for a hash Kubo is not asked for here,
    /// [`IpfsError::CidMismatch`] for a wrong CID, and transport and API
    /// errors.
    pub async fn block_put(
        &self,
        data: &[u8],
        codec: Multicodec,
        hash: HashAlgorithm,
    ) -> Result<Cid, NetError> {
        if data.len() as u64 > self.limits.max_block_size_value() {
            return Err(limit("block bytes", self.limits.max_block_size_value()));
        }
        let expected =
            Cid::compute_v1(codec, hash, data).map_err(|e| super::dagpb::cid_error("block", e))?;
        let query = [
            ("cid-codec", codec.name().to_string()),
            ("mhtype", kubo_hash_name(hash).to_string()),
            ("pin", "false".to_string()),
        ];
        let json: KeySizeJson = self.upload_json("block/put", &query, data).await?;
        let returned = parse_cid(&json.key, "block put key")?;
        if !same_block(&returned, &expected) {
            return Err(mismatch(
                returned.to_string(),
                format!("the data hashes to {expected}"),
            ));
        }
        Ok(returned)
    }

    /// `dag/get` without transcoding: the raw block, verified.
    ///
    /// # Errors
    ///
    /// As for [`Self::block_get`].
    pub async fn dag_get(&self, cid: &Cid) -> Result<DagBlock, NetError> {
        Ok(DagBlock {
            cid: cid.clone(),
            data: self.block_get(cid).await?,
        })
    }

    /// The node as dag-json text. With [`Verification::Verify`] the block is
    /// fetched, verified and transcoded here ([`DagBlock::to_dag_json`]);
    /// with [`Verification::TrustNode`] the node's own `dag/get` answer is
    /// returned unchecked.
    ///
    /// # Errors
    ///
    /// As for [`Self::dag_get`] and [`DagBlock::to_dag_json`].
    pub async fn dag_get_json(
        &self,
        cid: &Cid,
        verification: Verification,
    ) -> Result<String, NetError> {
        match verification {
            Verification::Verify => self.dag_get(cid).await?.to_dag_json(),
            Verification::TrustNode => {
                let query = [
                    ("arg", cid.to_string()),
                    ("output-codec", "dag-json".to_string()),
                ];
                let mut body = self
                    .call("dag/get", &query, self.limits.max_response_value())
                    .await?;
                let bytes = body.read_all().await?;
                String::from_utf8(bytes).map_err(|_| malformed("dag get answer", "not UTF-8"))
            }
        }
    }

    /// `dag/put` of a block already in its canonical encoding (`codec` is
    /// both input and store codec). The node's CID must equal the CID
    /// computed here, so a node that re-encoded the input (because it was
    /// not canonical) is reported as [`IpfsError::CidMismatch`].
    ///
    /// # Errors
    ///
    /// As for [`Self::block_put`].
    pub async fn dag_put(
        &self,
        data: &[u8],
        codec: Multicodec,
        hash: HashAlgorithm,
    ) -> Result<Cid, NetError> {
        if data.len() as u64 > self.limits.max_block_size_value() {
            return Err(limit("block bytes", self.limits.max_block_size_value()));
        }
        let expected =
            Cid::compute_v1(codec, hash, data).map_err(|e| super::dagpb::cid_error("block", e))?;
        let query = [
            ("store-codec", codec.name().to_string()),
            ("input-codec", codec.name().to_string()),
            ("hash", kubo_hash_name(hash).to_string()),
            ("pin", "false".to_string()),
        ];
        let json: DagPutJson = self.upload_json("dag/put", &query, data).await?;
        let returned = parse_cid(&json.cid.link, "dag put CID")?;
        if !same_block(&returned, &expected) {
            return Err(mismatch(
                returned.to_string(),
                format!(
                    "the data hashes to {expected}; the node re-encoded input that was not canonical {}",
                    codec.name()
                ),
            ));
        }
        Ok(returned)
    }

    async fn pins(&self, command: &str, cid: &Cid, recursive: bool) -> Result<Vec<Cid>, NetError> {
        let query = [
            ("arg", cid.to_string()),
            ("recursive", recursive.to_string()),
        ];
        let json: PinsJson = self.call_json(command, &query).await?;
        let pins = json
            .pins
            .unwrap_or_default()
            .iter()
            .map(|p| parse_cid(p, "pin"))
            .collect::<Result<Vec<_>, _>>()?;
        if !pins.iter().any(|p| same_block(p, cid)) {
            return Err(malformed(
                command,
                format!("the answer does not name {cid}"),
            ));
        }
        Ok(pins)
    }

    /// `pin/add`; the node must confirm the CID.
    ///
    /// # Errors
    ///
    /// Transport and API errors; [`IpfsError::Malformed`] when the answer
    /// does not name `cid`.
    pub async fn pin_add(&self, cid: &Cid, recursive: bool) -> Result<Vec<Cid>, NetError> {
        self.pins("pin/add", cid, recursive).await
    }

    /// `pin/rm`; the node must confirm the CID.
    ///
    /// # Errors
    ///
    /// As for [`Self::pin_add`].
    pub async fn pin_rm(&self, cid: &Cid, recursive: bool) -> Result<Vec<Cid>, NetError> {
        self.pins("pin/rm", cid, recursive).await
    }

    /// `pin/ls`, optionally for one CID (Kubo answers an API error when that
    /// CID is not pinned).
    ///
    /// # Errors
    ///
    /// Transport and API errors; [`IpfsError::Malformed`].
    pub async fn pin_ls(&self, cid: Option<&Cid>, kind: PinKind) -> Result<Vec<Pin>, NetError> {
        let mut query = vec![("type", kind.name().to_string())];
        if let Some(cid) = cid {
            query.push(("arg", cid.to_string()));
        }
        let json: PinLsJson = self.call_json("pin/ls", &query).await?;
        json.keys
            .unwrap_or_default()
            .iter()
            .map(|(key, value)| {
                Ok(Pin {
                    cid: parse_cid(key, "pin ls key")?,
                    kind: PinKind::parse(&value.kind)?,
                })
            })
            .collect()
    }

    /// The file at `cid`. With [`Verification::Verify`] the DAG is exported
    /// as a CAR (`dag/export`) and walked here, every block verified
    /// ([`FileReader`]); a block the DAG links again (the export sends it
    /// once) is served from the reader's cache of verified blocks
    /// ([`ReadLimits::block_cache`]), or fetched again with `block/get`
    /// when it did not fit. With [`Verification::TrustNode`] the node's
    /// `cat` output is returned unchecked. The whole read, from this call
    /// to the reader's last piece, ends by [`ReadLimits::total_timeout`].
    ///
    /// # Errors
    ///
    /// Transport and API errors here; verification errors from the reader.
    pub async fn cat(&self, cid: &Cid, verification: Verification) -> Result<FileReader, NetError> {
        match verification {
            // An identity CID carries its content: nothing to fetch.
            Verification::Verify if cid.hash().is_identity() => Ok(FileReader::verified(
                Source::Rpc(Box::new(self.clone())),
                cid,
                self.limits.clone(),
                super::body::deadline_after(self.limits.total_timeout_value()),
            )),
            Verification::Verify => {
                // One deadline for the export, the walk and every block
                // fetched again.
                let deadline = super::body::deadline_after(self.limits.total_timeout_value());
                let body = self
                    .call_until(
                        "dag/export",
                        &[("arg", cid.to_string())],
                        u64::MAX,
                        Some(deadline),
                    )
                    .await?;
                let car = CarStream::open(
                    body,
                    cid,
                    self.limits.clone(),
                    false,
                    Some(Source::Rpc(Box::new(self.clone()))),
                )
                .await?;
                Ok(FileReader::verified(
                    Source::Car(Box::new(car)),
                    cid,
                    self.limits.clone(),
                    deadline,
                ))
            }
            Verification::TrustNode => {
                let body = self
                    .call(
                        "cat",
                        &[("arg", cid.to_string())],
                        self.limits.max_file_size_value(),
                    )
                    .await?;
                Ok(FileReader::trusted(
                    body,
                    cid,
                    self.limits.max_file_size_value(),
                ))
            }
        }
    }

    /// The file at `cid`, verified, fetched one `block/get` per distinct
    /// block (blocks linked again are served from the reader's cache, see
    /// [`ReadLimits::block_cache`]). The read's deadline,
    /// [`ReadLimits::total_timeout`], starts now.
    ///
    /// # Errors
    ///
    /// None here; errors come from the reader.
    pub fn cat_blocks(&self, cid: &Cid) -> FileReader {
        FileReader::verified(
            Source::Rpc(Box::new(self.clone())),
            cid,
            self.limits.clone(),
            super::body::deadline_after(self.limits.total_timeout_value()),
        )
    }

    /// The whole file at `cid`, verified (bounded by
    /// [`ReadLimits::max_file_size`]).
    ///
    /// # Errors
    ///
    /// As for [`Self::cat`] and [`FileReader::read_to_end`].
    pub async fn cat_bytes(&self, cid: &Cid) -> Result<Vec<u8>, NetError> {
        self.cat(cid, Verification::Verify)
            .await?
            .read_to_end()
            .await
    }

    pub(crate) fn boundary(&self) -> Result<String, NetError> {
        let mut out = String::from("legalis-");
        for _ in 0..2 {
            let value = self
                .random
                .next_u64()
                .ok_or_else(|| NetError::protocol("the random source failed"))?;
            out.push_str(&format!("{value:016x}"));
        }
        Ok(out)
    }

    /// POST `data` as the multipart file field and parse the JSON answer.
    async fn upload_json<T: serde::de::DeserializeOwned>(
        &self,
        command: &str,
        query: &[(&str, String)],
        data: &[u8],
    ) -> Result<T, NetError> {
        let boundary = self.boundary()?;
        let (prefix, suffix) = multipart_frame(&boundary);
        let mut body = Vec::with_capacity(prefix.len() + data.len() + suffix.len());
        body.extend_from_slice(&prefix);
        body.extend_from_slice(data);
        body.extend_from_slice(&suffix);
        let url = self.url(command, query);
        let request = self
            .request(&url)?
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(body);
        let mut response = self
            .execute(request, &url, self.limits.max_response_value())
            .await?;
        let bytes = response.read_all().await?;
        parse_json(&bytes, command)
    }
}

/// The multipart prefix and suffix around one file field.
pub(crate) fn multipart_frame(boundary: &str) -> (Vec<u8>, Vec<u8>) {
    let prefix = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"file\"\r\nContent-Type: application/octet-stream\r\n\r\n"
    );
    let suffix = format!("\r\n--{boundary}--\r\n");
    (prefix.into_bytes(), suffix.into_bytes())
}

fn too_large_as_limit(error: NetError, what: &str, bound: u64) -> NetError {
    match error {
        NetError::TooLarge { .. } => limit(what, bound),
        other => other,
    }
}

/// The typed error for a non-2xx answer (Kubo's `{"Message", "Code",
/// "Type"}`, or the start of the body).
pub(crate) async fn api_error(status: u16, body: &mut Body) -> NetError {
    let mut bytes = Vec::new();
    while (bytes.len() as u64) < MAX_ERROR_BODY {
        match body.next_chunk().await {
            Ok(Some(chunk)) => bytes.extend_from_slice(&chunk),
            _ => break,
        }
    }
    bytes.truncate(MAX_ERROR_BODY as usize);
    let (message, code) = match serde_json::from_slice::<KuboErrorJson>(&bytes) {
        Ok(json) => (json.message, json.code),
        Err(_) => {
            let text = String::from_utf8_lossy(&bytes);
            let excerpt: String = text.chars().take(crate::http::BODY_EXCERPT_LIMIT).collect();
            (excerpt.trim().to_string(), None)
        }
    };
    IpfsError::Api {
        status,
        message,
        code,
    }
    .into()
}

#[cfg(test)]
mod answer_tests {
    //! Mutated valid Kubo answers through this module's answer types and
    //! the checks applied to them (CIDs, pin types).

    use proptest::prelude::*;

    use super::*;
    use crate::fuzz_support::one_mutated_text;

    const CID: &str = "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku";

    fn samples() -> Vec<Vec<u8>> {
        [
            serde_json::json!({ "Message": "merkledag: not found", "Code": 0, "Type": "error" }),
            serde_json::json!({ "Version": "0.38.1", "Commit": "", "Repo": "16", "System": "arm64/linux", "Golang": "go1.25" }),
            serde_json::json!({ "ID": "12D3KooWAbc", "PublicKey": "CAESIA==", "Addresses": ["/ip4/127.0.0.1/tcp/4001"], "AgentVersion": "kubo/0.38.1" }),
            serde_json::json!({ "Key": CID, "Size": 11 }),
            serde_json::json!({ "Pins": [CID] }),
            serde_json::json!({ "Keys": { CID: { "Type": "indirect through QmPZ9gcCEpqKTo6aq61g2nXGUhM4iCL3ewB6LDXZCtioEB" } } }),
            serde_json::json!({ "Cid": { "/": CID } }),
        ]
        .iter()
        .map(|v| v.to_string().into_bytes())
        .collect()
    }

    fn parse_all(body: &[u8]) {
        let _ = parse_json::<KuboErrorJson>(body, "t");
        let _ = parse_json::<VersionJson>(body, "t");
        let _ = parse_json::<IdJson>(body, "t");
        if let Ok(answer) = parse_json::<KeySizeJson>(body, "t") {
            let _ = parse_cid(&answer.key, "t");
        }
        if let Ok(answer) = parse_json::<PinsJson>(body, "t") {
            for pin in answer.pins.unwrap_or_default() {
                let _ = parse_cid(&pin, "t");
            }
        }
        if let Ok(answer) = parse_json::<PinLsJson>(body, "t") {
            for (key, value) in answer.keys.unwrap_or_default() {
                let _ = parse_cid(&key, "t");
                let _ = PinKind::parse(&value.kind);
            }
        }
        if let Ok(answer) = parse_json::<DagPutJson>(body, "t") {
            let _ = parse_cid(&answer.cid.link, "t");
        }
        let _ = super::super::add::reported_root(body);
    }

    #[test]
    fn samples_parse() {
        let samples = samples();
        assert!(parse_json::<KuboErrorJson>(&samples[0], "t").is_ok());
        assert!(parse_json::<VersionJson>(&samples[1], "t").is_ok());
        assert!(parse_json::<IdJson>(&samples[2], "t").is_ok());
        assert!(parse_json::<KeySizeJson>(&samples[3], "t").is_ok());
        assert!(parse_json::<PinsJson>(&samples[4], "t").is_ok());
        assert!(parse_json::<PinLsJson>(&samples[5], "t").is_ok());
        assert!(parse_json::<DagPutJson>(&samples[6], "t").is_ok());
        let add = format!(
            "{{\"Name\":\"f\",\"Bytes\":3}}\n{{\"Name\":\"f\",\"Hash\":\"{CID}\",\"Size\":\"3\"}}\n"
        );
        assert!(super::super::add::reported_root(add.as_bytes()).is_ok());
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        #[test]
        fn mutated_answers_never_panic(body in one_mutated_text(samples())) {
            parse_all(&body);
        }

        #[test]
        fn mutated_add_answers_never_panic(body in one_mutated_text(vec![
            format!("{{\"Name\":\"f\",\"Bytes\":3}}\n{{\"Name\":\"f\",\"Hash\":\"{CID}\",\"Size\":\"3\"}}\n").into_bytes(),
        ])) {
            let _ = super::super::add::reported_root(&body);
        }
    }
}
