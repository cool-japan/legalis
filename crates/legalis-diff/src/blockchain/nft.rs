//! NFT generation for important diffs.
//!
//! Significant statute changes can be tokenised as non-fungible tokens. Each
//! [`DiffNft`] has a deterministic `token_id` derived from the diff's content
//! hash (so the same diff always yields the same token and duplicates are
//! rejected), ERC-721-style [`NftMetadata`], an owner [`Address`], and a
//! hash chain of [`ProvenanceEntry`]s recording every mint and transfer.
//! The [`NftRegistry`] is the in-memory collection that mints, transfers, burns
//! and indexes tokens by owner; serialising a token's metadata to a token URI
//! is supported for off-chain display.
//!
//! # Who may transfer
//!
//! The owner's address is the hash of a public key
//! ([`address_of`](super::authorization::address_of)), and the registry
//! carries out only what that key signed: [`NftRegistry::prepare`] gives the
//! [`NftRequest`] to sign, [`NftRegistry::submit`] takes the
//! [`SignedNftOperation`]. The signatures of the transfers are kept, and an
//! [`NftProof`] lets anyone check them. A token whose owner is not such an
//! address (a label) can never be moved. Minting is not signed: it is the word
//! of whoever runs the registry.
//!
//! ```
//! use legalis_core::{Effect, EffectType, Statute};
//! use legalis_crypto::sign::SigningKey;
//! use legalis_diff::blockchain::authorization::address_of;
//! use legalis_diff::blockchain::nft::NftOperation;
//! use legalis_diff::blockchain::{Address, NftRegistry};
//!
//! let old = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
//! let mut new = old.clone();
//! new.effect = Effect::new(EffectType::Revoke, "Revoked");
//! let diff = legalis_diff::diff(&old, &new)?;
//!
//! let key = SigningKey::generate(Default::default())?;
//! let mut registry = NftRegistry::with_id("registry.example");
//! let token = registry.mint(&diff, &address_of(key.public_key()))?;
//!
//! let to = Address::from_label("archive");
//! let request = registry.prepare(&token, NftOperation::Transfer { to: to.clone() })?;
//! registry.submit(&request.sign(&key)?)?;
//! assert_eq!(registry.owner_of(&token), Some(to));
//! registry.proof(&token)?.verify("registry.example")?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use super::ledger::DiffRecord;
use super::{Address, sha256_hex, sha256_parts};
use crate::runtime::unix_seconds;
use crate::{DiffError, DiffResult, Severity, StatuteDiff};
use legalis_core::clock::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

mod signed;

pub use signed::{NftOperation, NftProof, NftRequest, SignedNftOperation};

/// [`NftRegistry::id`] of a registry that was not given a name.
const DEFAULT_ID: &str = "legalis-diff";

const ZERO_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// A single ERC-721-style metadata attribute.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NftAttribute {
    /// Attribute name.
    pub trait_type: String,
    /// Attribute value (stringified).
    pub value: String,
}

impl NftAttribute {
    /// Creates an attribute.
    pub fn new(trait_type: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            trait_type: trait_type.into(),
            value: value.into(),
        }
    }
}

/// ERC-721-style metadata for a diff NFT.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NftMetadata {
    /// Display name.
    pub name: String,
    /// Human-readable description.
    pub description: String,
    /// Statute the diff applies to.
    pub statute_id: String,
    /// Content hash of the tokenised diff.
    pub diff_hash: String,
    /// Severity of the tokenised diff.
    pub severity: Severity,
    /// Number of changes in the diff.
    pub change_count: usize,
    /// Additional attributes.
    pub attributes: Vec<NftAttribute>,
    /// UNIX timestamp the metadata was created.
    pub created_at: u64,
}

/// One step in a token's provenance chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceEntry {
    /// Previous owner (`None` for the mint).
    pub from: Option<String>,
    /// New owner after this step.
    pub to: String,
    /// UNIX timestamp of the step.
    pub timestamp: u64,
    /// Hash of the previous entry (zero hash for the mint).
    pub previous_hash: String,
    /// Hash committing to this entry and its predecessor.
    pub entry_hash: String,
}

/// A non-fungible token representing an important diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffNft {
    /// Deterministic, unique token identifier.
    pub token_id: String,
    /// Current owner.
    pub owner: String,
    /// Token metadata.
    pub metadata: NftMetadata,
    /// UNIX timestamp of minting.
    pub minted_at: u64,
    /// Provenance chain (mint followed by transfers).
    pub provenance: Vec<ProvenanceEntry>,
}

