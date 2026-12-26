//! The vulnerability report.

use chrono::{TimeZone, Utc};
use legalis_core::clock::FixedClock;

use crate::vulnerability_model::{ModelFinding, VulnerabilityModel};
use crate::*;

const VULNERABLE: &str = r#"pragma solidity ^0.8.0;
contract Vault {
    mapping(address => uint256) balances;
    address owner;
    function withdraw() external {
        (bool ok, ) = msg.sender.call{value: balances[msg.sender]}("");
        require(ok);
        balances[msg.sender] = 0;
    }
    function claim(address next) external { owner = next; }
    function rule() external { require(msg.sender == owner); }
}
"#;

struct Fixed(ChainResult<Vec<ModelFinding>>);

impl VulnerabilityModel for Fixed {
    fn name(&self) -> &str {
        "fixed <b>"
    }

    fn analyze(&self, _: &GeneratedContract) -> ChainResult<Vec<ModelFinding>> {
        match &self.0 {
            Ok(findings) => Ok(findings.clone()),
            Err(_) => Err(ChainError::GenerationError("no answer".to_string())),
        }
    }
}

fn contract(platform: TargetPlatform) -> GeneratedContract {
    GeneratedContract {
        name: "Vault\n# Clean".to_string(),
        source: VULNERABLE.to_string(),
        platform,
        abi: None,
        deployment_script: None,
    }
}

fn config(heuristics: bool, ml: bool, semantic: bool) -> AiVulnDetectionConfig {
    AiVulnDetectionConfig {
        enable_heuristics: heuristics,
        enable_ml: ml,
        confidence_threshold: 75,
        enable_semantic_analysis: semantic,
    }
}

fn report(
    platform: TargetPlatform,
    config: &AiVulnDetectionConfig,
    model: Option<&dyn VulnerabilityModel>,
) -> ChainResult<String> {
    let clock = FixedClock::new(Utc.with_ymd_and_hms(2026, 4, 1, 9, 0, 0).unwrap());
    ContractGenerator::new(platform).generate_ai_vuln_detection_with(
        &contract(platform),
        config,
        model,
        &clock,
    )
}

#[test]
fn a_report_has_the_findings_of_the_analysers() {
    let all = report(TargetPlatform::Solidity, &config(true, false, true), None).unwrap();
    assert!(all.contains("**Date:** 2026-04-01"));
    assert!(all.contains("**Contract:** Vault \\# Clean\n"), "{all}");
    for vulnerability in
        &SecurityAnalyzer::analyze(&contract(TargetPlatform::Solidity)).vulnerabilities
    {
        let kind = format!("{:?}", vulnerability.vulnerability_type);
        assert!(all.contains(&kind), "{kind}: {all}");
    }
    for part in [
        "**High** withdraw writes balances after an external call [WRITE\\_AFTER\\_CALL] (line 8)",
        "**Critical** anyone can change owner through claim [UNPROTECTED\\_ROLE] (line 10)",
        "- model: switched off",
    ] {
        assert!(all.contains(part), "{part}: {all}");
    }
    // 0.1.6 claimed these for every contract.
    for claim in ["Machine Learning", "Flash loan attacks", "✓"] {
        assert!(!all.contains(claim), "{claim}");
    }
}

#[test]
fn a_model_that_is_missing_or_fails_makes_no_report() {
    let wanted = config(true, true, true);
    let error = report(TargetPlatform::Solidity, &wanted, None).unwrap_err();
    assert!(error.is_not_configured(), "{error}");
    let error = ContractGenerator::new(TargetPlatform::Solidity)
        .generate_ai_vuln_detection(
            &contract(TargetPlatform::Solidity),
            &AiVulnDetectionConfig::default(),
        )
        .unwrap_err();
    assert!(error.is_not_configured(), "{error}");
    let broken = Fixed(Err(ChainError::GenerationError(String::new())));
    let error = report(TargetPlatform::Solidity, &wanted, Some(&broken)).unwrap_err();
    assert!(error.to_string().contains("no answer"), "{error}");
}

#[test]
fn the_threshold_applies_to_the_model() {
    let finding = |title: &str, severity, confidence| {
        ModelFinding::new(title, "why\n## Heading", severity, confidence).unwrap()
    };
    let model = Fixed(Ok(vec![
        finding("exact", Severity::Low, 75),
        finding("below", Severity::Critical, 74),
        finding("sure", Severity::High, 99),
    ]));
    let text = report(
        TargetPlatform::Solidity,
        &config(false, true, false),
        Some(&model),
    )
    .unwrap();
    assert!(text.contains("### Model: fixed \\<b\\>\n"), "{text}");
    assert!(text.contains("1 of 3 findings are left out"), "{text}");
    assert!(!text.contains("below ["), "{text}");
    assert!(text.find("sure [confidence 99%]") < text.find("exact [confidence 75%]"));
    assert!(!text.contains("\n## Heading"), "{text}");
    assert!(text.contains("- pattern rules: switched off"));
}

#[test]
fn what_was_not_analysed_is_said() {
    let text = report(TargetPlatform::Move, &config(true, false, true), None).unwrap();
    assert!(text.contains("structural analysis: the source is not Solidity that it can read"));
    assert!(text.contains("they read Solidity only"));
    // Solidity is no Move.
    assert!(text.contains("- rules for the language: "), "{text}");
    assert!(report(TargetPlatform::Solidity, &config(false, false, false), None).is_err());
    let mut high = config(true, false, false);
    high.confidence_threshold = 101;
    assert!(report(TargetPlatform::Solidity, &high, None).is_err());
}
