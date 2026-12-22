//! Verified reading of UnixFS files: every block is checked against its
//! CID before any of its bytes reach the caller.

use std::collections::{HashMap, HashSet};

use tokio::time::Instant;

use legalis_crypto::CryptoError;
use legalis_crypto::multiformats::{Cid, Multicodec};

use super::body::{Body, deadline_passed};
use super::car::{MAX_CAR_HEADER, decode_car_header, split_section};
use super::dagpb::PbNode;
use super::error::{IpfsError, limit, malformed, mismatch, unverifiable};
use super::gateway::GatewayClient;
use super::options::ReadLimits;
use super::rpc::KuboClient;
use super::unixfs::{UnixFsData, UnixFsType};
use crate::error::NetError;

/// Check that `data` is the block named by `cid`.
///
/// # Errors
///
/// [`IpfsError::CidMismatch`] when it is not; [`IpfsError::Unverifiable`]
/// for a hash function this crate does not provide.
pub fn verify_block(cid: &Cid, data: &[u8]) -> Result<(), NetError> {
    if cid.hash().is_identity() {
        return if cid.hash().digest() == data {
            Ok(())
        } else {
            Err(mismatch(
                cid.to_string(),
                "the data differs from the inline (identity) CID",
            ))
        };
    }
    cid.verify(data).map_err(|e| match e {
        CryptoError::Unsupported { .. } => unverifiable(cid.to_string(), e.to_string()),
        _ => mismatch(cid.to_string(), "the block does not hash to the CID"),
    })
}

/// Whether two CIDs name the same block (same codec and multihash; the
/// CID version may differ).
pub(crate) fn same_block(a: &Cid, b: &Cid) -> bool {
    a.codec() == b.codec() && a.hash() == b.hash()
}

/// A CAR response read section by section.
pub(crate) struct CarStream {
    body: Body,
    cache: HashMap<Vec<u8>, (Cid, Vec<u8>)>,
    cache_bytes: u64,
    /// Bytes of re-sent blocks that were dropped (bounded like the cache).
    repeated_bytes: u64,
    delivered: HashSet<Vec<u8>>,
    duplicates: bool,
    fallback: Option<Box<Source>>,
    limits: ReadLimits,
}

pub(crate) fn block_key(cid: &Cid) -> Vec<u8> {
    cid.to_v1().to_bytes()
}

impl CarStream {
    /// Read the header and check that `root` is among its roots.
    /// `duplicates`: the archive repeats a block each time the DAG uses it
    /// (`dups=y`). Otherwise a block needed again is fetched with
    /// `fallback`. Repeats of blocks already delivered are dropped either
    /// way.
    pub(crate) async fn open(
        mut body: Body,
        root: &Cid,
        limits: ReadLimits,
        duplicates: bool,
        fallback: Option<Source>,
    ) -> Result<Self, NetError> {
        let len = body
            .read_varint("CAR header")
            .await?
            .ok_or_else(|| malformed("CAR", "empty response"))?;
        let len = usize::try_from(len)
            .ok()
            .filter(|l| *l <= MAX_CAR_HEADER)
            .ok_or_else(|| limit("CAR header bytes", MAX_CAR_HEADER as u64))?;
        let header = body.read_exact(len, "CAR header").await?;
        let roots = decode_car_header(&header)?;
        if !roots.iter().any(|r| same_block(r, root)) {
            return Err(mismatch(
                root.to_string(),
                "the CAR does not have the requested root",
            ));
        }
        Ok(Self {
            body,
            cache: HashMap::new(),
            cache_bytes: 0,
            repeated_bytes: 0,
            delivered: HashSet::new(),
            duplicates,
            fallback: fallback.map(Box::new),
            limits,
        })
    }

    async fn next_section(&mut self) -> Result<Option<(Cid, Vec<u8>)>, NetError> {
        let Some(len) = self.body.read_varint("CAR section").await? else {
            return Ok(None);
        };
        let max = self.limits.max_block_size_value().saturating_add(128);
        if len > max {
            return Err(limit("CAR section bytes", max));
        }
        let section = self
            .body
            .read_exact(
                usize::try_from(len).map_err(|_| limit("CAR section bytes", max))?,
                "CAR section",
            )
            .await?;
        let (cid, block) = split_section(&section)?;
        verify_block(&cid, block)?;
        Ok(Some((cid, block.to_vec())))
    }

