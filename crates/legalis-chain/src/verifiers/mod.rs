//! Contracts that verify what someone else claims: zero-knowledge proofs
//! and signed statements of an oracle.
//!
//! * [`groth16_verifier`] writes a verifier for Groth16 proofs over BN254
//!   from the verifying key that snarkjs exports. It checks the pairing
//!   equation with the precompiled contracts 0x06, 0x07 and 0x08. BN254 is
//!   the curve that these precompiles support; its security is estimated at
//!   about 100 bits, and like every pairing it is not post-quantum. A point
//!   that is not on the curve makes a precompile fail, which costs the gas
//!   that was forwarded to it: a fixed amount, not all that the caller has.
//! * [`plonk_verifier`] does the same for PLONK proofs over BN254 and the
//!   verifying key of a `snarkjs plonk setup`. It has the interface of the
//!   verifiers that snarkjs exports, and also uses the precompile 0x05.
//! * STARK verifiers are not generated
//!   ([`crate::ContractGenerator::generate_zkstark_verifier`] returns an error
//!   that [`crate::ChainError::is_unsupported`] recognises).
//!
//! The contracts of this crate that accept proofs take the address of a
//! deployed verifier: one with [`GROTH16_INTERFACE`], or a PLONK verifier for
//! their number of public inputs, of this crate or of snarkjs. Those that
//! accept statements check an EIP-712 signature of a registered signer
//! ([`EIP-712`](https://eips.ethereum.org/EIPS/eip-712) typed data can be
//! signed with `legalis_crypto::secp256k1`). Neither has a mode that accepts
//! without a check.

mod bn254;
mod groth16;
mod plonk;
pub(crate) mod solidity;
#[cfg(test)]
mod tests;

pub use groth16::{Groth16VerifyingKey, groth16_verifier};
pub use plonk::{PlonkVerifyingKey, plonk_verifier};
pub use solidity::GROTH16_INTERFACE;
