//! secp256k1 ECDSA for Ethereum and Bitcoin interoperability.
//!
//! * [`Secp256k1SigningKey`]: RFC 6979 deterministic nonces, low-S
//!   normalisation, recovery id ([`RecoverableSignature`]).
//! * [`Secp256k1PublicKey`]: SEC1 parsing, verification (high-S rejected),
//!   [`Secp256k1PublicKey::ethereum_address`].
//! * [`RecoverableSignature::recover_prehash`]: public-key recovery.
//! * [`EthereumAddress`] with the EIP-55 checksum, and
//!   [`eip191_personal_digest`] for `personal_sign` messages.
//! * EIP-155 `v` values of legacy transactions
//!   ([`RecoverableSignature::eip155_v`], [`RecoverableSignature::from_eip155`]).
//! * EIP-712 typed structured data ([`TypedData`]: domain separator, struct
//!   hashing, signing digest; [`Secp256k1SigningKey::sign_typed_data`]).
//!
//! The backend is the pure-Rust `k256` crate (the COOLJAPAN `oxicrypto-sig`
//! crate has no secp256k1 ECDSA). These formats are fixed by the external
//! protocols, so unlike [`crate::sign`] there is no Legalis domain tag and
//! no post-quantum component: use this module only where an Ethereum or
//! Bitcoin counterparty requires it, and [`crate::sign`] for everything
//! else. EIP-191's message prefix is itself the domain separation for
//! [`Secp256k1SigningKey::sign_eip191`].
//!
//! # Example
//!
//! ```
//! use legalis_crypto::secp256k1::{EthereumAddress, RecoverableSignature, Secp256k1SigningKey};
//!
//! // The key and signature from the web3.js `eth.accounts.sign` documentation.
//! let scalar = legalis_crypto::encoding::hex_decode_array::<32>(
//!     "4c0883a69102937d6231471b5dbb6204fe5129617082792ae468d01a3f362318")?;
//! let key = Secp256k1SigningKey::from_bytes(&scalar)?;
//! let sig = key.sign_eip191(b"Some data")?;
//! assert_eq!(sig.to_ethereum_bytes()[64], 28);
//! let signer = sig.recover_eip191_signer(b"Some data")?;
//! assert_eq!(signer, "0x2c7536E3605D9C16a7a3D7b1898e529396a65c23".parse::<EthereumAddress>()?);
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

mod eip712;
mod ethereum;
mod keys;

pub use eip712::{
    MAX_TYPED_DATA_DEPTH, MAX_TYPED_DATA_JSON, MAX_TYPED_DATA_TYPES, MAX_TYPED_DATA_VALUES,
    TypedData,
};
pub use ethereum::{EthereumAddress, eip191_personal_digest};
pub use keys::{
    RecoverableSignature, SECP256K1_COMPRESSED_LEN, SECP256K1_UNCOMPRESSED_LEN, Secp256k1PublicKey,
    Secp256k1SigningKey,
};

#[cfg(test)]
mod eip_tests;
#[cfg(test)]
mod tests;