    /// Whether the archive repeats a block each time the DAG uses it.
    pub(crate) fn repeats_blocks(&self) -> bool {
        self.duplicates
    }

    /// The block `cid` (verified as it was read from the archive); a block
    /// fetched again ends by `deadline`.
    pub(crate) async fn get(&mut self, cid: &Cid, deadline: Instant) -> Result<Vec<u8>, NetError> {
        let key = block_key(cid);
        if let Some((_, data)) = self.cache.remove(&key) {
            self.cache_bytes = self.cache_bytes.saturating_sub(data.len() as u64);
            self.delivered.insert(key);
            return Ok(data);
        }
        if self.delivered.contains(&key) && !self.duplicates {
            // Sent before and not repeated: fetch it again on its own.
            return match self.fallback.as_mut() {
                Some(fallback) => Box::pin(fallback.get(cid, deadline)).await,
                None => Err(malformed(
                    "CAR",
                    format!("block {cid} is needed twice but was sent once"),
                )),
            };
        }
        loop {
            let Some((found, data)) = self.next_section().await? else {
                return Err(malformed(
                    "CAR",
                    format!(
                        "the archive ended without block {cid} (a duplicate may have been omitted)"
                    ),
                ));
            };
            if same_block(&found, cid) {
                self.delivered.insert(key);
                return Ok(data);
            }
            if !self.duplicates && self.delivered.contains(&block_key(&found)) {
                self.count_repeat(data.len())?;
                continue;
            }
            self.cache_bytes = self.cache_bytes.saturating_add(data.len() as u64);
            if self.cache_bytes > self.limits.car_cache_value() {
                return Err(limit(
                    "out-of-order CAR bytes",
                    self.limits.car_cache_value(),
                ));
            }
            self.cache.insert(block_key(&found), (found, data));
        }
    }

    /// After the walk: nothing may be left over.
    pub(crate) async fn finish(&mut self) -> Result<(), NetError> {
        if let Some((cid, _)) = self.cache.values().next() {
            return Err(malformed(
                "CAR",
                format!("block {cid} is not part of the file"),
            ));
        }
        while let Some((cid, data)) = self.next_section().await? {
            if self.duplicates || !self.delivered.contains(&block_key(&cid)) {
                return Err(malformed(
                    "CAR",
                    format!("block {cid} is not part of the file"),
                ));
            }
            self.count_repeat(data.len())?;
        }
        Ok(())
    }

    /// A block sent again although the archive has no duplicates: dropped,
    /// but counted, so a peer cannot stream repeats without end.
    fn count_repeat(&mut self, len: usize) -> Result<(), NetError> {
        self.repeated_bytes = self.repeated_bytes.saturating_add(len as u64);
        if self.repeated_bytes > self.limits.car_cache_value() {
            return Err(limit("repeated CAR bytes", self.limits.car_cache_value()));
        }
        Ok(())
    }
}

pub(crate) enum Source {
    Rpc(Box<KuboClient>),
    Gateway(Box<GatewayClient>),
    Car(Box<CarStream>),
}

impl Source {
    async fn get(&mut self, cid: &Cid, deadline: Instant) -> Result<Vec<u8>, NetError> {
        match self {
            Self::Rpc(client) => client.fetch_block(cid, Some(deadline)).await,
            Self::Gateway(client) => client.fetch_block(cid, Some(deadline)).await,
            Self::Car(car) => car.get(cid, deadline).await,
        }
    }

    /// Whether the walker may keep blocks for later visits. Not for an
    /// archive that repeats blocks: it sends them again, and they must be
    /// read from it in order.
    fn cacheable(&self) -> bool {
        match self {
            Self::Car(car) => !car.repeats_blocks(),
            Self::Rpc(_) | Self::Gateway(_) => true,
        }
    }
}

/// Verified blocks the walk will visit again, bounded in bytes.
///
/// `pending` counts, per block, the visits still on the walker's stack. A
/// block is kept while that count is above zero, or when it is `repeated`:
/// below a node that will itself be visited again, whose children will be
/// pushed (and needed) again then. So the cache holds the blocks a repeated
/// chunk or a "diamond" DAG needs again, and a file without repeats keeps
/// nothing.
struct BlockCache {
    enabled: bool,
    pending: HashMap<Vec<u8>, u64>,
    repeated: HashSet<Vec<u8>>,
    blocks: HashMap<Vec<u8>, Vec<u8>>,
    bytes: u64,
    max_bytes: u64,
}

