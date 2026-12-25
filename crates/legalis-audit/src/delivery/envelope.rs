//! Passphrase encryption of delivered reports.
//!
//! [`encrypt_report`] seals a report under a key derived from a passphrase
//! with Argon2id (RFC 9106, through `legalis_crypto::kdf::PasswordKeySpec`,
//! a fresh 16-byte salt per report) and encrypts it with XChaCha20-Poly1305
//! in a legalis-crypto AEAD envelope. [`decrypt_report`] is the receiver's
//! side.
//!
//! # Format (version 1)
//!
//! | Offset | Length | Field |
//! |---|---|---|
//! | 0 | 4 | magic `"LGDR"` |
//! | 4 | 1 | format version, `0x01` |
//! | 5 | 2 | length `L` of the key specification, big endian, 1..=256 |
//! | 7 | `L` | Argon2id key specification, `$argon2id$v=19$m=..,t=..,p=..$<salt>` |
//! | 7+L | rest | legalis-crypto envelope (`"LGAE"` ...) |
//!
//! The *header* is every byte before the envelope. The envelope's
//! associated data is [`crate::contexts::DELIVERY_ENVELOPE_AAD`] followed
//! by the header, so the cost parameters and the salt are authenticated: a
//! changed header makes decryption fail.
//!
//! A file announcing more than [`MAX_DECRYPT_MEMORY_KIB`] of Argon2id
//! memory is refused before any key is derived, so a hostile file cannot
//! make the receiver allocate up to the legalis-crypto ceiling of 1 GiB.

use crate::contexts::DELIVERY_ENVELOPE_AAD;
use crate::{AuditError, AuditResult};
use legalis_crypto::aead::{AeadAlgorithm, Envelope, KeyId, SymmetricKey, open, seal};
use legalis_crypto::kdf::{Argon2idParams, PasswordKeySpec};

/// The magic bytes that start an encrypted report.
pub const REPORT_ENVELOPE_MAGIC: [u8; 4] = *b"LGDR";

/// The format version written by [`encrypt_report`].
pub const REPORT_ENVELOPE_VERSION: u8 = 1;

/// The largest Argon2id memory cost (KiB) [`decrypt_report`] accepts:
/// 256 MiB, four times the RFC 9106 recommendation used by default.
pub const MAX_DECRYPT_MEMORY_KIB: u32 = 256 * 1024;

/// Longest key specification accepted in a header.
const MAX_SPEC_LEN: usize = 256;

/// Key id written into the envelope.
const REPORT_KEY_ID: &str = "legalis-audit-delivery-report";

fn crypto(what: &str, e: legalis_crypto::CryptoError) -> AuditError {
    if e.is_verification_failure() {
        AuditError::TamperDetected(format!(
            "{what}: wrong passphrase or the report was modified"
        ))
    } else {
        AuditError::InvalidRecord(format!("{what}: {e}"))
    }
}

fn header(spec: &PasswordKeySpec) -> AuditResult<Vec<u8>> {
    let text = spec.to_string();
    let len = u16::try_from(text.len())
        .ok()
        .filter(|l| usize::from(*l) <= MAX_SPEC_LEN)
        .ok_or_else(|| {
            AuditError::InvalidRecord("report encryption: key specification too long".into())
        })?;
    let mut out = Vec::with_capacity(7 + text.len());
    out.extend_from_slice(&REPORT_ENVELOPE_MAGIC);
    out.push(REPORT_ENVELOPE_VERSION);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(text.as_bytes());
    Ok(out)
}

fn aad(header: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(DELIVERY_ENVELOPE_AAD.len() + header.len());
    out.extend_from_slice(DELIVERY_ENVELOPE_AAD.as_bytes());
    out.extend_from_slice(header);
    out
}

fn key_id() -> AuditResult<KeyId> {
    KeyId::new(REPORT_KEY_ID).map_err(|e| crypto("report encryption", e))
}

/// Encrypts `report` under `passphrase` with the RFC 9106 recommended
/// Argon2id cost (64 MiB, 3 passes, 4 lanes).
///
/// # Errors
///
/// [`AuditError::InvalidRecord`] for an empty passphrase or when the
/// operating system's random source fails.
pub fn encrypt_report(report: &[u8], passphrase: &str) -> AuditResult<Vec<u8>> {
    encrypt_report_with(report, passphrase, Argon2idParams::recommended())
}

