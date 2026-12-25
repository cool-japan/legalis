//! Evidence exports: JSON, legal text, PDF and ZIP, optionally compressed
//! and encrypted.
//!
//! See [`EvidenceExportWorkflow::export_bytes`] for the formats.

use super::{ChainOfCustody, EvidenceExportWorkflow, EvidencePackage, ExportFormat, ForensicImage};
use crate::contexts::{EVIDENCE_EXPORT_AAD, EVIDENCE_EXPORT_SENDER_CONTEXT};
use crate::{AuditError, AuditResult};
use legalis_crypto::hash::sha256;
use legalis_crypto::kem::{
    RecipientPublicKey, RecipientSecretKey, SealedBox, open, open_authenticated, seal,
    seal_authenticated,
};
use legalis_crypto::sign::{PublicKeyId, Signer, TrustStore};
use oxiarc_archive::zip::{ZipCompressionLevel, ZipWriter};
use serde::Serialize;
use std::fmt;
use std::time::SystemTime;

/// The `format` value of a JSON export and of a ZIP `manifest.json`.
pub const EVIDENCE_EXPORT_FORMAT: &str = "legalis-audit-evidence-export";

/// The version of the JSON export and of the ZIP manifest.
pub const EVIDENCE_EXPORT_VERSION: u32 = 1;

/// What an export includes besides the package, and whom it is encrypted
/// to. Custody chains and images are used only when the workflow's
/// `include_custody` / `include_images` are set.
#[derive(Clone, Copy, Default)]
pub struct EvidenceExportInputs<'a> {
    custody: &'a [ChainOfCustody],
    images: &'a [ForensicImage],
    recipient: Option<&'a RecipientPublicKey>,
    sender: Option<&'a dyn Signer>,
}

impl fmt::Debug for EvidenceExportInputs<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EvidenceExportInputs")
            .field("custody", &self.custody.len())
            .field("images", &self.images.len())
            .field("recipient", &self.recipient.map(RecipientPublicKey::key_id))
            .field("sender", &self.sender.map(|s| s.key_id()))
            .finish()
    }
}

impl<'a> EvidenceExportInputs<'a> {
    /// Nothing besides the package; no encryption key.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The chains of custody to include.
    #[must_use]
    pub fn with_custody(mut self, custody: &'a [ChainOfCustody]) -> Self {
        self.custody = custody;
        self
    }

    /// The forensic image records to include.
    #[must_use]
    pub fn with_images(mut self, images: &'a [ForensicImage]) -> Self {
        self.images = images;
        self
    }

    /// The key an encrypted export is sealed to.
    #[must_use]
    pub fn with_recipient(mut self, recipient: &'a RecipientPublicKey) -> Self {
        self.recipient = Some(recipient);
        self
    }

    /// Signs an encrypted export with `sender`, so that the recipient can
    /// check who sent it.
    #[must_use]
    pub fn with_sender(mut self, sender: &'a dyn Signer) -> Self {
        self.sender = Some(sender);
        self
    }
}

pub(super) fn custom_unsupported(format: &str) -> AuditError {
    AuditError::unsupported(format!(
        "evidence export format {format:?} (supported: JSON, legal text, PDF, ZIP)"
    ))
}

#[derive(Serialize)]
struct JsonExport<'a> {
    format: &'static str,
    version: u32,
    package: &'a EvidencePackage,
    #[serde(skip_serializing_if = "Option::is_none")]
    custody: Option<&'a [ChainOfCustody]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    forensic_images: Option<&'a [ForensicImage]>,
}

#[derive(Serialize)]
struct ManifestEntry {
    name: String,
    size: u64,
    sha256: String,
}

#[derive(Serialize)]
struct Manifest<'a> {
    format: &'static str,
    version: u32,
    package_id: String,
    package_hash: &'a str,
    files: Vec<ManifestEntry>,
}

fn export_err(e: impl fmt::Display) -> AuditError {
    AuditError::ExportError(format!("evidence export: {e}"))
}

