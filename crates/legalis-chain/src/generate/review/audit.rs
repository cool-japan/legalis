//! The audit report: what the rules find in a source, and what changes when
//! its safe edits are made.

use std::collections::BTreeMap;

use legalis_core::clock::{Clock, SystemClock};

use super::facts::list;
use crate::contract_graph::{ContractGraph, NodeKind};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::generate::source_reports::tidy;
use crate::generate::vulnerability_report::{item, plain};
use crate::security_analysis::structure::analyze_structure;
use crate::security_analysis::{SecurityFinding, analyze_security, score_of, severity_rank};
use crate::solidity::ast::{ExprKind, Visibility, walk_expressions};
use crate::solidity::lexer;
use crate::solidity::parser::parse;
use crate::tokenization::is_evm_target;
use crate::types::{SecurityAnalyzer, Severity, Vulnerability, VulnerabilityType};
use crate::types_19::{AuditSeverity, ChainError, GeneratedContract, IntelligentAuditConfig};
use crate::vulnerability_model::VulnerabilityModel;

struct Found {
    severity: Severity,
    line: Option<usize>,
    title: String,
    detail: String,
}

/// What the rules find.
struct Review {
    found: Vec<Found>,
    /// Why [`SecurityAnalyzer`] could not read the source.
    unread: Option<String>,
    /// `None` when a part of the rules could not read the source.
    score: Option<u8>,
    /// Bases whose source is not in that of the contract.
    missing: Vec<String>,
}

/// A line counts once in the score, with the worst that was found there: two
/// rules often see one fault.
fn score(found: &[Found]) -> u8 {
    let mut lines: BTreeMap<usize, &Severity> = BTreeMap::new();
    let mut all = Vec::new();
    for f in found {
        match f.line {
            None => all.push(&f.severity),
            Some(line) => {
                let worst = lines.entry(line).or_insert(&f.severity);
                if severity_rank(&f.severity) > severity_rank(worst) {
                    *worst = &f.severity;
                }
            }
        }
    }
    score_of(all.into_iter().chain(lines.into_values()))
}

/// Whether a kind of weakness and a structural rule are about one fault.
fn same_fault(kind: &Vulnerability, structure: &SecurityFinding) -> bool {
    let rule = match kind.vulnerability_type {
        VulnerabilityType::Reentrancy | VulnerabilityType::CrossContractReentrancy => {
            "WRITE_AFTER_CALL"
        }
        VulnerabilityType::PrivilegeEscalation => "UNPROTECTED_ROLE",
        VulnerabilityType::UncheckedExternalCall => "IGNORED_CALL_RESULT",
        _ => return false,
    };
    structure.rule_id == rule && structure.line == kind.line
}

fn review(contract: &GeneratedContract) -> Review {
    let remedy = |why: &str, what: &str| {
        let why = why.trim_end_matches('.');
        format!("{}. Remedy: {}", plain(why), plain(what))
    };
    let structure = analyze_structure(contract);
    let rules_of_kinds = SecurityAnalyzer::try_analyze(contract);
    let mut found: Vec<Found> = rules_of_kinds
        .iter()
        .flat_map(|analysis| &analysis.vulnerabilities)
        // The structural rules say the same of a fault that both see.
        .filter(|v| !structure.iter().flatten().any(|f| same_fault(v, f)))
        .map(|v| Found {
            severity: v.severity.clone(),
            line: v.line,
            title: format!("{:?}", v.vulnerability_type),
            detail: remedy(&v.description, &v.recommendation),
        })
        .collect();
    // The structure of a damaged source is found in part.
    let graph = ContractGraph::of(contract, &[]);
    let missing = graph
        .as_ref()
        .map_or_else(|_| Vec::new(), |g| g.missing.clone());
    // What a missing base does is in no finding, so that a score would be
    // that of another contract.
    let analysed =
        structure.is_some() && rules_of_kinds.is_ok() && graph.is_ok() && missing.is_empty();
    let rules = is_evm_target(contract.platform).then(|| analyze_security(contract).findings);
    for f in rules.into_iter().chain(structure).flatten() {
        found.push(Found {
            title: format!("{} [{}]", plain(&f.title), plain(&f.rule_id)),
            detail: remedy(&f.explanation, &f.remediation),
            severity: f.severity,
            line: f.line,
        });
    }
    found.sort_by_key(|f| (std::cmp::Reverse(severity_rank(&f.severity)), f.line));
    let score = analysed.then(|| score(&found));
    Review {
        found,
        unread: rules_of_kinds.err().map(|e| e.to_string()),
        score,
        missing,
    }
}