impl BlockCache {
    fn new(enabled: bool, max_bytes: u64) -> Self {
        Self {
            enabled,
            pending: HashMap::new(),
            repeated: HashSet::new(),
            blocks: HashMap::new(),
            bytes: 0,
            max_bytes,
        }
    }

    /// A visit of `key` was put on the stack; `repeated`: as the child of
    /// a node that will be visited again ([`Self::needed_again`]).
    fn will_visit(&mut self, key: &[u8], repeated: bool) {
        if self.enabled {
            *self.pending.entry(key.to_vec()).or_insert(0) += 1;
            if repeated && self.bytes < self.max_bytes {
                self.repeated.insert(key.to_vec());
            }
        }
    }

    /// Whether the block `key` (just taken from the stack) will be visited
    /// again.
    fn needed_again(&self, key: &[u8]) -> bool {
        self.enabled
            && (self.repeated.contains(key) || self.pending.get(key).is_some_and(|n| *n > 0))
    }

    /// A visit of `key` was taken from the stack: the block if it is kept
    /// (removed when no other visit needs it).
    fn take(&mut self, key: &[u8]) -> Option<Vec<u8>> {
        if !self.enabled {
            return None;
        }
        let remaining = match self.pending.get_mut(key) {
            Some(count) => {
                *count = count.saturating_sub(1);
                *count
            }
            None => 0,
        };
        if remaining == 0 {
            self.pending.remove(key);
            if self.repeated.contains(key) {
                return self.blocks.get(key).cloned();
            }
            let block = self.blocks.remove(key)?;
            self.bytes = self.bytes.saturating_sub(block.len() as u64);
            return Some(block);
        }
        self.blocks.get(key).cloned()
    }

    /// Keep a block just fetched and verified, if a later visit needs it
    /// and it fits.
    fn keep(&mut self, key: Vec<u8>, block: &[u8]) {
        if !self.enabled || !self.needed_again(&key) || self.blocks.contains_key(&key) {
            return;
        }
        let bytes = self.bytes.saturating_add(block.len() as u64);
        if bytes <= self.max_bytes {
            self.bytes = bytes;
            self.blocks.insert(key, block.to_vec());
        }
    }
}

enum Work {
    Visit {
        cid: Cid,
        expected: Option<u64>,
        depth: usize,
    },
    End {
        cid: Cid,
        expected: Option<u64>,
        filesize: Option<u64>,
        start: u64,
    },
}

struct Walker {
    source: Source,
    stack: Vec<Work>,
    cache: BlockCache,
    produced: u64,
    blocks: u64,
    limits: ReadLimits,
    deadline: Instant,
    root: String,
    done: bool,
}

enum Inner {
    Verified(Box<Walker>),
    Trusted(Box<Body>),
}

/// The bytes of a UnixFS file, delivered in pieces.
///
/// In verified mode (the default) the reader walks the file's DAG depth
/// first: every block is checked against its CID, dag-pb and UnixFS are
/// decoded strictly, every node's `filesize` must equal its own data plus
/// its `blocksizes`, and every child must deliver exactly the size its
/// parent declares. A piece is returned only after its block was verified;
/// a later failure is reported as an error from [`Self::next_chunk`], so a
/// caller that streams must discard what it received when the stream ends
/// in an error. [`Self::read_to_end`] returns nothing unless the whole file
/// verified.
///
/// With [`super::Verification::TrustNode`] the reader returns the node's
/// own `cat` output unchecked.
pub struct FileReader {
    inner: Inner,
    root: Cid,
    max_file_size: u64,
}

impl std::fmt::Debug for FileReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileReader")
            .field("root", &self.root.to_string())
            .field("verified", &matches!(self.inner, Inner::Verified(_)))
            .finish_non_exhaustive()
    }
}

