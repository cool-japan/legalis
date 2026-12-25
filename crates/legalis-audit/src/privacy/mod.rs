//! Privacy-preserving audit features.
//!
//! This module provides cryptographic techniques for maintaining audit trails
//! while preserving privacy through:
//! - Proofs about a trail without revealing the records ([`zkp`]: zero-knowledge
//!   range, membership and compliance proofs; signed integrity and existence
//!   attestations)
//! - Differential privacy for statistical queries with privacy guarantees
//! - Paillier encryption for adding and scaling encrypted counts and sums
//!   ([`homomorphic`]; not post-quantum)
//! - Selective disclosure for controlled information release

pub mod differential_privacy;
pub mod homomorphic;
pub mod selective_disclosure;
pub mod zkp;

pub use differential_privacy::{DifferentialPrivacy, DpSession};
pub use homomorphic::HomomorphicAggregator;
pub use selective_disclosure::SelectiveDisclosure;
pub use zkp::{ZkProof, ZkProofGenerator, ZkProofVerifier};