impl EvidenceExportWorkflow {
    /// Exports `package` with the workflow's settings: renders the format,
    /// compresses when `compress` is set, encrypts when `encrypt` is set.
    ///
    /// This method renders, then compresses (gzip,
    /// RFC 1952, unless the format is ZIP, which compresses its entries), then
    /// encrypts to the recipient's key:
    ///
    /// | Format | Output |
    /// |---|---|
    /// | JSON | `{"format": "legalis-audit-evidence-export", "version": 1, "package": .., "custody": [..], "forensic_images": [..]}` (the last two only when included) |
    /// | Legal text | [`EvidencePackage::to_legal_format`], then each custody report and image report |
    /// | PDF (feature `pdf`) | the legal text on A4 pages in Courier; characters outside ASCII are written as `?` (the JSON and ZIP outputs keep the exact text) |
    /// | ZIP | `package.json`, `package.txt`, `manifest.txt`, `custody/<n>-<evidence id>.json` and `.txt`, `images/<n>-<image id>.json` and `.txt`, and `manifest.json` listing every other entry with its size and SHA-256 |
    /// | Custom | refused: "unsupported" |
    ///
    /// Forensic images are included as their records (metadata and recorded
    /// hashes); the image files themselves are not copied - their SHA-256 binds
    /// them.
    ///
    /// Encryption is a `legalis_crypto::kem` sealed box to a
    /// `RecipientPublicKey` (hybrid X25519 + ML-KEM-768 by default) with the
    /// associated data [`EVIDENCE_EXPORT_AAD`]; with a sender key the box is
    /// signed, then encrypted ([`EVIDENCE_EXPORT_SENDER_CONTEXT`]). The
    /// recipient opens it with [`open_evidence_export`] or
    /// [`open_evidence_export_from`].
    ///
    /// # Errors
    ///
    /// A "not configured" [`AuditError::ExportError`]
    /// ([`AuditError::is_not_configured`]) when `encrypt` is set and no
    /// recipient key was given; an "unsupported" error for a custom format
    /// and for PDF in a build without the `pdf` feature;
    /// [`AuditError::ExportError`] when rendering, packing or encryption
    /// fails.
    pub fn export_bytes(
        &self,
        package: &EvidencePackage,
        inputs: &EvidenceExportInputs<'_>,
    ) -> AuditResult<Vec<u8>> {
        let custody = self.include_custody.then_some(inputs.custody);
        let images = self.include_images.then_some(inputs.images);
        if self.encrypt && inputs.recipient.is_none() {
            return Err(AuditError::not_configured(
                "evidence export recipient key (EvidenceExportInputs::with_recipient)",
            ));
        }
        let rendered = match &self.format {
            ExportFormat::JSON => serde_json::to_vec_pretty(&JsonExport {
                format: EVIDENCE_EXPORT_FORMAT,
                version: EVIDENCE_EXPORT_VERSION,
                package,
                custody,
                forensic_images: images,
            })?,
            ExportFormat::LegalText => legal_text(package, custody, images).into_bytes(),
            ExportFormat::PDF => pdf(package, &legal_text(package, custody, images))?,
            ExportFormat::ZipArchive => zip(package, custody, images, self.compress)?,
            ExportFormat::Custom(name) => return Err(custom_unsupported(name)),
        };
        let data = if self.compress && !matches!(self.format, ExportFormat::ZipArchive) {
            oxiarc_deflate::gzip_compress(&rendered, 6).map_err(export_err)?
        } else {
            rendered
        };
        match (self.encrypt, inputs.recipient) {
            (true, Some(recipient)) => {
                let sealed = match inputs.sender {
                    Some(sender) => seal_authenticated(
                        recipient,
                        sender,
                        EVIDENCE_EXPORT_SENDER_CONTEXT,
                        &data,
                        EVIDENCE_EXPORT_AAD.as_bytes(),
                    ),
                    None => seal(recipient, &data, EVIDENCE_EXPORT_AAD.as_bytes()),
                }?;
                Ok(sealed.to_bytes())
            }
            _ => Ok(data),
        }
    }
}

/// Decrypts an anonymous encrypted export with the recipient's key.
///
/// # Errors
///
/// [`AuditError::TamperDetected`] when the export was altered or is
/// addressed to another key's holder and fails authentication;
/// [`AuditError::InvalidRecord`] for malformed data, a sender-signed export
/// (use [`open_evidence_export_from`]) or another recipient key.
pub fn open_evidence_export(recipient: &RecipientSecretKey, data: &[u8]) -> AuditResult<Vec<u8>> {
    let sealed = SealedBox::from_bytes(data)?;
    Ok(open(recipient, &sealed, EVIDENCE_EXPORT_AAD.as_bytes())?)
}

/// Decrypts a sender-signed encrypted export and checks the sender's
/// signature against `senders` at time `at`; returns the plaintext and the
/// sender's key id.
///
/// # Errors
///
/// As [`open_evidence_export`]; the trust store's errors for an unknown,
/// expired or revoked sender key.
pub fn open_evidence_export_from(
    recipient: &RecipientSecretKey,
    senders: &TrustStore,
    at: SystemTime,
    data: &[u8],
) -> AuditResult<(Vec<u8>, PublicKeyId)> {
    let sealed = SealedBox::from_bytes(data)?;
    Ok(open_authenticated(
        recipient,
        &senders.at(at),
        EVIDENCE_EXPORT_SENDER_CONTEXT,
        &sealed,
        EVIDENCE_EXPORT_AAD.as_bytes(),
    )?)
}