fn least(severity: &AuditSeverity) -> u8 {
    match severity {
        AuditSeverity::Critical => 4,
        AuditSeverity::High => 3,
        AuditSeverity::Medium => 2,
        AuditSeverity::Low => 1,
        AuditSeverity::Info => 0,
    }
}

/// What is common practice for a Solidity source, and where this one differs.
pub(super) struct Practices {
    pub(super) lines: Vec<String>,
    pub(super) outside: usize,
    pub(super) documented: usize,
}

pub(super) fn practices(contract: &GeneratedContract) -> ChainResult<Practices> {
    let graph = ContractGraph::of(contract, &[])?;
    let tree = parse(&contract.source)?;
    let tokens = lexer::tokens(&contract.source)?;
    let mut out = Practices {
        lines: Vec::new(),
        outside: 0,
        documented: 0,
    };
    let pragma = tokens
        .iter()
        .position(|t| t.text == "pragma")
        .filter(|at| tokens.get(at + 1).is_some_and(|t| t.text == "solidity"));
    match pragma {
        None => out
            .lines
            .push("the source names no compiler version".to_string()),
        Some(at) => {
            let version: Vec<&str> = tokens[at + 2..]
                .iter()
                .map(|t| t.text)
                .take_while(|text| *text != ";")
                .collect();
            let version = version.concat();
            if !version
                .trim_start_matches('=')
                .starts_with(|c: char| c.is_ascii_digit())
                || version.contains(['|', '-', '*', 'x'])
                || version.matches('.').count() != 2
            {
                out.lines.push(format!(
                    "line {}: `{}` allows several compilers; deploy with one tested version",
                    tokens[at].line,
                    version.replace('`', "'")
                ));
            }
        }
    }
    if !contract.source.contains("SPDX-License-Identifier:") {
        out.lines
            .push("the source has no SPDX licence identifier".to_string());
    }
    let functions = tree.contracts.iter().flat_map(|c| &c.members.functions);
    for function in functions.chain(&tree.free.functions) {
        if function.name != "constructor"
            && matches!(
                function.visibility,
                Visibility::External | Visibility::Public
            )
        {
            out.outside += 1;
            let at = tokens.binary_search_by_key(&function.span.start, |t| t.start);
            if at.is_ok_and(|at| tokens[at].doc.is_some()) {
                out.documented += 1;
            } else {
                out.lines.push(format!(
                    "line {}: {} has no documentation (NatSpec)",
                    function.span.line, function.name
                ));
            }
        }
        walk_expressions(function.body.as_deref().unwrap_or_default(), &mut |e| {
            if let ExprKind::Call(of, arguments, _) = &e.kind
                && of.name() == Some("require")
                && arguments.len() == 1
            {
                out.lines.push(format!(
                    "line {}: a `require` in {} gives no reason",
                    e.span.line, function.name
                ));
            }
        });
    }
    // One walk of the calls for all functions, not one for each.
    let closure = graph.closure();
    for entry in graph.of_kind(NodeKind::Entry) {
        if closure.writes(entry) && !closure.emits(entry) {
            let node = &graph.nodes[entry];
            out.lines.push(format!(
                "line {}: {} changes the state without an event",
                node.line.unwrap_or_default(),
                node.name
            ));
        }
    }
    Ok(out)
}

