//! # ContractGenerator - generate_solidity_multisig_group Methods
//!
//! This module contains method implementations for `ContractGenerator`.
//!
//! 🤖 Generated with [SplitRS](https://github.com/cool-japan/splitrs)

use legalis_core::clock::{Clock, SystemClock};

use super::contractgenerator_type::ContractGenerator;
use super::functions::ChainResult;
use super::types_19::{AuditSeverity, GeneratedContract, IntelligentAuditConfig};

impl ContractGenerator {
    /// Every finding of the rules of this crate and the practices that a
    /// source departs from: [`Self::generate_intelligent_audit_with`] without
    /// a model.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_comprehensive_audit_report_at`].
    pub fn generate_comprehensive_audit_report(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        self.generate_comprehensive_audit_report_at(contract, &SystemClock)
    }

    /// The same report with the time of `clock`.
    ///
    /// # Errors
    ///
    /// None are known for the settings that it uses.
    pub fn generate_comprehensive_audit_report_at(
        &self,
        contract: &GeneratedContract,
        clock: &dyn Clock,
    ) -> ChainResult<String> {
        let config = IntelligentAuditConfig {
            ai_powered: false,
            best_practices: true,
            comparative_analysis: false,
            auto_fix: false,
            min_severity: AuditSeverity::Info,
        };
        self.generate_intelligent_audit_with(contract, &config, None, &[], clock)
    }
}
