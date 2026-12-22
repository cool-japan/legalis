//! Multiformats: unsigned varints, multibase, multicodec, multihash, CIDs
//! and `did:key`, for content-addressed storage (IPFS / IPLD) and
//! decentralised identifiers.
//!
//! * [`varint`] / [`decode_varint`]: unsigned LEB128, minimal encodings
//!   only, at most 9 bytes.
//! * [`Multibase`] / [`multibase_decode`]: base16, base32 (lower / upper,
//!   padded or not), base58btc, base64 and base64url (padded or not);
//!   every other base is [`crate::CryptoError::Unsupported`].
//! * [`Multicodec`]: the codes Legalis uses, each checked against the
//!   published multicodec table.
//! * [`Multihash`]: over this crate's secure digests; identity multihashes
//!   only when asked for; legacy and truncated multihashes refused.
//! * [`Cid`]: CIDv0 and CIDv1 (parse, format, compute, verify a block).
//! * [`DidKey`]: `did:key` for Ed25519, secp256k1, P-256 and P-384.
//!
//! # Security model
//!
//! * A [`Cid`] or [`Multihash`] binds bytes to a digest: [`Cid::verify`]
//!   succeeds only for a block that hashes to the CID (collision
//!   resistance of SHA-256 / SHA-512 / SHA3-256 / Keccak-256 / BLAKE3). It
//!   says nothing about who produced the block, nor that the block is a
//!   well-formed instance of the codec, nor (for UnixFS) that a file
//!   assembled from many blocks is complete: verify every block.
//! * Identity multihashes carry the data instead of a digest and prove
//!   nothing; they are refused unless a `*_allowing_identity` function is
//!   used, and bounded to 128 bytes. Legacy (SHA-1, MD5, RIPEMD-160) and
//!   truncated multihashes are refused with an `Unsupported` error.
//! * A [`DidKey`] is a public key in another encoding. Parsing validates
//!   the point (on the curve, Ed25519 not of small order) but establishes
//!   no trust: the DID is self-certifying only in the sense that whoever
//!   holds the matching private key controls it.
//! * The post-quantum keys of the multicodec table (ML-DSA, SLH-DSA,
//!   ML-KEM) are listed in [`Multicodec`], but did:key defines no
//!   verification method for them, so [`DidKey`] refuses them, and this
//!   crate's hybrid keys have no multicodec code at all.
//! * Every parser is bounded (64 KiB of text, 9-byte varints) and never
//!   panics on arbitrary input (property-tested).
//!
//! # Example
//!
//! ```
//! use legalis_crypto::multiformats::{Cid, Multicodec};
//! use legalis_crypto::HashAlgorithm;
//!
//! let block = br#"{"statute":"JP-CIVIL-709"}"#;
//! let cid = Cid::compute_v1(Multicodec::Json, HashAlgorithm::Sha256, block)?;
//! let text = cid.to_string(); // "bagaaiera..."
//! let back: Cid = text.parse()?;
//! back.verify(block)?;
//! assert_eq!(back.multicodec(), Some(Multicodec::Json));
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

mod cid;
mod did_key;
mod multibase;
mod multicodec;
mod multihash;
mod varint;

pub use cid::{Cid, CidVersion};
pub use did_key::{DidKey, DidKeyType};
pub use multibase::{MAX_MULTIBASE_LEN, Multibase, multibase_decode};
pub use multicodec::{Multicodec, MulticodecStatus};
pub use multihash::{MAX_IDENTITY_LEN, Multihash};
pub use varint::{MAX_VARINT_LEN, MAX_VARINT_VALUE, decode_varint, encode_varint, varint};
