//! Hybrid symbolic-neural reasoning combining traditional logic with ML.
//!
//! This module combines symbolic legal reasoning (rule-based, deterministic) with
//! neural predictions to leverage the strengths of both approaches.
//!
//! [`HybridReasoner::reason`] decides whether a statute applies, combining
//! [`crate::applicability::assess`] with a [`crate::neural_entailment::NeuralBackend`]
//! according to a [`ReasoningStrategy`]; see [`reason`] for what each side
//! votes. This crate contains no model: without a backend the strategies
//! that need one return [`HybridError::NeuralRequired`].

use crate::LegalResult;
use crate::neural_entailment::NeuralError;

pub mod reason;

/// Why hybrid reasoning gave no answer.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum HybridError {
    /// The strategy needs the neural side and there is no ready backend.
    #[error("a neural backend is required: {reason}")]
    NeuralRequired {
        /// Why the neural side was needed.
        reason: String,
    },
    /// The neural backend failed.
    #[error("neural backend failed: {0}")]
    Neural(#[from] NeuralError),
    /// Neither side decides.
    #[error("undecided: {reason}")]
    Undecided {
        /// Why.
        reason: String,
    },
    /// The weights are not finite, not non-negative, or do not sum to 1.
    #[error("weights {symbolic} and {neural} must be finite, non-negative and sum to 1")]
    InvalidWeights {
        /// The symbolic weight given.
        symbolic: f64,
        /// The neural weight given.
        neural: f64,
    },
}

/// Hybrid reasoning strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningStrategy {
    /// Use symbolic reasoning when confident, neural as fallback
    SymbolicFirst,
    /// Use neural predictions, validate with symbolic rules
    NeuralFirst,
    /// Ensemble both approaches and vote
    Ensemble,
    /// Use symbolic for deterministic parts, neural for discretionary
    Adaptive,
}

/// Result from hybrid reasoning.
#[derive(Debug, Clone)]
pub struct HybridResult<T> {
    /// The final result
    pub value: T,
    /// Confidence score (0.0 to 1.0)
    pub confidence: f64,
    /// Which strategy was used
    pub strategy_used: ReasoningStrategy,
    /// Symbolic component result (if available)
    pub symbolic_result: Option<LegalResult<T>>,
    /// Neural component confidence (if used)
    pub neural_confidence: Option<f64>,
}

/// Hybrid reasoner combining symbolic and neural approaches.
pub struct HybridReasoner {
    strategy: ReasoningStrategy,
    symbolic_weight: f64,
    neural_weight: f64,
    stats: HybridStats,
}

impl HybridReasoner {
    /// Creates a new hybrid reasoner with ensemble strategy.
    pub fn new() -> Self {
        Self {
            strategy: ReasoningStrategy::Ensemble,
            symbolic_weight: 0.5,
            neural_weight: 0.5,
            stats: HybridStats::new(),
        }
    }

    /// Sets the reasoning strategy.
    pub fn with_strategy(mut self, strategy: ReasoningStrategy) -> Self {
        self.strategy = strategy;
        self
    }

    /// Sets the weights of the ensemble vote.
    ///
    /// # Errors
    ///
    /// [`HybridError::InvalidWeights`] unless both are finite and
    /// non-negative and sum to 1 within 0.001.
    pub fn try_with_weights(mut self, symbolic: f64, neural: f64) -> Result<Self, HybridError> {
        let valid = symbolic.is_finite()
            && neural.is_finite()
            && symbolic >= 0.0
            && neural >= 0.0
            && (symbolic + neural - 1.0).abs() < 0.001;
        if !valid {
            return Err(HybridError::InvalidWeights { symbolic, neural });
        }
        self.symbolic_weight = symbolic;
        self.neural_weight = neural;
        Ok(self)
    }

    /// Sets weights for ensemble (must sum to 1.0).
    ///
    /// Weights that do not sum to 1 (or are negative or not finite) are
    /// ignored and the previous weights stay; nothing reports this.
    #[deprecated(
        since = "0.1.7",
        note = "invalid weights are ignored silently; use `try_with_weights`"
    )]
    pub fn with_weights(self, symbolic: f64, neural: f64) -> Self {
        let valid = symbolic.is_finite()
            && neural.is_finite()
            && symbolic >= 0.0
            && neural >= 0.0
            && (symbolic + neural - 1.0).abs() < 0.001;
        if !valid {
            return self;
        }
        Self {
            symbolic_weight: symbolic,
            neural_weight: neural,
            ..self
        }
    }

    /// Returns hybrid statistics.
    pub fn stats(&self) -> &HybridStats {
        &self.stats
    }
}

impl Default for HybridReasoner {
    fn default() -> Self {
        Self::new()
    }
}

/// Statistics for hybrid reasoning.
#[derive(Debug, Clone, Default)]
pub struct HybridStats {
    /// Times symbolic reasoning was used
    pub symbolic_count: u64,
    /// Times neural reasoning was used
    pub neural_count: u64,
    /// Times ensemble was used
    pub ensemble_count: u64,
    /// Agreements between symbolic and neural
    pub agreements: u64,
    /// Disagreements
    pub disagreements: u64,
}

impl HybridStats {
    /// Zeroed statistics.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns agreement rate between symbolic and neural.
    pub fn agreement_rate(&self) -> f64 {
        let total = self.agreements + self.disagreements;
        if total == 0 {
            0.0
        } else {
            self.agreements as f64 / total as f64
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_hybrid_reasoner() {
        let reasoner = HybridReasoner::new();
        assert_eq!(reasoner.strategy, ReasoningStrategy::Ensemble);
        assert_eq!(reasoner.symbolic_weight, 0.5);
    }

    #[test]
    fn test_reasoning_strategies() {
        let reasoner = HybridReasoner::new().with_strategy(ReasoningStrategy::SymbolicFirst);
        assert_eq!(reasoner.strategy, ReasoningStrategy::SymbolicFirst);
    }

    #[test]
    fn test_hybrid_stats() {
        let mut stats = HybridStats::new();
        stats.agreements = 8;
        stats.disagreements = 2;
        assert_eq!(stats.agreement_rate(), 0.8);
    }
}

#[cfg(test)]
mod behaviour_tests;
