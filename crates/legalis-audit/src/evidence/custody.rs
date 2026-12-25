//! The links and signatures of an evidence chain of custody.
//!
//! [`CustodyEntry`] has no field for a link, so the link travels in its
//! `signature` field as versioned text:
//!
//! * `lgcs1:<link digest>` for an entry that is linked but not signed;
//! * `lgcs1:<link digest>:<signature>` for an entry signed by its custodian
//!   (a `legalis_crypto::sign::Signature` in base64url, over the 32-byte
//!   link digest, under [`EVIDENCE_CUSTODY_SIGNATURE_CONTEXT`]).
//!
//! The link digest of entry `i` is the canonical digest (RFC 8785 JSON in
//! a length-prefixed SHA-256 transcript) under
//! [`EVIDENCE_CUSTODY_LINK_DOMAIN`] of the chain's evidence id and
//! description, the position `i`, the link digest of entry `i - 1` (none
//! for the first) and every field of the entry except `signature`.
//! Changing, inserting, removing or reordering an entry therefore breaks
//! every later link, and a signature covers its entry and the whole history
//! before it.

use super::{ChainOfCustody, Custodian, CustodyAction, CustodyEntry};
use crate::contexts::{EVIDENCE_CUSTODY_LINK_DOMAIN, EVIDENCE_CUSTODY_SIGNATURE_CONTEXT};
use crate::{AuditError, AuditResult};
use chrono::{DateTime, Utc};
use legalis_crypto::canonical::canonical_digest;
use legalis_crypto::hash::Digest;
use legalis_crypto::sign::{PublicKey, PublicKeyId, Signature, Signer, TrustStore, Validity};
use serde::Serialize;
use std::collections::HashMap;
use std::str::FromStr;
use std::time::SystemTime;
use uuid::Uuid;

/// The prefix of a custody link in [`CustodyEntry::signature`].
pub const CUSTODY_LINK_PREFIX: &str = "lgcs1:";

/// The outcome of a successful custody validation.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CustodyValidation {
    /// Number of entries checked.
    pub entries: usize,
    /// Number of entries that carry a custodian signature (whether checked
    /// or not: only [`ChainOfCustody::validate_with`] checks them).
    pub signed_entries: usize,
    /// Link digest of the last entry (64 hex digits). Keep it elsewhere -
    /// anchored, time-stamped or with the case file - to detect entries cut
    /// off at the end.
    pub head: String,
}

/// The keys of the custodians a verifier trusts: which key may sign for
/// which custodian id, with validity windows and revocation.
#[derive(Debug, Clone, Default)]
pub struct CustodianKeys {
    trust: TrustStore,
    by_custodian: HashMap<String, PublicKeyId>,
}

impl CustodianKeys {
    /// No keys.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `key` as the key of custodian `custodian_id`, valid within
    /// `validity` (checked at the validation time, not at the time an
    /// entry claims).
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a key that is registered already for
    /// another custodian (one key must not count as two people) or with
    /// another validity. Registering the same key again unchanged is fine; a
    /// new key replaces the custodian's old one.
    pub fn register(
        &mut self,
        custodian_id: impl Into<String>,
        key: PublicKey,
        validity: Validity,
    ) -> AuditResult<PublicKeyId> {
        let custodian_id = custodian_id.into();
        let id = key.key_id();
        if let Some((other, _)) = self
            .by_custodian
            .iter()
            .find(|(holder, held)| **held == id && **holder != custodian_id)
        {
            return Err(AuditError::InvalidRecord(format!(
                "key {id} of {custodian_id:?} is registered for {other:?} already"
            )));
        }
        match self.trust.get(&id) {
            Some(known) if known.validity() != validity => {
                return Err(AuditError::InvalidRecord(format!(
                    "key {id} is registered with another validity already"
                )));
            }
            Some(_) => {}
            None => {
                self.trust.insert(key, validity)?;
            }
        }
        self.by_custodian.insert(custodian_id, id);
        Ok(id)
    }

    /// Revokes the key of `custodian_id` from time `at` on.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an unknown custodian.
    pub fn revoke(&mut self, custodian_id: &str, at: SystemTime) -> AuditResult<()> {
        let id = self.by_custodian.get(custodian_id).ok_or_else(|| {
            AuditError::InvalidRecord(format!("custodian {custodian_id:?} has no key"))
        })?;
        Ok(self.trust.revoke(id, at)?)
    }

