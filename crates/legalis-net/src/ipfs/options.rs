//! Options shared by the IPFS clients.

use std::time::Duration;

use legalis_crypto::HashAlgorithm;
use legalis_crypto::multiformats::CidVersion;

use super::error::unsupported;
use crate::error::NetError;

/// Default UnixFS chunk size (256 KiB, Kubo's `size-262144`).
pub const DEFAULT_CHUNK_SIZE: usize = 262_144;

/// Largest chunk size Kubo accepts (1 MiB).
pub const MAX_CHUNK_SIZE: usize = 1024 * 1024;

/// Links per node of Kubo's balanced layout.
pub const BALANCED_MAX_LINKS: usize = 174;

/// Whether bytes returned to the caller must be checked against the CID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Verification {
    /// Check everything; an answer that cannot be checked is
    /// [`super::IpfsError::Unverifiable`]. The default.
    #[default]
    Verify,
    /// Trust the node or gateway: use its own `cat` / transcoding and
    /// return what it sends unchecked. Opt in only for a node you operate.
    TrustNode,
}

/// The multihash function for new blocks.
///
/// Only the functions this crate can verify are offered; Kubo's
/// `blake2b-256` and others are not.
pub(crate) fn kubo_hash_name(algorithm: HashAlgorithm) -> Result<&'static str, NetError> {
    Ok(match algorithm {
        HashAlgorithm::Sha256 => "sha2-256",
        HashAlgorithm::Sha512 => "sha2-512",
        HashAlgorithm::Sha3_256 => "sha3-256",
        HashAlgorithm::Keccak256 => "keccak-256",
        HashAlgorithm::Blake3 => "blake3",
        _ => return Err(unsupported(format!("hash function {algorithm}"))),
    })
}

/// Parameters of `add` (and of the local UnixFS importer that recomputes
/// the root CID).
///
/// Defaults are Kubo's: CIDv0, SHA-256, 256 KiB chunks, balanced layout,
/// raw leaves exactly when the CID version is 1, pinned.
///
/// ```
/// use legalis_net::ipfs::AddOptions;
/// use legalis_crypto::multiformats::CidVersion;
///
/// let options = AddOptions::new().cid_version(CidVersion::V1).chunk_size(1024)?;
/// assert!(options.uses_raw_leaves());
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddOptions {
    cid_version: CidVersion,
    raw_leaves: Option<bool>,
    hash: HashAlgorithm,
    chunk_size: usize,
    pin: bool,
}

impl Default for AddOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl AddOptions {
    /// Kubo's defaults.
    pub fn new() -> Self {
        Self {
            cid_version: CidVersion::V0,
            raw_leaves: None,
            hash: HashAlgorithm::Sha256,
            chunk_size: DEFAULT_CHUNK_SIZE,
            pin: true,
        }
    }

    /// The CID version (Kubo `--cid-version`).
    pub fn cid_version(mut self, version: CidVersion) -> Self {
        self.cid_version = version;
        self
    }

    /// Store leaves as `raw` blocks (Kubo `--raw-leaves`); by default only
    /// with CIDv1.
    pub fn raw_leaves(mut self, raw: bool) -> Self {
        self.raw_leaves = Some(raw);
        self
    }

    /// The hash function (Kubo `--hash`). With anything but SHA-256 the
    /// CID version must be 1.
    pub fn hash(mut self, hash: HashAlgorithm) -> Self {
        self.hash = hash;
        self
    }

    /// The fixed chunk size (Kubo `--chunker=size-N`).
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] outside `1..=`[`MAX_CHUNK_SIZE`].
    pub fn chunk_size(mut self, size: usize) -> Result<Self, NetError> {
        if size == 0 || size > MAX_CHUNK_SIZE {
            return Err(NetError::InvalidRequest {
                reason: format!("chunk size must be 1..={MAX_CHUNK_SIZE}"),
            });
        }
        self.chunk_size = size;
        Ok(self)
    }

    /// Pin the result (default `true`).
    pub fn pin(mut self, pin: bool) -> Self {
        self.pin = pin;
        self
    }

    /// The CID version.
    pub fn cid_version_value(&self) -> CidVersion {
        self.cid_version
    }

    /// Whether leaves are `raw` blocks.
    pub fn uses_raw_leaves(&self) -> bool {
        self.raw_leaves
            .unwrap_or(self.cid_version == CidVersion::V1)
    }

    /// The hash function.
    pub fn hash_value(&self) -> HashAlgorithm {
        self.hash
    }

    /// The chunk size.
    pub fn chunk_size_value(&self) -> usize {
        self.chunk_size
    }

    /// Whether the result is pinned.
    pub fn pins(&self) -> bool {
        self.pin
    }

    /// The CID version of dag-pb nodes: a hash other than SHA-256 needs
    /// CIDv1. (Raw leaves are always CIDv1, whatever this says.)
    pub(crate) fn effective_version(&self) -> CidVersion {
        if self.hash != HashAlgorithm::Sha256 {
            CidVersion::V1
        } else {
            self.cid_version
        }
    }
}

