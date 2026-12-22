//! Record-batch compression codecs, all from the OxiArc crates: gzip
//! (`oxiarc-deflate`), Snappy (`oxiarc-snappy`, raw blocks inside the
//! xerial framing the Java client writes), LZ4 (`oxiarc-lz4`, the LZ4 frame
//! format) and Zstandard (`oxiarc-zstd`).
//!
//! Decompression is always bounded: the caller passes the most bytes the
//! batch may expand to, and a codec that would produce more fails.

/// The compression codec of a record batch (bits 0-2 of the batch
/// attributes).
///
/// Every codec is read when fetching. When producing, the codec is chosen
/// with [`super::ProducerOptions::compression`]; the default is
/// [`Compression::None`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum Compression {
    /// No compression.
    #[default]
    None,
    /// gzip (RFC 1952).
    Gzip,
    /// Snappy, in the xerial framing written by the Java client (raw
    /// Snappy blocks are also accepted when reading).
    Snappy,
    /// LZ4 frame format.
    Lz4,
    /// Zstandard.
    Zstd,
}

/// Magic header of the xerial Snappy stream framing (`snappy-java`).
const XERIAL_MAGIC: &[u8; 8] = b"\x82SNAPPY\x00";
/// Uncompressed size of one xerial block written by this client (the Java
/// client's default).
const XERIAL_BLOCK: usize = 32 * 1024;

impl Compression {
    /// The codec of attribute bits 0-2.
    pub(crate) fn from_attributes(attributes: i16) -> Result<Self, String> {
        match attributes & 0x07 {
            0 => Ok(Self::None),
            1 => Ok(Self::Gzip),
            2 => Ok(Self::Snappy),
            3 => Ok(Self::Lz4),
            4 => Ok(Self::Zstd),
            other => Err(format!("compression codec id {other}")),
        }
    }

    /// The attribute bits of the codec.
    pub(crate) fn attribute_bits(self) -> i16 {
        match self {
            Self::None => 0,
            Self::Gzip => 1,
            Self::Snappy => 2,
            Self::Lz4 => 3,
            Self::Zstd => 4,
        }
    }

    /// The codec's name as used in Kafka configuration (`compression.type`).
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Gzip => "gzip",
            Self::Snappy => "snappy",
            Self::Lz4 => "lz4",
            Self::Zstd => "zstd",
        }
    }

    /// The codec named as in Kafka's `compression.type` (`none`, `gzip`,
    /// `snappy`, `lz4`, `zstd`; case-insensitive).
    ///
    /// ```
    /// use legalis_net::kafka::Compression;
    ///
    /// assert_eq!(Compression::from_name("GZIP"), Some(Compression::Gzip));
    /// assert_eq!(Compression::from_name("brotli"), None);
    /// ```
    pub fn from_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "none" | "" => Some(Self::None),
            "gzip" => Some(Self::Gzip),
            "snappy" => Some(Self::Snappy),
            "lz4" => Some(Self::Lz4),
            "zstd" => Some(Self::Zstd),
            _ => None,
        }
    }

    /// Compress `data` (the concatenated records of a batch).
    pub(crate) fn compress(self, data: &[u8]) -> Result<Vec<u8>, String> {
        match self {
            Self::None => Ok(data.to_vec()),
            Self::Gzip => oxiarc_deflate::gzip_compress(data, 6).map_err(|e| e.to_string()),
            Self::Snappy => {
                let mut out = Vec::with_capacity(16 + data.len());
                out.extend_from_slice(XERIAL_MAGIC);
                out.extend_from_slice(&1_i32.to_be_bytes());
                out.extend_from_slice(&1_i32.to_be_bytes());
                for chunk in data.chunks(XERIAL_BLOCK) {
                    let block = oxiarc_snappy::compress(chunk);
                    let len = i32::try_from(block.len())
                        .map_err(|_| "a Snappy block is too large".to_string())?;
                    out.extend_from_slice(&len.to_be_bytes());
                    out.extend_from_slice(&block);
                }
                Ok(out)
            }
            Self::Lz4 => {
                oxiarc_lz4::compress_with_options(data, oxiarc_lz4::FrameDescriptor::new())
                    .map_err(|e| e.to_string())
            }
            Self::Zstd => oxiarc_zstd::compress_with_level(data, 3).map_err(|e| e.to_string()),
        }
    }

    /// Decompress `data`, producing at most `max_output` bytes.
    pub(crate) fn decompress(self, data: &[u8], max_output: usize) -> Result<Vec<u8>, String> {
        let out = match self {
            Self::None => {
                if data.len() > max_output {
                    return Err(format!("batch exceeds {max_output} bytes"));
                }
                Ok(data.to_vec())
            }
            Self::Gzip => gunzip(data, max_output),
            Self::Snappy => unsnappy(data, max_output),
            Self::Lz4 => oxiarc_lz4::decompress(data, max_output).map_err(|e| e.to_string()),
            Self::Zstd => oxiarc_zstd::decompress_multi_frame_with_limit(data, max_output)
                .map_err(|e| e.to_string()),
        }
        .map_err(|e| format!("{} decompression failed: {e}", self.name()))?;
        if out.len() > max_output {
            return Err(format!(
                "{} batch expands past {max_output} bytes",
                self.name()
            ));
        }
        Ok(out)
    }
}

