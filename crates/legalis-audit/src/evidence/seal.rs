//! Hashing and sealing of evidence packages.
//!
//! * `item_hash` of an audit-record item: `sha256:<hex>`, the legalis-crypto
//!   canonical digest (RFC 8785 JSON in a length-prefixed SHA-256
//!   transcript) of the record under [`EVIDENCE_ITEM_DOMAIN`].
//! * `package_hash`: `sha256:<hex>`, the canonical digest under
//!   [`EVIDENCE_PACKAGE_DOMAIN`] of every field except `package_hash`
//!   itself: id, case id, creation time (full precision), collector, every
//!   field of every item, metadata, the sealed flag and the signature.
//! * seal: a `legalis_crypto::sign` signature under
//!   [`EVIDENCE_SEAL_SIGNATURE_CONTEXT`] over [`EvidencePackage::seal_digest`]
//!   (the canonical digest under [`EVIDENCE_SEAL_DOMAIN`] of the content:
//!   everything but the sealed flag, the signature and the package hash).
//!
//! 0.1.6 wrote a 64-bit polynomial hash (`h = h * 31 + b`) in bare hex over
//! the id, case id, creation second, item hashes and metadata, and stored
//! any text as the "signature". Such packages fail
//! [`EvidencePackage::try_verify`] with a legacy-hash error; check them
//! read-only with [`EvidencePackage::verify_legacy_v016`] and re-hash them
//! with [`EvidencePackage::migrate_v016`].

use super::{EvidenceCollector, EvidenceItem, EvidencePackage};
use crate::contexts::{
    EVIDENCE_ITEM_DOMAIN, EVIDENCE_PACKAGE_DOMAIN, EVIDENCE_SEAL_DOMAIN,
    EVIDENCE_SEAL_SIGNATURE_CONTEXT,
};
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use legalis_crypto::canonical::{canonical_digest, canonical_digest_with};
use legalis_crypto::hash::HashAlgorithm;
use legalis_crypto::sign::{PublicKeyId, Signature, Signer, TrustStore};
use serde::Serialize;
use std::collections::HashMap;
use std::str::FromStr;
use std::time::SystemTime;
use uuid::Uuid;

const CURRENT_PREFIX: &str = "sha256:";

/// The `item_hash` of an evidence item holding `record`.
///
/// # Errors
///
/// [`AuditError::InvalidRecord`] when the record cannot be canonically
/// encoded.
pub fn audit_record_item_hash(record: &AuditRecord) -> AuditResult<String> {
    canonical_digest_with(HashAlgorithm::Sha256, EVIDENCE_ITEM_DOMAIN, record)
        .map(|d| d.to_string())
        .map_err(|e| AuditError::InvalidRecord(format!("evidence item cannot be hashed: {e}")))
}

#[derive(Serialize)]
struct ContentView<'a> {
    id: &'a Uuid,
    case_id: &'a str,
    created_at: &'a DateTime<Utc>,
    collector: &'a EvidenceCollector,
    items: &'a [EvidenceItem],
    metadata: &'a HashMap<String, String>,
}

#[derive(Serialize)]
struct PackageView<'a> {
    content: ContentView<'a>,
    sealed: bool,
    signature: Option<&'a str>,
}

