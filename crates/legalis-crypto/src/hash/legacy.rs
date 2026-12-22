//! Legacy digests: SHA-1, MD5 and RIPEMD-160, for interoperability only.
//!
//! These functions exist because some formats and records fix them:
//!
//! * checking a **recorded** digest of a forensic disk image, which tools
//!   such as `ewfacquire` or FTK Imager store as MD5 and SHA-1 next to a
//!   SHA-256;
//! * **git object ids** (SHA-1 repositories);
//! * the Bitcoin public-key hash **HASH160** = RIPEMD-160(SHA-256(x))
//!   ([`legacy_hash160`]).
//!
//! # Security model
//!
//! * **MD5 and SHA-1 are broken for collision resistance.** Chosen-prefix
//!   collisions are practical for both (MD5 in seconds, SHA-1 since the
//!   2020 "SHA-1 is a Shambles" attack). Two different files with the same
//!   MD5 or SHA-1 digest can be manufactured, so a matching legacy digest
//!   does **not** prove that a file is the one the digest was recorded
//!   for, when whoever produced the file could also have chosen the
//!   original. Never use them to sign, to commit, to content-address new
//!   data, to derive keys or to deduplicate untrusted input.
//! * What a match still shows: second-preimage resistance is not broken for
//!   either, so a file that matches a digest recorded *before* an attacker
//!   could influence the original is, as far as is publicly known, that
//!   file. Forensic workflows should verify the SHA-256 recorded alongside
//!   and treat the legacy digest as a cross-check.
//! * The SHA-1 here is plain FIPS 180-4 SHA-1 **without collision
//!   detection** (git itself uses SHA-1DC, which refuses known collision
//!   patterns): it computes the same ids as git for every ordinary object,
//!   but does not flag a colliding one.
//! * RIPEMD-160 has no known practical attack but only a 160-bit output
//!   (80-bit collision security). It is offered for HASH160 only.
//! * None of these types is accepted where the rest of the crate expects a
//!   secure digest: [`LegacyHashAlgorithm`] and [`LegacyDigest`] are
//!   separate types, `"sha1"` / `"md5"` / `"ripemd160"` do not parse as a
//!   [`super::HashAlgorithm`] or a [`super::PrefixedDigest`], and no
//!   transcript, Merkle tree, chain, signature or commitment takes them.
//!
//! # Example
//!
//! ```
//! use legalis_crypto::hash::legacy::{LegacyDigest, legacy_sha1};
//!
//! // A git blob id: SHA-1 over "blob <len>\0<content>".
//! assert_eq!(legacy_sha1(b"blob 6\0hello\n").to_hex(),
//!     "ce013625030ba8dba906f756967f9e9ca394464a");
//!
//! // Verifying a digest recorded by an imaging tool.
//! let recorded: LegacyDigest = "md5:900150983cd24fb0d6963f7d28e17f72".parse()?;
//! recorded.verify(b"abc")?;
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

use std::fmt;
use std::io::Read;
use std::str::FromStr;

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};
use subtle::ConstantTimeEq;

use super::{Digest, HashAlgorithm, Hasher, PrefixedDigest, sha256};
use crate::encoding;
use crate::error::{CryptoError, Result};

/// Size of the buffer used by the reader-based functions.
pub(crate) const READ_BUFFER_LEN: usize = 64 * 1024;

/// The legacy digest algorithms. Their text names are `sha1`, `md5` and
/// `ripemd160`.
///
/// # Example
///
/// ```
/// use legalis_crypto::hash::legacy::LegacyHashAlgorithm;
///
/// let alg: LegacyHashAlgorithm = "ripemd160".parse()?;
/// assert_eq!(alg.output_len(), 20);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[non_exhaustive]
pub enum LegacyHashAlgorithm {
    /// SHA-1 (FIPS 180-4), without collision detection. Broken for
    /// collision resistance.
    #[serde(rename = "sha1")]
    Sha1,
    /// MD5 (RFC 1321). Broken for collision resistance.
    #[serde(rename = "md5")]
    Md5,
    /// RIPEMD-160 (Dobbertin, Bosselaers, Preneel, 1996).
    #[serde(rename = "ripemd160")]
    Ripemd160,
}

