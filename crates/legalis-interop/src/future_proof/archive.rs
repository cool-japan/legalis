//! Long-term preservation archive: a self-describing, BagIt-like container.
//!
//! A [`PreservationArchive`] bundles a legal corpus with everything a future
//! reader needs to trust and migrate it:
//!
//! - a **manifest** of descriptive metadata (title, agent, dates, counts);
//! - the **payload** as [`StructuredStatute`] records that hold the statutes
//!   whole (see [versions](#versions));
//! - redundant **fixity** checksums under several quantum-aware algorithms;
//! - a **migration history** recording every format conversion applied;
//! - an optional post-quantum **hash-based signature** of the payload; and
//! - a versioned **crypto envelope** describing the protecting algorithms, so
//!   that weak ones are found and replaced ([`PreservationArchive::reprotected`]).
//!
//! Checksums show that the payload was damaged, not that somebody changed it:
//! whoever changes it can compute them again. The same holds for a signature
//! that is checked with the key in the archive. Who made an archive is known
//! only from a key that the reader trusts already:
//! [`PreservationArchive::verify_signature_with`] for the signature in the
//! archive, and [`SignedArchive`] for
//! archives that are signed as a whole, manifest and history included.
//!
//! The container serialises to a single self-describing JSON document (the
//! canonical form used by the [`crate::FormatImporter`] / [`crate::FormatExporter`]
//! pipeline) and can additionally be projected to / parsed from a classic
//! [BagIt](https://datatracker.ietf.org/doc/html/rfc8493) file set
//! (`bagit.txt`, `bag-info.txt`, `manifest-<alg>.txt`, `data/`).
//!
//! # Versions
//!
//! Archives are written with the schema [`SCHEMA`]. Every record of theirs has
//! [`StructuredStatute::exact`], so that exceptions, discretion, validity dates
//! and compound conditions come back as they were. Checksums and signatures are
//! over the payload as compact JSON with the members of every object sorted by
//! their names, as in RFC 8785 (JCS); the one difference is that integers
//! above 2^53 are written in full, where JCS has no form for them. A statute
//! that JSON cannot hold (a number that is not finite, conditions nested deeper
//! than [`legalis_core::MAX_CONDITION_DEPTH`]) is an error.
//!
//! Archives of 0.1.6, [`SCHEMA_V1`], are read and verified as before. Their
//! records have no exceptions, discretion or validity dates, and compound
//! conditions as text. A document whose schema and records do not belong
//! together is refused.
//!
//! [`ArchivalStrategy`] presets and [`ArchivalPlan`] provide the
//! "format archival strategies" layer: a policy object (which digests, whether
//! to sign, retention) plus a dry-run plan with quantum-resistance warnings.

use super::agility::{AlgorithmRegistry, CryptoEnvelope, CryptoSuite, SignatureScheme};
use super::checksum::{Checksum, ChecksumAlgorithm, MAX_ROUNDS, compute_set, verify_set};
use super::hash_sig::{MerklePublicKey, MerkleSignature, MerkleSigner, merkle_verify};
use super::signed::{SIGNED_SCHEMA, SignedArchive};
use super::{constant_time_eq, now_rfc3339, sha256, tagged_hash};
use crate::formats_nextgen::StructuredStatute;
use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropError, InteropResult, LegalFormat,
};
use chrono::{DateTime, Duration, Utc};
use legalis_core::Statute;
use legalis_crypto::canonical::canonicalize_value;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

/// Schema identifier of the archives that are written.
pub const SCHEMA: &str = "legalis.preservation-archive/v2";

/// Schema identifier of the archives of 0.1.6, which are read.
pub const SCHEMA_V1: &str = "legalis.preservation-archive/v1";

/// BagIt version produced by [`PreservationArchive::to_bagit_files`].
pub const BAGIT_VERSION: &str = "1.0";

/// Most checksums of an archive.
const MAX_CHECKSUMS: usize = 32;

/// Refuses more work than the checksums of an archive are worth.
fn check_effort<'a>(
    algorithms: impl ExactSizeIterator<Item = &'a ChecksumAlgorithm>,
) -> InteropResult<()> {
    let count = algorithms.len();
    let rounds: u64 = algorithms.map(|a| u64::from(a.rounds())).sum();
    if count > MAX_CHECKSUMS || rounds > u64::from(MAX_ROUNDS) {
        return Err(InteropError::ValidationError(format!(
            "{count} checksums with {rounds} rounds are more than an archive may have \
             ({MAX_CHECKSUMS} with {MAX_ROUNDS})"
        )));
    }
    Ok(())
}

/// Name of the software agent recorded in archives.
const SOURCE_SOFTWARE: &str = "legalis-interop";

fn not_canonical(error: impl std::fmt::Display) -> InteropError {
    InteropError::SerializationError(format!("failed to canonicalise payload: {error}"))
}

/// Serialises the structured payload to deterministic, canonical bytes (the
/// bytes fixity and signatures are computed over). The records themselves
/// decide on the form, since the schema is not signed with them.
fn payload_bytes(payload: &[StructuredStatute]) -> InteropResult<Vec<u8>> {
    if payload.iter().all(|record| record.exact.is_none()) {
        return serde_json::to_vec(payload).map_err(not_canonical);
    }
    let mut text = String::new();
    write_canonical(
        &mut text,
        &serde_json::to_value(payload).map_err(not_canonical)?,
    )?;
    Ok(text.into_bytes())
}

/// RFC 8785, except that every integer is written in full.
fn write_canonical(out: &mut String, value: &Value) -> InteropResult<()> {
    match value {
        Value::Array(items) => {
            out.push('[');
            for (n, item) in items.iter().enumerate() {
                if n > 0 {
                    out.push(',');
                }
                write_canonical(out, item)?;
            }
            out.push(']');
        }
        Value::Object(members) => {
            let mut members: Vec<_> = members.iter().collect();
            members.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
            out.push('{');
            for (n, (name, member)) in members.into_iter().enumerate() {
                if n > 0 {
                    out.push(',');
                }
                out.push_str(
                    &canonicalize_value(&Value::from(name.as_str())).map_err(not_canonical)?,
                );
                out.push(':');
                write_canonical(out, member)?;
            }
            out.push('}');
        }
        Value::Number(number) if !number.is_f64() => out.push_str(&number.to_string()),
        leaf => out.push_str(&canonicalize_value(leaf).map_err(not_canonical)?),
    }
    Ok(())
}

/// Parses JSON as deep as it goes. The recursion is bounded all the same:
/// legalis-core refuses conditions beyond its limit, and nothing else in an
/// archive is nested.
fn from_deep_json<'a, T: Deserialize<'a>>(source: &'a str) -> serde_json::Result<T> {
    let mut reader = serde_json::Deserializer::from_str(source);
    reader.disable_recursion_limit();
    let value = T::deserialize(&mut reader)?;
    reader.end()?;
    Ok(value)
}

