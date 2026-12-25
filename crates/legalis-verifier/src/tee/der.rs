//! A bounded DER reader for the vendor extensions of PCK and VCEK
//! certificates (single-byte tags, definite minimal lengths up to 65535).
//! It reads slices and never recurses, so no input panics or allocates.

use crate::error::VerifierError;

pub(super) const INTEGER: u8 = 0x02;
pub(super) const OCTET_STRING: u8 = 0x04;
pub(super) const OID: u8 = 0x06;
pub(super) const IA5_STRING: u8 = 0x16;
pub(super) const SEQUENCE: u8 = 0x30;

pub(super) struct Der<'a> {
    what: &'static str,
    rest: &'a [u8],
}

impl<'a> Der<'a> {
    pub(super) fn new(what: &'static str, bytes: &'a [u8]) -> Self {
        Self { what, rest: bytes }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.rest.is_empty()
    }

    fn malformed(&self, why: &str) -> VerifierError {
        VerifierError::invalid_input(format!("{}: {why}", self.what))
    }

    fn split(&mut self, len: usize) -> Result<&'a [u8], VerifierError> {
        if len > self.rest.len() {
            return Err(self.malformed("truncated DER"));
        }
        let (head, rest) = self.rest.split_at(len);
        self.rest = rest;
        Ok(head)
    }

    /// The content of the next element, which must have `tag`.
    pub(super) fn expect(&mut self, tag: u8) -> Result<&'a [u8], VerifierError> {
        let head = self.split(2)?;
        if head[0] != tag {
            return Err(self.malformed(&format!("DER tag {:#04x}, expected {tag:#04x}", head[0])));
        }
        let len = match head[1] {
            short @ 0..=0x7f => usize::from(short),
            0x81 => match self.split(1)?[0] {
                n @ 0x80.. => usize::from(n),
                _ => return Err(self.malformed("DER length is not minimal")),
            },
            0x82 => {
                let b = self.split(2)?;
                match u16::from_be_bytes([b[0], b[1]]) {
                    n @ 0x100.. => usize::from(n),
                    _ => return Err(self.malformed("DER length is not minimal")),
                }
            }
            _ => return Err(self.malformed("unsupported DER length")),
        };
        self.split(len)
    }

    pub(super) fn sequence(&mut self) -> Result<Der<'a>, VerifierError> {
        Ok(Der::new(self.what, self.expect(SEQUENCE)?))
    }

    /// A non-negative INTEGER of at most 16 bits.
    pub(super) fn u16(&mut self) -> Result<u16, VerifierError> {
        match *self.expect(INTEGER)? {
            [a @ 0..=0x7f] => Ok(u16::from(a)),
            [0, b @ 0x80..=0xff] => Ok(u16::from(b)),
            [a @ 1..=0x7f, b] => Ok(u16::from_be_bytes([a, b])),
            [0, a @ 0x80..=0xff, b] => Ok(u16::from_be_bytes([a, b])),
            _ => Err(self.malformed("INTEGER is not minimal or out of range")),
        }
    }

    pub(super) fn u8(&mut self) -> Result<u8, VerifierError> {
        u8::try_from(self.u16()?).map_err(|_| self.malformed("INTEGER is above 255"))
    }

    pub(super) fn finish(&self) -> Result<(), VerifierError> {
        if self.rest.is_empty() {
            Ok(())
        } else {
            Err(self.malformed("trailing bytes"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_are_minimal_and_not_negative() {
        let read = |bytes: &[u8]| Der::new("t", bytes).u16().ok();
        assert_eq!(read(&[2, 1, 0]), Some(0));
        assert_eq!(read(&[2, 1, 0x7f]), Some(127));
        assert_eq!(read(&[2, 2, 0, 0x80]), Some(128));
        assert_eq!(read(&[2, 2, 0, 0xff]), Some(255));
        assert_eq!(read(&[2, 2, 1, 0]), Some(256));
        assert_eq!(read(&[2, 3, 0, 0xff, 0xff]), Some(65_535));
        for bad in [
            &[2u8, 0][..],
            &[2, 1, 0x80],
            &[2, 2, 0, 5],
            &[2, 3, 1, 0, 0],
            &[2, 2, 1],
            &[2, 0x81, 1, 5],
            &[4, 1, 5],
            &[2],
            &[],
        ] {
            assert_eq!(read(bad), None, "{bad:?}");
        }
    }
}