impl FileReader {
    /// A verified reader; the whole read (every request included) ends by
    /// `deadline`.
    pub(crate) fn verified(
        source: Source,
        root: &Cid,
        limits: ReadLimits,
        deadline: Instant,
    ) -> Self {
        let max_file_size = limits.max_file_size_value();
        let mut cache = BlockCache::new(source.cacheable(), limits.block_cache_value());
        cache.will_visit(&block_key(root), false);
        Self {
            inner: Inner::Verified(Box::new(Walker {
                source,
                stack: vec![Work::Visit {
                    cid: root.clone(),
                    expected: None,
                    depth: 0,
                }],
                cache,
                produced: 0,
                blocks: 0,
                limits,
                deadline,
                root: root.to_string(),
                done: false,
            })),
            root: root.clone(),
            max_file_size,
        }
    }

    pub(crate) fn trusted(body: Body, root: &Cid, max_file_size: u64) -> Self {
        Self {
            inner: Inner::Trusted(Box::new(body)),
            root: root.clone(),
            max_file_size,
        }
    }

    /// The file's CID.
    pub fn root(&self) -> &Cid {
        &self.root
    }

    /// Whether the bytes are verified against the CID.
    pub fn is_verified(&self) -> bool {
        matches!(self.inner, Inner::Verified(_))
    }

    /// The next piece of the file, `None` at the end.
    ///
    /// # Errors
    ///
    /// [`IpfsError::CidMismatch`], [`IpfsError::Malformed`],
    /// [`IpfsError::NotAFile`], [`IpfsError::LimitExceeded`],
    /// [`IpfsError::Unverifiable`], and transport errors.
    pub async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, NetError> {
        match &mut self.inner {
            Inner::Trusted(body) => body.next_chunk().await,
            Inner::Verified(walker) => walker.next_chunk().await,
        }
    }

