//! What the generators for assets, regulations and development tools
//! pretended in 0.1.6. The tests use its public interface only, and every
//! one of them failed on it.

use legalis_chain::*;
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};

fn solidity() -> ContractGenerator {
    ContractGenerator::new(TargetPlatform::Solidity)
}

fn support(effect: Effect) -> Statute {
    Statute::new("adult-support", "Support for adults", effect).with_precondition(Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value: 18,
    })
}

/// A source without its comments.
fn code(source: &str) -> String {
    source
        .lines()
        .map(|line| match line.find("//") {
            Some(at) if !line[..at].ends_with(':') => &line[..at],
            _ => line,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A function of a contract, from its head to its end, without comments.
#[track_caller]
fn function(source: &str, name: &str) -> String {
    let source = code(source);
    let at = source
        .find(&format!("function {name}("))
        .unwrap_or_else(|| panic!("no function {name}"));
    let rest = &source[at..];
    rest[..rest.find("\n    }").unwrap()].to_string()
}

/// The first text comes before the second one, and both are there.
#[track_caller]
fn in_order(text: &str, first: &str, second: &str) {
    let first_at = text.find(first).unwrap_or_else(|| panic!("no {first}"));
    let second_at = text.rfind(second).unwrap_or_else(|| panic!("no {second}"));
    assert!(first_at < second_at, "{second} is before {first}");
}

fn private(effect: Effect, hide_effects: bool) -> ChainResult<GeneratedContract> {
    solidity().generate_private_statute_contract(
        &support(effect),
        &PrivateStatuteConfig {
            hide_effects,
            ..PrivateStatuteConfig::default()
        },
    )
}

/// The commitment was stored without any proof about it, and an effect of
/// any kind only named in an event.
#[test]
fn a_private_statute_binds_the_proof_and_applies_its_effect() {
    let grant = private(Effect::new(EffectType::Grant, "Support"), false).unwrap();
    let execute = function(&grant.source, "executePrivate");
    for bound in ["nullifier", "factsCommitment", "beneficiary", "timestamp"] {
        in_order(&execute, bound, "_verify(");
        assert!(
            execute[execute.find("inputs[").unwrap()..].contains(bound),
            "{bound}"
        );
    }
    in_order(&execute, "_verify(", "nullifiers[nullifier] = true;");
    in_order(&execute, "_verify(", "entitled[beneficiary] = true;");

    let revoke = private(Effect::new(EffectType::Revoke, "Licence"), false).unwrap();
    let execute = function(&revoke.source, "executePrivate");
    assert!(!code(&revoke.source).contains("entitled"));
    in_order(&execute, "_verify(", "effectApplied[beneficiary] = true;");

    let pay = Effect::new(EffectType::MonetaryTransfer, "Support")
        .with_parameter("amount", "0.5")
        .with_parameter("currency", "ETH");
    let paid = private(pay.clone(), false).unwrap();
    let execute = function(&paid.source, "executePrivate");
    in_order(
        &execute,
        "nullifiers[nullifier] = true;",
        "_pay(beneficiary);",
    );
    assert!(code(&paid.source).contains("PAYMENT = 500000000000000000;"));
    assert!(function(&paid.source, "_pay").contains(".call{value: PAYMENT}"));

    // A payment shows its recipient, and one without an amount is none.
    assert!(private(pay, true).is_err());
    assert!(private(Effect::new(EffectType::MonetaryTransfer, "Support"), false).is_err());
}

/// Every test that a suite names, with what it runs.
fn blocks(suite: &str) -> Vec<&str> {
    let starts: Vec<usize> = suite
        .match_indices("it(\"")
        .map(|(at, _)| at)
        .chain([suite.len()])
        .collect();
    starts.windows(2).map(|w| &suite[w[0]..w[1]]).collect()
}

/// The suites had tests with an empty body.
#[test]
fn every_generated_security_test_checks_something() {
    for platform in [TargetPlatform::Solidity, TargetPlatform::Vyper] {
        let generator = ContractGenerator::new(platform);
        let contract = generator
            .generate(&support(Effect::new(EffectType::Grant, "Support")))
            .unwrap();
        for suite in [
            generator.generate_security_test_suite(&contract).unwrap(),
            generator.generate_compilation_tests(&contract).unwrap(),
            generator
                .generate_deployment_simulation_tests(&contract)
                .unwrap(),
        ] {
            let suite = code(&suite);
            let tests = blocks(&suite);
            assert!(!tests.is_empty(), "{suite}");
            for test in tests {
                assert!(test.contains("expect("), "{platform:?}: {test}");
            }
        }
    }
}

/// `checkEligibility(user)` is no function of the contract, whose check
/// takes the age.
#[test]
fn a_gas_benchmark_calls_what_the_contract_has() {
    let generator = solidity();
    let contract = generator
        .generate(&support(Effect::new(EffectType::Grant, "Support")))
        .unwrap();
    let suite = code(&generator.generate_gas_benchmarks(&contract).unwrap());
    assert!(suite.contains("checkEligibility(uint256)"), "{suite}");
    assert!(suite.contains("[18n]"), "{suite}");
    assert!(!suite.contains("checkEligibility(user"), "{suite}");
    // Nothing of the contract is measured against a number that nobody chose.
    assert!(!suite.contains("150000"), "{suite}");
}

/// Both functions had only a comment in their body.
#[test]
fn a_gradual_liquidation_sells_collateral() {
    let config = LiquidationCascadeConfig {
        circuit_breaker: true,
        max_liquidation_per_block: 10,
        price_impact_threshold: 5,
        emergency_pause: true,
        gradual_liquidation: true,
    };
    let contract = solidity()
        .generate_liquidation_cascade_prevention(&config)
        .unwrap();
    let source = &contract.source;
    let start = function(source, "startGradualLiquidation");
    in_order(&start, "Position is healthy", "_startTranche(");
    let sell = function(source, "_sell");
    in_order(
        &sell,
        "position.debt -= payment;",
        "_pull(debtToken, payment);",
    );
    in_order(
        &sell,
        "position.collateral -= sold;",
        "collateralToken.safeTransfer(msg.sender, sold);",
    );
    // A pause that is reverted in the same call never was.
    let pause = &sell[sell.find("_pause();").unwrap()..];
    assert!(!pause.contains("revert"));
    // The total was a number that the owner set.
    assert!(!code(source).contains("function updateTotalCollateral("));

    for (block, impact) in [(0, 5), (101, 5), (10, 0), (10, 101)] {
        let config = LiquidationCascadeConfig {
            max_liquidation_per_block: block,
            price_impact_threshold: impact,
            ..config.clone()
        };
        let made = solidity().generate_liquidation_cascade_prevention(&config);
        assert!(made.is_err(), "{block} {impact}");
    }
}

fn kyc(verification_level: u8) -> ChainResult<GeneratedContract> {
    solidity().generate_kyc_aml_contract(&KycAmlConfig {
        verification_level,
        address_verification: true,
        source_of_funds: true,
        pep_screening: true,
        sanctions_screening: true,
        transaction_monitoring: true,
        suspicious_activity_reporting: true,
    })
}

/// Anybody could record transactions of anybody, and so have an account
/// flagged.
#[test]
fn only_a_monitor_records_transactions() {
    let source = kyc(2).unwrap().source;
    let monitor = function(&source, "monitorTransaction");
    in_order(&monitor, "onlyRole(MONITOR_ROLE)", "dailyVolume += amount;");
    // A user who never pauses for a day never came to a new day.
    assert!(!monitor.contains("lastTransactionTime + 1 days"));
    // The limits were an "example".
    assert!(!code(&source).contains("10000 * 10**18"));
    assert!(function(&source, "isKycVerified").contains("RiskLevel.Prohibited"));

    for verification_level in [0, 6] {
        assert!(kyc(verification_level).is_err(), "{verification_level}");
    }
}

const HOLDER: &str = "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed";
const NOBODY: &str = "0x0000000000000000000000000000000000000000";

/// OpenZeppelin 5 has no `ERC20Snapshot` and no `security/`: the sources
/// that imported them did not compile.
#[test]
fn contracts_import_what_openzeppelin_has() {
    let generator = solidity();
    let token = generator.generate_token(&TokenConfig {
        snapshot: true,
        ..TokenConfig::default()
    });
    let token = token.unwrap().source;
    assert!(!token.contains("ERC20Snapshot"));
    assert!(function(&token, "snapshot").contains("onlyOwner"));
    assert!(token.contains("function balanceOfAt("));
    for contract in [
        generator.generate_bridge(&BridgeConfig {
            supported_tokens: vec![HOLDER.to_string()],
            ..BridgeConfig::default()
        }),
        generator.generate_treasury(&TreasuryConfig::default()),
    ] {
        assert!(!contract.unwrap().source.contains("contracts/security/"));
    }
}

/// The base URI was dropped, and without `mintable` no NFT could ever exist.
#[test]
fn a_collection_has_its_tokens_and_their_address() {
    let config = TokenConfig {
        standard: TokenStandard::Erc721,
        mintable: true,
        base_uri: Some("https://example.org/deeds/".to_string()),
        ..TokenConfig::default()
    };
    let source = solidity().generate_token(&config).unwrap().source;
    assert!(source.contains("return \"https://example.org/deeds/\";"));
    let barren = TokenConfig {
        mintable: false,
        ..config
    };
    assert!(solidity().generate_token(&barren).is_err());
}

/// Vyper initialises no storage variable at its declaration, and `mint`
/// asked for an owner that was not declared.
#[test]
fn a_vyper_token_compiles() {
    let source = ContractGenerator::new(TargetPlatform::Vyper)
        .generate_token(&TokenConfig {
            mintable: true,
            ..TokenConfig::default()
        })
        .unwrap()
        .source;
    assert!(source.contains("name: public(constant(String["));
    assert!(source.contains("\nowner: public(address)"));
    assert!(source.contains("self.owner = msg.sender"));
}

/// The delay and the token of the configuration were not in the contract.
#[test]
fn a_dao_has_its_delay_and_its_token() {
    let config = DaoConfig {
        governance_token: HOLDER.to_string(),
        execution_delay: 86_400,
        ..DaoConfig::default()
    };
    let source = solidity().generate_dao(&config).unwrap().source;
    assert!(source.contains("EXECUTION_DELAY = 86400"));
    assert!(source.contains("getMinDelay() >= EXECUTION_DELAY"));
    assert!(source.contains(&format!("IVotes({HOLDER})")));
    for quorum_percentage in [0, 101] {
        let config = DaoConfig {
            quorum_percentage,
            ..DaoConfig::default()
        };
        assert!(solidity().generate_dao(&config).is_err());
    }
}

/// One key released everything, and the "fees" could be all that was locked.
#[test]
fn a_bridge_needs_its_validators_and_keeps_what_is_locked() {
    let config = BridgeConfig {
        supported_tokens: vec![HOLDER.to_string()],
        ..BridgeConfig::default()
    };
    let source = solidity().generate_bridge(&config).unwrap().source;
    let release = function(&source, "releaseTokens");
    assert!(!release.contains("onlyOwner"));
    in_order(&release, "_requireSigned(", "safeTransfer(");
    let fees = function(&source, "withdrawFees");
    in_order(&fees, "collectedFees[token] = 0;", "safeTransfer(");

    let same = BridgeConfig {
        destination_chain_id: 1,
        ..config.clone()
    };
    assert!(solidity().generate_bridge(&same).is_err());
    let all = BridgeConfig {
        fee_basis_points: 10_000,
        ..config
    };
    assert!(solidity().generate_bridge(&all).is_err());
}

/// Two approvals were needed and one approver was there; tokens left the
/// treasury without any.
#[test]
fn a_treasury_has_approvers_and_no_way_around_them() {
    let source = solidity()
        .generate_treasury(&TreasuryConfig::default())
        .unwrap()
        .source;
    assert!(source.contains("constructor(address[] memory approvers)"));
    assert!(source.contains("approvers.length >= REQUIRED_APPROVALS"));
    assert!(!source.contains("function withdrawToken("));
    assert!(function(&source, "withdraw").contains("amount < multiApprovalThreshold"));
}

/// After a revocation what had vested stayed in the contract for ever, and
/// the default beneficiary is nobody.
#[test]
fn what_has_vested_stays_with_the_beneficiary() {
    let config = VestingConfig {
        beneficiary: HOLDER.to_string(),
        ..VestingConfig::default()
    };
    let source = solidity().generate_vesting(&config).unwrap().source;
    assert!(!function(&source, "release").contains("Vesting revoked"));
    assert!(source.contains("if (revoked[token])"));
    let unnamed = VestingConfig {
        beneficiary: NOBODY.to_string(),
        ..VestingConfig::default()
    };
    let source = solidity().generate_vesting(&unnamed).unwrap().source;
    assert!(source.contains("require(holder != address(0)"));
    let backwards = VestingConfig {
        cliff_duration: 2,
        duration: 1,
        ..config
    };
    assert!(solidity().generate_vesting(&backwards).is_err());
}

/// Chains that the generator did not know were left out without a word, and
/// a script upgraded the proxy `undefined`.
#[test]
fn scripts_do_not_pass_over_what_is_missing() {
    let contract = solidity()
        .generate(&support(Effect::new(EffectType::Grant, "Support")))
        .unwrap();
    let chains = ["ethereum", "atlantis"];
    let config = solidity().generate_cross_chain_config(&contract, &chains);
    assert!(config.unwrap_err().to_string().contains("atlantis"));
    let script = solidity()
        .generate_upgrade_script(&contract, ProxyPattern::Uups)
        .unwrap();
    assert!(script.contains("throw new Error("));
}