impl DiffNft {
    /// Whether the provenance chain is consistent: the hashes are the ones of
    /// the entries, each entry starts from the owner the one before it ended
    /// with, and the last one ends with [`DiffNft::owner`].
    ///
    /// Whoever altered the chain could have computed the hashes anew. That the
    /// owners agreed to the transfers is checked by [`NftProof::verify`].
    pub fn verify_provenance(&self) -> bool {
        let mut previous_hash = ZERO_HASH.to_string();
        let mut previous_owner = None;
        for entry in &self.provenance {
            if entry.previous_hash != previous_hash || entry.from.as_deref() != previous_owner {
                return false;
            }
            let expected = provenance_hash(
                &self.token_id,
                entry.from.as_deref(),
                &entry.to,
                entry.timestamp,
                &entry.previous_hash,
            );
            if expected != entry.entry_hash {
                return false;
            }
            previous_hash = entry.entry_hash.clone();
            previous_owner = Some(entry.to.as_str());
        }
        match self.provenance.last() {
            Some(last) => last.to == self.owner,
            None => false,
        }
    }

    /// Serialises the metadata to a JSON token URI document.
    ///
    /// # Errors
    ///
    /// Returns [`DiffError::SerializationError`] if serialization fails.
    pub fn token_uri(&self) -> DiffResult<String> {
        serde_json::to_string(&self.metadata).map_err(|e| {
            DiffError::SerializationError(format!("failed to serialize token metadata: {}", e))
        })
    }
}

/// An in-memory registry (collection) of diff NFTs.
#[derive(Debug, Clone)]
pub struct NftRegistry {
    id: String,
    tokens: HashMap<String, DiffNft>,
    owner_index: HashMap<String, Vec<String>>,
    histories: HashMap<String, History>,
    clock: Arc<dyn Clock>,
}

/// The signed operations on a token.
#[derive(Debug, Clone, Default)]
struct History {
    /// How many there ever were. Burning a token and minting it again does not
    /// start anew, or an old signature could be used again.
    sequence: u64,
    /// Those since the token was minted last.
    operations: Vec<SignedNftOperation>,
}

impl Default for NftRegistry {
    fn default() -> Self {
        Self::with_id(DEFAULT_ID)
    }
}