/// The records of `statutes` and their canonical bytes.
fn whole_payload(statutes: &[Statute]) -> InteropResult<(Vec<StructuredStatute>, String)> {
    let payload: Vec<_> = statutes
        .iter()
        .map(StructuredStatute::from_statute_exactly)
        .collect();
    let lost = |why: String| {
        InteropError::SerializationError(format!("JSON cannot hold the statutes: {why}"))
    };
    let text = String::from_utf8(payload_bytes(&payload)?).map_err(not_canonical)?;
    // An archive that cannot be read again is none.
    let read: Vec<StructuredStatute> = from_deep_json(&text).map_err(|e| lost(e.to_string()))?;
    if read != payload {
        return Err(lost("a value comes back as another one".to_string()));
    }
    Ok((payload, text))
}

/// The report on an archive of `statutes`, which holds them whole.
pub(super) fn whole_report(statutes: &[Statute]) -> ConversionReport {
    let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::PreservationArchive);
    report.statutes_converted = statutes.len();
    report
}

/// Why an archive cannot hold `statute`; empty when it can.
pub(super) fn unrepresented(statute: &Statute) -> Vec<String> {
    match whole_payload(std::slice::from_ref(statute)) {
        Ok(_) => Vec::new(),
        Err(error) => vec![format!("the statute cannot be exported: {error}")],
    }
}

/// Descriptive metadata for the archive (maps to BagIt `bag-info.txt`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveManifest {
    /// Human-readable archive title.
    pub title: String,
    /// Producing software name.
    pub source_software: String,
    /// Producing software version.
    pub source_version: String,
    /// RFC 3339 creation timestamp.
    pub created_at: String,
    /// Number of statutes in the payload.
    pub statute_count: usize,
    /// Size of the canonical payload in bytes.
    pub payload_bytes: usize,
    /// Archival profile name (from the [`ArchivalStrategy`]).
    pub profile: String,
    /// Additional free-form metadata.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, String>,
}

/// A record of one format migration applied during the archive's lifecycle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationRecord {
    /// Source format identifier.
    pub from_format: String,
    /// Target format identifier.
    pub to_format: String,
    /// RFC 3339 timestamp of the migration.
    pub performed_at: String,
    /// Tool that performed the migration.
    pub tool: String,
    /// Free-form note (rationale, fidelity remarks).
    pub note: String,
}

impl MigrationRecord {
    /// Creates a migration record stamped with the current time.
    pub fn new(
        from_format: impl Into<String>,
        to_format: impl Into<String>,
        tool: impl Into<String>,
        note: impl Into<String>,
    ) -> Self {
        Self {
            from_format: from_format.into(),
            to_format: to_format.into(),
            performed_at: now_rfc3339(),
            tool: tool.into(),
            note: note.into(),
        }
    }
}

/// An embedded cryptographic signature over the canonical payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveSignature {
    /// Signature scheme identifier.
    pub scheme: String,
    /// Public key that belongs to the signature. It says nothing about who
    /// signed: compare it with a key you trust.
    pub public_key: MerklePublicKey,
    /// The hash-based signature value.
    pub signature: MerkleSignature,
    /// A checksum of the exact bytes that were signed (redundant integrity).
    pub signed_digest: Checksum,
}

/// Result of re-checking an archive's fixity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixityReport {
    /// Number of checksums verified.
    pub checked: usize,
    /// Canonical identifiers of any checksums that failed.
    pub failures: Vec<String>,
}

impl FixityReport {
    /// Whether every checksum verified, and there was at least one.
    pub fn is_valid(&self) -> bool {
        self.checked > 0 && self.failures.is_empty()
    }
}

/// A self-describing, BagIt-like long-term preservation container.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreservationArchive {
    /// Schema identifier ([`SCHEMA`] or [`SCHEMA_V1`]).
    pub schema: String,
    /// BagIt version of the projected file set.
    pub bagit_version: String,
    /// Descriptive metadata.
    pub manifest: ArchiveManifest,
    /// Versioned crypto envelope describing protecting algorithms.
    pub crypto: CryptoEnvelope,
    /// The statutes.
    pub payload: Vec<StructuredStatute>,
    /// Redundant fixity checksums over the canonical payload.
    pub fixity: Vec<Checksum>,
    /// Migration history.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub migrations: Vec<MigrationRecord>,
    /// Optional post-quantum signature.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<ArchiveSignature>,
}

impl PreservationArchive {
    /// Builds an unsigned archive from a statute corpus and a strategy.
    ///
    /// The envelope names no signature scheme until the archive is signed.
    ///
    /// # Errors
    ///
    /// [`InteropError::ValidationError`] for a strategy with more than 32
    /// checksums or [`MAX_ROUNDS`] rounds;
    /// [`InteropError::SerializationError`] for a statute that JSON cannot
    /// hold (see [versions](self#versions)).
    pub fn build(statutes: &[Statute], strategy: &ArchivalStrategy) -> InteropResult<Self> {
        let (payload, canonical) = whole_payload(statutes)?;
        let canonical = canonical.into_bytes();
        let algorithms = strategy.effective_algorithms();
        check_effort(algorithms.iter())?;
        let fixity = compute_set(&algorithms, &canonical);
        let suite = CryptoSuite {
            name: strategy.profile.clone(),
            digest: strategy.strongest_digest().family_id().to_string(),
            signature: None,
        };
        let manifest = ArchiveManifest {
            title: format!("Legalis preservation archive ({} statutes)", statutes.len()),
            source_software: SOURCE_SOFTWARE.to_string(),
            source_version: env!("CARGO_PKG_VERSION").to_string(),
            created_at: now_rfc3339(),
            statute_count: statutes.len(),
            payload_bytes: canonical.len(),
            profile: strategy.profile.clone(),
            extra: BTreeMap::new(),
        };
        Ok(Self {
            schema: SCHEMA.to_string(),
            bagit_version: BAGIT_VERSION.to_string(),
            manifest,
            crypto: suite.to_envelope(),
            payload,
            fixity,
            migrations: Vec::new(),
            signature: None,
        })
    }

    /// The canonical payload bytes (fixity / signature input).
    pub fn canonical_payload_bytes(&self) -> InteropResult<Vec<u8>> {
        payload_bytes(&self.payload)
    }

    /// Reconstructs the underlying statutes.
    pub fn to_statutes(&self) -> Vec<Statute> {
        self.payload
            .iter()
            .map(StructuredStatute::to_statute)
            .collect()
    }

