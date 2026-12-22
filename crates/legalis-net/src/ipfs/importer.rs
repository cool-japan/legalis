//! A UnixFS importer that reproduces Kubo's `add` (fixed-size chunker,
//! balanced layout): the root CID of a file can be computed here, so the
//! CID a node returns from `add` is checked, and blocks can be produced
//! without a node.

use legalis_crypto::multiformats::{Cid, CidVersion, Multicodec, Multihash};

use super::dagpb::{PbLink, PbNode, cid_error};
use super::options::{AddOptions, BALANCED_MAX_LINKS};
use super::unixfs::UnixFsData;
use crate::error::NetError;

/// One block produced by the importer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedBlock {
    /// The block's CID.
    pub cid: Cid,
    /// The block's bytes.
    pub data: Vec<u8>,
}

/// The outcome of an import.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Imported {
    /// The root CID.
    pub root: Cid,
    /// The file size.
    pub file_size: u64,
    /// The cumulative size Kubo reports as `Size` (blocks plus links).
    pub cumulative_size: u64,
    /// Every block, root last, when collection was requested.
    pub blocks: Vec<ImportedBlock>,
}

#[derive(Debug, Clone)]
struct Child {
    cid: Cid,
    file_size: u64,
    tsize: u64,
}

/// Incremental UnixFS importer.
///
/// Feed bytes with [`Self::push`], then call [`Self::finish`]. The result
/// equals Kubo's `ipfs add` with the same [`AddOptions`] (checked against
/// Kubo in this crate's interoperability tests).
///
/// ```
/// use legalis_net::ipfs::{AddOptions, UnixFsImporter};
///
/// let mut importer = UnixFsImporter::new(&AddOptions::new())?;
/// importer.push(b"hello world\n")?;
/// let imported = importer.finish()?;
/// assert_eq!(imported.root.to_string(), "QmT78zSuBmuS4z925WZfrqQ1qHaJ56DQaTfyMUF7F8ff5o");
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug)]
pub struct UnixFsImporter {
    options: AddOptions,
    version: CidVersion,
    pending: Vec<u8>,
    levels: Vec<Vec<Child>>,
    leaves: u64,
    collect: bool,
    blocks: Vec<ImportedBlock>,
}

impl UnixFsImporter {
    /// An importer with these options that does not keep the blocks.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] for CIDv0 with a hash other than
    /// SHA-256.
    pub fn new(options: &AddOptions) -> Result<Self, NetError> {
        let version = options.effective_version();
        if options.cid_version_value() == CidVersion::V0 && version == CidVersion::V1 {
            return Err(NetError::InvalidRequest {
                reason: "CIDv0 requires SHA-256; use CID version 1".to_string(),
            });
        }
        Ok(Self {
            options: options.clone(),
            version,
            pending: Vec::new(),
            levels: vec![Vec::new()],
            leaves: 0,
            collect: false,
            blocks: Vec::new(),
        })
    }

    /// Keep every block for [`Imported::blocks`].
    pub fn collect_blocks(mut self) -> Self {
        self.collect = true;
        self
    }

    /// Add file bytes.
    ///
    /// # Errors
    ///
    /// Never in practice (hashing cannot fail for the supported
    /// functions); the `Result` covers future hash functions.
    pub fn push(&mut self, mut data: &[u8]) -> Result<(), NetError> {
        let chunk = self.options.chunk_size_value();
        while !data.is_empty() {
            let take = (chunk - self.pending.len()).min(data.len());
            self.pending.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.pending.len() == chunk {
                let full = std::mem::take(&mut self.pending);
                self.add_leaf(full)?;
            }
        }
        Ok(())
    }

    fn cid_for(&self, codec: Multicodec, block: &[u8]) -> Result<Cid, NetError> {
        let hash = Multihash::compute(self.options.hash_value(), block)
            .map_err(|e| cid_error("block", e))?;
        match (self.version, codec) {
            (CidVersion::V0, Multicodec::DagPb) => Cid::v0(hash).map_err(|e| cid_error("block", e)),
            _ => Ok(Cid::v1(codec, hash)),
        }
    }

    fn store(&mut self, cid: &Cid, data: Vec<u8>) {
        if self.collect {
            self.blocks.push(ImportedBlock {
                cid: cid.clone(),
                data,
            });
        }
    }