/// gzip, every member, at most `max_output` bytes.
fn gunzip(data: &[u8], max_output: usize) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let limit = u64::try_from(max_output).unwrap_or(u64::MAX);
    let mut reader = oxiarc_deflate::InflateReader::gzip(data)
        .multi_member(true)
        .with_max_output(limit)
        .take(limit.saturating_add(1));
    let mut out = Vec::new();
    reader.read_to_end(&mut out).map_err(|e| e.to_string())?;
    if out.len() > max_output {
        return Err(format!("output exceeds {max_output} bytes"));
    }
    Ok(out)
}

/// xerial-framed or raw Snappy, at most `max_output` bytes.
fn unsnappy(data: &[u8], max_output: usize) -> Result<Vec<u8>, String> {
    let Some(mut rest) = data.strip_prefix(XERIAL_MAGIC.as_slice()) else {
        return oxiarc_snappy::decompress_with_limit(data, max_output).map_err(|e| e.to_string());
    };
    // Version and minimum compatible version (both 1 in practice).
    if rest.len() < 8 {
        return Err("truncated xerial header".to_string());
    }
    rest = &rest[8..];
    let mut out = Vec::new();
    while !rest.is_empty() {
        if rest.len() < 4 {
            return Err("truncated xerial block length".to_string());
        }
        let len = i32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]);
        let len = usize::try_from(len).map_err(|_| "negative xerial block length".to_string())?;
        rest = &rest[4..];
        if len > rest.len() {
            return Err("truncated xerial block".to_string());
        }
        let room = max_output.saturating_sub(out.len());
        let block =
            oxiarc_snappy::decompress_with_limit(&rest[..len], room).map_err(|e| e.to_string())?;
        out.extend_from_slice(&block);
        if out.len() > max_output {
            return Err(format!("output exceeds {max_output} bytes"));
        }
        rest = &rest[len..];
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODECS: [Compression; 5] = [
        Compression::None,
        Compression::Gzip,
        Compression::Snappy,
        Compression::Lz4,
        Compression::Zstd,
    ];

    #[test]
    fn every_codec_round_trips_and_respects_the_limit() -> Result<(), String> {
        let data: Vec<u8> = (0..200_000_u32).map(|i| (i % 251) as u8).collect();
        for codec in CODECS {
            let packed = codec.compress(&data)?;
            assert_eq!(codec.decompress(&packed, data.len())?, data, "{codec:?}");
            assert!(
                codec.decompress(&packed, data.len() - 1).is_err(),
                "{codec:?}"
            );
            assert_eq!(Compression::from_attributes(codec.attribute_bits())?, codec);
        }
        assert!(Compression::from_attributes(5).is_err());
        Ok(())
    }

    #[test]
    fn raw_snappy_is_accepted() -> Result<(), String> {
        let raw = oxiarc_snappy::compress(b"hello hello hello");
        assert_eq!(
            Compression::Snappy.decompress(&raw, 100)?,
            b"hello hello hello"
        );
        Ok(())
    }

    #[test]
    fn a_gzip_bomb_is_stopped() -> Result<(), String> {
        let packed = Compression::Gzip.compress(&vec![0_u8; 4 << 20])?;
        assert!(Compression::Gzip.decompress(&packed, 1 << 20).is_err());
        Ok(())
    }
}
