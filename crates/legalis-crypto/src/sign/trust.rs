//! Trusted public keys with validity windows and revocation.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::time::SystemTime;

use super::key_id::PublicKeyId;
use super::keys::PublicKey;
use super::signature::Signature;
use super::traits::Verifier;
use crate::error::{CryptoError, Result};

/// When a trusted key may verify: `not_before <= t < not_after`, each bound
/// optional.
///
/// # Example
///
/// ```
/// use std::time::{Duration, SystemTime, UNIX_EPOCH};
/// use legalis_crypto::sign::Validity;
///
/// let start = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
/// let v = Validity::unbounded().starting(start).until(start + Duration::from_secs(86_400));
/// assert!(v.contains(start));
/// assert!(!v.contains(start + Duration::from_secs(86_400)));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Validity {
    not_before: Option<SystemTime>,
    not_after: Option<SystemTime>,
}

impl Validity {
    /// No bounds: valid at every time.
    #[must_use]
    pub const fn unbounded() -> Self {
        Self {
            not_before: None,
            not_after: None,
        }
    }

    /// Valid from `t` (inclusive).
    #[must_use]
    pub const fn starting(mut self, t: SystemTime) -> Self {
        self.not_before = Some(t);
        self
    }

    /// Valid until `t` (exclusive).
    #[must_use]
    pub const fn until(mut self, t: SystemTime) -> Self {
        self.not_after = Some(t);
        self
    }

    /// The inclusive start, if any.
    #[must_use]
    pub const fn not_before(&self) -> Option<SystemTime> {
        self.not_before
    }

    /// The exclusive end, if any.
    #[must_use]
    pub const fn not_after(&self) -> Option<SystemTime> {
        self.not_after
    }

    /// `true` when `t` lies inside the window.
    #[must_use]
    pub fn contains(&self, t: SystemTime) -> bool {
        self.not_before.is_none_or(|nb| t >= nb) && self.not_after.is_none_or(|na| t < na)
    }
}

/// One entry of a [`TrustStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedKey {
    public_key: PublicKey,
    validity: Validity,
    revoked_at: Option<SystemTime>,
}

impl TrustedKey {
    /// The public key.
    #[must_use]
    pub fn public_key(&self) -> &PublicKey {
        &self.public_key
    }

    /// The validity window.
    #[must_use]
    pub fn validity(&self) -> Validity {
        self.validity
    }

    /// When the key was revoked, if it was.
    #[must_use]
    pub fn revoked_at(&self) -> Option<SystemTime> {
        self.revoked_at
    }
}

/// A set of trusted signature keys, looked up by [`PublicKeyId`].
///
/// Verification takes the time explicitly (no hidden clock): a key verifies
/// at time `t` only when `t` is inside its [`Validity`] window and the key
/// was not revoked at or before `t`. Pass the current time, unless the
/// signing time is itself established by a trusted source (for example a
/// timestamping authority), in which case pass that time so that signatures
/// made before a revocation still verify.
///
/// # Example
///
/// ```
/// use std::time::SystemTime;
/// use legalis_crypto::sign::{SignatureAlgorithm, SigningKey, TrustStore, Validity, Verifier};
///
/// let key = SigningKey::generate(SignatureAlgorithm::default())?;
/// let mut store = TrustStore::new();
/// let id = store.insert(key.public_key().clone(), Validity::unbounded())?;
///
/// let sig = key.sign("legalis/core/statute/v1", b"statute bytes")?;
/// let now = SystemTime::now();
/// assert_eq!(store.verify_at(now, "legalis/core/statute/v1", b"statute bytes", &sig)?, id);
///
/// store.revoke(&id, now)?;
/// let err = store.at(now).verify("legalis/core/statute/v1", b"statute bytes", &sig).unwrap_err();
/// assert!(err.is_key_unusable());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, Default)]
pub struct TrustStore {
    keys: BTreeMap<PublicKeyId, TrustedKey>,
}

