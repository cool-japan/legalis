//! Replication of statute blocks through an IPFS node (cargo feature
//! `ipfs`).
//!
//! The registry talks to a Kubo node's RPC API through legalis-net's
//! [`KuboClient`], which verifies every block it returns against the
//! requested CID and checks the CIDs the node reports for stored blocks.
//! On top of that, every fetched block is decoded and checked here
//! ([`ContentId::decode_block`]): it must hash to its CID and be the
//! canonical block of the statute it holds. The node is therefore trusted
//! for availability only, never for content.
//!
//! * [`DecentralizedRegistry::publish_to_ipfs`] stores every local statute
//!   as a raw block (`block/put`, codec `raw`, `sha2-256`) and pins it
//!   directly (`pin/add`, not recursive).
//! * [`DecentralizedRegistry::fetch_from_ipfs`] fetches named CIDs
//!   (`block/get`) and stores the ones that verify.
//! * [`DecentralizedRegistry::sync_with_ipfs`] does both: it fetches every
//!   pinned raw SHA-256 block the registry lacks, then publishes what the
//!   node lacks. On a node that also pins other raw blocks, those appear
//!   in the report as rejected; use `fetch_from_ipfs` with an explicit list
//!   there.
//!
//! The methods are `async` (the client runs on Tokio); call them from a
//! Tokio runtime. A [`KuboClient`] is configured with the node's URL and
//! credentials by its constructor, so there is no unconfigured path.

use std::collections::HashSet;

use legalis_net::NetError;
use legalis_net::ipfs::{IpfsError, KuboClient, PinKind};

use super::{
    ContentId, DecentralizedRegistry, RegistryError, STATUTE_BLOCK_CODEC, STATUTE_BLOCK_HASH,
};

/// What an IPFS replication call did.
#[derive(Debug, Clone, Default)]
pub struct IpfsSyncReport {
    /// Statutes stored on the node and pinned.
    pub pushed: Vec<ContentId>,
    /// Statutes fetched from the node, verified and stored locally.
    pub pulled: Vec<ContentId>,
    /// CIDs that were already present where they were to be copied.
    pub already_present: usize,
    /// CIDs (text) that failed, with the error; nothing was stored for
    /// them.
    pub rejected: Vec<(String, RegistryError)>,
}

impl IpfsSyncReport {
    /// Whether nothing failed.
    #[must_use]
    pub fn is_success(&self) -> bool {
        self.rejected.is_empty()
    }
}

/// Maps a client error, keeping CID mismatches typed.
fn net_error(cid: &str, e: &NetError) -> RegistryError {
    match e.as_ipfs() {
        Some(IpfsError::CidMismatch { reason, .. }) => {
            RegistryError::cid_mismatch(cid.to_string(), format!("the IPFS node: {reason}"))
        }
        _ => RegistryError::NetworkError(e.to_string()),
    }
}

impl DecentralizedRegistry {
    /// Stores every statute of this registry on the IPFS node as a raw
    /// block and pins it.
    ///
    /// A statute counts as pushed only after the node confirmed the block
    /// under the same CID and confirmed the pin.
    pub async fn publish_to_ipfs(&self, kubo: &KuboClient) -> IpfsSyncReport {
        let mut report = IpfsSyncReport::default();
        let mut cids: Vec<&ContentId> = self.storage.keys().collect();
        cids.sort();
        for cid in cids {
            match self.publish_one(kubo, cid).await {
                Ok(()) => report.pushed.push(cid.clone()),
                Err(e) => report.rejected.push((cid.to_string(), e)),
            }
        }
        report
    }

    async fn publish_one(&self, kubo: &KuboClient, cid: &ContentId) -> Result<(), RegistryError> {
        let block = self.block(cid)?;
        let stored = kubo
            .block_put(&block, STATUTE_BLOCK_CODEC, STATUTE_BLOCK_HASH)
            .await
            .map_err(|e| net_error(cid.as_str(), &e))?;
        let returned = ContentId::from_cid(&stored.to_v1())?;
        if &returned != cid {
            return Err(RegistryError::cid_mismatch(
                cid.to_string(),
                format!("the IPFS node stored the block as {returned}"),
            ));
        }
        let parsed = cid
            .to_cid()
            .ok_or_else(|| RegistryError::InvalidCid(cid.to_string()))?;
        kubo.pin_add(&parsed, false)
            .await
            .map_err(|e| net_error(cid.as_str(), &e))?;
        Ok(())
    }

    /// Fetches the named statutes from the IPFS node and stores those that
    /// verify ([`ContentId::decode_block`]); CIDs already stored are
    /// counted in `already_present`.
    pub async fn fetch_from_ipfs(
        &mut self,
        kubo: &KuboClient,
        cids: &[ContentId],
    ) -> IpfsSyncReport {
        let mut report = IpfsSyncReport::default();
        for cid in cids {
            if self.storage.contains_key(cid) {
                report.already_present += 1;
                continue;
            }
            match self.fetch_one(kubo, cid).await {
                Ok(()) => report.pulled.push(cid.clone()),
                Err(e) => report.rejected.push((cid.to_string(), e)),
            }
        }
        report
    }

    async fn fetch_one(&mut self, kubo: &KuboClient, cid: &ContentId) -> Result<(), RegistryError> {
        let parsed = cid
            .to_cid()
            .ok_or_else(|| RegistryError::InvalidCid(cid.to_string()))?;
        let block = kubo
            .block_get(&parsed)
            .await
            .map_err(|e| net_error(cid.as_str(), &e))?;
        self.insert_verified_block(cid, &block)?;
        Ok(())
    }

    /// Two-way replication with the IPFS node: fetches every pinned raw
    /// SHA-256 block this registry lacks, then stores and pins every
    /// statute the node has not pinned.
    pub async fn sync_with_ipfs(&mut self, kubo: &KuboClient) -> IpfsSyncReport {
        let pins = match kubo.pin_ls(None, PinKind::All).await {
            Ok(pins) => pins,
            Err(e) => {
                return IpfsSyncReport {
                    rejected: vec![("pin/ls".to_string(), net_error("pin/ls", &e))],
                    ..IpfsSyncReport::default()
                };
            }
        };
        let pinned: Vec<ContentId> = pins
            .iter()
            .filter_map(|pin| ContentId::from_cid(&pin.cid.to_v1()).ok())
            .collect();
        let mut report = self.fetch_from_ipfs(kubo, &pinned).await;
        let on_node: HashSet<&ContentId> = pinned.iter().collect();
        let mut missing: Vec<ContentId> = self
            .storage
            .keys()
            .filter(|cid| !on_node.contains(cid))
            .cloned()
            .collect();
        missing.sort();
        for cid in missing {
            match self.publish_one(kubo, &cid).await {
                Ok(()) => report.pushed.push(cid),
                Err(e) => report.rejected.push((cid.to_string(), e)),
            }
        }
        report
    }
}

#[cfg(all(test, feature = "ipfs-tests"))]
#[path = "ipfs_tests.rs"]
mod tests;