/// Limits on what is read from a node or gateway.
///
/// ```
/// use std::time::Duration;
/// use legalis_net::ipfs::ReadLimits;
///
/// let limits = ReadLimits::new()
///     .max_file_size(10 * 1024 * 1024)
///     .idle_timeout(Duration::from_secs(5));
/// assert_eq!(limits.max_file_size_value(), 10 * 1024 * 1024);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadLimits {
    max_block_size: u64,
    max_depth: usize,
    max_file_size: u64,
    max_blocks: u64,
    max_response: u64,
    car_cache: u64,
    block_cache: u64,
    idle_timeout: Duration,
    total_timeout: Duration,
}

impl Default for ReadLimits {
    fn default() -> Self {
        Self::new()
    }
}

impl ReadLimits {
    /// Blocks up to 2 MiB, DAGs 32 levels deep, files up to 1 GiB and one
    /// million blocks, other answers up to 16 MiB, 16 MiB of out-of-order
    /// CAR blocks, 16 MiB of verified blocks kept for later visits, 30 s
    /// without data, and 10 min for a whole request or a whole file read
    /// (see [`Self::total_timeout`]).
    pub fn new() -> Self {
        Self {
            max_block_size: 2 * 1024 * 1024,
            max_depth: 32,
            max_file_size: 1024 * 1024 * 1024,
            max_blocks: 1_000_000,
            max_response: 16 * 1024 * 1024,
            car_cache: 16 * 1024 * 1024,
            block_cache: 16 * 1024 * 1024,
            idle_timeout: Duration::from_secs(30),
            total_timeout: Duration::from_secs(600),
        }
    }

    /// Largest block.
    pub fn max_block_size(mut self, bytes: u64) -> Self {
        self.max_block_size = bytes;
        self
    }

    /// Deepest DAG (levels below the root).
    pub fn max_depth(mut self, depth: usize) -> Self {
        self.max_depth = depth;
        self
    }

    /// Largest file read.
    pub fn max_file_size(mut self, bytes: u64) -> Self {
        self.max_file_size = bytes;
        self
    }

    /// Most blocks per file.
    pub fn max_blocks(mut self, blocks: u64) -> Self {
        self.max_blocks = blocks;
        self
    }

    /// Largest JSON answer (`pin ls`, `add`, ...).
    pub fn max_response(mut self, bytes: u64) -> Self {
        self.max_response = bytes;
        self
    }

    /// Bytes of CAR blocks held while they arrive out of order (also the
    /// bound on re-sent blocks dropped from archives without duplicates).
    pub fn car_cache(mut self, bytes: u64) -> Self {
        self.car_cache = bytes;
        self
    }

    /// Bytes of verified blocks kept while a file is read because the DAG
    /// links them again later (a file of repeated chunks, or a "diamond"
    /// DAG), so that each is fetched once. A block that does not fit is
    /// fetched again when it is needed; `0` turns the cache off. A block is
    /// kept while a visit still on the walk's stack needs it, or, once the
    /// DAG has shown that it lies below a node visited more than once, for
    /// the rest of the read; always within this many bytes. A file without
    /// repeated blocks keeps nothing.
    pub fn block_cache(mut self, bytes: u64) -> Self {
        self.block_cache = bytes;
        self
    }

    /// Longest wait for the next piece of a streamed body.
    pub fn idle_timeout(mut self, timeout: Duration) -> Self {
        self.idle_timeout = timeout;
        self
    }

    /// Longest time for one request and its whole body; and for a whole
    /// verified file read ([`super::FileReader`]): from the `cat` call (or
    /// the creation of the reader by `cat_blocks`) to the last piece,
    /// including every block fetched during the walk, which each get only
    /// the time that is left. When it passes, the read ends with
    /// [`crate::NetError::Timeout`].
    pub fn total_timeout(mut self, timeout: Duration) -> Self {
        self.total_timeout = timeout;
        self
    }

    /// See [`Self::max_block_size`].
    pub fn max_block_size_value(&self) -> u64 {
        self.max_block_size
    }

    /// See [`Self::max_depth`].
    pub fn max_depth_value(&self) -> usize {
        self.max_depth
    }

    /// See [`Self::max_file_size`].
    pub fn max_file_size_value(&self) -> u64 {
        self.max_file_size
    }

    /// See [`Self::max_blocks`].
    pub fn max_blocks_value(&self) -> u64 {
        self.max_blocks
    }

    /// See [`Self::max_response`].
    pub fn max_response_value(&self) -> u64 {
        self.max_response
    }

    /// See [`Self::car_cache`].
    pub fn car_cache_value(&self) -> u64 {
        self.car_cache
    }

    /// See [`Self::block_cache`].
    pub fn block_cache_value(&self) -> u64 {
        self.block_cache
    }

    /// See [`Self::idle_timeout`].
    pub fn idle_timeout_value(&self) -> Duration {
        self.idle_timeout
    }

    /// See [`Self::total_timeout`].
    pub fn total_timeout_value(&self) -> Duration {
        self.total_timeout
    }
}