    /// Re-verifies all fixity checksums against the current payload.
    ///
    /// # Errors
    ///
    /// [`InteropError::ValidationError`] when the archive has more than 32
    /// checksums or [`MAX_ROUNDS`] rounds; none is computed then.
    pub fn verify_fixity(&self) -> InteropResult<FixityReport> {
        let algorithms: Vec<_> = self.fixity.iter().map(|c| c.algorithm).collect();
        check_effort(algorithms.iter())?;
        let canonical = self.canonical_payload_bytes()?;
        let failures = verify_set(&self.fixity, &canonical);
        Ok(FixityReport {
            checked: self.fixity.len(),
            failures,
        })
    }

    /// Appends a migration record.
    pub fn record_migration(&mut self, record: MigrationRecord) {
        self.migrations.push(record);
    }

    /// The same content, protected by the algorithms of `strategy`: new
    /// checksums, a new envelope, and no signature (the old one covers the
    /// payload still, but not by an algorithm of the new envelope; sign the
    /// result). The history gets no entry, since the format is the same; the
    /// notes of the envelope say what was replaced.
    ///
    /// # Errors
    ///
    /// [`InteropError::ValidationError`] when the checksums of this archive
    /// do not verify: new ones would hide the damage.
    pub fn reprotected(&self, strategy: &ArchivalStrategy) -> InteropResult<Self> {
        let report = self.verify_fixity()?;
        if !report.is_valid() {
            return Err(InteropError::ValidationError(format!(
                "the payload does not match its checksums ({}); restore it first",
                shown_failures(&report)
            )));
        }
        let algorithms = strategy.effective_algorithms();
        check_effort(algorithms.iter())?;
        let ids = |algorithms: &mut dyn Iterator<Item = ChecksumAlgorithm>| {
            let ids: Vec<_> = algorithms.map(|a| a.canonical_id()).collect();
            ids.join(", ")
        };
        let mut note = format!(
            "checksums replaced: {} -> {}",
            ids(&mut self.fixity.iter().map(|c| c.algorithm)),
            ids(&mut algorithms.iter().copied()),
        );
        if let Some(signature) = &self.signature {
            note.push_str(&format!("; signature '{}' removed", signature.scheme));
        }
        let mut next = self.clone();
        next.fixity = compute_set(&algorithms, &self.canonical_payload_bytes()?);
        next.signature = None;
        next.manifest.profile = strategy.profile.clone();
        next.crypto.envelope_version = self.crypto.envelope_version.saturating_add(1);
        next.crypto.suite = strategy.profile.clone();
        next.crypto.digest_algorithm = strategy.strongest_digest().family_id().to_string();
        next.crypto.signature_scheme = None;
        next.crypto.created_at = now_rfc3339();
        next.crypto.notes.push(note);
        Ok(next)
    }

    /// Signs the archive's canonical payload with the given Merkle signer/leaf.
    ///
    /// The signature covers the payload only, not the manifest and the
    /// history. [`SignedArchive::sign`] covers everything and is the way to
    /// sign with the standardized schemes.
    ///
    /// # Errors
    ///
    /// [`InteropError::UnsupportedFeature`] for another scheme than
    /// [`SignatureScheme::HashMerkleLamportSha256`]: `signer` holds a key of
    /// that one. Errors of [`MerkleSigner::sign`].
    pub fn sign(
        &mut self,
        signer: &mut MerkleSigner,
        leaf_index: u32,
        scheme: SignatureScheme,
    ) -> InteropResult<()> {
        only_merkle(scheme)?;
        let canonical = self.canonical_payload_bytes()?;
        let signature = signer.sign(leaf_index, &canonical)?;
        let signed_digest = Checksum::compute(ChecksumAlgorithm::Sha512, &canonical);
        self.crypto.signature_scheme = Some(scheme.canonical_id().to_string());
        self.signature = Some(ArchiveSignature {
            scheme: scheme.canonical_id().to_string(),
            public_key: signer.public_key(),
            signature,
            signed_digest,
        });
        Ok(())
    }

    /// Whether the holder of `trusted` signed the payload. Take the key from
    /// where you trust it, not from the archive.
    ///
    /// The signature covers the payload, not the manifest, the history and
    /// the envelope.
    ///
    /// # Errors
    ///
    /// [`InteropError::ValidationError`] when the archive is not signed,
    /// [`InteropError::UnsupportedFeature`] for a scheme that is not
    /// [`SignatureScheme::HashMerkleLamportSha256`].
    pub fn verify_signature_with(&self, trusted: &MerklePublicKey) -> InteropResult<bool> {
        let signature = self.merkle_signature()?;
        let (Ok(named), Ok(root)) = (signature.public_key.root_bytes(), trusted.root_bytes())
        else {
            return Ok(false);
        };
        if signature.public_key.height != trusted.height || !constant_time_eq(&named, &root) {
            return Ok(false);
        }
        let canonical = self.canonical_payload_bytes()?;
        Ok(signature.signed_digest.verify(&canonical)
            && merkle_verify(&canonical, &signature.signature, trusted))
    }

    /// Whether the signature belongs to the payload and to the key in the
    /// archive. That finds damage. It does not say who signed: anybody can
    /// change the payload and sign it again with a key of their own. Use
    /// [`Self::verify_signature_with`] for that.
    ///
    /// # Errors
    ///
    /// As [`Self::verify_signature_with`].
    pub fn verify_signature_consistency(&self) -> InteropResult<bool> {
        self.verify_signature_with(&self.merkle_signature()?.public_key)
    }

    /// The signature, when it is of the scheme that archives contain.
    fn merkle_signature(&self) -> InteropResult<&ArchiveSignature> {
        let signature = self
            .signature
            .as_ref()
            .ok_or_else(|| InteropError::ValidationError("archive is not signed".to_string()))?;
        let scheme = SignatureScheme::from_id(&signature.scheme).ok_or_else(|| {
            InteropError::UnsupportedFeature(format!(
                "unknown signature scheme '{}'",
                signature.scheme
            ))
        })?;
        only_merkle(scheme)?;
        Ok(signature)
    }