impl LegacyHashAlgorithm {
    /// Every legacy algorithm, in a stable order.
    pub const ALL: &'static [LegacyHashAlgorithm] = &[
        LegacyHashAlgorithm::Sha1,
        LegacyHashAlgorithm::Md5,
        LegacyHashAlgorithm::Ripemd160,
    ];

    /// The stable lowercase name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            LegacyHashAlgorithm::Sha1 => "sha1",
            LegacyHashAlgorithm::Md5 => "md5",
            LegacyHashAlgorithm::Ripemd160 => "ripemd160",
        }
    }

    /// Output length in bytes.
    #[must_use]
    pub const fn output_len(self) -> usize {
        match self {
            LegacyHashAlgorithm::Sha1 | LegacyHashAlgorithm::Ripemd160 => 20,
            LegacyHashAlgorithm::Md5 => 16,
        }
    }
}

impl fmt::Display for LegacyHashAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for LegacyHashAlgorithm {
    type Err = CryptoError;

    fn from_str(s: &str) -> Result<Self> {
        LegacyHashAlgorithm::ALL
            .iter()
            .copied()
            .find(|a| a.name() == s)
            .ok_or_else(|| CryptoError::UnsupportedAlgorithm {
                algorithm: format!("legacy digest {s:?}").into(),
            })
    }
}

fn digest_array<const N: usize>(bytes: &[u8]) -> Digest<N> {
    let mut out = [0u8; N];
    out.copy_from_slice(&bytes[..N]);
    Digest::from_bytes(out)
}

/// SHA-1 of `data`. **Legacy**: see the module's security model.
#[must_use]
pub fn legacy_sha1(data: &[u8]) -> Digest<20> {
    digest_array(&<sha1::Sha1 as sha1::Digest>::digest(data))
}

/// MD5 of `data`. **Legacy**: see the module's security model.
#[must_use]
pub fn legacy_md5(data: &[u8]) -> Digest<16> {
    digest_array(&<md5::Md5 as md5::Digest>::digest(data))
}

/// RIPEMD-160 of `data`. **Legacy**: see the module's security model.
#[must_use]
pub fn legacy_ripemd160(data: &[u8]) -> Digest<20> {
    digest_array(&<ripemd::Ripemd160 as ripemd::Digest>::digest(data))
}

/// HASH160 = RIPEMD-160(SHA-256(`data`)), Bitcoin's public-key and script
/// hash. **Legacy**: offered because Bitcoin fixes it.
#[must_use]
pub fn legacy_hash160(data: &[u8]) -> Digest<20> {
    legacy_ripemd160(sha256(data).as_bytes())
}

#[derive(Clone)]
enum Inner {
    Sha1(sha1::Sha1),
    Md5(md5::Md5),
    Ripemd160(ripemd::Ripemd160),
}

/// A streaming legacy hasher. Implements [`std::io::Write`].
///
/// # Example
///
/// ```
/// use legalis_crypto::hash::legacy::{LegacyHashAlgorithm, LegacyHasher, legacy_md5};
///
/// let mut h = LegacyHasher::new(LegacyHashAlgorithm::Md5);
/// h.update(b"ab");
/// h.update(b"c");
/// assert_eq!(h.finalize().as_bytes(), legacy_md5(b"abc").as_bytes());
/// ```
#[derive(Clone)]
pub struct LegacyHasher {
    algorithm: LegacyHashAlgorithm,
    inner: Inner,
}

impl LegacyHasher {
    /// A fresh hasher.
    #[must_use]
    pub fn new(algorithm: LegacyHashAlgorithm) -> Self {
        let inner = match algorithm {
            LegacyHashAlgorithm::Sha1 => Inner::Sha1(<sha1::Sha1 as sha1::Digest>::new()),
            LegacyHashAlgorithm::Md5 => Inner::Md5(<md5::Md5 as md5::Digest>::new()),
            LegacyHashAlgorithm::Ripemd160 => {
                Inner::Ripemd160(<ripemd::Ripemd160 as ripemd::Digest>::new())
            }
        };
        Self { algorithm, inner }
    }

    /// The algorithm.
    #[must_use]
    pub fn algorithm(&self) -> LegacyHashAlgorithm {
        self.algorithm
    }

