//! Crate-private helpers for the length-checked binary formats of the
//! asymmetric layer (public keys, secret keys, signatures, sealed boxes,
//! wrapped key files).
//!
//! Every format starts with four magic bytes and a version byte; [`Reader`]
//! parses such a format front to back and refuses truncation and trailing
//! bytes.

use crate::error::{CryptoError, Result};

/// A cursor over an encoded value. Every read is bounds-checked.
pub(crate) struct Reader<'a> {
    what: &'static str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    /// Starts reading `bytes`, naming the format `what` in errors.
    pub(crate) fn new(what: &'static str, bytes: &'a [u8]) -> Self {
        Self {
            what,
            bytes,
            pos: 0,
        }
    }

    /// Reads exactly `n` bytes.
    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|&end| end <= self.bytes.len())
            .ok_or_else(|| CryptoError::malformed(self.what, "truncated"))?;
        let out = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(out)
    }

    /// Reads a fixed-size array.
    pub(crate) fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    /// Reads one byte.
    pub(crate) fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    /// Reads a big-endian `u16`.
    pub(crate) fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.array()?))
    }

    /// Reads a big-endian `u32`.
    pub(crate) fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.array()?))
    }

    /// Reads a big-endian `u64`.
    pub(crate) fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.array()?))
    }

    /// Reads a `u32`-length-prefixed byte string of at most `max` bytes.
    pub(crate) fn bytes_u32(&mut self, max: usize) -> Result<&'a [u8]> {
        let len = usize::try_from(self.u32()?)
            .map_err(|_| CryptoError::malformed(self.what, "length does not fit"))?;
        if len > max {
            return Err(CryptoError::malformed(
                self.what,
                format!("field of {len} bytes exceeds the limit of {max}"),
            ));
        }
        self.take(len)
    }

    /// Checks the magic bytes and the version byte. Returns the version.
    ///
    /// Bad magic is [`CryptoError::Malformed`]; a version other than
    /// `supported` is [`CryptoError::UnsupportedVersion`].
    pub(crate) fn header(&mut self, magic: &[u8; 4], supported: u8) -> Result<u8> {
        let found = self.take(4)?;
        if found != magic {
            return Err(CryptoError::malformed(self.what, "bad magic bytes"));
        }
        let version = self.u8()?;
        if version != supported {
            return Err(CryptoError::UnsupportedVersion {
                what: self.what,
                version: u32::from(version),
            });
        }
        Ok(version)
    }

    /// Everything not yet read.
    pub(crate) fn rest(&mut self) -> &'a [u8] {
        let out = &self.bytes[self.pos..];
        self.pos = self.bytes.len();
        out
    }

    /// Bytes consumed so far.
    pub(crate) fn position(&self) -> usize {
        self.pos
    }

    /// Fails unless every byte was consumed.
    pub(crate) fn finish(self) -> Result<()> {
        if self.pos == self.bytes.len() {
            Ok(())
        } else {
            Err(CryptoError::malformed(
                self.what,
                format!("{} trailing bytes", self.bytes.len() - self.pos),
            ))
        }
    }
}

/// Appends a `u32` big-endian length prefix and the bytes.
pub(crate) fn put_bytes_u32(out: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
    let len =
        u32::try_from(bytes.len()).map_err(|_| CryptoError::limit("field longer than 4 GiB"))?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

/// Implements `Display` (unpadded base64url of `to_bytes()`), `FromStr`
/// (`from_base64url`) and serde as that text for a type with
/// `to_bytes(&self) -> Vec<u8>` and `from_bytes(&[u8]) -> Result<Self>`.
macro_rules! base64url_text_impls {
    ($ty:ty, $expecting:literal) => {
        impl $ty {
            /// The unpadded base64url text of [`Self::to_bytes`].
            #[must_use]
            pub fn to_base64url(&self) -> String {
                $crate::encoding::base64url_encode(&self.to_bytes())
            }

            /// Parses the text form written by [`Self::to_base64url`].
            ///
            /// # Errors
            ///
            /// As for [`Self::from_bytes`], plus [`crate::CryptoError::Malformed`]
            /// for text that is not canonical unpadded base64url.
            pub fn from_base64url(text: &str) -> $crate::error::Result<Self> {
                Self::from_bytes(&$crate::encoding::base64url_decode(text)?)
            }
        }

        impl std::fmt::Display for $ty {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.to_base64url())
            }
        }

        impl std::str::FromStr for $ty {
            type Err = $crate::error::CryptoError;

            fn from_str(s: &str) -> $crate::error::Result<Self> {
                Self::from_base64url(s)
            }
        }

        impl serde::Serialize for $ty {
            fn serialize<S: serde::Serializer>(
                &self,
                serializer: S,
            ) -> std::result::Result<S::Ok, S::Error> {
                serializer.serialize_str(&self.to_base64url())
            }
        }

        impl<'de> serde::Deserialize<'de> for $ty {
            fn deserialize<D: serde::Deserializer<'de>>(
                deserializer: D,
            ) -> std::result::Result<Self, D::Error> {
                struct V;
                impl serde::de::Visitor<'_> for V {
                    type Value = $ty;
                    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        f.write_str($expecting)
                    }
                    fn visit_str<E: serde::de::Error>(
                        self,
                        v: &str,
                    ) -> std::result::Result<$ty, E> {
                        <$ty>::from_base64url(v).map_err(E::custom)
                    }
                }
                deserializer.deserialize_str(V)
            }
        }
    };
}

pub(crate) use base64url_text_impls;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_checks_bounds_magic_version_and_trailing_bytes() {
        let mut buf = b"ABCD".to_vec();
        buf.push(1);
        buf.extend_from_slice(&3u32.to_be_bytes());
        buf.extend_from_slice(b"xyz");
        let mut r = Reader::new("test", &buf);
        assert_eq!(r.header(b"ABCD", 1).unwrap(), 1);
        assert_eq!(r.bytes_u32(3).unwrap(), b"xyz");
        r.finish().unwrap();

        let mut r = Reader::new("test", &buf);
        assert!(r.header(b"ABCE", 1).unwrap_err().is_malformed());
        let mut r = Reader::new("test", &buf);
        assert!(r.header(b"ABCD", 2).unwrap_err().is_unsupported());
        let mut r = Reader::new("test", &buf);
        r.header(b"ABCD", 1).unwrap();
        assert!(r.bytes_u32(2).unwrap_err().is_malformed());
        let mut r = Reader::new("test", &buf[..buf.len() - 1]);
        r.header(b"ABCD", 1).unwrap();
        assert!(r.bytes_u32(3).unwrap_err().is_malformed());
        let mut r = Reader::new("test", &buf);
        r.header(b"ABCD", 1).unwrap();
        assert!(r.finish().unwrap_err().is_malformed());
    }
}
