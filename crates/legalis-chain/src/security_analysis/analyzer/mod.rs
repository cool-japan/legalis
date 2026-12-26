//! The rules behind [`crate::SecurityAnalyzer`].
//!
//! Every rule works on tokens or on a syntax tree, so that comments and
//! strings neither make a finding nor hide one, and every finding names a
//! line. What each language is asked:
//!
//! * Solidity (`solidity`): the functions that can be called from outside
//!   are followed statement by statement, through modifiers, bases,
//!   libraries and functions of the same source. See there for the rules.
//! * Vyper, Move, Cairo, Sway, FunC, Clarity and Rust (`functions`): which
//!   open functions change the state or send money without a question about
//!   the caller, verifiers that accept everything, and for Vyper also writes
//!   after an external call and swaps without a limit.
//! * TEAL (`teal`): the paths through the program that write or approve
//!   without a look at the sender or at the kind of the call.
//! * Circom and Noir (`circuits`): signals and inputs that nothing
//!   constrains, and circuits without a constraint.
//!
//! These are rules, not proofs. No finding does not mean that a contract is
//! safe.

mod circuits;
mod functions;
mod solidity;
mod teal;
#[cfg(test)]
mod tests;
mod text;

use crate::functions::ChainResult;
use crate::types::{SecurityAnalysis, Severity, Vulnerability, VulnerabilityType};
use crate::types_19::{GeneratedContract, TargetPlatform};

/// Findings, each kind once per line.
#[derive(Default)]
struct Findings(Vec<Vulnerability>);

impl Findings {
    fn add(
        &mut self,
        kind: VulnerabilityType,
        severity: Severity,
        line: usize,
        description: impl Into<String>,
        recommendation: &str,
    ) {
        let known = |v: &Vulnerability| v.vulnerability_type == kind && v.line == Some(line);
        if !self.0.iter().any(known) {
            self.0.push(Vulnerability {
                vulnerability_type: kind,
                severity,
                description: description.into(),
                line: Some(line),
                recommendation: recommendation.to_string(),
            });
        }
    }

    /// A function whose name says that it checks something, and that accepts
    /// whatever it is given.
    fn accepts_everything(&mut self, name: &str, line: usize) {
        self.add(
            VulnerabilityType::AccessControl,
            Severity::Critical,
            line,
            format!("{name} accepts everything: it returns true whatever it is given"),
            "Check the proof or signature, or revert until a real check exists",
        );
    }

    /// An open function that does `what` for anybody.
    fn open(&mut self, name: &str, line: usize, severity: Severity, what: &str) {
        self.add(
            VulnerabilityType::AccessControl,
            severity,
            line,
            format!("Anyone can call {name}, which {what}"),
            "Compare the caller with the account that may do this",
        );
    }
}

/// Whether the name of a function says that it verifies something.
fn is_verifier(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        "verify",
        "verified",
        "isvalid",
        "is_valid",
        "is-valid",
        "validate",
        "authenticate",
        "authorize",
        "checkproof",
        "check_proof",
        "check-proof",
        "checksignature",
        "check_signature",
        "check-signature",
    ]
    .iter()
    .any(|word| name.contains(word))
}

/// 100 less 30, 20, 10 or 5 for a critical, high, medium or low finding.
fn score(found: &[Vulnerability]) -> u8 {
    found.iter().fold(100, |score: u8, v| {
        score.saturating_sub(match v.severity {
            Severity::Critical => 30,
            Severity::High => 20,
            Severity::Medium => 10,
            Severity::Low => 5,
        })
    })
}

pub(crate) fn try_analyze(contract: &GeneratedContract) -> ChainResult<SecurityAnalysis> {
    let mut out = Findings::default();
    match contract.platform {
        TargetPlatform::Solidity
        | TargetPlatform::ZkSyncEra
        | TargetPlatform::Base
        | TargetPlatform::PolygonZkEvm
        | TargetPlatform::Scroll
        | TargetPlatform::Linea
        | TargetPlatform::AvalancheSubnet => solidity::analyze(contract, &mut out)?,
        TargetPlatform::Teal => teal::analyze(&contract.source, &mut out)?,
        TargetPlatform::Circom => circuits::circom(&contract.source, &mut out)?,
        TargetPlatform::Noir => circuits::noir(&contract.source, &mut out)?,
        platform => functions::analyze(platform, &contract.source, &mut out)?,
    }
    let mut vulnerabilities = out.0;
    vulnerabilities.sort_by_key(|v| (std::cmp::Reverse(super::severity_rank(&v.severity)), v.line));
    Ok(SecurityAnalysis {
        contract_name: contract.name.clone(),
        score: score(&vulnerabilities),
        vulnerabilities,
    })
}

/// As [`try_analyze`]; a source that cannot be read gets the score 0 and one
/// finding that says so.
pub(crate) fn analyze(contract: &GeneratedContract) -> SecurityAnalysis {
    try_analyze(contract).unwrap_or_else(|error| SecurityAnalysis {
        contract_name: contract.name.clone(),
        vulnerabilities: vec![Vulnerability {
            vulnerability_type: VulnerabilityType::AccessControl,
            severity: Severity::Critical,
            description: format!("Not analysed: {error}"),
            line: None,
            recommendation: "Supply the complete source in the language of its platform"
                .to_string(),
        }],
        score: 0,
    })
}