    /// Absorbs `data`.
    pub fn update(&mut self, data: &[u8]) {
        match &mut self.inner {
            Inner::Sha1(h) => sha1::Digest::update(h, data),
            Inner::Md5(h) => md5::Digest::update(h, data),
            Inner::Ripemd160(h) => ripemd::Digest::update(h, data),
        }
    }

    /// Absorbs everything `reader` yields until end of input and returns
    /// the number of bytes read. Memory use is one 64 KiB buffer, whatever
    /// the input size.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Io`] when the reader fails (an interrupted read is
    /// retried).
    pub fn update_reader(&mut self, reader: &mut dyn Read) -> Result<u64> {
        pump(reader, &mut |chunk| self.update(chunk))
    }

    /// Finishes and returns the tagged digest.
    #[must_use]
    pub fn finalize(self) -> LegacyDigest {
        let bytes = match self.inner {
            Inner::Sha1(h) => sha1::Digest::finalize(h).to_vec(),
            Inner::Md5(h) => md5::Digest::finalize(h).to_vec(),
            Inner::Ripemd160(h) => ripemd::Digest::finalize(h).to_vec(),
        };
        LegacyDigest {
            algorithm: self.algorithm,
            bytes,
        }
    }
}

impl fmt::Debug for LegacyHasher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LegacyHasher")
            .field("algorithm", &self.algorithm)
            .finish_non_exhaustive()
    }
}

impl std::io::Write for LegacyHasher {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Reads `reader` to its end in 64 KiB pieces, handing each to `sink`.
pub(crate) fn pump(reader: &mut dyn Read, sink: &mut dyn FnMut(&[u8])) -> Result<u64> {
    let mut buf = vec![0u8; READ_BUFFER_LEN];
    let mut total: u64 = 0;
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return Ok(total),
            Ok(n) => {
                let chunk = buf.get(..n).ok_or(CryptoError::Internal {
                    context: "reader returned more bytes than the buffer holds",
                })?;
                sink(chunk);
                total = total.saturating_add(n as u64);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(CryptoError::io("reading the input to digest", &e)),
        }
    }
}

/// A legacy digest with its algorithm; text form `<name>:<lowercase hex>`,
/// for example `md5:900150983cd24fb0d6963f7d28e17f72`.
///
/// Parsing is strict (known legacy name, lowercase hex of exactly the
/// output length). Equality is constant time. A secure algorithm name such
/// as `sha256` is refused with [`CryptoError::UnsupportedAlgorithm`]: use
/// [`super::PrefixedDigest`] for those.
///
/// # Example
///
/// ```
/// use legalis_crypto::hash::legacy::{LegacyHashAlgorithm, legacy_digest};
///
/// let d = legacy_digest(LegacyHashAlgorithm::Sha1, b"abc");
/// assert_eq!(d.to_string(), "sha1:a9993e364706816aba3e25717850c26c9cd0d89d");
/// ```
#[derive(Clone)]
pub struct LegacyDigest {
    algorithm: LegacyHashAlgorithm,
    bytes: Vec<u8>,
}

impl LegacyDigest {
    /// Wraps `bytes` produced by `algorithm`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when the length is not the algorithm's
    /// output length.
    pub fn new(algorithm: LegacyHashAlgorithm, bytes: Vec<u8>) -> Result<Self> {
        if bytes.len() != algorithm.output_len() {
            return Err(CryptoError::malformed(
                "legacy digest",
                format!(
                    "{algorithm} digest must be {} bytes, found {}",
                    algorithm.output_len(),
                    bytes.len()
                ),
            ));
        }
        Ok(Self { algorithm, bytes })
    }

    /// The algorithm.
    #[must_use]
    pub fn algorithm(&self) -> LegacyHashAlgorithm {
        self.algorithm
    }

    /// The digest bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Recomputes the digest of `data` and compares in constant time.
    ///
    /// # Errors
    ///
    /// [`CryptoError::VerificationFailed`] on mismatch.
    pub fn verify(&self, data: &[u8]) -> Result<()> {
        self.check(&legacy_digest(self.algorithm, data))
    }

    /// Recomputes the digest of everything `reader` yields (a disk image,
    /// for instance) and compares in constant time.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Io`] when reading fails;
    /// [`CryptoError::VerificationFailed`] on mismatch.
    pub fn verify_reader(&self, reader: &mut dyn Read) -> Result<()> {
        self.check(&legacy_digest_reader(self.algorithm, reader)?)
    }

