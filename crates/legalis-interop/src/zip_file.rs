//! The parts of an Office document, which is a ZIP file.

use crate::{InteropError, InteropResult};
use std::collections::BTreeMap;

/// The beginning of a ZIP file.
pub(crate) const SIGNATURE: &[u8] = b"PK\x03\x04";

/// Most bytes that all parts of a document are expanded to.
#[cfg(feature = "office")]
const MAX_EXPANDED: usize = 128 << 20;

#[cfg(feature = "office")]
fn malformed(message: impl std::fmt::Display) -> InteropError {
    InteropError::ParseError(format!("ZIP file: {message}"))
}

/// The files with a name for which `wanted` says so.
///
/// # Errors
///
/// [`InteropError::ParseError`] for a damaged file and one that expands to
/// too much, and [`InteropError::UnsupportedFeature`] for encrypted files.
#[cfg(feature = "office")]
pub(crate) fn read(
    data: &[u8],
    wanted: impl Fn(&str) -> bool,
) -> InteropResult<BTreeMap<String, Vec<u8>>> {
    use oxiarc_archive::zip::ZipReader;
    use oxiarc_core::{Crc32, entry::CompressionMethod};
    use oxiarc_deflate::InflateReader;
    use std::io::{Cursor, Read};

    type Reader<'a> = ZipReader<Cursor<&'a [u8]>>;

    let mut reader = Reader::new(Cursor::new(data)).map_err(malformed)?;
    let entries = reader.entries().to_vec();
    let mut files = BTreeMap::new();
    let mut left = MAX_EXPANDED;
    for entry in entries {
        let name = entry.name.trim_start_matches('/').to_string();
        if !wanted(&name) {
            continue;
        }
        if Reader::is_encrypted(&entry) {
            return Err(InteropError::UnsupportedFeature(format!(
                "the file '{name}' in the ZIP file is encrypted"
            )));
        }
        let raw = reader.extract_raw(&entry).map_err(malformed)?;
        let content = match entry.method {
            CompressionMethod::Stored => raw,
            CompressionMethod::Deflate => {
                let mut content = Vec::new();
                let mut inflated = InflateReader::raw(raw.as_slice()).take(left as u64 + 1);
                inflated.read_to_end(&mut content).map_err(malformed)?;
                content
            }
            other => {
                return Err(InteropError::UnsupportedFeature(format!(
                    "the compression method {other:?} of '{name}' in the ZIP file"
                )));
            }
        };
        left = left.checked_sub(content.len()).ok_or_else(|| {
            malformed(format!(
                "its files expand to more than {MAX_EXPANDED} bytes"
            ))
        })?;
        if entry
            .crc32
            .is_some_and(|crc| crc != Crc32::compute(&content))
        {
            return Err(malformed(format!("'{name}' is damaged")));
        }
        // Programs differ in which of two files with one name they read.
        if files.insert(name.clone(), content).is_some() {
            return Err(malformed(format!("'{name}' is there twice")));
        }
    }
    Ok(files)
}

/// A ZIP file with `files` in this order. It has no times, so that the same
/// files are the same bytes.
#[cfg(feature = "office")]
pub(crate) fn write(files: &[(&str, String)]) -> InteropResult<Vec<u8>> {
    use oxiarc_archive::zip::{CompressionMethod, ZipWriter};
    use oxiarc_core::Crc32;
    use std::time::SystemTime;

    let failed =
        |e: oxiarc_core::OxiArcError| InteropError::SerializationError(format!("ZIP file: {e}"));
    let mut writer = ZipWriter::new(Vec::new());
    for (name, content) in files {
        let content = content.as_bytes();
        let compressed = oxiarc_deflate::deflate(content, 6).map_err(failed)?;
        writer
            .add_file_raw(
                name,
                CompressionMethod::Deflate,
                Crc32::compute(content),
                content.len() as u64,
                Some(SystemTime::UNIX_EPOCH),
                &compressed,
            )
            .map_err(failed)?;
    }
    writer.finish().map_err(failed)?;
    writer.into_inner().map_err(failed)
}

#[cfg(not(feature = "office"))]
fn unsupported<T>() -> InteropResult<T> {
    Err(InteropError::UnsupportedFeature(
        "Word files need the cargo feature `office` of legalis-interop".to_string(),
    ))
}

#[cfg(not(feature = "office"))]
pub(crate) fn read(_: &[u8], _: impl Fn(&str) -> bool) -> InteropResult<BTreeMap<String, Vec<u8>>> {
    unsupported()
}

#[cfg(not(feature = "office"))]
pub(crate) fn write(_: &[(&str, String)]) -> InteropResult<Vec<u8>> {
    unsupported()
}
