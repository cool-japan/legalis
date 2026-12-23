//! IPFS: a Kubo RPC client and a trustless-gateway client that verify
//! every byte against its CID (feature `ipfs`).
//!
//! - [`KuboClient`]: `add` (streamed, with chosen CID version, hash, raw
//!   leaves and chunk size, its root CID recomputed here), `cat`,
//!   `block get / put / stat`, `dag get / put`, `pin add / rm / ls`, `id`
//!   and `version`.
//! - [`GatewayClient`]: raw blocks (`?format=raw`) and files as CARs
//!   (`?format=car`) from a trustless gateway.
//! - [`FileReader`]: the verified walk of a UnixFS file (dag-pb and UnixFS
//!   decoding with bounded depth, size and block count).
//! - [`UnixFsImporter`] / [`compute_cid`]: Kubo's import (fixed-size
//!   chunker, balanced layout of 174 links) reproduced locally.
//! - [`PbNode`], [`UnixFsData`], [`parse_car`]: the formats, parsed strictly.
//! - [`IpfsAuth`]: bearer, basic or custom-header credentials for hosted
//!   services.
//!
//! # Example
//!
//! Adding a file to a node and reading it back verified (here the crate's
//! mock node):
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), legalis_net::NetError> {
//! use legalis_net::ipfs::{AddOptions, KuboClient, Verification, compute_cid};
//! use legalis_net::test_util::ipfs::MockIpfsNode;
//! use legalis_crypto::multiformats::CidVersion;
//!
//! let node = MockIpfsNode::start()?;
//! let kubo = KuboClient::new(&node.client_options(), &node.rpc_url())?;
//! let options = AddOptions::new().cid_version(CidVersion::V1);
//! let added = kubo.add(b"statute 42 text", &options).await?;
//! assert_eq!(added.cid, compute_cid(b"statute 42 text", &options)?);
//! let read = kubo.cat(&added.cid, Verification::Verify).await?.read_to_end().await?;
//! assert_eq!(read, b"statute 42 text");
//! # Ok(())
//! # }
//! ```
//!
//! # Security model
//!
//! - **The node and the gateway are not trusted for content.** A block is
//!   returned only after it hashed to its CID; a file only through
//!   [`FileReader`], which verifies every block of the DAG and checks that
//!   the sizes declared by each node add up (`filesize` against data and
//!   `blocksizes`, each child against its parent's `blocksizes`). CARs must
//!   name the requested root and contain nothing outside the file.
//! - **Streaming reveals bytes before the end is checked.** Each piece
//!   from [`FileReader::next_chunk`] comes from a verified block, but a
//!   later block may still fail; a caller that streams must discard what
//!   it received when the stream ends with an error.
//!   [`FileReader::read_to_end`] returns nothing unless the whole file
//!   verified.
//! - **CIDs reported by the node are recomputed.** `add` runs the same
//!   import locally ([`UnixFsImporter`]) on the bytes it sends and requires
//!   the node's root CID to be equal; `block put` and `dag put` compare the
//!   node's CID with the hash of the data.
//! - **Opting out is explicit.** [`Verification::TrustNode`] (for `cat` and
//!   `dag get` as dag-json) returns what the node sends unchecked; it is
//!   never a default. Without it, an answer that cannot be checked is
//!   [`IpfsError::Unverifiable`].
//! - **Hash functions.** SHA-256, SHA-512, SHA3-256, Keccak-256 and BLAKE3
//!   multihashes are verified (through `legalis-crypto`). Blocks under any
//!   other function (such as `blake2b-256`) are
//!   [`IpfsError::Unverifiable`]. Identity CIDs are answered from the CID.
//!   CIDs are only as strong as their hash; SHA-256 has no known practical
//!   attack, including from quantum computers beyond Grover's square-root
//!   speed-up.
//! - **Bounds.** [`ReadLimits`] bounds block size, DAG depth, file size,
//!   block count, out-of-order CAR data, JSON answers, the time without
//!   data, and the time of a request and of a whole file read (one
//!   deadline for the walk and every block it fetches). The parsers reject
//!   non-minimal varints, unknown fields, repeated fields and trailing
//!   bytes.
//! - **Repeated blocks cost one fetch.** A block the DAG links several
//!   times (a file of identical chunks, or a small "diamond" DAG built to
//!   force many requests) is kept, verified, while later visits still need
//!   it, within [`ReadLimits::block_cache`] bytes; only a block that does
//!   not fit is fetched again, and the read's deadline bounds that case.
//!   A file whose DAG expands to many blocks still costs local work up to
//!   [`ReadLimits::max_blocks`] and [`ReadLimits::max_file_size`].
//! - **The RPC API is administrative.** Whoever reaches it controls the
//!   node; expose it on loopback or behind [`IpfsAuth`]. Credentials are
//!   zeroized and never printed. Redirects are not followed.
//! - **Metadata is not verifiable.** `id`, `version` and the pin lists are
//!   the node's statements.
//!
//! # Not provided
//!
//! - UnixFS directories, HAMT shards and symbolic links are read as
//!   [`IpfsError::NotAFile`]; adding directories is not offered.
//! - The trickle layout and content-defined chunkers (Rabin, Buzhash) are
//!   not offered for `add`, because their result could not be recomputed
//!   here; only the fixed-size chunker with the balanced layout.
//! - Transcoding to dag-json is provided for dag-cbor, dag-pb and raw
//!   blocks; dag-json blocks are checked (JSON, bounded nesting, link and
//!   bytes forms) and returned verbatim, not re-encoded to canonical form;
//!   other codecs are [`IpfsError::Unsupported`].
//! - Peer-to-peer (bitswap, libp2p) access: this module talks HTTP to a
//!   node or a gateway.

mod add;
mod auth;
mod body;
mod car;
mod dagjson;
mod dagpb;
mod error;
#[cfg(test)]
mod fuzz_tests;
mod gateway;
mod importer;
mod options;
mod pb;
mod reader;
mod rpc;
mod unixfs;

pub use add::{AddResult, AddUpload};
pub use auth::IpfsAuth;
pub use car::{
    CarFile, MAX_CAR_HEADER, MAX_CAR_ROOTS, decode_car_header, encode_car_header,
    encode_car_section, parse_car,
};
pub use dagjson::{MAX_DAG_CBOR_DEPTH, MAX_DAG_CBOR_ITEMS};
pub use dagpb::{MAX_LINKS, PbLink, PbNode};
pub use error::IpfsError;
pub use gateway::{CAR_ACCEPT, GatewayClient, RAW_ACCEPT};
pub use importer::{Imported, ImportedBlock, UnixFsImporter, compute_cid};
pub use options::{
    AddOptions, BALANCED_MAX_LINKS, DEFAULT_CHUNK_SIZE, MAX_CHUNK_SIZE, ReadLimits, Verification,
};
pub use reader::{FileReader, verify_block};
pub use rpc::{BlockStat, DagBlock, KuboClient, NodeIdentity, NodeVersion, Pin, PinKind};
pub use unixfs::{MAX_BLOCKSIZES, UnixFsData, UnixFsType};

/// Parse a CID in any multibase (or a base58 CIDv0), identity CIDs
/// included.
///
/// # Errors
///
/// [`IpfsError::Malformed`] for text that is not a CID;
/// [`IpfsError::Unverifiable`] for a hash function this crate does not
/// provide.
pub fn parse_cid(text: &str) -> Result<legalis_crypto::multiformats::Cid, crate::NetError> {
    rpc::parse_cid(text, "CID")
}

/// The dag-json form of a verified block (see [`DagBlock::to_dag_json`]).
///
/// # Errors
///
/// [`IpfsError::Malformed`] or [`IpfsError::Unsupported`].
pub fn block_to_dag_json(
    cid: &legalis_crypto::multiformats::Cid,
    data: &[u8],
) -> Result<String, crate::NetError> {
    verify_block(cid, data)?;
    dagjson::to_dag_json(cid, data)
}
