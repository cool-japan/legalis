//! Verification of forensic image files against their recorded hashes.
//!
//! The file at [`ForensicImage::file_path`] is read once and hashed with
//! SHA-256 (FIPS 180-4) and, because imaging tools record them, SHA-1 and
//! MD5 (`legalis_crypto::hash::legacy`, for interoperability only: both are
//! broken for collision resistance). An image counts as verified only when
//! a SHA-256 was recorded and matches, every other recorded digest
//! matches, and the file has the recorded size. A match of MD5 or SHA-1
//! alone is reported but never sets [`ForensicImage::verified`].
//!
//! The hashes are those of the file's bytes. For a raw (`DD`) image that is
//! the acquired medium; for a container format (`E01`, `AFF`, `EWF`) it is
//! the container file, not the acquisition hash stored inside it.

use super::{ForensicImage, ImageHashes};
use crate::{AuditError, AuditResult};
use legalis_crypto::encoding::hex_encode;
use legalis_crypto::hash::HashAlgorithm;
use legalis_crypto::hash::legacy::{LegacyHashAlgorithm, digest_reader_multi};
use std::io::Read;

/// The comparison of one recorded digest with the computed one.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DigestCheck {
    /// No digest of this algorithm was recorded.
    NotRecorded,
    /// The recorded digest equals the computed one.
    Match,
    /// The recorded digest differs (or is not hex of the right length).
    Mismatch {
        /// The digest as recorded.
        recorded: String,
        /// The digest of the file (lowercase hex).
        computed: String,
    },
}

/// What [`ForensicImage::verify_image`] compared.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ImageVerification {
    /// Bytes read from the image.
    pub bytes_read: u64,
    /// Whether `bytes_read` equals [`ForensicImage::size_bytes`].
    pub size_matches: bool,
    /// SHA-256.
    pub sha256: DigestCheck,
    /// SHA-1 (legacy).
    pub sha1: DigestCheck,
    /// MD5 (legacy).
    pub md5: DigestCheck,
}

impl ImageVerification {
    /// Verified: the size and the SHA-256 match, and no recorded legacy
    /// digest differs.
    #[must_use]
    pub fn is_verified(&self) -> bool {
        self.size_matches
            && self.sha256 == DigestCheck::Match
            && !matches!(self.sha1, DigestCheck::Mismatch { .. })
            && !matches!(self.md5, DigestCheck::Mismatch { .. })
    }
}

/// Counts the bytes that pass through.
struct Counting<'a> {
    inner: &'a mut dyn Read,
    count: u64,
}

impl Read for Counting<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.count = self.count.saturating_add(n as u64);
        Ok(n)
    }
}

/// The three digests (lowercase hex) and the length of `reader`.
fn digests(reader: &mut dyn Read) -> AuditResult<(String, String, String, u64)> {
    let mut counting = Counting {
        inner: reader,
        count: 0,
    };
    let (secure, legacy) = digest_reader_multi(
        &mut counting,
        &[HashAlgorithm::Sha256],
        &[LegacyHashAlgorithm::Sha1, LegacyHashAlgorithm::Md5],
    )
    .map_err(|e| AuditError::InvalidRecord(format!("forensic image cannot be read: {e}")))?;
    let (Some(sha256), Some(sha1), Some(md5)) = (secure.first(), legacy.first(), legacy.get(1))
    else {
        return Err(AuditError::InvalidRecord(
            "forensic image: digest missing".into(),
        ));
    };
    Ok((
        hex_encode(sha256.as_bytes()),
        hex_encode(sha1.as_bytes()),
        hex_encode(md5.as_bytes()),
        counting.count,
    ))
}

/// Compares a recorded digest (hex in either case, optionally with an
/// `<algorithm>:` prefix, surrounding whitespace ignored).
fn compare(recorded: Option<&str>, computed: &str) -> DigestCheck {
    let Some(recorded) = recorded else {
        return DigestCheck::NotRecorded;
    };
    let trimmed = recorded.trim();
    let hex = trimmed.split_once(':').map_or(trimmed, |(_, h)| h);
    if hex.to_ascii_lowercase() == computed {
        DigestCheck::Match
    } else {
        DigestCheck::Mismatch {
            recorded: recorded.to_string(),
            computed: computed.to_string(),
        }
    }
}

impl ForensicImage {
    /// Reads the file at [`ForensicImage::file_path`], compares it with the
    /// recorded hashes and size, sets [`ForensicImage::verified`] to the
    /// outcome ([`ImageVerification::is_verified`]) and returns what was
    /// compared.
    ///
    /// # Errors
    ///
    /// [`AuditError::IoError`] when the file cannot be opened,
    /// [`AuditError::InvalidRecord`] when it cannot be read; `verified` is
    /// false afterwards.
    pub fn verify_image(&mut self) -> AuditResult<ImageVerification> {
        self.verified = false;
        let mut file = std::fs::File::open(&self.file_path)?;
        self.verify_image_from(&mut file)
    }

    /// [`ForensicImage::verify_image`] over the bytes of `reader` instead of
    /// the file.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the reader fails.
    pub fn verify_image_from(&mut self, reader: &mut dyn Read) -> AuditResult<ImageVerification> {
        self.verified = false;
        let (sha256, sha1, md5, bytes_read) = digests(reader)?;
        let outcome = ImageVerification {
            bytes_read,
            size_matches: bytes_read == self.size_bytes,
            sha256: compare(self.hashes.sha256.as_deref(), &sha256),
            sha1: compare(self.hashes.sha1.as_deref(), &sha1),
            md5: compare(self.hashes.md5.as_deref(), &md5),
        };
        self.verified = outcome.is_verified();
        Ok(outcome)
    }

    /// Records the SHA-256, SHA-1 and MD5 and the size of the file at
    /// [`ForensicImage::file_path`] (at acquisition). Recording is not
    /// verification: `verified` is set to false.
    ///
    /// # Errors
    ///
    /// As [`ForensicImage::verify_image`].
    pub fn record_image_hashes(&mut self) -> AuditResult<ImageHashes> {
        let mut file = std::fs::File::open(&self.file_path)?;
        self.record_image_hashes_from(&mut file)
    }

    /// [`ForensicImage::record_image_hashes`] over the bytes of `reader`.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the reader fails.
    pub fn record_image_hashes_from(&mut self, reader: &mut dyn Read) -> AuditResult<ImageHashes> {
        let (sha256, sha1, md5, bytes_read) = digests(reader)?;
        self.hashes = ImageHashes {
            md5: Some(md5),
            sha1: Some(sha1),
            sha256: Some(sha256),
        };
        self.size_bytes = bytes_read;
        self.verified = false;
        Ok(self.hashes.clone())
    }
}