fn count(found: &[Found], severity: &Severity) -> usize {
    found.iter().filter(|f| f.severity == *severity).count()
}

fn row(contract: &GeneratedContract, review: &Review) -> String {
    let score = review
        .score
        .map_or_else(|| "none".to_string(), |s| s.to_string());
    let documented = practices(contract).map_or_else(
        |_| "not read".to_string(),
        |p| format!("{} of {}", p.documented, p.outside),
    );
    let numbers: Vec<String> = [
        Severity::Critical,
        Severity::High,
        Severity::Medium,
        Severity::Low,
    ]
    .iter()
    .map(|s| count(&review.found, s).to_string())
    .collect();
    format!(
        "| {} | {} | {score} | {documented} |\n",
        plain(&contract.name),
        numbers.join(" | ")
    )
}

/// The source as a block of code that nothing in it can end.
fn block(source: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in source.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}solidity\n{}\n{fence}\n", source.trim_end())
}

impl ContractGenerator {
    /// The audit report of [`Self::generate_intelligent_audit_with`] without
    /// a model, contracts to compare with, and with the time of the system.
    ///
    /// # Errors
    ///
    /// As that method: with `ai_powered` or `comparative_analysis`, which are
    /// both set by default, an error that [`ChainError::is_not_configured`]
    /// recognises.
    pub fn generate_intelligent_audit(
        &self,
        contract: &GeneratedContract,
        config: &IntelligentAuditConfig,
    ) -> ChainResult<String> {
        self.generate_intelligent_audit_with(contract, config, None, &[], &SystemClock)
    }