impl NftRegistry {
    /// Creates an empty registry, named `legalis-diff` like every other
    /// registry made this way. The same token of the same owner can exist in
    /// several of them, and a signature for one can then be good for another:
    /// where there are several, use [`Self::with_id`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an empty registry with a name that no other registry has. The
    /// owners sign it with every operation.
    pub fn with_id(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            tokens: HashMap::new(),
            owner_index: HashMap::new(),
            histories: HashMap::new(),
            clock: Arc::new(SystemClock),
        }
    }

    /// Takes the times of minting and transferring from a clock.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The name of the registry.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Number of live tokens.
    pub fn len(&self) -> usize {
        self.tokens.len()
    }

    /// Whether the registry holds no tokens.
    pub fn is_empty(&self) -> bool {
        self.tokens.is_empty()
    }

    /// Mints an NFT for a diff, owned by `owner`.
    ///
    /// The token id is derived from the diff content, so minting the same diff
    /// twice is rejected.
    ///
    /// # Errors
    ///
    /// Returns [`DiffError::SerializationError`] if the diff cannot be hashed, or
    /// [`DiffError::NftError`] if a token for this diff already exists.
    pub fn mint(&mut self, diff: &StatuteDiff, owner: &Address) -> DiffResult<String> {
        let bytes = serde_json::to_vec(diff).map_err(|e| {
            DiffError::SerializationError(format!("failed to serialize diff: {}", e))
        })?;
        let diff_hash = sha256_hex(&bytes);
        self.mint_with_hash(
            &diff.statute_id,
            &diff_hash,
            diff.impact.severity,
            diff.changes.len(),
            owner,
        )
    }

    /// Mints an NFT from a ledger [`DiffRecord`], reusing its content hash.
    ///
    /// # Errors
    ///
    /// Returns [`DiffError::NftError`] if a token for this diff already exists or
    /// the record contradicts the diff it holds
    /// ([`DiffRecord::verify_content`]).
    pub fn mint_from_record(&mut self, record: &DiffRecord, owner: &Address) -> DiffResult<String> {
        if !record.verify_content()? {
            return Err(DiffError::NftError(format!(
                "the record for statute '{}' contradicts the diff it holds",
                record.statute_id
            )));
        }
        self.mint_with_hash(
            &record.statute_id,
            &record.diff_hash,
            record.severity,
            record.change_count,
            owner,
        )
    }

    fn mint_with_hash(
        &mut self,
        statute_id: &str,
        diff_hash: &str,
        severity: Severity,
        change_count: usize,
        owner: &Address,
    ) -> DiffResult<String> {
        let token_id = token_id_for(diff_hash, statute_id);
        if self.tokens.contains_key(&token_id) {
            return Err(DiffError::NftError(format!(
                "an NFT already exists for diff {} of statute '{}'",
                diff_hash, statute_id
            )));
        }
        let now = unix_seconds(self.clock.as_ref());
        let metadata = NftMetadata {
            name: format!("Statute Diff: {}", statute_id),
            description: format!(
                "Tokenised {:?}-severity change set ({} change(s)) for statute '{}'",
                severity, change_count, statute_id
            ),
            statute_id: statute_id.to_string(),
            diff_hash: diff_hash.to_string(),
            severity,
            change_count,
            attributes: vec![
                NftAttribute::new("severity", format!("{:?}", severity)),
                NftAttribute::new("change_count", change_count.to_string()),
                NftAttribute::new("statute_id", statute_id),
            ],
            created_at: now,
        };
        let genesis = make_provenance(&token_id, None, owner.as_str(), now, ZERO_HASH);
        let nft = DiffNft {
            token_id: token_id.clone(),
            owner: owner.to_string(),
            metadata,
            minted_at: now,
            provenance: vec![genesis],
        };
        self.owner_index
            .entry(owner.to_string())
            .or_default()
            .push(token_id.clone());
        self.tokens.insert(token_id.clone(), nft);
        if let Some(history) = self.histories.get_mut(&token_id) {
            history.operations.clear();
        }
        Ok(token_id)
    }

    /// Returns a token by id.
    pub fn get(&self, token_id: &str) -> Option<&DiffNft> {
        self.tokens.get(token_id)
    }

    /// Returns the owner of a token.
    pub fn owner_of(&self, token_id: &str) -> Option<Address> {
        self.tokens
            .get(token_id)
            .map(|n| Address::from_label(n.owner.clone()))
    }

    /// Returns the token ids owned by `owner`.
    pub fn tokens_of(&self, owner: &Address) -> Vec<String> {
        self.owner_index
            .get(owner.as_str())
            .cloned()
            .unwrap_or_default()
    }

    /// The operation on a token as its owner has to sign it. It is good for
    /// the present state of the token only.
    ///
    /// # Errors
    ///
    /// [`DiffError::NftError`] if the token does not exist or would go to its
    /// current owner.
    pub fn prepare(&self, token_id: &str, operation: NftOperation) -> DiffResult<NftRequest> {
        let nft = self
            .tokens
            .get(token_id)
            .ok_or_else(|| DiffError::NftError(format!("unknown token '{}'", token_id)))?;
        if matches!(&operation, NftOperation::Transfer { to } if to.as_str() == nft.owner) {
            return Err(DiffError::NftError(
                "cannot transfer a token to its current owner".to_string(),
            ));
        }
        Ok(NftRequest {
            registry: self.id.clone(),
            token_id: token_id.to_string(),
            owner: Address::from_label(nft.owner.as_str()),
            sequence: self.histories.get(token_id).map_or(0, |h| h.sequence),
            provenance_head: provenance_head(nft).to_string(),
            operation,
        })
    }

    /// Carries out an operation that the owner of the token signed.
    ///
    /// # Errors
    ///
    /// Nothing changes on an error:
    ///
    /// - [`DiffError::NftError`] when the token does not exist, or the request
    ///   is not the one [`Self::prepare`] gives now (it is for another
    ///   registry, or the token was moved since).
    /// - [`DiffError::AccessDenied`] or [`DiffError::AuthenticationFailed`]
    ///   when the owner did not sign it.
    pub fn submit(&mut self, signed: &SignedNftOperation) -> DiffResult<()> {
        let request = signed.request();
        let token_id = request.token_id();
        if self.prepare(token_id, request.operation().clone())? != *request {
            return Err(DiffError::NftError(format!(
                "the request is not for the present state of token '{token_id}' in the registry \
                 '{}'",
                self.id
            )));
        }
        signed.verify()?;
        let sequence = request
            .sequence
            .checked_add(1)
            .ok_or_else(|| DiffError::NftError("sequence numbers used up".to_string()))?;
        match request.operation() {
            NftOperation::Transfer { to } => {
                let now = unix_seconds(self.clock.as_ref());
                if let Some(nft) = self.tokens.get_mut(token_id) {
                    nft.provenance.push(make_provenance(
                        token_id,
                        Some(request.owner().as_str()),
                        to.as_str(),
                        now,
                        &request.provenance_head,
                    ));
                    nft.owner = to.to_string();
                }
                self.owner_index
                    .entry(to.to_string())
                    .or_default()
                    .push(token_id.to_string());
            }
            NftOperation::Burn => {
                self.tokens.remove(token_id);
            }
        }
        if let Some(list) = self.owner_index.get_mut(request.owner().as_str()) {
            list.retain(|t| t != token_id);
        }
        let history = self.histories.entry(token_id.to_string()).or_default();
        history.sequence = sequence;
        history.operations.push(signed.clone());
        Ok(())
    }

    /// The signed operations on a token since it was minted; for a burned
    /// token, the last one is the burn.
    #[must_use]
    pub fn operations_of(&self, token_id: &str) -> &[SignedNftOperation] {
        self.histories
            .get(token_id)
            .map_or(&[], |history| history.operations.as_slice())
    }

    /// The token with the signatures of all its transfers.
    ///
    /// # Errors
    ///
    /// [`DiffError::NftError`] if the token does not exist.
    pub fn proof(&self, token_id: &str) -> DiffResult<NftProof> {
        let token = self
            .tokens
            .get(token_id)
            .ok_or_else(|| DiffError::NftError(format!("unknown token '{}'", token_id)))?;
        Ok(NftProof {
            token: token.clone(),
            transfers: self.operations_of(token_id).to_vec(),
        })
    }

    /// Always refuses: `from` is public, so it does not show that the owner
    /// agrees.
    ///
    /// # Errors
    ///
    /// Always [`DiffError::AccessDenied`].
    #[deprecated(
        since = "0.1.7",
        note = "always refused: not signed by the owner; use prepare, NftRequest::sign and submit"
    )]
    pub fn transfer(&mut self, token_id: &str, from: &Address, to: &Address) -> DiffResult<()> {
        Err(unsigned(&format!(
            "the transfer of token '{token_id}' from {from} to {to}"
        )))
    }

    /// Always refuses: `owner` is public, so it does not show that the owner
    /// agrees.
    ///
    /// # Errors
    ///
    /// Always [`DiffError::AccessDenied`].
    #[deprecated(
        since = "0.1.7",
        note = "always refused: not signed by the owner; use prepare, NftRequest::sign and submit"
    )]
    pub fn burn(&mut self, token_id: &str, owner: &Address) -> DiffResult<()> {
        Err(unsigned(&format!(
            "the burning of token '{token_id}' of {owner}"
        )))
    }
}

