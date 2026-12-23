//! A client for trustless HTTP gateways (`application/vnd.ipld.raw` and
//! `application/vnd.ipld.car`).

use legalis_crypto::multiformats::Cid;
use tokio::time::Instant;

use super::auth::IpfsAuth;
use super::body::{Body, Timing, build_url, normalize_base, send};
use super::error::limit;
use super::options::{ReadLimits, Verification};
use super::reader::{CarStream, FileReader, Source, verify_block};
use super::rpc::{api_error, build_http};
use crate::error::NetError;
use crate::http::HttpClientOptions;

/// The `Accept` value for a CAR: version 1, depth-first, with duplicates.
pub const CAR_ACCEPT: &str = "application/vnd.ipld.car; version=1; order=dfs; dups=y";

/// The `Accept` value for a raw block.
pub const RAW_ACCEPT: &str = "application/vnd.ipld.raw";

/// A client for a trustless gateway (the IPFS Trustless Gateway
/// specification): blocks with `?format=raw`, whole files as CARs with
/// `?format=car`. Nothing the gateway sends is trusted: every block is
/// verified against its CID before its bytes reach the caller.
///
/// ```no_run
/// # async fn run() -> Result<(), legalis_net::NetError> {
/// use legalis_net::HttpClientOptions;
/// use legalis_net::ipfs::{GatewayClient, Verification, parse_cid};
///
/// let gateway = GatewayClient::new(&HttpClientOptions::new(), "https://trustless-gateway.link")?;
/// let cid = parse_cid("bafkreifjjcie6lypi6ny7amxnfftagclbuxndqonfipmb64f2km2devei4")?;
/// let bytes = gateway.cat(&cid, Verification::Verify).await?.read_to_end().await?;
/// assert_eq!(bytes, b"hello world\n");
/// # Ok(()) }
/// ```
#[derive(Clone)]
pub struct GatewayClient {
    http: reqwest::Client,
    base: String,
    auth: Option<IpfsAuth>,
    limits: ReadLimits,
    post_quantum_required: bool,
}

impl std::fmt::Debug for GatewayClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayClient")
            .field("base", &crate::redact::redact_url(&self.base))
            .field("auth", &self.auth)
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

