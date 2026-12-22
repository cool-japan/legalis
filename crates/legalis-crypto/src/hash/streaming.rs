//! Incremental hashing over any [`HashAlgorithm`].

use oxicrypto_hash::{
    Blake3Streaming, Sha3_256Streaming, Sha256Streaming, Sha512Streaming, StreamingHash,
};

use super::{HashAlgorithm, PrefixedDigest};
use crate::error::{CryptoError, Result};

#[derive(Clone)]
enum Inner {
    Sha256(Sha256Streaming),
    Sha512(Sha512Streaming),
    Sha3_256(Sha3_256Streaming),
    Keccak256(sha3::Keccak256),
    Blake3(Box<Blake3Streaming>),
}

/// A streaming hasher: feed data in pieces, then [`Hasher::finalize`].
///
/// Feeding the same bytes in any split produces the same digest as the
/// one-shot functions. `Hasher` also implements [`std::io::Write`], so it can
/// be the target of [`std::io::copy`].
///
/// # Example
///
/// ```
/// use legalis_crypto::hash::{sha256, Hasher};
/// use legalis_crypto::HashAlgorithm;
///
/// let mut h = Hasher::new(HashAlgorithm::Sha256);
/// h.update(b"ab");
/// h.update(b"c");
/// let d = h.finalize()?;
/// assert_eq!(d.as_bytes(), sha256(b"abc").as_bytes());
/// assert_eq!(d.to_string(), format!("sha256:{}", sha256(b"abc")));
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone)]
pub struct Hasher {
    algorithm: HashAlgorithm,
    inner: Inner,
}

impl Hasher {
    /// A fresh hasher for `algorithm`.
    #[must_use]
    pub fn new(algorithm: HashAlgorithm) -> Self {
        let inner = match algorithm {
            HashAlgorithm::Sha256 => Inner::Sha256(Sha256Streaming::new()),
            HashAlgorithm::Sha512 => Inner::Sha512(Sha512Streaming::new()),
            HashAlgorithm::Sha3_256 => Inner::Sha3_256(Sha3_256Streaming::new()),
            HashAlgorithm::Keccak256 => Inner::Keccak256(<sha3::Keccak256 as sha3::Digest>::new()),
            HashAlgorithm::Blake3 => Inner::Blake3(Box::new(Blake3Streaming::new())),
        };
        Self { algorithm, inner }
    }

    /// The algorithm this hasher computes.
    #[must_use]
    pub fn algorithm(&self) -> HashAlgorithm {
        self.algorithm
    }

    /// Absorbs `data`.
    pub fn update(&mut self, data: &[u8]) {
        match &mut self.inner {
            Inner::Sha256(h) => h.update(data),
            Inner::Sha512(h) => h.update(data),
            Inner::Sha3_256(h) => h.update(data),
            Inner::Keccak256(h) => sha3::Digest::update(h, data),
            Inner::Blake3(h) => h.update(data),
        }
    }

    /// Absorbs everything `reader` yields until end of input and returns
    /// the number of bytes read. Memory use is one 64 KiB buffer whatever
    /// the input size, so a disk image is never loaded whole.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Io`] when the reader fails (an interrupted read is
    /// retried).
    pub fn update_reader(&mut self, reader: &mut dyn std::io::Read) -> Result<u64> {
        super::legacy::pump(reader, &mut |chunk| self.update(chunk))
    }

    /// Finishes and returns the algorithm-tagged digest.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Internal`] only if a backend reports an output length
    /// different from the algorithm's (a bug, not an input condition).
    pub fn finalize(self) -> Result<PrefixedDigest> {
        let mut out = vec![0u8; self.algorithm.output_len()];
        let backend = |e| CryptoError::from_backend("streaming hash", e);
        match self.inner {
            Inner::Sha256(h) => h.finalize(&mut out).map_err(backend)?,
            Inner::Sha512(h) => h.finalize(&mut out).map_err(backend)?,
            Inner::Sha3_256(h) => h.finalize(&mut out).map_err(backend)?,
            Inner::Keccak256(h) => {
                let d = sha3::Digest::finalize(h);
                if d.len() != out.len() {
                    return Err(CryptoError::Internal {
                        context: "keccak256 output length",
                    });
                }
                out.copy_from_slice(&d);
            }
            Inner::Blake3(h) => h.finalize(&mut out).map_err(backend)?,
        }
        PrefixedDigest::new(self.algorithm, out)
    }
}

impl std::fmt::Debug for Hasher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hasher")
            .field("algorithm", &self.algorithm)
            .finish_non_exhaustive()
    }
}

impl std::io::Write for Hasher {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Digest of everything `reader` yields, for any [`HashAlgorithm`], read in
/// 64 KiB pieces (the input is never held in memory).
///
/// # Example
///
/// ```
/// use legalis_crypto::hash::{self, digest_reader};
/// use legalis_crypto::HashAlgorithm;
///
/// let mut image = std::io::Cursor::new(vec![7u8; 100_000]);
/// let d = digest_reader(HashAlgorithm::Sha256, &mut image)?;
/// assert_eq!(d.as_bytes(), hash::sha256(&[7u8; 100_000]).as_bytes());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
///
/// # Errors
///
/// [`CryptoError::Io`] when the reader fails.
pub fn digest_reader(
    algorithm: HashAlgorithm,
    reader: &mut dyn std::io::Read,
) -> Result<PrefixedDigest> {
    let mut h = Hasher::new(algorithm);
    h.update_reader(reader)?;
    h.finalize()
}