    /// The whole file, only if all of it verified (bounded by
    /// [`ReadLimits::max_file_size`]).
    ///
    /// # Errors
    ///
    /// As for [`Self::next_chunk`].
    pub async fn read_to_end(mut self) -> Result<Vec<u8>, NetError> {
        let mut out = Vec::new();
        while let Some(chunk) = self.next_chunk().await? {
            if (out.len() + chunk.len()) as u64 > self.max_file_size {
                return Err(limit("file bytes", self.max_file_size));
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }
}

impl Walker {
    async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, NetError> {
        if self.done {
            return Ok(None);
        }
        while let Some(work) = self.stack.pop() {
            self.check_deadline()?;
            match work {
                Work::End {
                    cid,
                    expected,
                    filesize,
                    start,
                } => {
                    let delivered = self.produced - start;
                    for (claimed, by) in [
                        (expected, "its parent's blocksizes"),
                        (filesize, "its filesize"),
                    ] {
                        if let Some(claimed) = claimed
                            && claimed != delivered
                        {
                            return Err(malformed(
                                "UnixFS file",
                                format!("{cid} delivered {delivered} bytes, {by} says {claimed}"),
                            ));
                        }
                    }
                }
                Work::Visit {
                    cid,
                    expected,
                    depth,
                } => {
                    if let Some(chunk) = self.visit(cid, expected, depth).await?
                        && !chunk.is_empty()
                    {
                        return Ok(Some(chunk));
                    }
                }
            }
        }
        if let Source::Car(car) = &mut self.source {
            tokio::time::timeout_at(self.deadline, car.finish())
                .await
                .map_err(|_| self.timeout())??;
        }
        self.done = true;
        Ok(None)
    }

    fn timeout(&self) -> NetError {
        deadline_passed(&self.root, self.limits.total_timeout_value())
    }

    fn check_deadline(&self) -> Result<(), NetError> {
        if Instant::now() >= self.deadline {
            return Err(self.timeout());
        }
        Ok(())
    }

    fn emit(&mut self, bytes: Vec<u8>) -> Result<Option<Vec<u8>>, NetError> {
        self.produced = self.produced.saturating_add(bytes.len() as u64);
        if self.produced > self.limits.max_file_size_value() {
            return Err(limit("file bytes", self.limits.max_file_size_value()));
        }
        Ok(Some(bytes))
    }

    async fn visit(
        &mut self,
        cid: Cid,
        expected: Option<u64>,
        depth: usize,
    ) -> Result<Option<Vec<u8>>, NetError> {
        if depth > self.limits.max_depth_value() {
            return Err(limit("DAG depth", self.limits.max_depth_value() as u64));
        }
        self.blocks += 1;
        if self.blocks > self.limits.max_blocks_value() {
            return Err(limit("blocks per file", self.limits.max_blocks_value()));
        }
        let key = block_key(&cid);
        let block = if cid.hash().is_identity() {
            let _ = self.cache.take(&key);
            cid.hash().digest().to_vec()
        } else if let Some(block) = self.cache.take(&key) {
            // Verified when it was fetched.
            block
        } else {
            // Every request ends by the read's deadline; the timeout also
            // covers a source that does not apply it itself (a CAR body).
            let block =
                tokio::time::timeout_at(self.deadline, self.source.get(&cid, self.deadline))
                    .await
                    .map_err(|_| self.timeout())??;
            if block.len() as u64 > self.limits.max_block_size_value() {
                return Err(limit("block bytes", self.limits.max_block_size_value()));
            }
            verify_block(&cid, &block)?;
            self.cache.keep(key, &block);
            block
        };
        let start = self.produced;
        match cid.multicodec() {
            Some(Multicodec::Raw) => {
                self.stack.push(Work::End {
                    cid,
                    expected,
                    filesize: None,
                    start,
                });
                self.emit(block)
            }
            Some(Multicodec::DagPb) => self.visit_dag_pb(cid, &block, expected, depth, start),
            _ => Err(IpfsError::NotAFile {
                cid: cid.to_string(),
                kind: format!("codec 0x{:x}", cid.codec()),
            }
            .into()),
        }
    }

    fn visit_dag_pb(
        &mut self,
        cid: Cid,
        block: &[u8],
        expected: Option<u64>,
        depth: usize,
        start: u64,
    ) -> Result<Option<Vec<u8>>, NetError> {
        let node = PbNode::decode(block)?;
        let data = node
            .data
            .as_deref()
            .ok_or_else(|| malformed("UnixFS node", format!("{cid} has no Data field")))?;
        let unixfs = UnixFsData::decode(data)?;
        match unixfs.kind {
            UnixFsType::File | UnixFsType::Raw => {}
            other => {
                return Err(IpfsError::NotAFile {
                    cid: cid.to_string(),
                    kind: other.name().to_string(),
                }
                .into());
            }
        }
        if unixfs.kind == UnixFsType::Raw && !node.links.is_empty() {
            return Err(malformed(
                "UnixFS node",
                format!("{cid}: a raw node with links"),
            ));
        }
        if !node.links.is_empty() && unixfs.blocksizes.len() != node.links.len() {
            return Err(malformed(
                "UnixFS node",
                format!(
                    "{cid}: {} links but {} blocksizes",
                    node.links.len(),
                    unixfs.blocksizes.len()
                ),
            ));
        }
        let own = unixfs.data.as_ref().map_or(0, |d| d.len() as u64);
        let total = unixfs
            .blocksizes
            .iter()
            .try_fold(own, |acc, b| acc.checked_add(*b))
            .ok_or_else(|| malformed("UnixFS node", format!("{cid}: sizes overflow")))?;
        if let Some(filesize) = unixfs.filesize
            && filesize != total
        {
            return Err(malformed(
                "UnixFS node",
                format!("{cid}: filesize {filesize} but data and blocksizes add up to {total}"),
            ));
        }
        if let Some(expected) = expected
            && expected != total
        {
            return Err(malformed(
                "UnixFS file",
                format!("{cid} holds {total} bytes, its parent says {expected}"),
            ));
        }
        if total > self.limits.max_file_size_value() {
            return Err(limit("file bytes", self.limits.max_file_size_value()));
        }
        // The children of a node that will be visited again are needed
        // again, too.
        let repeated = self.cache.needed_again(&block_key(&cid));
        self.stack.push(Work::End {
            cid,
            expected,
            filesize: Some(total),
            start,
        });
        for (link, size) in node.links.iter().zip(&unixfs.blocksizes).rev() {
            self.cache.will_visit(&block_key(&link.hash), repeated);
            self.stack.push(Work::Visit {
                cid: link.hash.clone(),
                expected: Some(*size),
                depth: depth + 1,
            });
        }
        match unixfs.data {
            Some(data) if !data.is_empty() => self.emit(data),
            _ => Ok(None),
        }
    }
}