fn unsigned(what: &str) -> DiffError {
    DiffError::AccessDenied(format!(
        "{what} is not signed by the owner; use NftRegistry::prepare, NftRequest::sign and \
         NftRegistry::submit"
    ))
}

/// The hash of the last provenance entry.
fn provenance_head(nft: &DiffNft) -> &str {
    nft.provenance
        .last()
        .map_or(ZERO_HASH, |entry| entry.entry_hash.as_str())
}

/// Returns whether a diff is significant enough to warrant minting an NFT.
///
/// Important diffs are those with at least [`Severity::Major`] impact or that
/// change the statute's outcome.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::diff;
/// use legalis_diff::blockchain::is_mint_worthy;
///
/// let old = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
/// let mut new = old.clone();
/// new.effect = Effect::new(EffectType::Revoke, "Revoked");
/// let d = diff(&old, &new).unwrap();
/// assert!(is_mint_worthy(&d));
/// ```
pub fn is_mint_worthy(diff: &StatuteDiff) -> bool {
    diff.impact.severity >= Severity::Major || diff.impact.affects_outcome
}

/// Derives a deterministic token id from a diff hash and statute id.
fn token_id_for(diff_hash: &str, statute_id: &str) -> String {
    let digest = sha256_parts(&[diff_hash.as_bytes(), statute_id.as_bytes()]);
    format!("nft-{}", &digest[..40])
}

/// Computes the hash committing to a provenance entry.
fn provenance_hash(
    token_id: &str,
    from: Option<&str>,
    to: &str,
    timestamp: u64,
    previous_hash: &str,
) -> String {
    sha256_parts(&[
        token_id.as_bytes(),
        from.unwrap_or("").as_bytes(),
        to.as_bytes(),
        &timestamp.to_le_bytes(),
        previous_hash.as_bytes(),
    ])
}

/// Builds a provenance entry with its committed hash.
fn make_provenance(
    token_id: &str,
    from: Option<&str>,
    to: &str,
    timestamp: u64,
    previous_hash: &str,
) -> ProvenanceEntry {
    let entry_hash = provenance_hash(token_id, from, to, timestamp, previous_hash);
    ProvenanceEntry {
        from: from.map(|f| f.to_string()),
        to: to.to_string(),
        timestamp,
        previous_hash: previous_hash.to_string(),
        entry_hash,
    }
}

#[cfg(test)]
mod tests;