impl GatewayClient {
    /// A client for the gateway at `base_url` (requests go to
    /// `{base_url}/ipfs/{cid}`).
    ///
    /// # Errors
    ///
    /// As for [`super::KuboClient::new`].
    pub fn new(options: &HttpClientOptions, base_url: &str) -> Result<Self, NetError> {
        let (http, post_quantum_required) = build_http(options)?;
        Ok(Self {
            http,
            base: normalize_base(base_url)?,
            auth: None,
            limits: ReadLimits::new(),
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

    /// The read limits.
    pub fn read_limits(&self) -> &ReadLimits {
        &self.limits
    }

    fn timing(&self) -> Timing {
        Timing {
            idle: self.limits.idle_timeout_value(),
            total: self.limits.total_timeout_value(),
            post_quantum_required: self.post_quantum_required,
        }
    }

    /// GET the CID, ending by `deadline` (the deadline of a whole read)
    /// when there is one.
    async fn get(
        &self,
        cid: &Cid,
        format: Option<&str>,
        accept: &str,
        limit_bytes: u64,
        deadline: Option<Instant>,
    ) -> Result<Body, NetError> {
        let query: Vec<(&str, String)> = match format {
            Some(format) => vec![("format", format.to_string())],
            None => Vec::new(),
        };
        let url = build_url(&self.base, &format!("/ipfs/{cid}"), &query);
        let timing = match deadline {
            Some(deadline) => self.timing().until(deadline, &url)?,
            None => self.timing(),
        };
        let mut request = self.http.get(&url).header("accept", accept);
        if let Some(auth) = &self.auth {
            request = auth.apply(request)?;
        }
        let response = send(request, &url, &timing).await?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let mut body = Body::new(response, &url, u64::MAX, &timing)?;
            return Err(api_error(status, &mut body).await);
        }
        Body::new(response, &url, limit_bytes, &timing)
    }

    /// The block without checking (the caller verifies), ending by
    /// `deadline` when there is one.
    pub(crate) async fn fetch_block(
        &self,
        cid: &Cid,
        deadline: Option<Instant>,
    ) -> Result<Vec<u8>, NetError> {
        let max = self.limits.max_block_size_value();
        let mut body = self
            .get(cid, Some("raw"), RAW_ACCEPT, max, deadline)
            .await
            .map_err(|e| as_limit(e, max))?;
        body.read_all().await.map_err(|e| as_limit(e, max))
    }

    /// The block `cid`, verified. Identity CIDs are answered locally.
    ///
    /// # Errors
    ///
    /// [`super::IpfsError::CidMismatch`], [`super::IpfsError::Unverifiable`],
    /// [`super::IpfsError::LimitExceeded`], transport errors, and
    /// [`super::IpfsError::Api`] for an error status.
    pub async fn block(&self, cid: &Cid) -> Result<Vec<u8>, NetError> {
        if cid.hash().is_identity() {
            return Ok(cid.hash().digest().to_vec());
        }
        let data = self.fetch_block(cid, None).await?;
        verify_block(cid, &data)?;
        Ok(data)
    }

    /// The file at `cid`. With [`Verification::Verify`] the gateway is asked
    /// for a CAR, which is walked here with every block verified (a block
    /// the CAR omits as a duplicate is served from the reader's cache of
    /// verified blocks, [`ReadLimits::block_cache`], or fetched again as a
    /// raw block when it did not fit). With [`Verification::TrustNode`]
    /// the gateway's deserialized response is returned unchecked. The whole
    /// read, from this call to the reader's last piece, ends by
    /// [`ReadLimits::total_timeout`].
    ///
    /// # Errors
    ///
    /// Transport errors and [`super::IpfsError::Api`] here; verification
    /// errors from the reader.
    pub async fn cat(&self, cid: &Cid, verification: Verification) -> Result<FileReader, NetError> {
        match verification {
            // An identity CID carries its content: nothing to fetch.
            Verification::Verify if cid.hash().is_identity() => Ok(FileReader::verified(
                Source::Gateway(Box::new(self.clone())),
                cid,
                self.limits.clone(),
                super::body::deadline_after(self.limits.total_timeout_value()),
            )),
            Verification::Verify => {
                // One deadline for the CAR, the walk and every block
                // fetched again.
                let deadline = super::body::deadline_after(self.limits.total_timeout_value());
                let body = self
                    .get(cid, Some("car"), CAR_ACCEPT, u64::MAX, Some(deadline))
                    .await?;
                let duplicates = body
                    .header("content-type")
                    .is_some_and(|value| value.replace(' ', "").contains(";dups=y"));
                let car = CarStream::open(
                    body,
                    cid,
                    self.limits.clone(),
                    duplicates,
                    Some(Source::Gateway(Box::new(self.clone()))),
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
                let max = self.limits.max_file_size_value();
                let body = self
                    .get(cid, None, "application/octet-stream", max, None)
                    .await?;
                Ok(FileReader::trusted(body, cid, max))
            }
        }
    }

    /// The file at `cid`, verified, one raw-block request per distinct
    /// block (blocks linked again are served from the reader's cache, see
    /// [`ReadLimits::block_cache`]). The read's deadline,
    /// [`ReadLimits::total_timeout`], starts now.
    pub fn cat_blocks(&self, cid: &Cid) -> FileReader {
        FileReader::verified(
            Source::Gateway(Box::new(self.clone())),
            cid,
            self.limits.clone(),
            super::body::deadline_after(self.limits.total_timeout_value()),
        )
    }

    /// The whole file at `cid`, verified.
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
}

fn as_limit(error: NetError, max: u64) -> NetError {
    match error {
        NetError::TooLarge { .. } => limit("block bytes", max),
        other => other,
    }
}
