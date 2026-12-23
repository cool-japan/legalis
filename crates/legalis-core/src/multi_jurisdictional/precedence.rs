//! Rank of the jurisdiction levels, per legal system.
//!
//! Which level outranks which is a choice of the legal system, not a
//! constant of nature. In a monist system a treaty ranks above national
//! statutes; in the United States a treaty and a federal statute have the
//! same rank (Supremacy Clause, Art. VI) and the later one prevails; in
//! many federations local law is subordinate to state law, which is
//! subordinate to federal law. A [`PrecedenceTable`] fixes the ranks used
//! by lex superior.

use super::JurisdictionLevel;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// The rank (higher = more authoritative) of every jurisdiction level.
///
/// ```
/// use legalis_core::multi_jurisdictional::{JurisdictionLevel, PrecedenceTable};
///
/// let monist = PrecedenceTable::default();
/// assert!(monist.rank(JurisdictionLevel::International) > monist.rank(JurisdictionLevel::Federal));
///
/// let us = PrecedenceTable::treaty_equals_federal();
/// assert_eq!(
///     us.rank(JurisdictionLevel::International),
///     us.rank(JurisdictionLevel::Federal)
/// );
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct PrecedenceTable {
    international: u8,
    federal: u8,
    state: u8,
    local: u8,
}

impl PrecedenceTable {
    /// A table with the given ranks.
    #[must_use]
    pub const fn new(international: u8, federal: u8, state: u8, local: u8) -> Self {
        Self {
            international,
            federal,
            state,
            local,
        }
    }

    /// International law above federal above state above local (monism;
    /// the default).
    #[must_use]
    pub const fn international_supreme() -> Self {
        Self::new(40, 30, 20, 10)
    }

    /// Treaties and federal law of one rank, so that neither supersedes the
    /// other by hierarchy and the later or more specific one decides
    /// (United States).
    #[must_use]
    pub const fn treaty_equals_federal() -> Self {
        Self::new(30, 30, 20, 10)
    }

    /// The rank of a level.
    #[must_use]
    pub const fn rank(&self, level: JurisdictionLevel) -> u8 {
        match level {
            JurisdictionLevel::International => self.international,
            JurisdictionLevel::Federal => self.federal,
            JurisdictionLevel::State => self.state,
            JurisdictionLevel::Local => self.local,
        }
    }

    /// A copy with the rank of one level replaced.
    #[must_use]
    pub const fn with_rank(mut self, level: JurisdictionLevel, rank: u8) -> Self {
        match level {
            JurisdictionLevel::International => self.international = rank,
            JurisdictionLevel::Federal => self.federal = rank,
            JurisdictionLevel::State => self.state = rank,
            JurisdictionLevel::Local => self.local = rank,
        }
        self
    }
}

impl Default for PrecedenceTable {
    fn default() -> Self {
        Self::international_supreme()
    }
}