impl EvidencePackage {
    fn content_view(&self) -> ContentView<'_> {
        ContentView {
            id: &self.id,
            case_id: &self.case_id,
            created_at: &self.created_at,
            collector: &self.collector,
            items: &self.items,
            metadata: &self.metadata,
        }
    }

    /// The package hash, or an empty string (which never verifies) when
    /// the package cannot be encoded.
    pub(super) fn compute_hash(&self) -> String {
        match self.try_compute_hash() {
            Ok(hash) => hash,
            Err(e) => {
                tracing::warn!("evidence package {} cannot be hashed: {e}", self.id);
                String::new()
            }
        }
    }

    /// Computes the current-format package hash (`sha256:<hex>`).
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the package cannot be canonically
    /// encoded.
    pub fn try_compute_hash(&self) -> AuditResult<String> {
        let view = PackageView {
            content: self.content_view(),
            sealed: self.sealed,
            signature: self.signature.as_deref(),
        };
        canonical_digest_with(HashAlgorithm::Sha256, EVIDENCE_PACKAGE_DOMAIN, &view)
            .map(|d| d.to_string())
            .map_err(|e| {
                AuditError::InvalidRecord(format!("evidence package cannot be hashed: {e}"))
            })
    }

    /// The 32-byte digest a seal signature signs.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the package cannot be canonically
    /// encoded.
    pub fn seal_digest(&self) -> AuditResult<[u8; 32]> {
        canonical_digest(EVIDENCE_SEAL_DOMAIN, &self.content_view())
            .map(|d| d.into_bytes())
            .map_err(|e| AuditError::InvalidRecord(format!("evidence seal digest: {e}")))
    }

    /// Checks the package hash and the hash of every audit-record item.
    /// (Items without an audit record carry a hash the caller supplied;
    /// it is covered by the package hash but not recomputed.)
    ///
    /// # Errors
    ///
    /// [`AuditError::TamperDetected`] naming the item or package whose hash
    /// does not match; a legacy-hash [`AuditError::InvalidRecord`]
    /// ([`AuditError::is_legacy_hash`]) for a 0.1.6 package;
    /// [`AuditError::InvalidRecord`] for an unrecognised hash.
    pub fn try_verify(&self) -> AuditResult<()> {
        if !self.package_hash.starts_with(CURRENT_PREFIX) {
            return Err(if is_legacy_text(&self.package_hash) {
                AuditError::legacy_hash(format!(
                    "evidence package {} carries a 0.1.6 polynomial hash; check it with \
                     verify_legacy_v016 and re-hash it with migrate_v016",
                    self.id
                ))
            } else {
                AuditError::InvalidRecord(format!(
                    "evidence package {} has an unrecognised hash {:?}",
                    self.id, self.package_hash
                ))
            });
        }
        for item in &self.items {
            if let Some(record) = &item.audit_record
                && audit_record_item_hash(record)? != item.item_hash
            {
                return Err(AuditError::TamperDetected(format!(
                    "evidence item {} of package {} does not match its hash",
                    item.id, self.id
                )));
            }
        }
        if self.try_compute_hash()? != self.package_hash {
            return Err(AuditError::TamperDetected(format!(
                "evidence package {} does not match its hash",
                self.id
            )));
        }
        Ok(())
    }

    /// Seals the package with `signer`: signs [`EvidencePackage::seal_digest`]
    /// under [`EVIDENCE_SEAL_SIGNATURE_CONTEXT`], stores the signature
    /// (base64url text) and makes the package read-only.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the package is already sealed;
    /// the errors of [`EvidencePackage::try_verify`] (a damaged package is
    /// not sealed); the signer's errors.
    pub fn seal_with(&mut self, signer: &dyn Signer) -> AuditResult<()> {
        if self.sealed {
            return Err(AuditError::InvalidRecord(
                "Package already sealed".to_string(),
            ));
        }
        self.try_verify()?;
        let digest = self.seal_digest()?;
        let signature = signer.sign(EVIDENCE_SEAL_SIGNATURE_CONTEXT, &digest)?;
        self.signature = Some(signature.to_string());
        self.sealed = true;
        self.package_hash = self.try_compute_hash()?;
        Ok(())
    }

    /// Attaches a signature made elsewhere (the body of the deprecated
    /// `seal`).
    pub(super) fn attach_seal(&mut self, signature: String) -> AuditResult<()> {
        if self.sealed {
            return Err(AuditError::InvalidRecord(
                "Package already sealed".to_string(),
            ));
        }
        self.try_verify()?;
        let parsed = Signature::from_str(&signature).map_err(|_| {
            AuditError::InvalidRecord(
                "seal: the text is not a legalis-crypto signature over seal_digest()".into(),
            )
        })?;
        self.signature = Some(parsed.to_string());
        self.sealed = true;
        self.package_hash = self.try_compute_hash()?;
        Ok(())
    }

    /// Verifies the seal at time `at` against the keys in `trust` and
    /// returns the id of the key that sealed the package. Also checks the
    /// package hash ([`EvidencePackage::try_verify`]).
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an unsealed package or a stored
    /// signature that is not a legalis-crypto signature (0.1.6 free text);
    /// [`AuditError::TamperDetected`] when the signature does not verify;
    /// the cryptographic errors of the trust store (unknown, revoked or
    /// expired key) as [`AuditError::InvalidRecord`].
    pub fn verify_seal(&self, trust: &TrustStore, at: SystemTime) -> AuditResult<PublicKeyId> {
        self.try_verify()?;
        let (true, Some(text)) = (self.sealed, self.signature.as_deref()) else {
            return Err(AuditError::InvalidRecord(format!(
                "evidence package {} is not sealed",
                self.id
            )));
        };
        let signature = Signature::from_str(text).map_err(|_| {
            AuditError::InvalidRecord(format!(
                "the seal of evidence package {} is not a signature",
                self.id
            ))
        })?;
        let digest = self.seal_digest()?;
        Ok(trust.verify_at(at, EVIDENCE_SEAL_SIGNATURE_CONTEXT, &digest, &signature)?)
    }

    /// Read path for 0.1.6 packages: whether the package, its items and the
    /// audit records in them match the 64-bit checksums that 0.1.6 wrote. NOT
    /// tamper-evident - anyone can recompute them. `false` also for a record
    /// that cannot be checked ([`EvidencePackage::migrate_v016`] says why).
    #[must_use]
    pub fn verify_legacy_v016(&self) -> bool {
        self.check_legacy_v016().is_ok()
    }

    fn check_legacy_v016(&self) -> AuditResult<()> {
        if !is_legacy_text(&self.package_hash) {
            return Err(AuditError::InvalidRecord(format!(
                "evidence package {} is not a 0.1.6 package",
                self.id
            )));
        }
        if legacy_v016_hash(self) != self.package_hash {
            return Err(AuditError::TamperDetected(format!(
                "evidence package {} does not match its 0.1.6 checksum",
                self.id
            )));
        }
        for item in &self.items {
            let Some(record) = &item.audit_record else {
                continue;
            };
            let own_hash = match crate::chain::record_hash_format(&record.record_hash) {
                crate::chain::RecordHashFormat::LegacyV016 => {
                    crate::chain::legacy_v016_hash_matches(record)?
                }
                _ => record.try_verify().is_ok(),
            };
            if !own_hash || !crate::chain::legacy_v016_json_matches(record, &item.item_hash)? {
                return Err(AuditError::TamperDetected(format!(
                    "the audit record of evidence item {} does not match its 0.1.6 checksums",
                    item.id
                )));
            }
        }
        Ok(())
    }

    /// Re-hashes a 0.1.6 package in the current format after checking its
    /// 0.1.6 checksums ([`EvidencePackage::verify_legacy_v016`]): audit-record items get a SHA-256 item hash, the
    /// package a SHA-256 package hash. A 0.1.6 "signature" stays as it was
    /// and will not pass [`EvidencePackage::verify_seal`]. The migration
    /// attests nothing about the package's past.
    ///
    /// # Errors
    ///
    /// [`AuditError::TamperDetected`] when a 0.1.6 checksum (of the package,
    /// an item or a record in it) does not match;
    /// [`AuditError::InvalidRecord`] when the package is not a 0.1.6
    /// package, cannot be encoded, or holds a record whose maps admit more
    /// than [`crate::chain::MAX_LEGACY_ORDERINGS`] serialisation orders.
    pub fn migrate_v016(&mut self) -> AuditResult<()> {
        self.check_legacy_v016()?;
        for item in &mut self.items {
            if let Some(record) = &item.audit_record {
                item.item_hash = audit_record_item_hash(record)?;
            }
        }
        self.package_hash = self.try_compute_hash()?;
        Ok(())
    }
}

/// Bare lowercase hex of at most 16 digits: the 0.1.6 `{:x}` of a `u64`.
fn is_legacy_text(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 16
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The 0.1.6 checksum of a package, exactly as 0.1.6 computed it.
fn legacy_v016_hash(package: &EvidencePackage) -> String {
    let mut data = format!(
        "{}{}{}",
        package.id,
        package.case_id,
        package.created_at.timestamp()
    );
    for item in &package.items {
        data.push_str(&item.item_hash);
    }
    let mut entries: Vec<(&String, &String)> = package.metadata.iter().collect();
    entries.sort();
    for (key, value) in entries {
        data.push_str(key);
        data.push_str(value);
    }
    let mut hash: u64 = 0;
    for byte in data.bytes() {
        hash = hash.wrapping_mul(31).wrapping_add(u64::from(byte));
    }
    format!("{hash:x}")
}