    /// Writes a report on a contract from the rules of this crate, and on
    /// request from a model.
    ///
    /// * `min_severity`: findings below it are counted, not listed.
    /// * `ai_powered`: also what `model` answers, as its opinion.
    /// * `best_practices`: the compiler version, documentation, reasons of
    ///   refusals and events, for Solidity.
    /// * `comparative_analysis`: the same numbers for each of `others`.
    /// * `auto_fix`: the source with the changes that alter neither its
    ///   interface nor its storage: parameters read from the call data in
    ///   place, and imports, functions and modifiers removed that nothing
    ///   in the source uses. No finding is repaired this way.
    ///
    /// The score is 100 less 40, 25, 12 or 5 for each line with a critical,
    /// high, medium or low finding of the rules. There is none when a part of the rules
    /// could not read the source, or when it has a base whose source is not
    /// in it: put them into one source to have them looked at. It counts findings; it is no
    /// probability, and 100 does not mean that the contract is safe.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_not_configured`] recognises when
    /// `ai_powered` is set without a model, or `comparative_analysis` without
    /// `others`; the error of the model; for `auto_fix`, an error for a source
    /// that is not Solidity or cannot be read.
    pub fn generate_intelligent_audit_with(
        &self,
        contract: &GeneratedContract,
        config: &IntelligentAuditConfig,
        model: Option<&dyn VulnerabilityModel>,
        others: &[GeneratedContract],
        clock: &dyn Clock,
    ) -> ChainResult<String> {
        if config.comparative_analysis && others.is_empty() {
            return Err(ChainError::not_configured(
                "contracts to compare with (comparative_analysis is set)",
            ));
        }
        let least = least(&config.min_severity);
        let shown = |severity: &Severity| severity_rank(severity) >= least;
        let review = review(contract);
        let mut out = format!(
            "# Contract Audit Report\n\n**Contract:** {}\n**Platform:** {:?}\n**Date:** {}\n\
             **Minimum severity:** {:?}\n\n## Findings\n\n",
            plain(&contract.name),
            contract.platform,
            clock.today().format("%Y-%m-%d"),
            config.min_severity,
        );
        let listed: String = review
            .found
            .iter()
            .filter(|f| shown(&f.severity))
            .map(|f| item(&f.severity, f.line, &f.title, &f.detail))
            .collect();
        out.push_str(if listed.is_empty() {
            "The rules found nothing at this severity.\n"
        } else {
            &listed
        });
        if !review.missing.is_empty() {
            out.push_str(&format!(
                "\nNot looked at, because the source has only their names: {}. A finding on who can \
                 call a\nfunction may be wrong for this reason, and others are missing.\n",
                list(review.missing.iter().cloned())
            ));
        }
        if let Some(why) = &review.unread {
            out.push_str(&format!(
                "\nNot analysed for the kinds of weakness that depend on the language: {}.\n",
                plain(why)
            ));
        }
        let hidden = review.found.iter().filter(|f| !shown(&f.severity)).count();
        if hidden > 0 {
            out.push_str(&format!(
                "\nNot listed: {hidden} below the minimum severity.\n"
            ));
        }
        match review.score {
            Some(score) => out.push_str(&format!(
                "\n**Score of the rules:** {score} of 100. It starts at 100 and loses 40, 25, 12 \
                 or 5 for each\nline with a critical, high, medium or low finding, listed or not.\n"
            )),
            None if !review.missing.is_empty() => out.push_str(
                "\n**Score of the rules:** none, because a part of the contract was not looked at.\n",
            ),
            None => out.push_str(
                "\n**Score of the rules:** none. The source is not Solidity that this crate can \
                 read, so only\na part of the rules looked at it.\n",
            ),
        }
        if config.ai_powered {
            let model = model.ok_or_else(|| {
                ChainError::not_configured("vulnerability model (ai_powered is set)")
            })?;
            let mut findings = model.analyze(contract)?;
            let all = findings.len();
            findings.retain(|f| shown(&f.severity));
            findings.sort_by_key(|f| std::cmp::Reverse((severity_rank(&f.severity), f.confidence)));
            out.push_str(&format!(
                "\n## Model: {}\n\nOpinions of the model, neither checked nor part of the score. \
                 {} of {all} are below the\nminimum severity.\n\n",
                plain(model.name()),
                all - findings.len()
            ));
            for f in &findings {
                let title = format!("{} [confidence {}%]", plain(&f.title), f.confidence);
                out.push_str(&item(&f.severity, f.line, &title, &plain(&f.explanation)));
            }
        }
        if config.best_practices {
            out.push_str("\n## Practices\n\n");
            match practices(contract) {
                Ok(p) => {
                    out.push_str(&format!(
                        "Documented functions that can be called from outside: {} of {}.\n\n",
                        p.documented, p.outside
                    ));
                    for line in &p.lines {
                        out.push_str(&format!("- {line}\n"));
                    }
                }
                Err(e) => out.push_str(&format!("Not checked: {}.\n", plain(&e.to_string()))),
            }
        }
        if config.comparative_analysis {
            out.push_str(
                "\n## Comparison\n\nThe findings of the same rules in the contracts that were \
                 supplied for it.\n\n\
                 | Contract | Critical | High | Medium | Low | Score | Documented |\n\
                 |----------|----------|------|--------|-----|-------|------------|\n",
            );
            out.push_str(&row(contract, &review));
            for other in others {
                out.push_str(&row(other, &self::review(other)));
            }
        }
        if config.auto_fix {
            let (source, made) = tidy(contract)?;
            out.push_str("\n## Changes Made\n\n");
            if made.is_empty() {
                out.push_str("None: there was nothing to change without risk.\n");
            } else {
                for what in &made {
                    out.push_str(&format!("- {}\n", plain(what)));
                }
                out.push_str(&format!(
                    "\nThey repair none of the findings. Compile and test the source, which is \
                     now:\n\n{}",
                    block(&source)
                ));
            }
        }
        out.push_str(
            "\n## Limits\n\nThe rules look for known patterns. Their findings need a person's \
             judgment, and the absence of\nfindings does not show that the contract is safe. This \
             report does not replace an audit by people.\n",
        );
        Ok(out)
    }
}
