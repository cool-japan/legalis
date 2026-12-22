//! Digest algorithms of CMS and X.509: SHA-256 / 384 / 512 and SHAKE256
//! (512-bit output, RFC 8702 section 3; RFC 9882 allows it for every
//! ML-DSA parameter set) from `oxicrypto-hash`, SHA-1 (`sha1`) for ESS signing-certificate v1 hashes and
//! the opt-in legacy policy.

use oxicrypto_core::Hash as _;
use sha1::Digest as _;

use crate::asn1::{Asn1Error, Reader, Writer};
use crate::error::NetError;
use crate::tsa::HashAlgorithm;

use super::oids;

/// Every digest this crate computes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum DigestAlgorithm {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
    Shake256,
}

impl From<HashAlgorithm> for DigestAlgorithm {
    fn from(value: HashAlgorithm) -> Self {
        match value {
            HashAlgorithm::Sha256 => Self::Sha256,
            HashAlgorithm::Sha384 => Self::Sha384,
            HashAlgorithm::Sha512 => Self::Sha512,
        }
    }
}

fn crypto(what: &str, err: oxicrypto_core::CryptoError) -> NetError {
    NetError::Crypto {
        reason: format!("{what}: {err}"),
    }
}

impl DigestAlgorithm {
    pub(crate) fn from_oid(oid: &[u8]) -> Option<Self> {
        match oid {
            o if o == oids::SHA1 => Some(Self::Sha1),
            o if o == oids::SHA256 => Some(Self::Sha256),
            o if o == oids::SHA384 => Some(Self::Sha384),
            o if o == oids::SHA512 => Some(Self::Sha512),
            o if o == oids::SHAKE256 => Some(Self::Shake256),
            _ => None,
        }
    }

    pub(crate) fn oid(self) -> &'static [u8] {
        match self {
            Self::Sha1 => oids::SHA1,
            Self::Sha256 => oids::SHA256,
            Self::Sha384 => oids::SHA384,
            Self::Sha512 => oids::SHA512,
            Self::Shake256 => oids::SHAKE256,
        }
    }

    pub(crate) fn output_len(self) -> usize {
        match self {
            Self::Sha1 => 20,
            Self::Sha256 => 32,
            Self::Sha384 => 48,
            Self::Sha512 | Self::Shake256 => 64,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Sha1 => "SHA-1",
            Self::Sha256 => "SHA-256",
            Self::Sha384 => "SHA-384",
            Self::Sha512 => "SHA-512",
            Self::Shake256 => "SHAKE256",
        }
    }

    pub(crate) fn digest(self, data: &[u8]) -> Result<Vec<u8>, NetError> {
        match self {
            Self::Sha1 => Ok(sha1::Sha1::digest(data).to_vec()),
            Self::Sha256 => {
                let mut out = vec![0_u8; 32];
                oxicrypto_hash::Sha256
                    .hash(data, &mut out)
                    .map_err(|e| crypto("SHA-256", e))?;
                Ok(out)
            }
            Self::Sha384 => {
                let mut out = vec![0_u8; 48];
                oxicrypto_hash::Sha384
                    .hash(data, &mut out)
                    .map_err(|e| crypto("SHA-384", e))?;
                Ok(out)
            }
            Self::Sha512 => {
                let mut out = vec![0_u8; 64];
                oxicrypto_hash::Sha512
                    .hash(data, &mut out)
                    .map_err(|e| crypto("SHA-512", e))?;
                Ok(out)
            }
            Self::Shake256 => {
                let mut out = vec![0_u8; 64];
                oxicrypto_hash::shake256(data, &mut out);
                Ok(out)
            }
        }
    }

    pub(crate) fn hash_algorithm(self) -> Option<HashAlgorithm> {
        match self {
            Self::Sha1 | Self::Shake256 => None,
            Self::Sha256 => Some(HashAlgorithm::Sha256),
            Self::Sha384 => Some(HashAlgorithm::Sha384),
            Self::Sha512 => Some(HashAlgorithm::Sha512),
        }
    }
}

/// Write an `AlgorithmIdentifier` for a digest (parameters NULL, as most
/// implementations send them).
pub(crate) fn write_digest_algorithm(w: &mut Writer, oid: &[u8]) {
    w.sequence(|w| {
        w.oid(oid);
        w.null();
    });
}

/// Write an `AlgorithmIdentifier` for a digest with absent parameters
/// (RFC 5754 section 2: the preferred encoding; RFC 9882 requires it for
/// ML-DSA signers).
pub(crate) fn write_digest_algorithm_absent(w: &mut Writer, oid: &[u8]) {
    w.sequence(|w| w.oid(oid));
}

/// Read a digest `AlgorithmIdentifier`; absent and NULL parameters are
/// equivalent (RFC 5754 section 2).
pub(crate) fn read_digest_algorithm<'a>(r: &mut Reader<'a>) -> Result<&'a [u8], Asn1Error> {
    let mut alg = r.sequence("AlgorithmIdentifier")?;
    let oid = alg.oid("digest algorithm")?;
    if !alg.is_empty() {
        alg.null("digest algorithm parameters")?;
    }
    alg.finish("AlgorithmIdentifier")?;
    Ok(oid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_answers() -> Result<(), NetError> {
        // FIPS 180-4 "abc" vectors.
        assert_eq!(
            hex::encode(DigestAlgorithm::Sha1.digest(b"abc")?),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex::encode(DigestAlgorithm::Sha256.digest(b"abc")?),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // FIPS 202 SHAKE256 of the empty string, first 512 bits.
        assert_eq!(
            hex::encode(DigestAlgorithm::Shake256.digest(b"")?),
            "46b9dd2b0ba88d13233b3feb743eeb243fcd52ea62b81b82b50c27646ed5762f\
             d75dc4ddd8c0f200cb05019d67b592f6fc821c49479ab48640292eacb3b7c4be"
        );
        for d in [
            DigestAlgorithm::Sha1,
            DigestAlgorithm::Sha256,
            DigestAlgorithm::Sha384,
            DigestAlgorithm::Sha512,
            DigestAlgorithm::Shake256,
        ] {
            assert_eq!(d.digest(b"")?.len(), d.output_len());
            assert_eq!(DigestAlgorithm::from_oid(d.oid()), Some(d));
        }
        Ok(())
    }
}
