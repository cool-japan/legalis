//! CARv1: content-addressed archives (`application/vnd.ipld.car`).
//!
//! A CAR is `varint(len) || header || (varint(len) || CID || block)*`; the
//! header is the dag-cbor map `{"roots": [CID, ...], "version": 1}`.

use legalis_crypto::multiformats::Cid;

use super::dagpb::cid_error;
use super::error::{limit, malformed};
use super::pb::{PbReader, cid_len_prefix, put_varint};
use crate::error::NetError;

/// Largest CAR header accepted.
pub const MAX_CAR_HEADER: usize = 4096;

/// Most roots accepted in a CAR header.
pub const MAX_CAR_ROOTS: usize = 16;

/// Minimal-length dag-cbor head: (major type, argument).
struct Cbor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cbor<'a> {
    fn byte(&mut self) -> Result<u8, NetError> {
        let b = *self
            .bytes
            .get(self.pos)
            .ok_or_else(|| malformed("CAR header", "truncated"))?;
        self.pos += 1;
        Ok(b)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], NetError> {
        let end = self
            .pos
            .checked_add(len)
            .filter(|e| *e <= self.bytes.len())
            .ok_or_else(|| malformed("CAR header", "truncated"))?;
        let out = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(out)
    }

    fn head(&mut self) -> Result<(u8, u64), NetError> {
        let initial = self.byte()?;
        let major = initial >> 5;
        let info = initial & 0x1f;
        let value = match info {
            0..=23 => return Ok((major, u64::from(info))),
            24 => u64::from(self.byte()?),
            25 => u64::from(u16::from_be_bytes([self.byte()?, self.byte()?])),
            26 => u64::from(u32::from_be_bytes([
                self.byte()?,
                self.byte()?,
                self.byte()?,
                self.byte()?,
            ])),
            27 => {
                let b = self.take(8)?;
                let mut a = [0u8; 8];
                a.copy_from_slice(b);
                u64::from_be_bytes(a)
            }
            _ => return Err(malformed("CAR header", "indefinite or reserved length")),
        };
        let minimal = match info {
            24 => value >= 24,
            25 => value > 0xff,
            26 => value > 0xffff,
            _ => value > 0xffff_ffff,
        };
        if !minimal {
            return Err(malformed("CAR header", "non-minimal CBOR length"));
        }
        Ok((major, value))
    }

    fn text(&mut self) -> Result<&'a [u8], NetError> {
        match self.head()? {
            (3, len) => {
                self.take(usize::try_from(len).map_err(|_| malformed("CAR header", "length"))?)
            }
            _ => Err(malformed("CAR header", "expected a text string")),
        }
    }
}

/// Decode a CAR header (without its length prefix) into its roots.
///
/// # Errors
///
/// [`super::IpfsError::Malformed`] unless the header is exactly the
/// canonical dag-cbor `{"roots": [...], "version": 1}`;
/// [`super::IpfsError::LimitExceeded`] above [`MAX_CAR_ROOTS`].
pub fn decode_car_header(bytes: &[u8]) -> Result<Vec<Cid>, NetError> {
    let mut cbor = Cbor { bytes, pos: 0 };
    if cbor.head()? != (5, 2) {
        return Err(malformed("CAR header", "not a map of two entries"));
    }
    if cbor.text()? != b"roots" {
        return Err(malformed("CAR header", "first key is not \"roots\""));
    }
    let count = match cbor.head()? {
        (4, count) => usize::try_from(count).map_err(|_| malformed("CAR header", "count"))?,
        _ => return Err(malformed("CAR header", "roots is not an array")),
    };
    if count > MAX_CAR_ROOTS {
        return Err(limit("CAR roots", MAX_CAR_ROOTS as u64));
    }
    let mut roots = Vec::with_capacity(count);
    for _ in 0..count {
        if cbor.head()? != (6, 42) {
            return Err(malformed("CAR header", "root is not a CID (tag 42)"));
        }
        let raw = match cbor.head()? {
            (2, len) => {
                cbor.take(usize::try_from(len).map_err(|_| malformed("CAR header", "length"))?)?
            }
            _ => return Err(malformed("CAR header", "root is not a byte string")),
        };
        let Some((&0, cid)) = raw.split_first() else {
            return Err(malformed(
                "CAR header",
                "CID without the multibase identity prefix",
            ));
        };
        roots.push(Cid::from_bytes_allowing_identity(cid).map_err(|e| cid_error("CAR root", e))?);
    }
    if cbor.text()? != b"version" {
        return Err(malformed("CAR header", "second key is not \"version\""));
    }
    if cbor.head()? != (0, 1) {
        return Err(malformed("CAR header", "version is not 1"));
    }
    if cbor.pos != bytes.len() {
        return Err(malformed("CAR header", "trailing bytes"));
    }
    Ok(roots)
}

fn put_cbor_head(out: &mut Vec<u8>, major: u8, value: u64) {
    let m = major << 5;
    if value < 24 {
        out.push(m | value as u8);
    } else if value <= 0xff {
        out.extend_from_slice(&[m | 24, value as u8]);
    } else if value <= 0xffff {
        out.push(m | 25);
        out.extend_from_slice(&(value as u16).to_be_bytes());
    } else if value <= 0xffff_ffff {
        out.push(m | 26);
        out.extend_from_slice(&(value as u32).to_be_bytes());
    } else {
        out.push(m | 27);
        out.extend_from_slice(&value.to_be_bytes());
    }
}