    /// Cannot verify a signature, because it is given no trusted key: in
    /// 0.1.6 it answered `true` for every archive that somebody had changed
    /// and signed again.
    ///
    /// # Errors
    ///
    /// [`InteropError::ValidationError`] when the signature is consistent,
    /// since who made it is not known; otherwise as
    /// [`Self::verify_signature_with`]. `Ok(false)` when it is not.
    #[deprecated(
        since = "0.1.7",
        note = "use verify_signature_with and a trusted key, or verify_signature_consistency"
    )]
    pub fn verify_signature(&self) -> InteropResult<bool> {
        if !self.verify_signature_consistency()? {
            return Ok(false);
        }
        Err(InteropError::ValidationError(
            "the signature is consistent, but who made it is not known: \
             verify it with a trusted key (verify_signature_with)"
                .to_string(),
        ))
    }

    /// Whether the archive carries a signature.
    pub fn is_signed(&self) -> bool {
        self.signature.is_some()
    }

    /// Whether all protecting algorithms are quantum-resistant per `registry`:
    /// those that the envelope names and those that are used. `false` as well
    /// when the envelope names a digest or a signature that the archive does
    /// not have.
    pub fn is_quantum_resistant(&self, registry: &AlgorithmRegistry) -> bool {
        let used = self.signature.as_ref().map(|s| s.scheme.as_str());
        self.crypto.is_quantum_resistant(registry)
            && self.crypto.signature_scheme.as_deref() == used
            && self
                .fixity
                .iter()
                .any(|c| c.algorithm.family_id() == self.crypto.digest_algorithm)
            && self
                .fixity
                .iter()
                .all(|c| c.algorithm.is_quantum_resistant())
    }

    /// Serialises to pretty JSON (the canonical interchange form).
    pub fn to_json(&self) -> InteropResult<String> {
        serde_json::to_string_pretty(self).map_err(|error| {
            InteropError::SerializationError(format!("failed to serialise archive: {error}"))
        })
    }

    /// Parses from JSON. Nothing is verified.
    ///
    /// # Errors
    ///
    /// [`InteropError::ParseError`] for text that is no archive, for an
    /// unknown schema, and for records that are not of the schema.
    pub fn from_json(source: &str) -> InteropResult<Self> {
        let archive: Self = from_deep_json(source).map_err(|error| {
            InteropError::ParseError(format!("failed to parse archive JSON: {error}"))
        })?;
        let whole = match archive.schema.as_str() {
            SCHEMA => true,
            SCHEMA_V1 => false,
            other => {
                return Err(InteropError::ParseError(format!(
                    "unknown archive schema '{}'",
                    crate::condition_expr::excerpt(other)
                )));
            }
        };
        let is_of_schema = |record: &StructuredStatute| match &record.exact {
            Some(_) => whole && record.conditions.is_empty(),
            None => !whole,
        };
        if let Some(record) = archive.payload.iter().find(|r| !is_of_schema(r)) {
            return Err(InteropError::ParseError(format!(
                "the record of statute '{}' is not one of the schema '{}'",
                crate::condition_expr::excerpt(&record.id),
                archive.schema
            )));
        }
        Ok(archive)
    }

    /// Projects the archive to a classic BagIt file set (path -> contents).
    pub fn to_bagit_files(&self) -> InteropResult<BTreeMap<String, String>> {
        let canonical = self.canonical_payload_bytes()?;
        let payload_len = canonical.len();
        let data_file = String::from_utf8(canonical).map_err(|error| {
            InteropError::SerializationError(format!("payload is not valid UTF-8: {error}"))
        })?;
        let mut files = BTreeMap::new();
        files.insert(
            "bagit.txt".to_string(),
            format!("BagIt-Version: {BAGIT_VERSION}\nTag-File-Character-Encoding: UTF-8\n"),
        );
        files.insert(
            "bag-info.txt".to_string(),
            format!(
                "External-Identifier: {}\nExternal-Description: {}\nBagging-Date: {}\n\
                 Source-Organization: {}\nBag-Software-Agent: {} {}\nPayload-Oxum: {}.1\n\
                 Legalis-Statute-Count: {}\nLegalis-Profile: {}\n",
                self.schema,
                self.manifest.title,
                self.manifest.created_at,
                self.manifest.source_software,
                self.manifest.source_software,
                self.manifest.source_version,
                payload_len,
                self.manifest.statute_count,
                self.manifest.profile,
            ),
        );
        files.insert(PAYLOAD_FILE.to_string(), data_file);
        for checksum in &self.fixity {
            files.insert(
                format!("manifest-{}.txt", checksum.algorithm_id()),
                format!("{}  {PAYLOAD_FILE}\n", checksum.digest),
            );
        }
        // The whole container, retained as a tag file for round-tripping.
        files.insert("legalis-archive.json".to_string(), self.to_json()?);
        let mut tagmanifest = String::new();
        for name in TAG_FILES {
            if let Some(content) = files.get(name) {
                let digest = Checksum::compute(ChecksumAlgorithm::Sha512, content.as_bytes());
                tagmanifest.push_str(&format!("{}  {}\n", digest.digest, name));
            }
        }
        files.insert(TAG_MANIFEST.to_string(), tagmanifest);
        Ok(files)
    }

    /// Reconstructs an archive from a BagIt file set produced by
    /// [`PreservationArchive::to_bagit_files`], after checking that the set is
    /// complete and unchanged (RFC 8493, section 3): the files of the tag
    /// manifest, a payload manifest for every checksum of the archive, and
    /// the payload file. Checksums find damage, not a forger.
    ///
    /// # Errors
    ///
    /// [`InteropError::ParseError`] when a file is missing or malformed,
    /// [`InteropError::ValidationError`] when one does not match its checksum
    /// or the archive.
    pub fn from_bagit_files(files: &BTreeMap<String, String>) -> InteropResult<Self> {
        let file = |name: &str| {
            files
                .get(name)
                .map(String::as_str)
                .ok_or_else(|| InteropError::ParseError(format!("BagIt set is missing '{name}'")))
        };
        let changed = |name: &str| {
            InteropError::ValidationError(format!("'{name}' does not match its checksum"))
        };
        let tagged = manifest_entries(file(TAG_MANIFEST)?)?;
        for name in TAG_FILES {
            let digest = tagged.get(name).ok_or_else(|| {
                InteropError::ValidationError(format!("'{TAG_MANIFEST}' does not list '{name}'"))
            })?;
            let checksum = Checksum {
                algorithm: ChecksumAlgorithm::Sha512,
                digest: digest.to_lowercase(),
            };
            if !checksum.verify(file(name)?.as_bytes()) {
                return Err(changed(name));
            }
        }
        if let Some(name) = tagged.keys().find(|name| !TAG_FILES.contains(*name)) {
            return Err(InteropError::ValidationError(format!(
                "'{TAG_MANIFEST}' lists '{name}', which is no file of this format"
            )));
        }
        let archive = Self::from_json(file("legalis-archive.json")?)?;
        let payload = file(PAYLOAD_FILE)?;
        if archive.canonical_payload_bytes()? != payload.as_bytes() {
            return Err(InteropError::ValidationError(format!(
                "'{PAYLOAD_FILE}' is not the payload of 'legalis-archive.json'"
            )));
        }
        let report = archive.verify_fixity()?;
        if !report.is_valid() {
            return Err(InteropError::ValidationError(format!(
                "'{PAYLOAD_FILE}' does not match its checksums ({})",
                shown_failures(&report)
            )));
        }
        for checksum in &archive.fixity {
            let name = format!("manifest-{}.txt", checksum.algorithm_id());
            let entries = manifest_entries(file(&name)?)?;
            let digest = entries.get(PAYLOAD_FILE).map(|d| d.to_lowercase());
            if entries.len() != 1 || digest.as_deref() != Some(checksum.digest.as_str()) {
                return Err(InteropError::ValidationError(format!(
                    "'{name}' does not list the checksum of '{PAYLOAD_FILE}'"
                )));
            }
        }
        // A payload file that no manifest lists makes a bag invalid.
        let unlisted = |name: &&String| name.starts_with("data/") && *name != PAYLOAD_FILE;
        if let Some(name) = files.keys().find(unlisted) {
            return Err(InteropError::ValidationError(format!(
                "no manifest lists '{name}'"
            )));
        }
        Ok(archive)
    }
}

