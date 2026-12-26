//! What 0.1.6 pretended about contracts that hold funds or registers, about
//! the tests for them, and about its look at the security of a source. The
//! tests use its public interface only, and every one of them failed on it.

use legalis_chain::*;

fn solidity() -> ContractGenerator {
    ContractGenerator::new(TargetPlatform::Solidity)
}

fn given(name: &str, source: &str, platform: TargetPlatform) -> GeneratedContract {
    GeneratedContract {
        name: name.to_string(),
        source: source.to_string(),
        platform,
        abi: None,
        deployment_script: None,
    }
}

/// Without comments, empty lines and indentation.
fn code(text: &str) -> String {
    text.lines()
        .map(|line| line.split("//").next().unwrap_or_default().trim())
        .filter(|line| !line.is_empty() && !line.starts_with(['*', '/']))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The code of a function, with its head.
fn body(source: &str, name: &str) -> String {
    let head = format!("function {name}(");
    let at = source
        .find(&head)
        .unwrap_or_else(|| panic!("no {head}: {source}"));
    let rest = &source[at..];
    code(&rest[..rest.find("\n    }\n").unwrap_or(rest.len())])
}

/// The kinds of finding with their lines.
fn found(contract: &GeneratedContract) -> Vec<(VulnerabilityType, Option<usize>)> {
    SecurityAnalyzer::analyze(contract)
        .vulnerabilities
        .into_iter()
        .map(|v| (v.vulnerability_type, v.line))
        .collect()
}

#[test]
fn an_owner_in_the_source_protects_nothing_by_itself() {
    let contract = given(
        "Till",
        "pragma solidity ^0.8.20;\ncontract Till {\n    address public owner;\n    constructor() { owner = msg.sender; }\n    function pay(address payable to, uint256 amount) external {\n        to.transfer(amount);\n    }\n}\n",
        TargetPlatform::Solidity,
    );
    assert!(found(&contract).contains(&(VulnerabilityType::AccessControl, Some(5))));
}

#[test]
fn a_verifier_that_accepts_everything_is_a_finding() {
    let sources = [
        (
            TargetPlatform::Solidity,
            "pragma solidity ^0.8.20;\ncontract Gate {\n    address owner;\n    function verifyProof(bytes calldata proof) external pure returns (bool) {\n        return true;\n    }\n}\n",
        ),
        (
            TargetPlatform::Vyper,
            "# @version ^0.3.10\nowner: address\n@external\ndef verify_proof(proof: Bytes[64]) -> bool:\n    return True\n",
        ),
        (
            TargetPlatform::CosmWasm,
            "const OWNER: u8 = 1;\npub fn verify_proof(proof: &[u8]) -> bool {\n    true\n}\n",
        ),
        (
            TargetPlatform::Move,
            "module a::gate {\n    // owner\n    public fun verify_proof(proof: vector<u8>): bool {\n        true\n    }\n}\n",
        ),
        (
            TargetPlatform::Clarity,
            ";; owner\n(define-public (verify-proof (proof (buff 64)))\n  (ok true))\n",
        ),
    ];
    for (platform, source) in sources {
        assert!(
            found(&given("Gate", source, platform))
                .iter()
                .any(|(kind, line)| *kind == VulnerabilityType::AccessControl && line.is_some()),
            "{platform:?}"
        );
    }
}

#[test]
fn a_comment_is_no_finding_and_no_defence() {
    let safe = "pragma solidity ^0.8.20;\n// send( transfer( oracle swap liquidate balanceOf\ncontract Note {\n    uint256 public constant YEAR = 2026;\n}\n";
    assert_eq!(found(&given("Note", safe, TargetPlatform::Solidity)), []);
    let reentrant = "pragma solidity ^0.8.20;\n// CEI pattern, ReentrancyGuard, nonReentrant\ncontract Bank {\n    mapping(address => uint256) balances;\n    address owner;\n    function withdraw() external {\n        (bool success, ) = msg.sender.call{value: balances[msg.sender]}(\"\");\n        require(success);\n        balances[msg.sender] = 0;\n    }\n}\n";
    assert!(
        found(&given("Bank", reentrant, TargetPlatform::Solidity))
            .iter()
            .any(|(kind, _)| matches!(
                kind,
                VulnerabilityType::Reentrancy | VulnerabilityType::CrossContractReentrancy
            ))
    );
}

#[test]
fn a_circuit_that_constrains_nothing_is_a_finding() {
    let source = "pragma circom 2.0.0;\n// owner\ntemplate Check() {\n    signal input age;\n    signal output eligible;\n    eligible <-- age >= 18 ? 1 : 0;\n}\ncomponent main = Check();\n";
    assert!(!found(&given("Check", source, TargetPlatform::Circom)).is_empty());
}

fn mev(commit_reveal: bool) -> String {
    solidity()
        .generate_mev_protection(&MevProtectionConfig {
            name: "Router".to_string(),
            sandwich_protection: true,
            frontrun_protection: true,
            max_slippage_bps: 50,
            commit_reveal,
            min_block_delay: 2,
        })
        .unwrap()
        .source
}

#[test]
fn a_protected_swap_swaps() {
    for source in [mev(false), mev(true)] {
        let text = code(&source);
        assert!(!text.contains("return amountIn;"), "{source}");
        assert!(text.contains("swapExactTokensForTokens"), "{source}");
        assert!(text.contains("transferFrom") || text.contains("safeTransferFrom"));
        // The output is measured, and the bound comes from outside the pool.
        assert!(text.contains("balanceOf(") && text.contains("latestRoundData"));
    }
}

#[test]
fn a_hidden_order_cannot_be_sent_in_the_open() {
    let source = mev(true);
    assert!(!source.contains("function swap("), "{source}");
}

fn breaker() -> String {
    solidity()
        .generate_circuit_breaker(&CircuitBreakerConfig::default())
        .unwrap()
        .source
}

#[test]
fn only_the_operator_of_a_breaker_moves_its_funds() {
    let execute = body(&breaker(), "execute");
    let head = execute.split('{').next().unwrap();
    assert!(
        head.contains("onlyOwner") || head.contains("only"),
        "{execute}"
    );
}

#[test]
fn a_breaker_that_trips_stays_tripped() {
    let source = code(&breaker());
    // The old one set the flag and reverted, which cleared the flag again.
    for (at, _) in source.match_indices("circuitBroken = true;") {
        let rest = &source[at..];
        let block = &rest[..rest.find('}').unwrap()];
        assert!(!block.contains("revert("), "{block}");
    }
}

#[test]
fn a_vyper_target_gets_vyper() {
    let generator = ContractGenerator::new(TargetPlatform::Vyper);
    let contracts = [
        generator.generate_circuit_breaker(&CircuitBreakerConfig::default()),
        generator.generate_mev_protection(&MevProtectionConfig::default()),
    ];
    for contract in contracts.into_iter().flatten() {
        assert!(
            !contract.source.contains("pragma solidity"),
            "{}",
            contract.source
        );
    }
}

fn eligible() -> GeneratedContract {
    let mut statute = legalis_core::Statute::new(
        "relief",
        "Relief",
        legalis_core::Effect::new(legalis_core::EffectType::Grant, "Relief"),
    );
    statute.preconditions = vec![legalis_core::Condition::Age {
        operator: legalis_core::ComparisonOp::GreaterOrEqual,
        value: 65,
    }];
    solidity().generate(&statute).unwrap()
}

#[test]
fn a_kontrol_proof_is_about_the_contract() {
    let spec = solidity().generate_kontrol_spec(&eligible()).unwrap();
    assert!(!spec.contains("G' >=Int 0"), "{spec}");
    assert!(
        spec.contains("checkEligibility") && spec.contains("65"),
        "{spec}"
    );
}

#[test]
fn chaos_calls_the_contract() {
    let tests = solidity().generate_chaos_tests(&eligible()).unwrap();
    let text = code(&tests);
    assert!(
        text.contains("checkEligibility(") && text.contains("applyEffect("),
        "{tests}"
    );
    assert!(text.contains("assert"), "{tests}");
}

#[test]
fn a_plasma_exit_needs_an_inclusion_proof() {
    let source = solidity().generate_plasma_contract("Fast").unwrap().source;
    let exit = body(&source, "startExit");
    assert!(exit.contains("roof"), "{exit}");
    assert!(code(&source).contains("keccak256("), "{source}");
    assert!(source.contains("function deposit(") && source.contains("function finalizeExit("));
    assert!(source.contains("function challenge"));
}

#[test]
fn a_dna_match_needs_a_signature() {
    let source = solidity()
        .generate_dna_identity_contract(
            "Profile",
            &DnaIdentityConfig {
                ancestry_verification: true,
                ..DnaIdentityConfig::default()
            },
        )
        .unwrap()
        .source;
    for name in ["verifyDna", "verifyAncestry"] {
        let text = body(&source, name);
        assert!(!text.contains("return true;"), "{text}");
        assert!(text.contains("_requireAttested("), "{text}");
    }
}

#[test]
fn a_bridged_asset_is_locked_and_announced() {
    let source = solidity()
        .generate_metaverse_portability_contract(
            "Portal",
            &MetaversePortabilityConfig {
                bridge_enabled: true,
                ..MetaversePortabilityConfig::default()
            },
        )
        .unwrap()
        .source;
    let bridge = body(&source, "bridgeAsset");
    assert!(bridge.contains("ransferFrom("), "{bridge}");
    assert!(bridge.contains(".sendMessage"), "{bridge}");
    // The admin could free an asset that also lived on the other side.
    assert!(!source.contains("function unlockAsset("), "{source}");
}

#[test]
fn a_life_event_carries_out_its_action_once() {
    let source = solidity()
        .generate_life_event_trigger_contract(
            "Will",
            &LifeEventTriggerConfig {
                event_type: LifeEventType::Death,
                auto_execute: true,
                require_attestations: true,
                min_attestations: 2,
            },
        )
        .unwrap()
        .source;
    let text = code(&source);
    assert!(
        text.contains(".call{value:") || text.contains("safeTransfer("),
        "{source}"
    );
    // One attestor alone reached the number that was asked for.
    let attest = body(&source, "attestEvent");
    assert!(attest.contains("Already attested"), "{attest}");
}

#[test]
fn a_carbon_credit_is_verified_by_its_verifier_and_retired_by_its_holder() {
    let source = solidity()
        .generate_carbon_credit_contract("Credits", &CarbonCreditConfig::default())
        .unwrap()
        .source;
    let verify = body(&source, "verifyCredit");
    assert!(verify.contains("_requireAttested("), "{verify}");
    let retire = body(&source, "retireCredit");
    assert!(retire.contains("[msg.sender]"), "{retire}");
    assert!(source.contains("function transferCredit("));
}

#[test]
fn materials_go_through_their_stages_in_order() {
    let source = solidity()
        .generate_circular_economy_contract("Loop", &CircularEconomyConfig::default())
        .unwrap()
        .source;
    let update = body(&source, "updateStage");
    assert!(update.contains("msg.sender"), "{update}");
    assert!(update.contains("require(_follows("), "{update}");
}

#[test]
fn nobody_rates_an_avatar_at_will() {
    let source = solidity()
        .generate_avatar_rights_contract("Persona", &AvatarRightsConfig::default())
        .unwrap()
        .source;
    let rate = body(&source, "updateReputation");
    assert!(rate.contains("isRater[msg.sender]"), "{rate}");
    assert!(source.contains("MAX_REPUTATION_CHANGE"), "{source}");
}