    /// Verifies `signature` over `message` under `context` at time `at` and
    /// checks that the key that made it is the one registered for
    /// `holder_id`. Shared by the other key-holder checks of this crate
    /// ([`crate::custody`], [`crate::integrity::witness`]).
    ///
    /// # Errors
    ///
    /// The trust store's errors (unknown, expired or revoked key, a
    /// signature that does not verify); [`AuditError::TamperDetected`] when
    /// the key is not the one registered for `holder_id`.
    pub(crate) fn verify_holder(
        &self,
        holder_id: &str,
        at: SystemTime,
        context: &str,
        message: &[u8],
        signature: &Signature,
    ) -> AuditResult<PublicKeyId> {
        let signer = self.trust.verify_at(at, context, message, signature)?;
        if self.by_custodian.get(holder_id) != Some(&signer) {
            return Err(AuditError::TamperDetected(format!(
                "the signature is not made by the key registered for {holder_id:?}"
            )));
        }
        Ok(signer)
    }
}

#[derive(Serialize)]
struct LinkView<'a> {
    evidence_id: &'a Uuid,
    description: &'a str,
    position: u64,
    previous: Option<&'a str>,
    id: &'a Uuid,
    timestamp: &'a DateTime<Utc>,
    custodian: &'a Custodian,
    action: &'a CustodyAction,
    location: Option<&'a str>,
    notes: Option<&'a str>,
}

/// A parsed link tag.
struct Tag<'a> {
    digest: &'a str,
    signature: Option<&'a str>,
}

fn parse_tag(text: &str) -> Option<Tag<'_>> {
    let rest = text.strip_prefix(CUSTODY_LINK_PREFIX)?;
    let (digest, signature) = match rest.split_once(':') {
        Some((d, s)) => (d, Some(s)),
        None => (rest, None),
    };
    let parsed = Digest::<32>::from_hex(digest).ok()?;
    (parsed.to_hex() == digest).then_some(Tag { digest, signature })
}

impl ChainOfCustody {
    fn link_digest(
        &self,
        position: usize,
        previous: Option<&str>,
        entry: &CustodyEntry,
    ) -> AuditResult<Digest<32>> {
        let view = LinkView {
            evidence_id: &self.evidence_id,
            description: &self.description,
            position: position as u64,
            previous,
            id: &entry.id,
            timestamp: &entry.timestamp,
            custodian: &entry.custodian,
            action: &entry.action,
            location: entry.location.as_deref(),
            notes: entry.notes.as_deref(),
        };
        canonical_digest(EVIDENCE_CUSTODY_LINK_DOMAIN, &view)
            .map_err(|e| AuditError::InvalidRecord(format!("custody link cannot be encoded: {e}")))
    }

    /// The link digest the next entry links to.
    fn last_link(&self) -> Option<String> {
        self.entries
            .last()
            .and_then(|e| e.signature.as_deref())
            .and_then(parse_tag)
            .map(|t| t.digest.to_string())
    }

    pub(super) fn push_linked(&mut self, mut entry: CustodyEntry) {
        let previous = self.last_link();
        entry.signature = match self.link_digest(self.entries.len(), previous.as_deref(), &entry) {
            Ok(d) => Some(format!("{CUSTODY_LINK_PREFIX}{}", d.to_hex())),
            Err(e) => {
                tracing::warn!("custody entry {} cannot be linked: {e}", entry.id);
                None
            }
        };
        self.entries.push(entry);
        self.intact = self.validate();
    }

    /// Adds `entry` linked to the entry before it and signed by `signer`
    /// (the custodian's key) over the link digest. Any signature the caller
    /// wrote into the entry is replaced.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the entry cannot be encoded; the
    /// signer's errors. The chain is unchanged on error.
    pub fn add_signed_entry(
        &mut self,
        mut entry: CustodyEntry,
        signer: &dyn Signer,
    ) -> AuditResult<()> {
        let previous = self.last_link();
        let digest = self.link_digest(self.entries.len(), previous.as_deref(), &entry)?;
        let signature = signer.sign(EVIDENCE_CUSTODY_SIGNATURE_CONTEXT, digest.as_bytes())?;
        entry.signature = Some(format!(
            "{CUSTODY_LINK_PREFIX}{}:{signature}",
            digest.to_hex()
        ));
        self.entries.push(entry);
        self.intact = self.validate();
        Ok(())
    }

    /// The link digest of the last entry, if the chain is linked.
    #[must_use]
    pub fn head(&self) -> Option<String> {
        self.try_validate().ok().map(|v| v.head)
    }

    /// [`ChainOfCustody::validate`] with the reason of a failure.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an empty chain or an entry without
    /// a link (0.1.6); [`AuditError::TamperDetected`] naming the first entry
    /// out of chronological order or whose link does not match.
    pub fn try_validate(&self) -> AuditResult<CustodyValidation> {
        self.check_links(None)
    }

