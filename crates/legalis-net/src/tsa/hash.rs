//! Hash algorithms of message imprints and CMS digests.

use std::fmt;

use crate::asn1::{Reader, Tag, Writer};
use crate::error::NetError;

use super::error::TsaError;

/// A hash algorithm for message imprints.
///
/// ```
/// use legalis_net::tsa::HashAlgorithm;
///
/// let digest = HashAlgorithm::Sha256.digest(b"abc")?;
/// assert_eq!(digest.len(), HashAlgorithm::Sha256.output_len());
/// assert_eq!(HashAlgorithm::Sha512.oid(), "2.16.840.1.101.3.4.2.3");
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum HashAlgorithm {
    /// SHA-256 (default).
    #[default]
    Sha256,
    /// SHA-384.
    Sha384,
    /// SHA-512.
    Sha512,
}

impl HashAlgorithm {
    /// Output length in bytes.
    pub fn output_len(self) -> usize {
        match self {
            Self::Sha256 => 32,
            Self::Sha384 => 48,
            Self::Sha512 => 64,
        }
    }

    /// The dotted OID.
    pub fn oid(self) -> &'static str {
        match self {
            Self::Sha256 => "2.16.840.1.101.3.4.2.1",
            Self::Sha384 => "2.16.840.1.101.3.4.2.2",
            Self::Sha512 => "2.16.840.1.101.3.4.2.3",
        }
    }

    /// Hash `data`.
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if the hash implementation fails.
    pub fn digest(self, data: &[u8]) -> Result<Vec<u8>, NetError> {
        DigestAlgorithm::from(self).digest(data)
    }

    pub(crate) fn oid_bytes(self) -> &'static [u8] {
        DigestAlgorithm::from(self).oid()
    }
}

impl fmt::Display for HashAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Sha256 => "SHA-256",
            Self::Sha384 => "SHA-384",
            Self::Sha512 => "SHA-512",
        })
    }
}

pub(crate) use crate::x509::digest::{
    DigestAlgorithm, read_digest_algorithm, write_digest_algorithm,
};

/// The hash of some data together with the algorithm (RFC 3161
/// `MessageImprint`).
///
/// ```
/// use legalis_net::tsa::{HashAlgorithm, MessageImprint};
///
/// let imprint = MessageImprint::of(HashAlgorithm::Sha256, b"audit record 42")?;
/// let same = MessageImprint::from_digest(HashAlgorithm::Sha256, imprint.digest())?;
/// assert_eq!(imprint, same);
/// assert!(MessageImprint::from_digest(HashAlgorithm::Sha256, &[0; 31]).is_err());
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageImprint {
    algorithm: HashAlgorithm,
    digest: Vec<u8>,
}

impl MessageImprint {
    /// The imprint of `data`.
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if hashing fails.
    pub fn of(algorithm: HashAlgorithm, data: &[u8]) -> Result<Self, NetError> {
        Ok(Self {
            algorithm,
            digest: algorithm.digest(data)?,
        })
    }

    /// An imprint from a digest computed elsewhere.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] if the length does not match the
    /// algorithm.
    pub fn from_digest(algorithm: HashAlgorithm, digest: &[u8]) -> Result<Self, NetError> {
        if digest.len() != algorithm.output_len() {
            return Err(NetError::invalid_request(format!(
                "a {algorithm} digest has {} bytes, not {}",
                algorithm.output_len(),
                digest.len()
            )));
        }
        Ok(Self {
            algorithm,
            digest: digest.to_vec(),
        })
    }

    /// The hash algorithm.
    pub fn algorithm(&self) -> HashAlgorithm {
        self.algorithm
    }

    /// The digest.
    pub fn digest(&self) -> &[u8] {
        &self.digest
    }

    pub(crate) fn encode(&self, w: &mut Writer) {
        w.sequence(|w| {
            write_digest_algorithm(w, self.algorithm.oid_bytes());
            w.octets(Tag::OCTET_STRING, &self.digest);
        });
    }

    pub(crate) fn decode(r: &mut Reader<'_>) -> Result<Self, TsaError> {
        let mut seq = r.sequence("MessageImprint")?;
        let oid = read_digest_algorithm(&mut seq)?;
        let algorithm = DigestAlgorithm::from_oid(oid)
            .and_then(DigestAlgorithm::hash_algorithm)
            .ok_or_else(|| TsaError::UnsupportedAlgorithm {
                what: "message imprint hash",
                oid: crate::asn1::Oid::from_content(oid).to_string(),
            })?;
        let digest = seq.octets(Tag::OCTET_STRING, "hashedMessage")?;
        seq.finish("MessageImprint")?;
        if digest.len() != algorithm.output_len() {
            return Err(TsaError::malformed("message imprint has the wrong length"));
        }
        Ok(Self {
            algorithm,
            digest: digest.to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_answers() -> Result<(), NetError> {
        assert_eq!(
            hex::encode(DigestAlgorithm::Sha1.digest(b"abc")?),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex::encode(HashAlgorithm::Sha384.digest(b"abc")?),
            "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"
        );
        assert_eq!(HashAlgorithm::Sha512.digest(b"")?.len(), 64);
        Ok(())
    }
}
