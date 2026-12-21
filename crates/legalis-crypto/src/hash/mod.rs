//! Hash functions, digests and domain-separated transcripts.
//!
//! * One-shot functions: [`sha256`], [`sha512`], [`sha3_256`],
//!   [`keccak256`] (the Ethereum variant, *not* SHA3-256) and [`blake3()`],
//!   each returning a fixed-size [`Digest`].
//! * [`digest`] and [`Hasher`]: any [`HashAlgorithm`], one-shot or
//!   streaming, returning an algorithm-tagged [`PrefixedDigest`]
//!   (`"sha256:<hex>"`), the form in which digests are stored.
//! * [`Transcript`]: the domain-separated hasher every purpose-specific
//!   hash in the workspace goes through.
//!
//! SHA-2, SHA-3 and BLAKE3 come from `oxicrypto-hash`; Keccak-256 comes from
//! RustCrypto `sha3`, because OxiCrypto has no Keccak-256.
//!
//! # Example
//!
//! ```
//! use legalis_crypto::hash::{self, Hasher, Transcript};
//! use legalis_crypto::HashAlgorithm;
//!
//! assert_eq!(hash::sha3_256(b"").to_hex(),
//!     "a7ffc6f8bf1ed76651c14756a061d662f580ff4de43b49fa82d80a4b80f8434a");
//! assert_eq!(hash::keccak256(b"").to_hex(),
//!     "c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470");
//!
//! let mut t = Transcript::new("legalis/example/v1")?;
//! t.append("body", b"hello");
//! let tagged = t.finalize()?;
//! assert_eq!(tagged.algorithm(), HashAlgorithm::Sha256);
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

mod algorithm;
mod digest;
mod prefixed;
mod streaming;
mod transcript;

pub use algorithm::{HashAlgorithm, blake3, keccak256, sha3_256, sha256, sha512};
pub use digest::Digest;
pub use prefixed::{PrefixedDigest, digest};
pub use streaming::Hasher;
pub use transcript::{MAX_DOMAIN_LEN, Transcript};

pub(crate) use transcript::{frame, validate_domain};