    fn check(&self, computed: &LegacyDigest) -> Result<()> {
        if self == computed {
            Ok(())
        } else {
            Err(CryptoError::verification("legacy digest"))
        }
    }
}

/// Legacy digest of `data`.
#[must_use]
pub fn legacy_digest(algorithm: LegacyHashAlgorithm, data: &[u8]) -> LegacyDigest {
    let mut h = LegacyHasher::new(algorithm);
    h.update(data);
    h.finalize()
}

/// Legacy digest of everything `reader` yields, read in 64 KiB pieces.
///
/// # Errors
///
/// [`CryptoError::Io`] when the reader fails.
pub fn legacy_digest_reader(
    algorithm: LegacyHashAlgorithm,
    reader: &mut dyn Read,
) -> Result<LegacyDigest> {
    let mut h = LegacyHasher::new(algorithm);
    h.update_reader(reader)?;
    Ok(h.finalize())
}

/// Computes several digests of one input in a single pass: the secure
/// algorithms in `secure` and the legacy ones in `legacy`, each result in
/// the order requested. Meant for verifying a disk image against the
/// SHA-256, SHA-1 and MD5 an imaging tool recorded, without reading the
/// image three times.
///
/// # Errors
///
/// [`CryptoError::Malformed`] when both lists are empty;
/// [`CryptoError::Io`] when the reader fails.
pub fn digest_reader_multi(
    reader: &mut dyn Read,
    secure: &[HashAlgorithm],
    legacy: &[LegacyHashAlgorithm],
) -> Result<(Vec<PrefixedDigest>, Vec<LegacyDigest>)> {
    if secure.is_empty() && legacy.is_empty() {
        return Err(CryptoError::malformed(
            "digest request",
            "no algorithm requested",
        ));
    }
    let mut secure_hashers: Vec<Hasher> = secure.iter().map(|a| Hasher::new(*a)).collect();
    let mut legacy_hashers: Vec<LegacyHasher> =
        legacy.iter().map(|a| LegacyHasher::new(*a)).collect();
    pump(reader, &mut |chunk| {
        for h in &mut secure_hashers {
            h.update(chunk);
        }
        for h in &mut legacy_hashers {
            h.update(chunk);
        }
    })?;
    let secure = secure_hashers
        .into_iter()
        .map(Hasher::finalize)
        .collect::<Result<Vec<_>>>()?;
    let legacy = legacy_hashers
        .into_iter()
        .map(LegacyHasher::finalize)
        .collect();
    Ok((secure, legacy))
}

impl PartialEq for LegacyDigest {
    fn eq(&self, other: &Self) -> bool {
        self.algorithm == other.algorithm && bool::from(self.bytes.ct_eq(&other.bytes))
    }
}

impl Eq for LegacyDigest {}

impl std::hash::Hash for LegacyDigest {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.algorithm.hash(state);
        self.bytes.hash(state);
    }
}

impl fmt::Display for LegacyDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}",
            self.algorithm,
            encoding::hex_encode(&self.bytes)
        )
    }
}

impl fmt::Debug for LegacyDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "LegacyDigest({self})")
    }
}

impl FromStr for LegacyDigest {
    type Err = CryptoError;

    fn from_str(s: &str) -> Result<Self> {
        let Some((alg, hex)) = s.split_once(':') else {
            return Err(CryptoError::malformed(
                "legacy digest",
                "missing '<algorithm>:' prefix",
            ));
        };
        let algorithm: LegacyHashAlgorithm = alg.parse()?;
        if !encoding::is_lower_hex(hex) {
            return Err(CryptoError::malformed(
                "legacy digest",
                "digest must be lowercase hex",
            ));
        }
        LegacyDigest::new(algorithm, encoding::hex_decode(hex)?)
    }
}

impl Serialize for LegacyDigest {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for LegacyDigest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct LegacyVisitor;

        impl Visitor<'_> for LegacyVisitor {
            type Value = LegacyDigest;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a legacy digest string of the form \"<algorithm>:<hex>\"")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> std::result::Result<LegacyDigest, E> {
                v.parse().map_err(E::custom)
            }
        }

        deserializer.deserialize_str(LegacyVisitor)
    }
}
