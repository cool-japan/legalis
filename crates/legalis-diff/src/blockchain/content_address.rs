//! Diffs on IPFS (feature `ipfs`): content identifiers, storing, pinning and
//! verified reading.
//!
//! The identifier is computed here from the canonical JSON of the diff
//! ([`crate::digests::canonical_diff_bytes`]), so it does not depend on the
//! word of a node, and what is read back is checked against it block by block.
//!
//! What is put on IPFS is public to everyone who knows or guesses the
//! identifier, and cannot be withdrawn from other nodes. For a diff that is
//! not public, store the ciphertext of [`crate::security::encrypt_diff`]
//! elsewhere.

use crate::StatuteDiff;
use crate::digests::canonical_diff_bytes;
use crate::runtime::block_on_scoped;
use crate::service_error::{ServiceError, ServiceResult};
use legalis_crypto::multiformats::{Cid, CidVersion};
use legalis_net::ipfs::{AddOptions, KuboClient, PinKind, compute_cid};

fn options() -> AddOptions {
    AddOptions::new().cid_version(CidVersion::V1)
}

/// The IPFS content identifier (version 1) of a diff: what
/// `ipfs add --cid-version 1` gives for its canonical JSON.
///
/// # Errors
///
/// [`ServiceError::Diff`] when the diff cannot be serialized.
pub fn diff_cid(diff: &StatuteDiff) -> ServiceResult<Cid> {
    Ok(compute_cid(&canonical_diff_bytes(diff)?, &options())?)
}

/// Stores diffs on an IPFS node.
#[derive(Debug, Clone)]
pub struct IpfsDiffStore {
    node: Option<KuboClient>,
}

impl IpfsDiffStore {
    /// A store on a node.
    #[must_use]
    pub fn new(node: KuboClient) -> Self {
        Self { node: Some(node) }
    }

    /// A store without a node: every operation is
    /// [`ServiceError::NotConfigured`].
    #[must_use]
    pub fn unconfigured() -> Self {
        Self { node: None }
    }

    fn node(&self) -> ServiceResult<&KuboClient> {
        self.node
            .as_ref()
            .ok_or_else(|| ServiceError::not_configured("IPFS node"))
    }

    /// Stores a diff and returns its identifier, which is [`diff_cid`]. With
    /// `pin`, the node keeps it when it collects garbage.
    ///
    /// # Errors
    ///
    /// The errors of [`KuboClient::add`]; also when the node reports another
    /// identifier.
    pub fn store(&self, diff: &StatuteDiff, pin: bool) -> ServiceResult<Cid> {
        let bytes = canonical_diff_bytes(diff)?;
        let options = options().pin(pin);
        let added = block_on_scoped(self.node()?.add(&bytes, &options))??;
        Ok(added.cid)
    }

    /// Reads a diff. Every block is checked against the identifier.
    ///
    /// # Errors
    ///
    /// The errors of [`KuboClient::cat_bytes`];
    /// [`ServiceError::InvalidInput`] when the content is not a diff.
    pub fn load(&self, cid: &Cid) -> ServiceResult<StatuteDiff> {
        let bytes = block_on_scoped(self.node()?.cat_bytes(cid))??;
        serde_json::from_slice(&bytes)
            .map_err(|err| ServiceError::invalid(format!("{cid} is not a diff: {err}")))
    }

    /// Pins a diff, so that the node keeps it.
    ///
    /// # Errors
    ///
    /// The errors of [`KuboClient::pin_add`].
    pub fn pin(&self, cid: &Cid) -> ServiceResult<()> {
        block_on_scoped(self.node()?.pin_add(cid, true))??;
        Ok(())
    }

    /// Removes the pin. The node may then delete the diff; copies on other
    /// nodes stay.
    ///
    /// # Errors
    ///
    /// The errors of [`KuboClient::pin_rm`].
    pub fn unpin(&self, cid: &Cid) -> ServiceResult<()> {
        block_on_scoped(self.node()?.pin_rm(cid, true))??;
        Ok(())
    }

    /// The identifiers the node has pinned recursively.
    ///
    /// # Errors
    ///
    /// The errors of [`KuboClient::pin_ls`].
    pub fn pinned(&self) -> ServiceResult<Vec<Cid>> {
        let pins = block_on_scoped(self.node()?.pin_ls(None, PinKind::Recursive))??;
        Ok(pins.into_iter().map(|pin| pin.cid).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{Effect, EffectType, Statute};
    use legalis_net::test_util::ipfs::{IpfsFault, MockIpfsNode};

    fn sample(title: &str) -> StatuteDiff {
        let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
        let mut new = old.clone();
        new.title = title.to_string();
        crate::diff(&old, &new).expect("diff")
    }

    #[test]
    fn a_stored_diff_is_read_back_and_checked() {
        let node = MockIpfsNode::start().expect("node");
        let client = KuboClient::new(&node.client_options(), &node.rpc_url()).expect("client");
        let store = IpfsDiffStore::new(client);
        // Larger than one block of 256 KiB.
        for diff in [sample("New"), sample(&"x".repeat(300_000))] {
            let cid = store.store(&diff, true).expect("stored");
            assert_eq!(cid, diff_cid(&diff).expect("cid"));
            assert!(store.pinned().expect("pins").contains(&cid));
            let loaded = store.load(&cid).expect("loaded");
            assert_eq!(diff_cid(&loaded).expect("cid"), cid);

            node.set_fault(Some(IpfsFault::CorruptBlocks));
            assert!(store.load(&cid).is_err());
            node.set_fault(None);
            store.unpin(&cid).expect("unpinned");
            assert!(!store.pinned().expect("pins").contains(&cid));
            store.pin(&cid).expect("pinned");
            assert!(store.pinned().expect("pins").contains(&cid));
        }
        node.set_fault(Some(IpfsFault::WrongCid));
        assert!(store.store(&sample("Other"), true).is_err());
        assert_ne!(
            diff_cid(&sample("A")).expect("cid"),
            diff_cid(&sample("B")).expect("cid")
        );
    }

    #[test]
    fn without_a_node_nothing_is_stored() {
        let error = IpfsDiffStore::unconfigured()
            .store(&sample("New"), true)
            .expect_err("no node");
        assert!(error.is_not_configured());
    }
}
