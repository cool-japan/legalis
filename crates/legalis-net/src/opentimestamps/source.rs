//! Where block headers come from: an Esplora-style HTTP API or a Bitcoin
//! Core JSON-RPC endpoint.

use std::fmt;

use super::bitcoin::{BlockHash, BlockHeader};
use super::error::header_source;
use crate::error::NetError;
use crate::http::{HttpClient, Request};
use crate::jsonrpc::JsonRpcClient;
use crate::redact::redact_url;

/// Largest answer read from an Esplora endpoint (a header is 160 hex
/// digits).
const MAX_ESPLORA_REPLY: u64 = 1024;

#[derive(Clone)]
enum Kind {
    Esplora { http: Box<HttpClient>, base: String },
    BitcoinCore { rpc: Box<JsonRpcClient> },
}

/// One source of Bitcoin block headers by height.
///
/// - [`HeaderSource::esplora`]: an Esplora-style REST API (for example
///   `https://blockstream.info/api` or `https://mempool.space/api`):
///   `GET {base}/block-height/{height}`, then
///   `GET {base}/block/{hash}/header`, and `GET {base}/blocks/tip/height`
///   for confirmations.
/// - [`HeaderSource::bitcoin_core`]: a Bitcoin Core node through the
///   crate's [`JsonRpcClient`]: `getblockhash`, `getblockheader <hash>
///   false` and `getblockcount`. Bitcoin Core 28 or later is required:
///   older versions answer JSON-RPC 2.0 requests in the 1.0 envelope,
///   which the client refuses as a protocol error.
///
/// Every header is checked before use: it must be 80 bytes, hash to the
/// block hash the source named for the height, and carry valid proof of
/// work (see [`super::BlockHeader::check_proof_of_work`]).
///
/// ```
/// use legalis_net::HttpClientOptions;
/// use legalis_net::http::HttpClient;
/// use legalis_net::opentimestamps::HeaderSource;
///
/// let http = HttpClient::new(&HttpClientOptions::new())?;
/// let source = HeaderSource::esplora(http, "https://blockstream.info/api")?;
/// assert_eq!(source.name(), "esplora https://blockstream.info/api");
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Clone)]
pub struct HeaderSource {
    kind: Kind,
    name: String,
}

impl fmt::Debug for HeaderSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HeaderSource")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl HeaderSource {
    /// An Esplora-style REST API at `base_url` (without a trailing
    /// `/block-height`). Redirects are not followed.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidUrl`] for an unusable URL; the errors of
    /// [`HttpClient::without_redirects`].
    pub fn esplora(http: HttpClient, base_url: &str) -> Result<Self, NetError> {
        let base = base_url.trim_end_matches('/').to_string();
        Request::get(&format!("{base}/blocks/tip/height"))?;
        Ok(Self {
            name: format!("esplora {}", redact_url(&base)),
            kind: Kind::Esplora {
                http: Box::new(http.without_redirects()?),
                base,
            },
        })
    }

    /// A Bitcoin Core node, called through `rpc` (configure its URL and
    /// `Authorization` header there). `label` names the source in results
    /// and errors; it must not contain credentials.
    pub fn bitcoin_core(rpc: JsonRpcClient, label: &str) -> Self {
        Self {
            name: format!("bitcoind {label}"),
            kind: Kind::BitcoinCore { rpc: Box::new(rpc) },
        }
    }

    /// The name used in results and errors.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The header of the block at `height` and the hash the source named
    /// for it, after checking that the header hashes to that name.
    ///
    /// # Errors
    ///
    /// [`super::OtsError::HeaderSource`] for an answer that is not a valid
    /// header for the height; transport, status and JSON-RPC errors.
    pub async fn header_at(&self, height: u32) -> Result<BlockHeader, NetError> {
        let (hash_text, header_text) = match &self.kind {
            Kind::Esplora { http, base } => {
                let hash = esplora_text(http, &format!("{base}/block-height/{height}")).await?;
                BlockHash::from_display_hex(&hash)
                    .map_err(|e| header_source(&self.name, format!("block hash: {e}")))?;
                let header =
                    esplora_text(http, &format!("{base}/block/{}/header", hash.trim())).await?;
                (hash, header)
            }
            Kind::BitcoinCore { rpc } => {
                let hash: String = rpc.call("getblockhash", [height]).await?;
                BlockHash::from_display_hex(&hash)
                    .map_err(|e| header_source(&self.name, format!("block hash: {e}")))?;
                let header: String = rpc.call("getblockheader", (hash.as_str(), false)).await?;
                (hash, header)
            }
        };
        let named = BlockHash::from_display_hex(&hash_text)
            .map_err(|e| header_source(&self.name, format!("block hash: {e}")))?;
        let header = BlockHeader::from_hex(&header_text)
            .map_err(|e| header_source(&self.name, format!("header: {e}")))?;
        if header.block_hash() != named {
            return Err(header_source(
                &self.name,
                format!(
                    "the header for height {height} hashes to {}, not to the named {named}",
                    header.block_hash()
                ),
            ));
        }
        Ok(header)
    }

    /// The height of the source's best block.
    ///
    /// # Errors
    ///
    /// As for [`Self::header_at`].
    pub async fn tip_height(&self) -> Result<u64, NetError> {
        match &self.kind {
            Kind::Esplora { http, base } => {
                let text = esplora_text(http, &format!("{base}/blocks/tip/height")).await?;
                text.trim()
                    .parse::<u64>()
                    .map_err(|_| header_source(&self.name, "the tip height is not a number"))
            }
            Kind::BitcoinCore { rpc } => rpc.call("getblockcount", ()).await,
        }
    }
}

async fn esplora_text(http: &HttpClient, url: &str) -> Result<String, NetError> {
    let request = Request::get(url)?
        .header("accept", "text/plain")?
        .max_response_bytes(MAX_ESPLORA_REPLY);
    let response = http.send(request).await?;
    let text = response.text()?;
    Ok(text.trim().to_string())
}