    /// Validates the links ([`ChainOfCustody::try_validate`]) and the
    /// custodian signature of every entry at time `at`: each entry must be
    /// signed, by the key registered in `keys` for the entry's custodian id,
    /// valid and not revoked at `at`.
    ///
    /// # Errors
    ///
    /// As [`ChainOfCustody::try_validate`]; [`AuditError::TamperDetected`]
    /// for an unsigned entry, a signature that does not verify or one by a
    /// key that is not the custodian's; the trust store's errors (unknown,
    /// expired or revoked key) as [`AuditError::InvalidRecord`].
    pub fn validate_with(
        &self,
        keys: &CustodianKeys,
        at: SystemTime,
    ) -> AuditResult<CustodyValidation> {
        self.check_links(Some((keys, at)))
    }

    fn check_links(
        &self,
        keys: Option<(&CustodianKeys, SystemTime)>,
    ) -> AuditResult<CustodyValidation> {
        if self.entries.is_empty() {
            return Err(AuditError::InvalidRecord(
                "the chain of custody has no entries".into(),
            ));
        }
        let mut previous: Option<String> = None;
        let mut signed = 0usize;
        for (position, entry) in self.entries.iter().enumerate() {
            if position > 0 && entry.timestamp < self.entries[position - 1].timestamp {
                return Err(AuditError::TamperDetected(format!(
                    "custody entry {position} ({}) is earlier than the entry before it",
                    entry.id
                )));
            }
            let tag = entry
                .signature
                .as_deref()
                .and_then(parse_tag)
                .ok_or_else(|| {
                    AuditError::InvalidRecord(format!(
                        "custody entry {position} ({}) carries no custody link \
                     (a 0.1.6 chain: see migrate_v016)",
                        entry.id
                    ))
                })?;
            let digest = self.link_digest(position, previous.as_deref(), entry)?;
            if digest.to_hex() != tag.digest {
                return Err(AuditError::TamperDetected(format!(
                    "custody entry {position} ({}) does not match its link",
                    entry.id
                )));
            }
            if let Some(text) = tag.signature {
                signed += 1;
                let signature = Signature::from_str(text)
                    .ok()
                    .filter(|s| s.to_string() == text)
                    .ok_or_else(|| {
                        AuditError::TamperDetected(format!(
                            "custody entry {position} ({}) carries a malformed signature",
                            entry.id
                        ))
                    })?;
                if let Some((keys, at)) = keys {
                    let signer = keys.trust.verify_at(
                        at,
                        EVIDENCE_CUSTODY_SIGNATURE_CONTEXT,
                        digest.as_bytes(),
                        &signature,
                    )?;
                    if keys.by_custodian.get(&entry.custodian.id) != Some(&signer) {
                        return Err(AuditError::TamperDetected(format!(
                            "custody entry {position} ({}) is not signed by the key of \
                             custodian {:?}",
                            entry.id, entry.custodian.id
                        )));
                    }
                }
            } else if keys.is_some() {
                return Err(AuditError::TamperDetected(format!(
                    "custody entry {position} ({}) is not signed",
                    entry.id
                )));
            }
            previous = Some(digest.to_hex());
        }
        Ok(CustodyValidation {
            entries: self.entries.len(),
            signed_entries: signed,
            head: previous.unwrap_or_default(),
        })
    }

    /// The status line of [`ChainOfCustody::generate_report`].
    pub(super) fn link_status(&self) -> String {
        match self.try_validate() {
            Ok(v) => format!(
                "LINKED ({} of {} entries signed; signatures are checked by validate_with, \
                 not by this report)",
                v.signed_entries, v.entries
            ),
            Err(e) => format!("BROKEN ({e})"),
        }
    }

    /// Links the entries of a 0.1.6 chain (which carry no signature at all)
    /// in their present order and returns how many were linked. This
    /// attests nothing about the chain's past: it starts tamper evidence
    /// from now on.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when an entry already carries a
    /// signature or link; [`AuditError::TamperDetected`] when the entries
    /// are not in chronological order.
    pub fn migrate_v016(&mut self) -> AuditResult<usize> {
        if let Some(entry) = self.entries.iter().find(|e| e.signature.is_some()) {
            return Err(AuditError::InvalidRecord(format!(
                "custody entry {} already carries a signature or link; only chains written \
                 by 0.1.6 without signatures can be migrated",
                entry.id
            )));
        }
        let entries = std::mem::take(&mut self.entries);
        let count = entries.len();
        for entry in entries {
            self.push_linked(entry);
        }
        self.try_validate()?;
        Ok(count)
    }
}
