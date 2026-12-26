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
//! * [`digest_reader`], [`Hasher::update_reader`] and
//!   [`PrefixedDigest::verify_reader`]: digests of files and disk images
//!   read in 64 KiB pieces, never loaded whole.
//! * [`legacy`]: SHA-1, MD5 and RIPEMD-160 for checking recorded digests
//!   and for formats that mandate them (git object ids, Bitcoin HASH160).
//!   Separate types; never accepted where a secure digest is expected.
//!
//! * Functions for records and contracts that name them, which no format of
//!   this crate uses: [`sha384`], [`sha512_256`], [`shake256`],
//!   [`sha3_224`], [`sha3_384`], [`sha3_512`], [`blake3_xof`],
//!   [`whirlpool()`], and [`groestl224`] to [`groestl512`].
//!
//! SHA-2, SHA3-256 and BLAKE3 come from `oxicrypto-hash`; Keccak-256 and the
//! other lengths of SHA-3 come from RustCrypto `sha3`, because OxiCrypto has
//! no Keccak-256; Whirlpool and Groestl come from RustCrypto, too.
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
mod interop;
pub mod legacy;
mod named;
mod prefixed;
mod streaming;
mod transcript;

pub use algorithm::{HashAlgorithm, blake3, keccak256, sha3_256, sha256, sha512};
pub use digest::Digest;
pub use interop::{MAX_SHAKE_OUTPUT, digest_secret, sha384, sha512_256, shake256};
pub use named::{
    MAX_BLAKE3_OUTPUT, blake3_xof, groestl224, groestl256, groestl384, groestl512, sha3_224,
    sha3_384, sha3_512, whirlpool,
};
pub use prefixed::{PrefixedDigest, digest};
pub use streaming::{Hasher, digest_reader};
pub use transcript::{MAX_DOMAIN_LEN, Transcript};

pub(crate) use transcript::{frame, validate_domain};
