//! UnixFS: the `Data` message inside dag-pb nodes.

use super::error::malformed;
use super::pb::{PbReader, WIRE_LEN, WIRE_VARINT, put_bytes_field, put_varint_field};
use crate::error::NetError;

/// Most `blocksizes` entries accepted in one node.
pub const MAX_BLOCKSIZES: usize = 65_536;

/// The UnixFS node type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum UnixFsType {
    /// `Raw` (0): bytes.
    Raw,
    /// `Directory` (1).
    Directory,
    /// `File` (2).
    File,
    /// `Metadata` (3).
    Metadata,
    /// `Symlink` (4).
    Symlink,
    /// `HAMTShard` (5): a sharded directory.
    HamtShard,
}

impl UnixFsType {
    fn from_code(code: u64) -> Result<Self, NetError> {
        Ok(match code {
            0 => Self::Raw,
            1 => Self::Directory,
            2 => Self::File,
            3 => Self::Metadata,
            4 => Self::Symlink,
            5 => Self::HamtShard,
            other => return Err(malformed("UnixFS data", format!("type {other}"))),
        })
    }

    /// The protobuf code.
    pub const fn code(self) -> u64 {
        match self {
            Self::Raw => 0,
            Self::Directory => 1,
            Self::File => 2,
            Self::Metadata => 3,
            Self::Symlink => 4,
            Self::HamtShard => 5,
        }
    }

    /// The specification's name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Directory => "directory",
            Self::File => "file",
            Self::Metadata => "metadata",
            Self::Symlink => "symlink",
            Self::HamtShard => "HAMT shard",
        }
    }
}

/// A decoded UnixFS `Data` message.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct UnixFsData {
    /// The node type (required).
    pub kind: UnixFsType,
    /// File bytes stored in this node.
    pub data: Option<Vec<u8>>,
    /// The total size of the file below this node.
    pub filesize: Option<u64>,
    /// The file size under each link, in link order.
    pub blocksizes: Vec<u64>,
    /// HAMT hash type.
    pub hash_type: Option<u64>,
    /// HAMT fanout.
    pub fanout: Option<u64>,
    /// POSIX mode bits.
    pub mode: Option<u64>,
    /// Modification time (the encoded `UnixTime` message, kept opaque).
    pub mtime: Option<Vec<u8>>,
}

impl UnixFsData {
    /// A `File` node.
    pub fn file(data: Option<Vec<u8>>, filesize: u64, blocksizes: Vec<u64>) -> Self {
        Self {
            kind: UnixFsType::File,
            data,
            filesize: Some(filesize),
            blocksizes,
            hash_type: None,
            fanout: None,
            mode: None,
            mtime: None,
        }
    }

    /// Decode: fields 1 to 8 with their wire types, each singular field at
    /// most once, minimal varints, `Type` required.
    ///
    /// # Errors
    ///
    /// [`super::IpfsError::Malformed`].
    pub fn decode(bytes: &[u8]) -> Result<Self, NetError> {
        let mut reader = PbReader::new(bytes, "UnixFS data");
        let mut kind = None;
        let mut out = Self {
            kind: UnixFsType::Raw,
            data: None,
            filesize: None,
            blocksizes: Vec::new(),
            hash_type: None,
            fanout: None,
            mode: None,
            mtime: None,
        };
        let twice = |field: &str| malformed("UnixFS data", format!("{field} given twice"));
        while !reader.is_empty() {
            let (field, wire) = reader.key()?;
            match (field, wire) {
                (1, WIRE_VARINT) => {
                    if kind.is_some() {
                        return Err(twice("Type"));
                    }
                    kind = Some(UnixFsType::from_code(reader.varint()?)?);
                }
                (2, WIRE_LEN) => {
                    if out.data.is_some() {
                        return Err(twice("Data"));
                    }
                    out.data = Some(reader.bytes()?.to_vec());
                }
                (3, WIRE_VARINT) => {
                    if out.filesize.is_some() {
                        return Err(twice("filesize"));
                    }
                    out.filesize = Some(reader.varint()?);
                }
                (4, WIRE_VARINT) => {
                    if out.blocksizes.len() >= MAX_BLOCKSIZES {
                        return Err(super::error::limit(
                            "UnixFS blocksizes",
                            MAX_BLOCKSIZES as u64,
                        ));
                    }
                    out.blocksizes.push(reader.varint()?);
                }
                (5, WIRE_VARINT) => {
                    if out.hash_type.is_some() {
                        return Err(twice("hashType"));
                    }
                    out.hash_type = Some(reader.varint()?);
                }
                (6, WIRE_VARINT) => {
                    if out.fanout.is_some() {
                        return Err(twice("fanout"));
                    }
                    out.fanout = Some(reader.varint()?);
                }
                (7, WIRE_VARINT) => {
                    if out.mode.is_some() {
                        return Err(twice("mode"));
                    }
                    out.mode = Some(reader.varint()?);
                }
                (8, WIRE_LEN) => {
                    if out.mtime.is_some() {
                        return Err(twice("mtime"));
                    }
                    out.mtime = Some(reader.bytes()?.to_vec());
                }
                _ => {
                    return Err(malformed(
                        "UnixFS data",
                        format!("unexpected field {field} with wire type {wire}"),
                    ));
                }
            }
        }
        out.kind = kind.ok_or_else(|| malformed("UnixFS data", "no Type field"))?;
        Ok(out)
    }

    /// The encoding Kubo writes (fields in number order).
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_varint_field(&mut out, 1, self.kind.code());
        if let Some(data) = &self.data {
            put_bytes_field(&mut out, 2, data);
        }
        if let Some(filesize) = self.filesize {
            put_varint_field(&mut out, 3, filesize);
        }
        for size in &self.blocksizes {
            put_varint_field(&mut out, 4, *size);
        }
        if let Some(value) = self.hash_type {
            put_varint_field(&mut out, 5, value);
        }
        if let Some(value) = self.fanout {
            put_varint_field(&mut out, 6, value);
        }
        if let Some(value) = self.mode {
            put_varint_field(&mut out, 7, value);
        }
        if let Some(mtime) = &self.mtime {
            put_bytes_field(&mut out, 8, mtime);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_and_encode() -> Result<(), NetError> {
        // Type=File, Data="hello", filesize=5 (the Kubo encoding of a small
        // file).
        let bytes = [
            0x08, 0x02, 0x12, 0x05, b'h', b'e', b'l', b'l', b'o', 0x18, 0x05,
        ];
        let data = UnixFsData::decode(&bytes)?;
        assert_eq!(data.kind, UnixFsType::File);
        assert_eq!(data.data.as_deref(), Some(&b"hello"[..]));
        assert_eq!(data.filesize, Some(5));
        assert_eq!(data.encode(), bytes);
        assert!(UnixFsData::decode(&[0x12, 0x00]).is_err(), "no type");
        assert!(
            UnixFsData::decode(&[0x08, 0x02, 0x08, 0x02]).is_err(),
            "type twice"
        );
        assert!(UnixFsData::decode(&[0x08, 0x09]).is_err(), "unknown type");
        Ok(())
    }
}