const PAYLOAD_FILE: &str = "data/statutes.json";
const TAG_MANIFEST: &str = "tagmanifest-sha-512.txt";
const TAG_FILES: [&str; 3] = ["bag-info.txt", "bagit.txt", "legalis-archive.json"];

/// The files of a BagIt manifest and their checksums.
fn manifest_entries(text: &str) -> InteropResult<BTreeMap<&str, &str>> {
    let mut entries = BTreeMap::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let entry = line.split_once(char::is_whitespace);
        let (digest, name) = entry
            .map(|(digest, name)| (digest, name.trim()))
            .filter(|(digest, name)| !digest.is_empty() && !name.is_empty())
            .ok_or_else(|| {
                InteropError::ParseError("a line of a BagIt manifest has no file name".to_string())
            })?;
        if entries.insert(name, digest).is_some() {
            return Err(InteropError::ParseError(format!(
                "a BagIt manifest lists '{name}' twice"
            )));
        }
    }
    Ok(entries)
}

/// What is wrong with the checksums of a report that is not valid.
fn shown_failures(report: &FixityReport) -> String {
    if report.checked == 0 {
        "there are none".to_string()
    } else {
        report.failures.join(", ")
    }
}

/// The signature in an archive is of one scheme; the others sign the whole.
fn only_merkle(scheme: SignatureScheme) -> InteropResult<()> {
    match scheme {
        SignatureScheme::HashMerkleLamportSha256 => Ok(()),
        SignatureScheme::MlDsa65 | SignatureScheme::SlhDsaSha2128s => {
            Err(InteropError::UnsupportedFeature(format!(
                "'{}' signs an archive as a whole: use SignedArchive or SignedArchiveExporter",
                scheme.canonical_id()
            )))
        }
    }
}

/// A long-term preservation policy: which digests to compute, whether to sign,
/// and how long to retain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivalStrategy {
    /// Profile name (also used as the crypto-suite name).
    pub profile: String,
    /// Fixity checksum algorithms to compute (redundant by design).
    pub checksum_algorithms: Vec<ChecksumAlgorithm>,
    /// Signature scheme to apply, if signing is desired:
    /// [`PreservationArchiveExporter`] applies the hash-based one,
    /// [`SignedArchiveExporter`](super::signed::SignedArchiveExporter) the
    /// others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature_scheme: Option<SignatureScheme>,
    /// Merkle tree height to use when signing.
    pub merkle_height: u8,
    /// Intended retention period, in years.
    pub retention_years: u32,
    /// Whether the payload is normalised to the canonical provenance form.
    pub normalize_to_canonical: bool,
}

impl Default for ArchivalStrategy {
    fn default() -> Self {
        Self::standard()
    }
}

impl ArchivalStrategy {
    /// A minimal strategy: a single SHA-256 fixity digest, unsigned.
    pub fn minimal() -> Self {
        Self {
            profile: "minimal".to_string(),
            checksum_algorithms: vec![ChecksumAlgorithm::Sha256],
            signature_scheme: None,
            merkle_height: 4,
            retention_years: 7,
            normalize_to_canonical: true,
        }
    }

    /// The default strategy: redundant SHA-256 + SHA-512 fixity, unsigned.
    pub fn standard() -> Self {
        Self {
            profile: "standard".to_string(),
            checksum_algorithms: vec![ChecksumAlgorithm::Sha256, ChecksumAlgorithm::Sha512],
            signature_scheme: None,
            merkle_height: 4,
            retention_years: 30,
            normalize_to_canonical: true,
        }
    }

    /// The maximum-security strategy: SHA-512, an iterated SHA-512, and the
    /// SHA-512‖SHA-256 combiner, plus a hash-based signature.
    pub fn maximum_security() -> Self {
        Self {
            profile: "maximum-security".to_string(),
            checksum_algorithms: vec![
                ChecksumAlgorithm::Sha512,
                ChecksumAlgorithm::IteratedSha512 { rounds: 4 },
                ChecksumAlgorithm::ConcatSha512Sha256,
            ],
            signature_scheme: Some(SignatureScheme::HashMerkleLamportSha256),
            merkle_height: 6,
            retention_years: 100,
            normalize_to_canonical: true,
        }
    }

    /// Returns the configured algorithms, defaulting to SHA-512 if empty.
    pub fn effective_algorithms(&self) -> Vec<ChecksumAlgorithm> {
        if self.checksum_algorithms.is_empty() {
            vec![ChecksumAlgorithm::Sha512]
        } else {
            self.checksum_algorithms.clone()
        }
    }

    /// Returns the strongest configured digest by quantum security.
    pub fn strongest_digest(&self) -> ChecksumAlgorithm {
        self.effective_algorithms()
            .into_iter()
            .max_by_key(|algorithm| algorithm.quantum_preimage_bits())
            .unwrap_or(ChecksumAlgorithm::Sha512)
    }

    /// Produces a dry-run [`ArchivalPlan`] for a corpus, including
    /// quantum-resistance warnings, without building the archive.
    ///
    /// # Errors
    ///
    /// As [`Self::plan_at`].
    pub fn plan(&self, statutes: &[Statute]) -> InteropResult<ArchivalPlan> {
        self.plan_at(statutes, Utc::now())
    }