fn legal_text(
    package: &EvidencePackage,
    custody: Option<&[ChainOfCustody]>,
    images: Option<&[ForensicImage]>,
) -> String {
    let mut out = package.to_legal_format();
    for chain in custody.unwrap_or_default() {
        out.push('\n');
        out.push_str(&chain.generate_report());
    }
    for image in images.unwrap_or_default() {
        out.push('\n');
        out.push_str(&image.generate_report());
    }
    out
}

fn zip(
    package: &EvidencePackage,
    custody: Option<&[ChainOfCustody]>,
    images: Option<&[ForensicImage]>,
    compress: bool,
) -> AuditResult<Vec<u8>> {
    let mut files: Vec<(String, Vec<u8>)> = vec![
        ("package.json".into(), package.to_json()?.into_bytes()),
        ("package.txt".into(), package.to_legal_format().into_bytes()),
        (
            "manifest.txt".into(),
            package.create_manifest().into_bytes(),
        ),
    ];
    for (n, chain) in custody.unwrap_or_default().iter().enumerate() {
        let stem = format!("custody/{n}-{}", chain.evidence_id);
        files.push((format!("{stem}.json"), serde_json::to_vec_pretty(chain)?));
        files.push((format!("{stem}.txt"), chain.generate_report().into_bytes()));
    }
    for (n, image) in images.unwrap_or_default().iter().enumerate() {
        let stem = format!("images/{n}-{}", image.id);
        files.push((format!("{stem}.json"), serde_json::to_vec_pretty(image)?));
        files.push((format!("{stem}.txt"), image.generate_report().into_bytes()));
    }
    let manifest = Manifest {
        format: EVIDENCE_EXPORT_FORMAT,
        version: EVIDENCE_EXPORT_VERSION,
        package_id: package.id.to_string(),
        package_hash: &package.package_hash,
        files: files
            .iter()
            .map(|(name, data)| ManifestEntry {
                name: name.clone(),
                size: data.len() as u64,
                sha256: format!("sha256:{}", sha256(data).to_hex()),
            })
            .collect(),
    };
    files.push((
        "manifest.json".into(),
        serde_json::to_vec_pretty(&manifest)?,
    ));
    let mut writer = ZipWriter::new(Vec::new());
    writer.set_compression(if compress {
        ZipCompressionLevel::Normal
    } else {
        ZipCompressionLevel::Store
    });
    for (name, data) in &files {
        writer.add_file(name, data).map_err(export_err)?;
    }
    writer.finish().map_err(export_err)?;
    writer.into_inner().map_err(export_err)
}

#[cfg(feature = "pdf")]
fn pdf(package: &EvidencePackage, text: &str) -> AuditResult<Vec<u8>> {
    use fop_render::{PdfBuiltinFont, SimpleDocumentBuilder};
    const TOP_MM: f32 = 282.0;
    const BOTTOM_MM: f32 = 15.0;
    const LINE_MM: f32 = 4.2;
    const WRAP: usize = 95;
    let mut builder = SimpleDocumentBuilder::new(format!("Evidence package {}", package.id));
    let mut y = TOP_MM;
    for line in text.lines() {
        let ascii: String = line
            .chars()
            .map(|c| {
                if c.is_ascii() && !c.is_ascii_control() {
                    c
                } else {
                    '?'
                }
            })
            .collect();
        let chunks: Vec<String> = if ascii.is_empty() {
            vec![String::new()]
        } else {
            ascii
                .as_bytes()
                .chunks(WRAP)
                .map(|c| String::from_utf8_lossy(c).into_owned())
                .collect()
        };
        for chunk in chunks {
            if y < BOTTOM_MM {
                builder.new_page();
                y = TOP_MM;
            }
            builder.text(&chunk, 8.0, 15.0, y, PdfBuiltinFont::Courier);
            y -= LINE_MM;
        }
    }
    Ok(builder.save())
}

#[cfg(not(feature = "pdf"))]
fn pdf(_package: &EvidencePackage, _text: &str) -> AuditResult<Vec<u8>> {
    Err(AuditError::unsupported(
        "PDF evidence export (build legalis-audit with the `pdf` cargo feature)",
    ))
}