/// [`encrypt_report`] with explicit Argon2id cost parameters (at most
/// [`MAX_DECRYPT_MEMORY_KIB`] of memory, so that [`decrypt_report`] accepts
/// the result).
///
/// # Errors
///
/// As [`encrypt_report`], and for a memory cost above
/// [`MAX_DECRYPT_MEMORY_KIB`].
pub fn encrypt_report_with(
    report: &[u8],
    passphrase: &str,
    params: Argon2idParams,
) -> AuditResult<Vec<u8>> {
    if passphrase.is_empty() {
        return Err(AuditError::InvalidRecord(
            "report encryption: the passphrase is empty".into(),
        ));
    }
    if params.memory_kib() > MAX_DECRYPT_MEMORY_KIB {
        return Err(AuditError::InvalidRecord(format!(
            "report encryption: Argon2id memory above {MAX_DECRYPT_MEMORY_KIB} KiB"
        )));
    }
    let spec = PasswordKeySpec::generate(params).map_err(|e| crypto("report encryption", e))?;
    let header = header(&spec)?;
    let key = SymmetricKey::from_password(
        AeadAlgorithm::XChaCha20Poly1305,
        &spec,
        passphrase.as_bytes(),
    )
    .map_err(|e| crypto("report encryption", e))?;
    let envelope = seal(&key, &key_id()?, report, &aad(&header))
        .map_err(|e| crypto("report encryption", e))?;
    let mut out = header;
    out.extend_from_slice(&envelope.to_bytes());
    Ok(out)
}

/// Splits an encrypted report into header, key specification and envelope.
fn parse(data: &[u8]) -> AuditResult<(&[u8], PasswordKeySpec, Envelope)> {
    let malformed = |why: &str| AuditError::InvalidRecord(format!("encrypted report: {why}"));
    let rest = data
        .strip_prefix(REPORT_ENVELOPE_MAGIC.as_slice())
        .ok_or_else(|| malformed("not an encrypted report (magic)"))?;
    let (&version, rest) = rest
        .split_first()
        .ok_or_else(|| malformed("truncated header"))?;
    if version != REPORT_ENVELOPE_VERSION {
        return Err(malformed(&format!("unsupported format version {version}")));
    }
    let (len_bytes, rest) = rest
        .split_at_checked(2)
        .ok_or_else(|| malformed("truncated header"))?;
    let len = usize::from(u16::from_be_bytes([len_bytes[0], len_bytes[1]]));
    if len == 0 || len > MAX_SPEC_LEN {
        return Err(malformed("key specification length out of range"));
    }
    let (spec_bytes, envelope_bytes) = rest
        .split_at_checked(len)
        .ok_or_else(|| malformed("truncated key specification"))?;
    let spec_text =
        std::str::from_utf8(spec_bytes).map_err(|_| malformed("key specification is not UTF-8"))?;
    let spec: PasswordKeySpec = spec_text
        .parse()
        .map_err(|e| crypto("encrypted report key specification", e))?;
    if spec.params().memory_kib() > MAX_DECRYPT_MEMORY_KIB {
        return Err(malformed(&format!(
            "Argon2id memory cost above {MAX_DECRYPT_MEMORY_KIB} KiB refused"
        )));
    }
    let envelope =
        Envelope::from_bytes(envelope_bytes).map_err(|e| crypto("encrypted report", e))?;
    let header_len = data.len() - envelope_bytes.len();
    Ok((&data[..header_len], spec, envelope))
}

/// Decrypts a report written by [`encrypt_report`].
///
/// # Errors
///
/// [`AuditError::TamperDetected`] for a wrong passphrase or a modified
/// report (header or ciphertext); [`AuditError::InvalidRecord`] for input
/// that is not an encrypted report, an unknown version, or a key
/// specification that asks for more than [`MAX_DECRYPT_MEMORY_KIB`].
pub fn decrypt_report(data: &[u8], passphrase: &str) -> AuditResult<Vec<u8>> {
    let (header, spec, envelope) = parse(data)?;
    if envelope.key_id().as_str() != REPORT_KEY_ID {
        return Err(AuditError::InvalidRecord(
            "encrypted report: unexpected key id".into(),
        ));
    }
    let key = SymmetricKey::from_password(envelope.algorithm(), &spec, passphrase.as_bytes())
        .map_err(|e| crypto("report decryption", e))?;
    open(&key, envelope.key_id(), &envelope, &aad(header))
        .map_err(|e| crypto("report decryption", e))
}

/// Whether `data` starts like an encrypted report (magic and version).
#[must_use]
pub fn is_encrypted_report(data: &[u8]) -> bool {
    data.len() > 5 && data[..4] == REPORT_ENVELOPE_MAGIC && data[4] == REPORT_ENVELOPE_VERSION
}