    /// [`Self::plan`] for an archive that is made at `now`.
    ///
    /// # Errors
    ///
    /// [`InteropError::ValidationError`] when the retention period puts the
    /// next review beyond the calendar; [`InteropError::SerializationError`]
    /// as [`PreservationArchive::build`].
    pub fn plan_at(&self, statutes: &[Statute], now: DateTime<Utc>) -> InteropResult<ArchivalPlan> {
        let estimated_payload_bytes = whole_payload(statutes)?.1.len();
        let registry = AlgorithmRegistry::with_defaults();
        let algorithms = self.effective_algorithms();

        let mut warnings = Vec::new();
        for algorithm in &algorithms {
            if !algorithm.is_quantum_resistant() {
                warnings.push(format!(
                    "fixity algorithm '{}' is not quantum-resistant",
                    algorithm.canonical_id()
                ));
            }
        }
        let mut signing_quantum_safe = true;
        if let Some(scheme) = self.signature_scheme
            && !registry.is_quantum_resistant(scheme.canonical_id())
        {
            signing_quantum_safe = false;
            warnings.push(format!(
                "signature scheme '{}' is not quantum-resistant",
                scheme.canonical_id()
            ));
        }
        if !self.normalize_to_canonical {
            warnings.push(
                "normalize_to_canonical is disabled; original-format fidelity is not guaranteed"
                    .to_string(),
            );
        }

        let quantum_resistant = algorithms
            .iter()
            .all(ChecksumAlgorithm::is_quantum_resistant)
            && signing_quantum_safe;
        let review_interval_years = i64::from((self.retention_years / 3).max(1));
        let recommended_review = Duration::try_days(review_interval_years * 365)
            .and_then(|interval| now.checked_add_signed(interval))
            .ok_or_else(|| {
                InteropError::ValidationError(format!(
                    "no calendar has the review date of an archive kept for {} years",
                    self.retention_years
                ))
            })?
            .date_naive()
            .format("%Y-%m-%d")
            .to_string();

        Ok(ArchivalPlan {
            profile: self.profile.clone(),
            statute_count: statutes.len(),
            estimated_payload_bytes,
            checksum_algorithms: algorithms
                .iter()
                .map(ChecksumAlgorithm::canonical_id)
                .collect(),
            signing_enabled: self.signature_scheme.is_some(),
            signature_scheme: self.signature_scheme.map(|s| s.canonical_id().to_string()),
            retention_years: self.retention_years,
            recommended_review,
            quantum_resistant,
            warnings,
        })
    }
}

/// A dry-run description of what an [`ArchivalStrategy`] would produce.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivalPlan {
    /// Profile name.
    pub profile: String,
    /// Number of statutes.
    pub statute_count: usize,
    /// Estimated canonical payload size in bytes.
    pub estimated_payload_bytes: usize,
    /// Canonical ids of the fixity algorithms.
    pub checksum_algorithms: Vec<String>,
    /// Whether signing is configured.
    pub signing_enabled: bool,
    /// The signature scheme id, if configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature_scheme: Option<String>,
    /// Retention period in years.
    pub retention_years: u32,
    /// Recommended date (YYYY-MM-DD) for the next preservation review.
    pub recommended_review: String,
    /// Whether the plan is fully quantum-resistant.
    pub quantum_resistant: bool,
    /// Warnings about the strategy.
    pub warnings: Vec<String>,
}

/// Importer for the preservation archive format, signed as a whole
/// ([`SignedArchive`]) or not.
///
/// It has no trusted keys, so that it cannot say who made an archive: the
/// report of a signed one has a warning. Use
/// [`VerifyingArchiveImporter`](super::signed::VerifyingArchiveImporter) to
/// read only archives from signers you trust.
#[derive(Debug, Default)]
pub struct PreservationArchiveImporter;

impl PreservationArchiveImporter {
    /// Creates a new importer.
    pub fn new() -> Self {
        Self
    }
}

impl FormatImporter for PreservationArchiveImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::PreservationArchive
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let mut report =
            ConversionReport::new(LegalFormat::PreservationArchive, LegalFormat::Legalis);
        let archive = if has_schema(source, SIGNED_SCHEMA) {
            let signed = SignedArchive::from_json(source)?;
            report.add_warning(format!(
                "the signature by key {} was not verified: this importer has no trusted keys",
                signed.key_id()?
            ));
            signed.unverified_archive()?
        } else {
            PreservationArchive::from_json(source)?
        };

        let fixity = archive.verify_fixity()?;
        if !fixity.is_valid() {
            report.add_warning(format!(
                "fixity verification failed for: {}",
                shown_failures(&fixity)
            ));
        }
        if archive.is_signed() {
            match archive.verify_signature_consistency() {
                Ok(true) => report.add_warning(
                    "archive signature matches the key in the archive, but whose key that is \
                     was not verified: this importer has no trusted keys",
                ),
                Ok(false) => report.add_warning("archive signature is INVALID"),
                Err(error) => {
                    report.add_warning(format!("archive signature could not be verified: {error}"))
                }
            }
        }

        let statutes = archive.to_statutes();
        report.statutes_converted = statutes.len();
        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        [SCHEMA, SCHEMA_V1, SIGNED_SCHEMA]
            .iter()
            .any(|schema| has_schema(source, schema))
    }
}

/// Whether `source` is an archive, signed or not, whose records hold the
/// conditions as text.
pub(crate) fn has_text_conditions(source: &str) -> bool {
    let archive = if has_schema(source, SIGNED_SCHEMA) {
        SignedArchive::from_json(source).and_then(|signed| signed.unverified_archive())
    } else {
        PreservationArchive::from_json(source)
    };
    archive.is_ok_and(|archive| archive.schema == SCHEMA_V1)
}

/// Whether `source` is JSON with this schema identifier.
pub(super) fn has_schema(source: &str, schema: &str) -> bool {
    #[derive(Deserialize)]
    struct Tagged {
        schema: String,
    }
    serde_json::from_str::<Tagged>(source).is_ok_and(|tagged| tagged.schema == schema)
}

/// Exporter for the preservation archive format.
///
/// The leaf given to [`PreservationArchiveExporter::with_signer`] is a
/// one-time key. The exporter signs one payload with it (exporting the same
/// payload again gives the same signature) and refuses any other payload; use
/// the next leaf for that. Clones share this record, but it is in memory only:
/// across processes the caller has to keep track of the used leaves.
///
/// Its `Debug` output does not contain the signer seed.
#[derive(Clone)]
pub struct PreservationArchiveExporter {
    strategy: ArchivalStrategy,
    signer_seed: Option<[u8; 32]>,
    leaf_index: u32,
    /// One-time key (a hash of seed and leaf index) to the digest of the only
    /// payload it may sign.
    signed: Arc<Mutex<BTreeMap<[u8; 32], [u8; 32]>>>,
}

impl std::fmt::Debug for PreservationArchiveExporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreservationArchiveExporter")
            .field("strategy", &self.strategy)
            .field("signs", &self.signer_seed.is_some())
            .field("leaf_index", &self.leaf_index)
            .finish_non_exhaustive()
    }
}

impl PreservationArchiveExporter {
    /// Creates an exporter with the default (standard) strategy, unsigned.
    pub fn new() -> Self {
        Self {
            strategy: ArchivalStrategy::standard(),
            signer_seed: None,
            leaf_index: 0,
            signed: Arc::default(),
        }
    }

    /// Reserves the one-time key `leaf_index` of `seed` for `payload`.
    fn reserve_leaf(&self, seed: &[u8; 32], payload: &[u8]) -> InteropResult<()> {
        // The tree height is no part of the key: a leaf secret depends only
        // on the seed and the index.
        let key = tagged_hash(b"exporter-leaf", &[seed, &self.leaf_index.to_be_bytes()]);
        let digest = sha256(payload);
        let mut signed = self.signed.lock().unwrap_or_else(PoisonError::into_inner);
        if *signed.entry(key).or_insert(digest) == digest {
            return Ok(());
        }
        Err(InteropError::UnsupportedFeature(format!(
            "leaf {} already signed a different archive; one-time keys must not be reused, \
             choose the next leaf with with_signer",
            self.leaf_index
        )))
    }