/// Encode a CAR header with its length prefix.
pub fn encode_car_header(roots: &[Cid]) -> Vec<u8> {
    let mut header = Vec::new();
    put_cbor_head(&mut header, 5, 2);
    put_cbor_head(&mut header, 3, 5);
    header.extend_from_slice(b"roots");
    put_cbor_head(&mut header, 4, roots.len() as u64);
    for root in roots {
        let bytes = root.to_bytes();
        put_cbor_head(&mut header, 6, 42);
        put_cbor_head(&mut header, 2, bytes.len() as u64 + 1);
        header.push(0);
        header.extend_from_slice(&bytes);
    }
    put_cbor_head(&mut header, 3, 7);
    header.extend_from_slice(b"version");
    put_cbor_head(&mut header, 0, 1);
    let mut out = Vec::new();
    put_varint(&mut out, header.len() as u64);
    out.extend_from_slice(&header);
    out
}

/// Encode one CAR section.
pub fn encode_car_section(cid: &Cid, block: &[u8]) -> Vec<u8> {
    let cid_bytes = cid.to_bytes();
    let mut out = Vec::new();
    put_varint(&mut out, (cid_bytes.len() + block.len()) as u64);
    out.extend_from_slice(&cid_bytes);
    out.extend_from_slice(block);
    out
}

/// Split a section body (after its length prefix) into CID and block.
///
/// # Errors
///
/// [`super::IpfsError::Malformed`] for a CID that does not parse;
/// [`super::IpfsError::Unverifiable`] for one whose hash this crate does
/// not provide.
pub(crate) fn split_section(section: &[u8]) -> Result<(Cid, &[u8]), NetError> {
    let len = cid_len_prefix(section)?;
    let (cid, block) = section.split_at(len);
    let cid = Cid::from_bytes_allowing_identity(cid).map_err(|e| cid_error("CAR block CID", e))?;
    Ok((cid, block))
}

/// A whole CAR, parsed by [`parse_car`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CarFile {
    /// The roots named in the header.
    pub roots: Vec<Cid>,
    /// The blocks in archive order, each verified against its CID.
    pub blocks: Vec<(Cid, Vec<u8>)>,
}

/// Parse and verify a whole CARv1: the header, then every section, each
/// block checked against its CID.
///
/// # Errors
///
/// [`super::IpfsError::Malformed`] for a bad header or section,
/// [`super::IpfsError::CidMismatch`] for a block that does not match its
/// CID, [`super::IpfsError::Unverifiable`] for an unsupported hash, and
/// [`super::IpfsError::LimitExceeded`] for a section larger than
/// `max_block_size` (plus its CID) or more than `max_blocks` blocks.
pub fn parse_car(
    bytes: &[u8],
    max_block_size: u64,
    max_blocks: usize,
) -> Result<CarFile, NetError> {
    let mut rest = bytes;
    let (len, used) =
        read_prefix_varint(rest)?.ok_or_else(|| malformed("CAR", "truncated header length"))?;
    rest = &rest[used..];
    let len = usize::try_from(len)
        .ok()
        .filter(|l| *l <= MAX_CAR_HEADER)
        .ok_or_else(|| limit("CAR header bytes", MAX_CAR_HEADER as u64))?;
    if rest.len() < len {
        return Err(malformed("CAR", "truncated header"));
    }
    let roots = decode_car_header(&rest[..len])?;
    rest = &rest[len..];
    let max_section = max_block_size.saturating_add(128);
    let mut blocks = Vec::new();
    while !rest.is_empty() {
        if blocks.len() >= max_blocks {
            return Err(limit("CAR blocks", max_blocks as u64));
        }
        let (len, used) = read_prefix_varint(rest)?
            .ok_or_else(|| malformed("CAR", "truncated section length"))?;
        rest = &rest[used..];
        if len > max_section {
            return Err(limit("CAR section bytes", max_section));
        }
        let len = usize::try_from(len).map_err(|_| limit("CAR section bytes", max_section))?;
        if rest.len() < len || len == 0 {
            return Err(malformed("CAR", "truncated or empty section"));
        }
        let (cid, block) = split_section(&rest[..len])?;
        super::reader::verify_block(&cid, block)?;
        blocks.push((cid, block.to_vec()));
        rest = &rest[len..];
    }
    Ok(CarFile { roots, blocks })
}

/// Read a varint from the front of `bytes`: (value, bytes used).
pub(crate) fn read_prefix_varint(bytes: &[u8]) -> Result<Option<(u64, usize)>, NetError> {
    // Up to 10 bytes; `None` when more input is needed.
    let end = bytes.iter().position(|b| b & 0x80 == 0);
    match end {
        Some(end) => {
            let mut reader = PbReader::new(&bytes[..=end], "CAR section length");
            Ok(Some((reader.varint()?, end + 1)))
        }
        None if bytes.len() >= 10 => Err(malformed("CAR section length", "varint too long")),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_crypto::HashAlgorithm;
    use legalis_crypto::multiformats::Multicodec;

    #[test]
    fn header_round_trip_and_strictness() -> Result<(), NetError> {
        let cid = Cid::compute_v1(Multicodec::Raw, HashAlgorithm::Sha256, b"x")
            .map_err(|e| cid_error("t", e))?;
        let encoded = encode_car_header(std::slice::from_ref(&cid));
        let (len, used) = read_prefix_varint(&encoded)?.unwrap_or((0, 0));
        assert_eq!(len as usize, encoded.len() - used);
        assert_eq!(decode_car_header(&encoded[used..])?, vec![cid]);
        let mut wrong_version = encoded[used..].to_vec();
        if let Some(last) = wrong_version.last_mut() {
            *last = 2;
        }
        assert!(decode_car_header(&wrong_version).is_err());
        let mut trailing = encoded[used..].to_vec();
        trailing.push(0);
        assert!(decode_car_header(&trailing).is_err());
        Ok(())
    }
}