    fn leaf(&mut self, chunk: Vec<u8>) -> Result<Child, NetError> {
        let file_size = chunk.len() as u64;
        if self.options.uses_raw_leaves() {
            let cid = self.cid_for(Multicodec::Raw, &chunk)?;
            self.store(&cid, chunk);
            return Ok(Child {
                cid,
                file_size,
                tsize: file_size,
            });
        }
        let node = PbNode {
            links: Vec::new(),
            // Kubo omits the Data field of an empty file.
            data: Some(
                UnixFsData::file((!chunk.is_empty()).then_some(chunk), file_size, Vec::new())
                    .encode(),
            ),
        };
        let block = node.encode();
        let cid = self.cid_for(Multicodec::DagPb, &block)?;
        let tsize = block.len() as u64;
        self.store(&cid, block);
        Ok(Child {
            cid,
            file_size,
            tsize,
        })
    }

    fn add_leaf(&mut self, chunk: Vec<u8>) -> Result<(), NetError> {
        let child = self.leaf(chunk)?;
        self.leaves += 1;
        self.push_child(0, child)
    }

    fn push_child(&mut self, level: usize, child: Child) -> Result<(), NetError> {
        if self.levels.len() <= level {
            self.levels.resize(level + 1, Vec::new());
        }
        self.levels[level].push(child);
        if self.levels[level].len() == BALANCED_MAX_LINKS {
            let children = std::mem::take(&mut self.levels[level]);
            let parent = self.internal(children)?;
            self.push_child(level + 1, parent)?;
        }
        Ok(())
    }

    fn internal(&mut self, children: Vec<Child>) -> Result<Child, NetError> {
        let file_size = children.iter().map(|c| c.file_size).sum();
        let node = PbNode {
            links: children
                .iter()
                .map(|c| PbLink {
                    hash: c.cid.clone(),
                    name: Some(String::new()),
                    tsize: Some(c.tsize),
                })
                .collect(),
            data: Some(
                UnixFsData::file(
                    None,
                    file_size,
                    children.iter().map(|c| c.file_size).collect(),
                )
                .encode(),
            ),
        };
        let block = node.encode();
        let cid = self.cid_for(Multicodec::DagPb, &block)?;
        let tsize = block.len() as u64 + children.iter().map(|c| c.tsize).sum::<u64>();
        self.store(&cid, block);
        Ok(Child {
            cid,
            file_size,
            tsize,
        })
    }

    /// Finish the file and return its root.
    ///
    /// # Errors
    ///
    /// As for [`Self::push`].
    pub fn finish(mut self) -> Result<Imported, NetError> {
        if !self.pending.is_empty() || self.leaves == 0 {
            let last = std::mem::take(&mut self.pending);
            self.add_leaf(last)?;
        }
        let root = if self.leaves == 1 {
            self.levels
                .iter_mut()
                .find_map(Vec::pop)
                .ok_or_else(|| NetError::protocol("importer lost its only leaf"))?
        } else {
            let mut level = 0;
            loop {
                let highest = self
                    .levels
                    .iter()
                    .rposition(|l| !l.is_empty())
                    .ok_or_else(|| NetError::protocol("importer has no nodes"))?;
                if level == highest && level > 0 && self.levels[level].len() == 1 {
                    break self.levels[level]
                        .pop()
                        .ok_or_else(|| NetError::protocol("importer lost its root"))?;
                }
                if !self.levels[level].is_empty() {
                    let children = std::mem::take(&mut self.levels[level]);
                    let parent = self.internal(children)?;
                    self.push_child(level + 1, parent)?;
                }
                level += 1;
            }
        };
        Ok(Imported {
            root: root.cid,
            file_size: root.file_size,
            cumulative_size: root.tsize,
            blocks: self.blocks,
        })
    }
}

/// The root CID of `data` imported with `options`.
///
/// # Errors
///
/// As for [`UnixFsImporter::new`].
pub fn compute_cid(data: &[u8], options: &AddOptions) -> Result<Cid, NetError> {
    let mut importer = UnixFsImporter::new(options)?;
    importer.push(data)?;
    Ok(importer.finish()?.root)
}