    /// Sets the archival strategy.
    pub fn with_strategy(mut self, strategy: ArchivalStrategy) -> Self {
        self.strategy = strategy;
        self
    }

    /// Enables signing with the given 32-byte master seed and leaf index. The
    /// Merkle height is taken from the strategy.
    pub fn with_signer(mut self, seed: [u8; 32], leaf_index: u32) -> Self {
        self.signer_seed = Some(seed);
        self.leaf_index = leaf_index;
        self
    }
}

impl Default for PreservationArchiveExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatExporter for PreservationArchiveExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::PreservationArchive
    }

    /// The archive as JSON. It holds the statutes whole.
    ///
    /// # Errors
    ///
    /// [`InteropError::UnsupportedFeature`] when there is a signer and the
    /// strategy asks for a scheme that
    /// [`SignedArchiveExporter`](super::signed::SignedArchiveExporter)
    /// applies, or when the leaf signed another payload already. Errors of
    /// [`PreservationArchive::build`].
    fn export(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut archive = PreservationArchive::build(statutes, &self.strategy)?;
        let mut report = whole_report(statutes);

        if let Some(seed) = self.signer_seed {
            let scheme = self
                .strategy
                .signature_scheme
                .unwrap_or(SignatureScheme::HashMerkleLamportSha256);
            only_merkle(scheme)?;
            let mut signer = MerkleSigner::from_seed(seed, self.strategy.merkle_height)?;
            self.reserve_leaf(&seed, &archive.canonical_payload_bytes()?)?;
            archive.sign(&mut signer, self.leaf_index, scheme)?;
        } else if self.strategy.signature_scheme.is_some() {
            report.add_warning(
                "strategy requests signing but no signer seed was provided; archive left unsigned",
            );
        }

        let json = archive.to_json()?;
        Ok((json, report))
    }

    fn can_represent(&self, statute: &Statute) -> Vec<String> {
        unrepresented(statute)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::future_proof::hash_sig::{MerkleSigner, seed_from_bytes};
    use crate::{LegalConverter, LegalFormat};
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType};

    fn statutes() -> Vec<Statute> {
        vec![
            Statute::new(
                "voting-rights",
                "Voting Rights",
                Effect::new(EffectType::Grant, "Grant the right to vote"),
            )
            .with_jurisdiction("US")
            .with_precondition(Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: 18,
            })
            .with_applies_to("Citizen"),
            Statute::new(
                "tax-duty",
                "Tax Duty",
                Effect::new(EffectType::Obligation, "Pay income tax"),
            )
            .with_jurisdiction("US")
            .with_precondition(Condition::Income {
                operator: ComparisonOp::GreaterThan,
                value: 10_000,
            }),
        ]
    }

    #[test]
    fn test_build_and_verify_fixity() {
        let archive =
            PreservationArchive::build(&statutes(), &ArchivalStrategy::standard()).expect("build");
        assert_eq!(archive.schema, SCHEMA);
        assert_eq!(archive.manifest.statute_count, 2);
        assert_eq!(archive.fixity.len(), 2);
        let report = archive.verify_fixity().expect("fixity");
        assert!(report.is_valid());
        assert_eq!(report.checked, 2);

        let reconstructed = archive.to_statutes();
        assert_eq!(reconstructed.len(), 2);
        assert_eq!(reconstructed[0].id, "voting-rights");
        assert_eq!(reconstructed[1].jurisdiction.as_deref(), Some("US"));
    }

    #[test]
    fn test_fixity_detects_payload_tampering() {
        let mut archive =
            PreservationArchive::build(&statutes(), &ArchivalStrategy::maximum_security())
                .expect("build");
        assert!(archive.verify_fixity().expect("fixity").is_valid());
        // Mutate the payload after fixity was computed.
        archive.payload[0].title = "Tampered".to_string();
        let report = archive.verify_fixity().expect("fixity");
        assert!(!report.is_valid());
        assert_eq!(report.failures.len(), 3);
    }

    #[test]
    fn test_sign_and_verify_signature() {
        let mut archive =
            PreservationArchive::build(&statutes(), &ArchivalStrategy::standard()).expect("build");
        let mut signer =
            MerkleSigner::from_seed(seed_from_bytes(b"archive-key"), 3).expect("signer");
        archive
            .sign(&mut signer, 0, SignatureScheme::HashMerkleLamportSha256)
            .expect("sign");
        assert!(archive.is_signed());
        assert!(
            archive
                .verify_signature_with(&signer.public_key())
                .expect("verify")
        );
        assert_eq!(
            archive.crypto.signature_scheme.as_deref(),
            Some("hash-merkle-lamport-sha256")
        );

        // Tampering invalidates the signature.
        archive.payload[0].effect_description = "altered".to_string();
        assert!(
            !archive
                .verify_signature_with(&signer.public_key())
                .expect("verify")
        );
        assert!(!archive.verify_signature_consistency().expect("verify"));
    }

    #[test]
    fn a_merkle_signer_makes_no_other_signature() {
        let mut archive =
            PreservationArchive::build(&statutes(), &ArchivalStrategy::standard()).expect("build");
        let mut signer = MerkleSigner::from_seed(seed_from_bytes(b"k"), 2).expect("signer");
        let result = archive.sign(&mut signer, 0, SignatureScheme::MlDsa65);
        assert!(matches!(result, Err(InteropError::UnsupportedFeature(_))));
        assert!(!archive.is_signed());
    }

    #[test]
    fn test_json_roundtrip_preserves_signature() {
        let mut archive =
            PreservationArchive::build(&statutes(), &ArchivalStrategy::standard()).expect("build");
        let mut signer = MerkleSigner::from_seed(seed_from_bytes(b"json-key"), 2).expect("signer");
        archive
            .sign(&mut signer, 1, SignatureScheme::HashMerkleLamportSha256)
            .expect("sign");
        let json = archive.to_json().expect("to_json");
        let back = PreservationArchive::from_json(&json).expect("from_json");
        assert_eq!(archive, back);
        assert!(
            back.verify_signature_with(&signer.public_key())
                .expect("verify")
        );
        assert!(back.verify_fixity().expect("fixity").is_valid());
    }

    #[test]
    fn test_migration_history() {
        let mut archive =
            PreservationArchive::build(&statutes(), &ArchivalStrategy::minimal()).expect("build");
        archive.record_migration(MigrationRecord::new(
            "akoma-ntoso",
            "preservation-archive",
            "legalis-interop",
            "normalised legacy XML to canonical provenance",
        ));
        assert_eq!(archive.migrations.len(), 1);
        let json = archive.to_json().expect("json");
        let back = PreservationArchive::from_json(&json).expect("parse");
        assert_eq!(back.migrations[0].from_format, "akoma-ntoso");
    }

    #[test]
    fn test_bagit_roundtrip_on_filesystem() {
        let archive =
            PreservationArchive::build(&statutes(), &ArchivalStrategy::standard()).expect("build");
        let files = archive.to_bagit_files().expect("bagit");
        assert!(files.contains_key("bagit.txt"));
        assert!(files.contains_key("bag-info.txt"));
        assert!(files.contains_key("data/statutes.json"));
        assert!(files.contains_key("manifest-sha-512.txt"));

        // Write the bag to a temp directory and read it back.
        let dir = std::env::temp_dir().join(format!("legalis-bagit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (name, content) in &files {
            let path = dir.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("mkdir");
            }
            std::fs::write(&path, content).expect("write");
        }
        let mut loaded = BTreeMap::new();
        for name in files.keys() {
            let content = std::fs::read_to_string(dir.join(name)).expect("read");
            loaded.insert(name.clone(), content);
        }
        let restored = PreservationArchive::from_bagit_files(&loaded).expect("from bagit");
        assert_eq!(restored, archive);
        assert!(restored.verify_fixity().expect("fixity").is_valid());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_strategy_presets_and_plan() {
        assert_eq!(ArchivalStrategy::default(), ArchivalStrategy::standard());
        assert_eq!(ArchivalStrategy::minimal().checksum_algorithms.len(), 1);
        assert_eq!(
            ArchivalStrategy::maximum_security()
                .checksum_algorithms
                .len(),
            3
        );

        let plan = ArchivalStrategy::maximum_security()
            .plan(&statutes())
            .expect("plan");
        assert_eq!(plan.statute_count, 2);
        assert!(plan.estimated_payload_bytes > 0);
        assert!(plan.signing_enabled);
        assert!(plan.quantum_resistant);
        assert!(plan.warnings.is_empty());
        assert_eq!(plan.recommended_review.len(), 10);

        let mut lattice = ArchivalStrategy::standard();
        lattice.signature_scheme = Some(SignatureScheme::MlDsa65);
        let plan = lattice.plan(&statutes()).expect("plan");
        assert!(plan.quantum_resistant && plan.warnings.is_empty());
        // The exporter with a Merkle seed does not label its signature so.
        let exporter = PreservationArchiveExporter::new()
            .with_strategy(lattice)
            .with_signer([1; 32], 0);
        assert!(matches!(
            exporter.export(&statutes()),
            Err(InteropError::UnsupportedFeature(_))
        ));
    }

    #[test]
    fn test_quantum_resistance_flag() {
        let registry = AlgorithmRegistry::with_defaults();
        let archive =
            PreservationArchive::build(&statutes(), &ArchivalStrategy::maximum_security())
                .expect("build");
        assert!(archive.is_quantum_resistant(&registry));
    }

    #[test]
    fn test_importer_exporter_trait_roundtrip() {
        let exporter = PreservationArchiveExporter::new();
        let importer = PreservationArchiveImporter::new();
        let (json, export_report) = exporter.export(&statutes()).expect("export");
        assert_eq!(export_report.statutes_converted, 2);
        assert!(importer.validate(&json));
        assert!(!importer.validate("{\"schema\":\"other\"}"));

        let (imported, import_report) = importer.import(&json).expect("import");
        assert_eq!(import_report.statutes_converted, 2);
        assert_eq!(imported.len(), 2);
        // A clean archive imports without fixity/signature warnings.
        assert!(import_report.warnings.is_empty());
    }

    #[test]
    fn test_signed_exporter_imports_cleanly() {
        let exporter = PreservationArchiveExporter::new()
            .with_strategy(ArchivalStrategy::maximum_security())
            .with_signer(seed_from_bytes(b"exporter-seed"), 0);
        let (json, _) = exporter.export(&statutes()).expect("export");
        let archive = PreservationArchive::from_json(&json).expect("parse");
        assert!(archive.is_signed());
        let key = MerkleSigner::from_seed(seed_from_bytes(b"exporter-seed"), 6)
            .expect("signer")
            .public_key();
        assert!(archive.verify_signature_with(&key).expect("verify"));

        // The signer is not known to this importer, and it says so.
        let importer = PreservationArchiveImporter::new();
        let (_, report) = importer.import(&json).expect("import");
        assert_eq!(report.warnings.len(), 1);
        assert!(report.warnings[0].contains("no trusted keys"));
    }

    #[test]
    fn a_leaf_signs_one_payload_only() {
        let seed = seed_from_bytes(b"one-time");
        let exporter = PreservationArchiveExporter::new()
            .with_strategy(ArchivalStrategy::maximum_security())
            .with_signer(seed, 0);
        let signature = |exporter: &PreservationArchiveExporter, statutes: &[Statute]| {
            exporter.export(statutes).map(|(json, _)| {
                PreservationArchive::from_json(&json)
                    .expect("parse")
                    .signature
                    .expect("signed")
                    .signature
            })
        };
        let all = statutes();
        let first = signature(&exporter, &all).expect("first");
        assert_eq!(signature(&exporter, &all).expect("same payload"), first);
        assert!(signature(&exporter, &all[..1]).is_err());
        assert!(signature(&exporter.clone().with_signer(seed, 0), &all[..1]).is_err());
        assert!(signature(&exporter.with_signer(seed, 1), &all[..1]).is_ok());
    }

    #[test]
    fn exporter_debug_does_not_contain_the_seed() {
        let exporter = PreservationArchiveExporter::new().with_signer([0xab; 32], 0);
        assert!(!format!("{exporter:?}").contains("171, 171"));
    }

    #[test]
    fn test_converter_level_integration() {
        let mut converter = LegalConverter::new();
        assert!(
            converter
                .supported_exports()
                .contains(&LegalFormat::PreservationArchive)
        );
        assert!(
            converter
                .supported_imports()
                .contains(&LegalFormat::PreservationArchive)
        );

        let (json, export_report) = converter
            .export(&statutes(), LegalFormat::PreservationArchive)
            .expect("export");
        assert_eq!(export_report.statutes_converted, 2);

        let (imported, import_report) = converter
            .import(&json, LegalFormat::PreservationArchive)
            .expect("import");
        assert_eq!(import_report.statutes_converted, 2);
        assert_eq!(imported.len(), 2);

        // Auto-detection picks the schema-tagged archive.
        let (auto, auto_report) = converter.auto_import(&json).expect("auto");
        assert_eq!(
            auto_report.source_format,
            Some(LegalFormat::PreservationArchive)
        );
        assert_eq!(auto.len(), 2);
    }
}
