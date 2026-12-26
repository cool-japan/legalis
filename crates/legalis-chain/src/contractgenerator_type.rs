//! The generator of contracts. What it generates is in `generate` and in the
//! `contractgenerator_impl` files.

use super::types_19::TargetPlatform;

/// Smart contract generator.
pub struct ContractGenerator {
    pub(super) platform: TargetPlatform,
}