impl TrustStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a key and returns its id.
    ///
    /// A key that is already present is refused rather than replaced, so
    /// rebuilding a store from a key list can never clear a revocation or
    /// silently change a validity window. Change the window of a present key
    /// with [`TrustStore::set_validity`] (which keeps any revocation); a key
    /// is only ever un-revoked by an explicit [`TrustStore::remove`] followed
    /// by `insert`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when a key with the same id is already in
    /// the store.
    pub fn insert(&mut self, public_key: PublicKey, validity: Validity) -> Result<PublicKeyId> {
        let id = public_key.key_id();
        match self.keys.entry(id) {
            Entry::Occupied(_) => Err(CryptoError::malformed(
                "trust store",
                format!("key id {id} is already present"),
            )),
            Entry::Vacant(slot) => {
                slot.insert(TrustedKey {
                    public_key,
                    validity,
                    revoked_at: None,
                });
                Ok(id)
            }
        }
    }

    /// Replaces the validity window of a present key. A revocation is kept:
    /// a key revoked at `r` stays unusable from `r` on whatever the window.
    ///
    /// # Errors
    ///
    /// [`CryptoError::KeyNotFound`] for an unknown id.
    pub fn set_validity(&mut self, id: &PublicKeyId, validity: Validity) -> Result<()> {
        let entry = self
            .keys
            .get_mut(id)
            .ok_or_else(|| CryptoError::KeyNotFound {
                key_id: id.to_string(),
            })?;
        entry.validity = validity;
        Ok(())
    }

    /// Marks a key revoked from time `at` on. Revoking again keeps the
    /// earlier of the two times; nothing in the store clears a revocation
    /// short of removing the key.
    ///
    /// # Errors
    ///
    /// [`CryptoError::KeyNotFound`] for an unknown id.
    pub fn revoke(&mut self, id: &PublicKeyId, at: SystemTime) -> Result<()> {
        let entry = self
            .keys
            .get_mut(id)
            .ok_or_else(|| CryptoError::KeyNotFound {
                key_id: id.to_string(),
            })?;
        entry.revoked_at = Some(entry.revoked_at.map_or(at, |old| old.min(at)));
        Ok(())
    }

    /// Removes a key; returns it if it was present.
    pub fn remove(&mut self, id: &PublicKeyId) -> Option<TrustedKey> {
        self.keys.remove(id)
    }

    /// The entry for `id`.
    #[must_use]
    pub fn get(&self, id: &PublicKeyId) -> Option<&TrustedKey> {
        self.keys.get(id)
    }

    /// `true` when `id` is in the store.
    #[must_use]
    pub fn contains(&self, id: &PublicKeyId) -> bool {
        self.keys.contains_key(id)
    }

    /// The ids in the store, in order.
    pub fn key_ids(&self) -> impl Iterator<Item = &PublicKeyId> {
        self.keys.keys()
    }

    /// Number of keys.
    #[must_use]
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// `true` when the store is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// The key that may verify at time `at`.
    fn usable_at(&self, id: &PublicKeyId, at: SystemTime) -> Result<&PublicKey> {
        let entry = self.keys.get(id).ok_or_else(|| CryptoError::KeyNotFound {
            key_id: id.to_string(),
        })?;
        if entry.revoked_at.is_some_and(|r| at >= r) {
            return Err(CryptoError::KeyUnusable {
                key_id: id.to_string(),
                reason: "revoked".into(),
            });
        }
        if entry.validity.not_before.is_some_and(|nb| at < nb) {
            return Err(CryptoError::KeyUnusable {
                key_id: id.to_string(),
                reason: "not yet valid".into(),
            });
        }
        if entry.validity.not_after.is_some_and(|na| at >= na) {
            return Err(CryptoError::KeyUnusable {
                key_id: id.to_string(),
                reason: "validity period ended".into(),
            });
        }
        Ok(&entry.public_key)
    }

    /// Verifies `signature` with the key it names, as of time `at`, and
    /// returns that key's id.
    ///
    /// # Errors
    ///
    /// [`CryptoError::KeyNotFound`] when the signer is not in the store;
    /// [`CryptoError::KeyUnusable`] when it is revoked or outside its
    /// validity window at `at`; [`CryptoError::VerificationFailed`] when the
    /// signature does not verify.
    pub fn verify_at(
        &self,
        at: SystemTime,
        context: &str,
        message: &[u8],
        signature: &Signature,
    ) -> Result<PublicKeyId> {
        let key = self.usable_at(&signature.key_id(), at)?;
        key.verify(context, message, signature)?;
        Ok(key.key_id())
    }

    /// A [`Verifier`] view of the store at time `at`.
    #[must_use]
    pub fn at(&self, at: SystemTime) -> TrustStoreAt<'_> {
        TrustStoreAt { store: self, at }
    }
}

/// A [`TrustStore`] fixed at one point in time; implements [`Verifier`].
#[derive(Debug, Clone, Copy)]
pub struct TrustStoreAt<'a> {
    store: &'a TrustStore,
    at: SystemTime,
}

impl Verifier for TrustStoreAt<'_> {
    fn verify(&self, context: &str, message: &[u8], signature: &Signature) -> Result<PublicKeyId> {
        self.store.verify_at(self.at, context, message, signature)
    }
}
