//! What the generators of 0.1.6 pretended. The tests use its
//! public interface only, and every one of them failed on it.

use legalis_chain::*;
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};

fn statute(id: &str, title: &str, conditions: Vec<Condition>) -> Statute {
    let mut statute = Statute::new(id, title, Effect::new(EffectType::Grant, "Support"));
    statute.preconditions = conditions;
    statute
}

fn attribute(key: &str) -> Condition {
    Condition::HasAttribute {
        key: key.to_string(),
    }
}

fn solidity() -> ContractGenerator {
    ContractGenerator::new(TargetPlatform::Solidity)
}

const TARGETS: [TargetPlatform; 24] = [
    TargetPlatform::Solidity,
    TargetPlatform::RustWasm,
    TargetPlatform::Ink,
    TargetPlatform::Vyper,
    TargetPlatform::Move,
    TargetPlatform::Cairo,
    TargetPlatform::CosmWasm,
    TargetPlatform::Ton,
    TargetPlatform::Teal,
    TargetPlatform::Sway,
    TargetPlatform::Clarity,
    TargetPlatform::Noir,
    TargetPlatform::Leo,
    TargetPlatform::Circom,
    TargetPlatform::ZkSyncEra,
    TargetPlatform::Base,
    TargetPlatform::ArbitrumStylus,
    TargetPlatform::Solana,
    TargetPlatform::PolygonZkEvm,
    TargetPlatform::Scroll,
    TargetPlatform::Linea,
    TargetPlatform::PolkadotAssetHub,
    TargetPlatform::AvalancheSubnet,
    TargetPlatform::Near,
];

/// A source without comments and without what is between double quotes.
fn code(platform: TargetPlatform, source: &str) -> String {
    let marker = match platform {
        TargetPlatform::Vyper => "#",
        TargetPlatform::Ton | TargetPlatform::Clarity => ";;",
        _ => "//",
    };
    source
        .lines()
        .map(|line| {
            let line = line.split(marker).next().unwrap_or_default();
            line.split('"').step_by(2).collect::<Vec<_>>().join("\"\"")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Two statutes with different conditions must not become the same code: a
/// constant or a comment in place of the check would make them so.
#[test]
fn a_condition_is_checked_or_refused_on_every_target() {
    for platform in TARGETS {
        let generate = |months| {
            ContractGenerator::new(platform).generate(&statute(
                "support",
                "Support",
                vec![Condition::ResidencyDuration {
                    operator: ComparisonOp::GreaterOrEqual,
                    months,
                }],
            ))
        };
        if let (Ok(a), Ok(b)) = (generate(24), generate(36)) {
            assert_ne!(
                code(platform, &a.source),
                code(platform, &b.source),
                "{platform:?} does not check the condition"
            );
        }
    }
}

/// The nested part decides here, so it must be in the code.
#[test]
fn nested_conditions_are_checked_or_refused_on_every_target() {
    let age = |value| {
        Box::new(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value,
        })
    };
    for platform in TARGETS {
        let generate = |value| {
            let income = Box::new(Condition::Income {
                operator: ComparisonOp::LessThan,
                value: 1000,
            });
            ContractGenerator::new(platform).generate(&statute(
                "support",
                "Support",
                vec![Condition::Or(
                    Box::new(Condition::And(age(value), income)),
                    age(65),
                )],
            ))
        };
        if let (Ok(a), Ok(b)) = (generate(18), generate(21)) {
            assert_ne!(
                code(platform, &a.source),
                code(platform, &b.source),
                "{platform:?} does not check the nested condition"
            );
        }
    }
}

#[test]
fn a_condition_that_only_a_person_can_judge_is_refused_on_every_target() {
    let custom = Condition::Custom {
        description: "is of good character".to_string(),
    };
    let nested = Condition::Or(
        Box::new(custom.clone()),
        Box::new(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        }),
    );
    for platform in TARGETS {
        for condition in [&custom, &nested] {
            let result = ContractGenerator::new(platform).generate(&statute(
                "support",
                "Support",
                vec![condition.clone()],
            ));
            assert!(result.is_err(), "{platform:?}: {}", result.unwrap().source);
        }
    }
}

#[test]
fn a_title_does_not_become_code_on_any_target() {
    for platform in TARGETS {
        let source = ContractGenerator::new(platform)
            .generate(&statute(
                "support",
                "Support\nINJECTED();\n*/ INJECTED(); /*",
                Vec::new(),
            ))
            .unwrap()
            .source;
        assert!(
            !code(platform, &source).contains("INJECTED"),
            "{platform:?}: {source}"
        );
    }
}

/// Text that no verifier can hold: the marks of 0.1.6 where a check should
/// have been.
fn assert_verifies(contract: &GeneratedContract, check: &str) {
    let source = &contract.source;
    for pretence in [
        "return true; //",
        "= true; //",
        "= 50; //",
        "return 50;",
        "(true, 85)",
    ] {
        assert!(!source.contains(pretence), "{pretence}: {source}");
    }
    assert!(source.contains(check), "no {check}: {source}");
}

#[test]
fn proofs_are_verified() {
    let generator = solidity();
    let support = statute("support", "Support", vec![attribute("resident")]);
    let proof = ".verifyProof(";
    assert_verifies(
        &generator
            .generate_zk_privacy(&ZkProofConfig::default())
            .unwrap(),
        proof,
    );
    assert_verifies(&generator.generate_rollup_helper("Batch").unwrap(), proof);
    assert_verifies(
        &generator
            .generate_ssi_contract("Identity", &SsiConfig::default())
            .unwrap(),
        proof,
    );
    assert_verifies(
        &generator
            .generate_recursive_proof_verifier(&support, &RecursiveProofConfig::default())
            .unwrap(),
        proof,
    );
    assert_verifies(
        &generator
            .generate_quantum_resistant_contract("Vault", &QuantumResistantConfig::default())
            .unwrap(),
        "pqVerifier.verify(",
    );
    assert!(generator.generate_zkstark_verifier(&support).is_err());
}

#[test]
fn findings_are_signed_by_an_oracle() {
    let generator = solidity();
    let signature = "ecrecover(";
    assert_verifies(
        &generator
            .generate_dna_identity_contract("Dna", &DnaIdentityConfig::default())
            .unwrap(),
        signature,
    );
    assert_verifies(
        &generator
            .generate_biometric_contract("Gate", &BiometricConfig::default())
            .unwrap(),
        signature,
    );
    assert_verifies(
        &generator
            .generate_personal_legal_agent_contract("Agent", &PersonalLegalAgentConfig::default())
            .unwrap(),
        signature,
    );
    assert_verifies(
        &generator
            .generate_ml_risk_assessment_contract("Risk", &MLRiskAssessmentConfig::default())
            .unwrap(),
        "riskScore <= 100",
    );
    assert_verifies(
        &generator
            .generate_predictive_compliance_contract(
                "Watch",
                &PredictiveComplianceConfig::default(),
            )
            .unwrap(),
        "violationRisk <= 100",
    );
}

#[test]
fn a_compliance_monitor_takes_scores_of_its_oracle_and_enforces() {
    let config = ComplianceMonitoringConfig {
        scope: "payments".to_string(),
        rules: Vec::new(),
        model_config: ai_model(),
        alert_threshold: 30,
        monitoring_frequency: 100,
        auto_enforcement: true,
    };
    let contract = solidity()
        .generate_compliance_monitor_contract(&config)
        .expect("a contract");
    has_all(
        &body(&contract, "checkCompliance"),
        &["_requireAttested(", "riskScore <= 100", "suspended = true"],
    );
    assert!(!contract.source.contains("return 0;"));
    let vyper = ContractGenerator::new(TargetPlatform::Vyper)
        .generate_compliance_monitor_contract(&config)
        .expect("a contract");
    has_all(
        &vyper_body(&vyper.source, "check_compliance"),
        &["self.risk_oracle", "self.suspended = True"],
    );
}

#[test]
fn a_model_output_needs_a_proof() {
    let model = AiModelConfig {
        model_id: "risk".to_string(),
        model_type: AiModelType::RiskAssessment,
        input_params: Vec::new(),
        output_type: "uint256".to_string(),
        inference_mode: InferenceMode::OnChain,
        oracle_address: None,
    };
    assert_verifies(
        &solidity().generate_ai_model_contract(&model).unwrap(),
        ".verifyProof(",
    );
}

#[test]
fn circuits_constrain_every_condition() {
    let circuit = |conditions| {
        ContractGenerator::new(TargetPlatform::Circom)
            .generate_zksnark_circuit(
                &statute("support", "Support", conditions),
                &ZkCircuitConfig::default(),
            )
            .unwrap()
            .source
    };
    assert_ne!(
        code(
            TargetPlatform::Circom,
            &circuit(vec![attribute("resident")])
        ),
        code(TargetPlatform::Circom, &circuit(vec![attribute("veteran")]))
    );
}

#[test]
fn both_circuits_constrain_the_threshold_of_the_statute() {
    let generator = ContractGenerator::new(TargetPlatform::Circom);
    for generate in [
        ContractGenerator::generate_zksnark_circuit,
        ContractGenerator::generate_plonk_circuit,
    ] {
        let circuit = |value| {
            let age = Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value,
            };
            let statute = statute("support", "Support", vec![age]);
            let config = ZkCircuitConfig::default();
            generate(&generator, &statute, &config).unwrap().source
        };
        // The title and the comments are the same: the code is what differs.
        assert_ne!(
            code(TargetPlatform::Circom, &circuit(18)),
            code(TargetPlatform::Circom, &circuit(21))
        );
        assert!(code(TargetPlatform::Circom, &circuit(18)).contains("18"));
    }
}

#[test]
fn a_factory_deploys_what_it_announces() {
    let source = ContractGenerator::new(TargetPlatform::Vyper)
        .generate_factory(&["support"])
        .unwrap()
        .source;
    assert!(!source.contains("return empty(address)"), "{source}");
}

#[test]
fn a_name_is_an_identifier_or_refused() {
    let evil = "A { } contract Evil";
    assert!(solidity().generate_lending_protocol(evil).is_err());
    assert!(
        solidity()
            .generate_token(&TokenConfig {
                name: evil.to_string(),
                ..TokenConfig::default()
            })
            .is_err()
    );
}

/// The body of a Solidity function, without comments.
fn body(contract: &GeneratedContract, function: &str) -> String {
    let source: String = contract
        .source
        .lines()
        .map(|line| line.split("//").next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    let start = source
        .find(&format!("function {function}("))
        .unwrap_or_else(|| panic!("no function {function}: {source}"));
    let rest = &source[start..];
    rest[..rest.find("\n    }").unwrap()].to_string()
}

fn has_all(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(text.contains(part), "no {part}: {text}");
    }
}

#[test]
fn an_amm_trades_and_moves_tokens() {
    let contract = solidity().generate_concentrated_liquidity_amm("X").unwrap();
    has_all(&contract.source, &["safeTransferFrom", "safeTransfer("]);
    has_all(&body(&contract, "swap"), &["minAmountOut", "deadline"]);
    has_all(&body(&contract, "addLiquidity"), &["_pull(token0"]);
}

#[test]
fn a_perpetual_position_has_a_price_and_collateral() {
    let contract = solidity().generate_perpetual_futures("X").unwrap();
    let open = body(&contract, "openPosition");
    assert!(!open.contains(", 1000,"), "{open}");
    has_all(&open, &["latestPrice()", "_pull("]);
    has_all(&contract.source, &["latestRoundData", "maxPriceAge"]);
}

#[test]
fn an_option_price_depends_on_the_volatility() {
    let contract = solidity().generate_options_contract("X").unwrap();
    has_all(&body(&contract, "calculatePrice"), &["volatility"]);
    has_all(
        &contract.source,
        &["function writeOption(", "function exercise("],
    );
}

#[test]
fn a_loan_is_paid_out_and_bears_interest() {
    let contract = solidity().generate_lending_protocol("X").unwrap();
    has_all(
        &body(&contract, "borrow"),
        &["accrueInterest()", "safeTransfer("],
    );
    has_all(
        &contract.source,
        &["function repay(", "function liquidate("],
    );
}

#[test]
fn a_yield_aggregator_uses_its_strategies() {
    let contract = solidity().generate_yield_aggregator("X").unwrap();
    has_all(
        &contract.source,
        &[".apy()", "protocol.deposit(", "protocol.withdraw("],
    );
}

#[test]
fn liquid_staking_mints_a_token_and_stakes() {
    let contract = solidity().generate_liquid_staking("X").unwrap();
    has_all(&body(&contract, "stake"), &["_mint("]);
    has_all(
        &contract.source,
        &["depositContract.deposit{value: 32 ether}"],
    );
}

#[test]
fn a_rebase_reads_the_price_itself() {
    let contract = solidity().generate_algorithmic_stablecoin("X").unwrap();
    has_all(
        &body(&contract, "rebase"),
        &["rebase()", "onlyKeeper", "latestPrice()"],
    );
}

#[test]
fn an_asset_is_verified_by_a_signer() {
    let contract = solidity().generate_rwa_tokenization("X").unwrap();
    has_all(
        &body(&contract, "verifyAsset"),
        &["_requireAttested(", "verified = true"],
    );
}

#[test]
fn a_vulnerability_report_states_findings_and_no_imagined_model() {
    let contract = GeneratedContract {
        name: "Old".to_string(),
        source: "pragma solidity ^0.4.0;\ncontract Old { uint n; function f() public { n += 1; } }"
            .to_string(),
        platform: TargetPlatform::Solidity,
        abi: None,
        deployment_script: None,
    };
    // The default configuration asks for a model, and there is none.
    assert!(
        solidity()
            .generate_ai_vuln_detection(&contract, &AiVulnDetectionConfig::default())
            .is_err()
    );
    let config = AiVulnDetectionConfig {
        enable_ml: false,
        ..AiVulnDetectionConfig::default()
    };
    let report = solidity()
        .generate_ai_vuln_detection(&contract, &config)
        .unwrap();
    assert!(report.contains("IntegerOverflow (line 1): "), "{report}");
}

/// The targets whose contract has a function that applies the effect.
const APPLYING: [TargetPlatform; 17] = [
    TargetPlatform::Solidity,
    TargetPlatform::Vyper,
    TargetPlatform::Move,
    TargetPlatform::Cairo,
    TargetPlatform::CosmWasm,
    TargetPlatform::Ton,
    TargetPlatform::Sway,
    TargetPlatform::Clarity,
    TargetPlatform::Leo,
    TargetPlatform::ZkSyncEra,
    TargetPlatform::Base,
    TargetPlatform::ArbitrumStylus,
    TargetPlatform::PolygonZkEvm,
    TargetPlatform::Scroll,
    TargetPlatform::Linea,
    TargetPlatform::AvalancheSubnet,
    TargetPlatform::Near,
];

fn with_effect(effect: Effect) -> Statute {
    Statute::new("support", "Support", effect)
}

fn payment(parameters: &[(&str, &str)]) -> Statute {
    let mut effect = Effect::new(EffectType::MonetaryTransfer, "Housing support");
    for (key, value) in parameters {
        effect = effect.with_parameter(*key, *value);
    }
    with_effect(effect)
}

/// The native coin of a target.
fn coin(platform: TargetPlatform) -> &'static str {
    match platform {
        TargetPlatform::Move => "APT",
        TargetPlatform::Cairo => "STRK",
        TargetPlatform::CosmWasm => "ATOM",
        TargetPlatform::Ton => "TON",
        TargetPlatform::Clarity => "STX",
        TargetPlatform::Leo => "ALEO",
        TargetPlatform::Near => "NEAR",
        _ => "ETH",
    }
}

/// A contract that pays 1 and one that pays 2 cannot be the same.
#[test]
fn a_payment_is_made_on_every_target_that_applies_effects() {
    for platform in APPLYING {
        let source = |amount| {
            let statute = payment(&[("amount", amount), ("currency", coin(platform))]);
            let contract = ContractGenerator::new(platform).generate(&statute);
            code(platform, &contract.unwrap().source)
        };
        assert_ne!(source("1"), source("2"), "{platform:?} pays nothing");
    }
}

/// A foreign currency is paid in a token, or refused; never in the coin of
/// the chain.
#[test]
fn a_payment_in_another_currency_is_not_a_payment_in_the_native_coin() {
    for platform in APPLYING {
        let generate = |amount, currency| {
            let statute = payment(&[("amount", amount), ("currency", currency)]);
            ContractGenerator::new(platform).generate(&statute)
        };
        if let (Ok(a), Ok(b)) = (generate("1000", "JPY"), generate("2000", "JPY")) {
            assert_ne!(
                code(platform, &a.source),
                code(platform, &b.source),
                "{platform:?} pays nothing"
            );
        }
        // Targets that pay in tokens only treat every currency alike.
        if !matches!(platform, TargetPlatform::Cairo | TargetPlatform::CosmWasm)
            && let Ok(token) = generate("1000", "JPY")
        {
            let native = generate("1000", coin(platform));
            if platform != TargetPlatform::AvalancheSubnet {
                assert_ne!(
                    code(platform, &token.source),
                    code(platform, &native.unwrap().source),
                    "{platform:?}"
                );
            }
        }
    }
}

/// Neither an amount that is not stated nor money the beneficiary owes can
/// be paid out.
#[test]
fn a_payment_that_cannot_be_made_is_refused() {
    for platform in APPLYING {
        let coin = coin(platform);
        for parameters in [
            &[][..],
            &[("amount", "a lot"), ("currency", coin)],
            &[("amount", "0"), ("currency", coin)],
            &[("amount", "-5"), ("currency", coin)],
            &[("amount", "5"), ("currency", coin), ("direction", "debit")],
            &[("amount", "5"), ("currency", coin), ("direction", "up")],
            &[("amount", "5"), ("currency", coin), ("type", "Fine")],
        ] {
            let result = ContractGenerator::new(platform).generate(&payment(parameters));
            assert!(
                matches!(result, Err(ChainError::UnsupportedEffect(_))),
                "{platform:?} {parameters:?}"
            );
        }
    }
}

/// Applying an effect changes the state, and a grant is not a revocation.
#[test]
fn every_effect_is_recorded() {
    for platform in APPLYING {
        let source = |kind| {
            let statute = with_effect(Effect::new(kind, "Support"));
            ContractGenerator::new(platform)
                .generate(&statute)
                .unwrap()
                .source
        };
        let (grant, revoke) = (source(EffectType::Grant), source(EffectType::Revoke));
        assert_ne!(
            code(platform, &grant),
            code(platform, &revoke),
            "{platform:?} does the same for both"
        );
        for kind in [
            EffectType::Obligation,
            EffectType::Prohibition,
            EffectType::StatusChange,
            EffectType::Custom,
        ] {
            let source = code(platform, &source(kind.clone())).to_lowercase();
            assert!(
                source.contains("effect_applied")
                    || source.contains("effectapplied[")
                    || source.contains("querymsg::effectapplied")
                    || source.contains("effect-applied"),
                "{platform:?} {kind:?} records nothing: {source}"
            );
        }
    }
}

/// The owner of the contract can be named; nobody else applies the effect.
#[test]
fn the_effect_is_applied_by_the_owner_only() {
    let source = |platform| {
        ContractGenerator::new(platform)
            .generate(&with_effect(Effect::new(EffectType::Grant, "Support")))
            .unwrap()
            .source
    };
    // Was the zero address for ever.
    assert!(source(TargetPlatform::Sway).contains("OWNER: Address"));
    // Was the caller of the constructor, which is the deployer contract.
    assert!(
        source(TargetPlatform::Cairo)
            .contains("fn constructor(ref self: ContractState, owner: ContractAddress")
    );
    // Was a public function: every caller became the owner of a contract.
    assert!(!source(TargetPlatform::Move).contains("public entry fun initialize"));
    // Had no check.
    assert!(source(TargetPlatform::Leo).contains("program_owner()"));
    // Did not say to whom.
    assert!(source(TargetPlatform::Ton).contains("load_msg_addr()"));
}

/// The deployment text passes what the constructors ask for, and the
/// documentation says what a call pays.
#[test]
fn a_contract_is_deployed_with_its_owner_and_documented_with_its_payment() {
    let config = DeploymentConfig {
        network: "testnet".to_string(),
        gas_limit: None,
        gas_price: None,
    };
    let generate = |platform, statute: &Statute| {
        let generator = ContractGenerator::new(platform);
        let contract = generator.generate(statute).unwrap();
        let script = generator
            .generate_deployment_script(&contract, &config)
            .unwrap();
        (generator, contract, script)
    };
    let grant = with_effect(Effect::new(EffectType::Grant, "Support"));
    let yen = payment(&[("amount", "1000"), ("currency", "JPY")]);
    // Called a command that no longer exists, without arguments.
    let (generator, contract, script) = generate(TargetPlatform::Cairo, &grant);
    assert!(script.contains("--constructor-calldata \"$OWNER\"\n"));
    assert!(!script.contains("starknet-compile"));
    let docs = generator.generate_deployment_docs(&contract).unwrap();
    assert!(docs.contains("--constructor-calldata $OWNER\n"));
    let (_, _, script) = generate(TargetPlatform::Cairo, &yen);
    assert!(script.contains("--constructor-calldata \"$OWNER\" \"$PAYMENT_TOKEN\"\n"));
    // Deployed a contract that nobody owned.
    let (_, _, script) = generate(TargetPlatform::Sway, &yen);
    assert!(script.contains("Set OWNER") && script.contains("Set PAYMENT_ASSET"));
    // Only simulated the deployment.
    let (_, _, script) = generate(TargetPlatform::Leo, &grant);
    assert!(script.contains("leo deploy --broadcast"));
    // Named an account called `$NEAR_ACCOUNT`.
    let (_, _, script) = generate(TargetPlatform::Near, &grant);
    assert!(script.contains(r#"new json-args "{\"owner\": \"$OWNER\"}""#));
    assert!(script.contains(r#"OWNER="${OWNER:-$NEAR_ACCOUNT}""#));

    let docs = |platform, statute| {
        ContractGenerator::new(platform)
            .generate_api_docs(statute)
            .unwrap()
    };
    let ether = payment(&[("amount", "1.5"), ("currency", "ETH")]);
    for platform in [TargetPlatform::Solidity, TargetPlatform::Vyper] {
        assert!(docs(platform, &ether).contains("pays the beneficiary 1500000000000000000 wei"));
        assert!(docs(platform, &yen).contains("ERC-20 token"));
        assert!(!docs(platform, &grant).contains("pays"));
    }
}

/// A payment of 1.5 of the coin of each chain: the statement of the language
/// that moves the money, and the sum in the smallest unit, both by hand.
#[test]
fn every_target_moves_the_stated_sum() {
    for platform in APPLYING {
        let (sum, transfer) = match platform {
            TargetPlatform::Vyper => (
                "PAYMENT: public(constant(uint256)) = 1500000000000000000\n",
                "raw_call(beneficiary, b\"\", value=msg.value)",
            ),
            TargetPlatform::Move => (
                "const PAYMENT: u64 = 150000000;",
                "aptos_account::transfer(account, beneficiary, PAYMENT);",
            ),
            TargetPlatform::Ton => (
                "const int PAYMENT = 1500000000;",
                ".store_slice(beneficiary)\n        .store_coins(PAYMENT)",
            ),
            TargetPlatform::Sway => (
                "let amount: u64 = 1500000000;",
                "transfer(applicant, AssetId::base(), amount);",
            ),
            TargetPlatform::Clarity => (
                "(define-constant PAYMENT u1500000)",
                "(try! (stx-transfer? PAYMENT tx-sender applicant))",
            ),
            TargetPlatform::Leo => (
                "const PAYMENT: u64 = 1500000u64;",
                "credits.aleo::transfer_public_as_signer(applicant, PAYMENT)",
            ),
            TargetPlatform::ArbitrumStylus => (
                "U256::from(1500000000000000000_u128)",
                "transfer_eth(self.vm(), beneficiary, payment)?;",
            ),
            TargetPlatform::Near => (
                "NearToken::from_yoctonear(1500000000000000000000000)",
                "Promise::new(beneficiary.clone()).transfer(payment)",
            ),
            // No coin of their own: 1.5 units of a token or denomination,
            // which is 15 / 10 of them.
            TargetPlatform::Cairo => (
                "let mut units: u256 = 15;",
                "token.transfer_from(self.owner.read(), beneficiary, amount)",
            ),
            TargetPlatform::CosmWasm => (".checked_mul(15)", "BankMsg::Send {"),
            TargetPlatform::AvalancheSubnet => (
                "15 * ",
                "abi.encodeWithSignature(\"transferFrom(address,address,uint256)\", owner, beneficiary, amount)",
            ),
            _ => (
                "uint256 public constant PAYMENT = 1500000000000000000;",
                "payable(beneficiary).call{value: PAYMENT}(\"\")",
            ),
        };
        let statute = payment(&[("amount", "1.5"), ("currency", coin(platform))]);
        let source = ContractGenerator::new(platform)
            .generate(&statute)
            .unwrap()
            .source;
        has_all(&source, &[sum, transfer]);
    }
}

/// Three languages have no token transfer here: they refuse a foreign
/// currency, and only they do.
#[test]
fn a_foreign_currency_is_refused_where_no_token_can_be_paid() {
    let statute = payment(&[("amount", "1000"), ("currency", "JPY")]);
    for platform in APPLYING {
        let result = ContractGenerator::new(platform).generate(&statute);
        if matches!(
            platform,
            TargetPlatform::Ton | TargetPlatform::Leo | TargetPlatform::Near
        ) {
            assert!(
                matches!(result, Err(ChainError::UnsupportedEffect(_))),
                "{platform:?}"
            );
        } else {
            assert!(result.is_ok(), "{platform:?}: {result:?}");
        }
    }
}

fn source(name: &str, source: &str) -> GeneratedContract {
    GeneratedContract {
        name: name.to_string(),
        source: source.to_string(),
        platform: TargetPlatform::Solidity,
        abi: None,
        deployment_script: None,
    }
}

#[test]
fn a_storage_check_reads_the_storage() {
    // `b` is the second byte range of slot 0 and `c` lies in slot 1.
    let packed = source(
        "Case",
        "contract Case { uint128 a; uint128 b; mapping(address => uint256) c; }",
    );
    let report = solidity()
        .generate_storage_collision_check(&packed)
        .expect("a report");
    for place in ["| 0 | 16 | Case.b |", "| 1 | 0 | Case.c |"] {
        assert!(report.contains(place), "{place} in {report}");
    }
    // The namespace does not lie where ERC-7201 puts it.
    let misplaced = source(
        "Case",
        "contract Case {
            /// @custom:storage-location erc7201:example.main
            struct Main { uint256 x; }
            bytes32 private constant MAIN = 0x00;
            function _main() private pure returns (Main storage $) { assembly { $.slot := MAIN } }
        }",
    );
    let report = solidity()
        .generate_storage_collision_check(&misplaced)
        .expect("a report");
    assert!(
        report.contains("0x183a6125c38840424c4a85fa12bab2ab606c4b6d0e7cc73c0c06ba5300eab500"),
        "{report}"
    );
}

#[test]
fn a_gap_is_inside_the_contract() {
    let case = source("Case", "contract Case { uint256 a; uint256 b; }");
    let changed = solidity()
        .generate_storage_gaps(&case, 50)
        .expect("a contract");
    let gap = changed.find("uint256[48] private __gap;").expect("a gap");
    assert!(gap < changed.rfind('}').expect("an end"), "{changed}");
}

#[test]
fn a_packing_proposal_fits_the_contract() {
    let case = source("Case", "contract Case { uint128 a; uint256 b; uint128 c; }");
    let report = solidity()
        .generate_storage_packing_optimization(&case)
        .expect("a report");
    assert!(report.contains("3 slots now and 2"), "{report}");
}

#[test]
fn reports_name_what_is_in_the_source() {
    let case = source(
        "Case",
        "contract Case {
    uint256 fee = 5;
    uint256 sum;
    function pay(uint256[] memory amounts) external returns (uint256) {
        for (uint256 i = 0; i < 4; i++) { sum += i * fee; }
        return amounts[0] + sum;
    }
    function _forgotten() private pure returns (uint256) { return 1; }
}",
    );
    let g = solidity();
    for (report, line, finding) in [
        (
            g.generate_loop_unrolling_suggestions(&case),
            "5",
            "4 rounds",
        ),
        (g.generate_dead_code_elimination(&case), "8", "_forgotten"),
        (
            g.generate_calldata_memory_optimization(&case),
            "4",
            "amounts",
        ),
        (g.generate_constant_propagation(&case), "2", "fee"),
    ] {
        let report = report.expect("a report");
        let found = report
            .lines()
            .find(|l| l.contains(finding))
            .unwrap_or_else(|| panic!("{finding} in {report}"));
        assert!(
            found.to_lowercase().contains(&format!("line {line}")),
            "{found}"
        );
    }
}

#[test]
fn a_set_of_contracts_is_compared() {
    let set = [
        source(
            "A",
            "import \"./B.sol\"; import \"./Gone.sol\"; contract A { B b; }",
        ),
        source("B", "import \"./A.sol\"; contract B { A a; }"),
        source(
            "IToken",
            "interface IToken { function send(address to, uint128 amount) external; }",
        ),
        source(
            "Token",
            "contract Token { function send(address to, uint256 amount) external {} }",
        ),
    ];
    let report = solidity()
        .generate_dependency_resolution(&set)
        .expect("a report");
    assert!(report.contains("./Gone.sol"), "{report}");
    assert!(
        report.contains("circular dependency among A, B"),
        "{report}"
    );
    let report = solidity()
        .generate_cross_contract_verification(&set)
        .expect("a report");
    assert!(report.contains("send(address,uint256)"), "{report}");
}

#[test]
fn a_namespace_has_its_slot() {
    let contract = solidity()
        .generate_initializer_pattern("Vault")
        .expect("a contract");
    // Computed with ethers from the formula of ERC-7201.
    assert!(
        contract
            .source
            .contains("0x0a27490a6c28192a9f64e0bce7ee58f61778b54347610e7b2b5cbc99b824c100"),
        "{}",
        contract.source
    );
    // The first version let anybody call it.
    let second = body(&contract, "initializeV2");
    assert!(second.contains("onlyOwner"), "{second}");
}

#[test]
fn tests_call_functions_that_exist() {
    let conditions = vec![Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value: 18,
    }];
    let contract = solidity()
        .generate(&statute("aid", "Aid", conditions))
        .expect("a contract");
    let g = solidity();
    let tests = [
        g.generate_halmos_tests(&contract).expect("tests"),
        g.generate_echidna_tests(&contract).expect("tests"),
        g.generate_foundry_invariant_tests(&contract)
            .expect("tests"),
        g.generate_certora_spec_template(&contract)
            .expect("a specification"),
        g.generate_smt_checker_integration(&contract)
            .expect("a configuration"),
    ];
    for test in &tests {
        assert!(
            !test.contains("setValue") && !test.contains("getValue"),
            "{test}"
        );
        assert!(test.contains("applyEffect"), "{test}");
        assert!(test.contains("age >= 18"), "{test}");
    }
    // Nothing can upgrade a contract whose constructor sets it up.
    assert!(g.generate_upgrade_simulation_tests(&contract).is_err());
    assert!(g.generate_rollback_safety_verification(&contract).is_err());
}

/// Announced a transfer to another chain without calling a bridge.
#[test]
fn a_bridge_adapter_hands_the_tokens_to_its_bridge() {
    for (bridge, call) in [
        ("LayerZero", ".send{value: "),
        ("Wormhole", ".transferTokens{value: "),
        ("CCIP", ".ccipSend{value: "),
    ] {
        let contract = solidity().generate_bridge_adapter(bridge).expect(bridge);
        let source = code(contract.platform, &contract.source);
        assert!(source.contains(call), "{bridge}: {source}");
        let (_, body) = source.split_once("function bridgeToken").expect(bridge);
        let sent = body.find("= _send(bridge, token, amount");
        let announced = body.find("emit TokenBridged");
        assert!(sent.is_some() && sent < announced, "{bridge}: {source}");
        assert!(!source.contains("TokenReceived"), "{bridge}");
    }
    assert!(solidity().generate_bridge_adapter("PigeonPost").is_err());
}

/// Called `setValue` whatever the contract had, checked that a + b = b + a,
/// and had every line on the second version commented out.
#[test]
fn fuzz_and_version_tests_call_the_contract() {
    let conditions = vec![Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value: 18,
    }];
    let g = solidity();
    let contract = g
        .generate(&statute("aid", "Aid", conditions))
        .expect("a contract");
    let properties = g.generate_property_based_tests(&contract).expect("tests");
    let versions = g.generate_comparative_tests(&contract).expect("tests");
    let fork = g.generate_fork_testing_utilities(&contract).expect("tests");
    for test in [&properties, &versions, &fork] {
        let test = code(TargetPlatform::Solidity, test);
        assert!(!test.contains("etValue"), "{test}");
        assert!(!test.contains("sum1"), "{test}");
        assert!(test.contains("applyEffect"), "{test}");
        assert!(test.contains("checkEligibility"), "{test}");
    }
    assert!(properties.contains("age >= 18"), "{properties}");
    let versions = code(TargetPlatform::Solidity, &versions);
    assert!(versions.contains("AidV2"), "{versions}");
    // Nothing to test is an error, not a test that always passes.
    let empty = source("Case", "contract Case { }");
    assert!(g.generate_property_based_tests(&empty).is_err());
    assert!(g.generate_comparative_tests(&empty).is_err());
}

/// Returned its input.
#[test]
fn contracts_are_sorted_by_what_they_need() {
    let user = source("Shop", "import \"./Token.sol\"; contract Shop { Token t; }");
    let middle = source("Token", "import \"./Base.sol\"; contract Token is Base { }");
    let base = source("Base", "contract Base { }");
    let sorted = solidity()
        .deployment_order(&[user, middle, base])
        .expect("an order");
    assert_eq!(sorted, ["Base", "Token", "Shop"]);
    let one = source("A", "import \"./B.sol\"; contract A { B b; }");
    let other = source("B", "import \"./A.sol\"; contract B { A a; }");
    assert!(solidity().deployment_order(&[one, other]).is_err());
}

/// Wrote the name of a contract into scripts and tests as it was.
#[test]
fn a_hostile_contract_name_does_not_reach_a_script() {
    let contract = source(
        "A\"); process.exit(0); //",
        "contract A { address public owner; }",
    );
    let g = solidity();
    for (what, result) in [
        (
            "deployment",
            g.generate_multi_chain_deployment_orchestration(&contract),
        ),
        (
            "state",
            g.generate_cross_chain_state_verification(&contract),
        ),
        ("properties", g.generate_property_based_tests(&contract)),
        ("mutation", g.generate_mutation_tests(&contract)),
        ("fork", g.generate_fork_testing_utilities(&contract)),
        ("coverage", g.generate_coverage_guided_fuzzing(&contract)),
        ("versions", g.generate_comparative_tests(&contract)),
    ] {
        assert!(result.is_err(), "{what}: {result:?}");
    }
}

/// Printed that the deployment was complete after it had failed on every
/// chain, and called chains consistent when none could be read.
#[test]
fn scripts_for_several_chains_do_not_report_failures_as_success() {
    let g = solidity();
    let contract = g
        .generate(&statute("aid", "Aid", vec![]))
        .expect("a contract");
    let deployment = g
        .generate_multi_chain_deployment_orchestration(&contract)
        .expect("a script");
    // The process ended before the verification began.
    assert!(!deployment.contains("setTimeout"), "{deployment}");
    assert!(deployment.contains("failures"), "{deployment}");
    let state = g
        .generate_cross_chain_state_verification(&contract)
        .expect("a script");
    // Not JavaScript.
    assert!(!state.contains("[...]"), "{state}");
    assert!(!state.contains("= null;"), "{state}");
    assert!(state.contains("unreadable"), "{state}");
}

/// Stored what came from another chain under the numbers of its own
/// messages, and did nothing with the payload.
#[test]
fn a_message_from_another_chain_is_delivered_once() {
    let contract = solidity()
        .generate_cross_chain_message_passing("Court")
        .expect("a contract");
    let received = body(&contract, "receiveMessage");
    assert!(!received.contains("messages[messageId] ="), "{received}");
    assert!(received.contains("onCrossChainMessage"), "{received}");
}

/// A condition without a translation has no parameters to list.
#[test]
fn parameters_of_an_untranslatable_condition_are_an_error() {
    let age = Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value: 18,
    };
    let custom = Condition::Custom {
        description: "in good standing".to_string(),
    };
    let g = solidity();
    assert_eq!(
        g.extract_parameters(std::slice::from_ref(&age))
            .expect("parameters"),
        [("age".to_string(), "uint256".to_string())]
    );
    assert!(matches!(
        g.extract_parameters(&[age, custom]),
        Err(ChainError::UnsupportedCondition(_))
    ));
}

const REGISTER: &str = r#"pragma solidity ^0.8.20;
contract Register {
    address owner;
    uint256 total;
    mapping(address => uint256) balances;
    event Paid(address who);
    constructor() { owner = msg.sender; }
    function settle(string memory note) external {
        _book(bytes(note).length);
        (bool ok, ) = msg.sender.call{value: balances[msg.sender]}("");
        require(ok);
        balances[msg.sender] = 0;
    }
    function _book(uint256 amount) internal { total += amount; }
    function rule() external { require(msg.sender == owner); }
    function claim(address next) external { owner = next; }
}
"#;

#[test]
fn a_visualization_shows_the_functions_of_the_contract() {
    let shown = solidity()
        .generate_contract_visualization(
            &source("Register", REGISTER),
            &ContractVisualizationConfig::default(),
        )
        .expect("a drawing");
    for name in ["settle", "_book", "claim", "balances", "total"] {
        assert!(shown.contains(name), "{name} in {shown}");
    }
    // Two contracts are not the same picture.
    let other = solidity()
        .generate_contract_visualization(
            &source(
                "Register",
                "contract Register { function other() external {} }",
            ),
            &ContractVisualizationConfig::default(),
        )
        .expect("a drawing");
    assert!(other.contains("other") && !other.contains("settle"));
}

#[test]
fn an_intent_without_a_model_is_an_error() {
    let error = solidity()
        .generate_natural_language_contract(
            "Lease",
            "Everybody over 18 may apply.",
            &NaturalLanguageContractConfig::default(),
        )
        .expect_err("no model read the text");
    assert!(error.to_string().contains("not configured"), "{error}");
}

#[test]
fn a_clause_contract_reports_no_invented_savings() {
    let contract = solidity()
        .generate_legal_clause_optimization_contract(
            "Clauses",
            &LegalClauseOptimizationConfig::default(),
        )
        .expect("a contract");
    assert!(!contract.source.contains("1000;"), "{}", contract.source);
    let advice = body(&contract, "recommendClause");
    assert!(advice.contains("require("), "{advice}");
    // Only the types of the configuration can be added.
    assert!(body(&contract, "addClause").contains("CLAUSE_TYPES"));
}

#[test]
fn an_audit_reports_what_is_in_the_source() {
    let register = source("Register", REGISTER);
    // The default configuration asks for a model and for a comparison.
    assert!(
        solidity()
            .generate_intelligent_audit(&register, &IntelligentAuditConfig::default())
            .is_err()
    );
    let config = IntelligentAuditConfig {
        ai_powered: false,
        min_severity: AuditSeverity::Info,
        auto_fix: true,
        comparative_analysis: false,
        best_practices: true,
    };
    let audit = |c: &GeneratedContract| {
        solidity()
            .generate_intelligent_audit(c, &config)
            .expect("a report")
    };
    let report = audit(&register);
    for part in [
        "writes balances after an external call",
        "anyone can change owner through claim",
        // The change is in the source that the report returns.
        "function settle(string calldata note)",
    ] {
        assert!(report.contains(part), "{part} in {report}");
    }
    let clean = audit(&source(
        "Clean",
        "contract Clean { function one() external pure returns (uint256) { return 1; } }",
    ));
    assert!(!clean.contains("reentrancy"), "{clean}");
    assert!(!clean.contains("7.5/10"), "{clean}");
}

#[test]
fn a_vote_counts_the_power_of_the_voter_and_execution_acts() {
    let contract = solidity()
        .generate_virtual_governance_contract("World", &VirtualGovernanceConfig::default())
        .expect("a contract");
    has_all(&body(&contract, "castVote"), &["getPastVotes("]);
    has_all(&body(&contract, "executeProposal"), &[".call{value:"]);
}

#[test]
fn review_documents_describe_the_contract() {
    let register = source("Register", REGISTER);
    let threats = solidity()
        .generate_threat_model(&register, &ThreatModelingConfig::default())
        .expect("a threat model");
    // There is no guard, and the entry points have names.
    assert!(!threats.contains("✓"), "{threats}");
    assert!(threats.contains("claim"), "{threats}");
    let playbook = solidity()
        .generate_incident_response_playbook(&register, &IncidentResponseConfig::default())
        .expect("a playbook");
    assert!(!playbook.contains("contract.pause()"), "{playbook}");
    let guide = solidity()
        .generate_audit_preparation_guide(&register, &AuditPreparationConfig::default())
        .expect("a guide");
    assert!(!guide.contains("[External Contract 1]"), "{guide}");
    assert!(guide.contains("settle"), "{guide}");
}

/// The body of a Vyper function, without comments.
fn vyper_body(source: &str, function: &str) -> String {
    let source = code(TargetPlatform::Vyper, source);
    let start = source
        .find(&format!("def {function}("))
        .unwrap_or_else(|| panic!("no function {function}: {source}"));
    let rest = &source[start..];
    rest[..rest.find("\n@").unwrap_or(rest.len())].to_string()
}

fn ai_model() -> AiModelConfig {
    AiModelConfig {
        model_id: "rent".to_string(),
        model_type: AiModelType::RiskAssessment,
        input_params: vec!["rent".to_string()],
        output_type: "score".to_string(),
        inference_mode: InferenceMode::Oracle,
        oracle_address: None,
    }
}

#[test]
fn an_adaptive_parameter_adapts() {
    let strategies = [
        (AdaptationStrategy::MarketBased, "latestPrice()"),
        (AdaptationStrategy::UsageBased, "usage"),
        (AdaptationStrategy::AiDriven, "prediction"),
        (AdaptationStrategy::GovernanceBased, "decidedValue"),
        (AdaptationStrategy::Hybrid, "latestPrice()"),
    ];
    for (strategy, input) in strategies {
        let config = AdaptiveParameterConfig {
            parameter_name: "fee".to_string(),
            initial_value: "500".to_string(),
            strategy,
            update_frequency: 10,
            model_config: None,
            min_value: Some("100".to_string()),
            max_value: Some("900".to_string()),
        };
        let contract = solidity()
            .generate_adaptive_contract(&config)
            .expect("a contract");
        has_all(&body(&contract, "calculateAdaptation"), &[input]);
        // The limits of the configuration are those of the contract.
        has_all(&contract.source, &["= 500;", "= 100;", "= 900;"]);
        let vyper = ContractGenerator::new(TargetPlatform::Vyper)
            .generate_adaptive_contract(&config)
            .expect("a contract");
        let adapt = vyper_body(&vyper.source, "adapt_parameter");
        assert!(
            !adapt.contains("new_value: uint256 = self.current_value"),
            "{adapt}"
        );
    }
}

#[test]
fn a_shared_secret_is_confirmed_by_the_other_party() {
    let contract = solidity()
        .generate_lattice_crypto_contract("Vault", &LatticeCryptoConfig::default())
        .expect("a contract");
    has_all(
        &body(&contract, "storeKemCapsule"),
        &["_requireSigned(", "capsule.length =="],
    );
    has_all(
        &body(&contract, "verifySharedSecret"),
        &["_requireSigned(", "Secret not confirmed"],
    );
    assert!(contract.source.contains("pqVerifier.verify("));
}

#[test]
fn a_hash_is_the_configured_one() {
    let generate = |hash_function, output_length| {
        solidity().generate_quantum_safe_hash_contract(
            "Register",
            &QuantumSafeHashConfig {
                hash_function,
                output_length,
                ..QuantumSafeHashConfig::default()
            },
        )
    };
    for (function, length) in [
        (QuantumSafeHash::Sha3, 256),
        (QuantumSafeHash::Sha3, 512),
        (QuantumSafeHash::Shake256, 1024),
        (QuantumSafeHash::Blake3, 256),
        (QuantumSafeHash::Whirlpool, 512),
        (QuantumSafeHash::Groestl, 256),
    ] {
        let contract = generate(function, length).expect("a contract");
        let compute = body(&contract, "computeHash");
        assert!(!compute.contains("keccak256("), "{function:?}: {compute}");
    }
    // A length that a function does not have is no other function instead.
    assert!(generate(QuantumSafeHash::Whirlpool, 256).is_err());
    assert!(generate(QuantumSafeHash::Groestl, 1024).is_err());
    // SHA-3 has four lengths, and none is of half a byte.
    assert!(generate(QuantumSafeHash::Sha3, 300).is_err());
    assert!(generate(QuantumSafeHash::Shake256, 255).is_err());
}

#[test]
fn a_dispute_is_decided_by_a_majority() {
    for arbitration_type in [
        ArbitrationType::Kleros,
        ArbitrationType::AragonCourt,
        ArbitrationType::Custom,
        ArbitrationType::MultiSig,
    ] {
        let contract = solidity()
            .generate_arbitration_contract(
                "Court",
                &DecentralizedArbitrationConfig {
                    arbitration_type,
                    ..DecentralizedArbitrationConfig::default()
                },
            )
            .expect("a contract");
        let source = code(TargetPlatform::Solidity, &contract.source);
        assert!(!source.contains("dispute.ruling = ruling"), "{source}");
        has_all(&body(&contract, "vote"), &["tally", "hasVoted"]);
        // The periods are counted in blocks, as the configuration says.
        assert!(
            !source.contains("block.timestamp + EVIDENCE_PERIOD"),
            "{source}"
        );
        if arbitration_type != ArbitrationType::Custom
            && arbitration_type != ArbitrationType::MultiSig
        {
            has_all(&source, &[".rule("]);
        }
    }
}

#[test]
fn a_vyper_oracle_stores_its_result() {
    let contract = ContractGenerator::new(TargetPlatform::Vyper)
        .generate_oracle_ai_contract(&ai_model())
        .expect("a contract");
    has_all(
        &vyper_body(&contract.source, "fulfill_inference"),
        &["result"],
    );
    has_all(&contract.source, &[".result = result", "Unknown request"]);
}

#[test]
fn a_vyper_vote_is_cast_once_and_needs_a_quorum() {
    let contract = ContractGenerator::new(TargetPlatform::Vyper)
        .generate_dao_statute_governance(&DaoStatuteGovernanceConfig {
            statute_id: "rent".to_string(),
            voting_period: 100,
            quorum_percentage: 40,
            approval_threshold: 66,
            proposal_cooldown: 10,
            emergency_enabled: false,
            timelock_delay: 3600,
        })
        .expect("a contract");
    has_all(&vyper_body(&contract.source, "vote"), &["has_voted"]);
    has_all(
        &vyper_body(&contract.source, "queue_proposal"),
        &["quorum_percentage", "timelock_delay"],
    );
    has_all(
        &vyper_body(&contract.source, "execute_proposal"),
        &["raw_call(", "eta"],
    );
}

#[test]
fn a_quantum_key_is_reported_by_the_signed_oracle() {
    for qrng_enabled in [true, false] {
        let contract = solidity()
            .generate_qkd_contract(
                "Keys",
                &QkdConfig {
                    qrng_enabled,
                    ..QkdConfig::default()
                },
            )
            .expect("a contract");
        has_all(&body(&contract, "refreshKey"), &["_requireAttested("]);
        assert!(!contract.source.contains("in production"));
    }
}

fn minimum_age(id: &str, age: u32) -> Statute {
    let condition = Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value: age,
    };
    statute(id, "Aid", vec![condition])
}

/// Asserted that everybody is eligible, in files that no tool could read.
#[test]
fn a_specification_states_the_rule_of_the_contract() {
    let mut aid = minimum_age("aid", 18);
    aid.preconditions.push(Condition::AttributeEquals {
        key: "status".to_string(),
        value: "tenant".to_string(),
    });
    let contract = solidity().generate(&aid).expect("a contract");
    let config = FormalVerificationConfig {
        certora: true,
        scribble: true,
        slither: true,
        invariants: true,
    };
    let files = solidity()
        .generate_formal_verification(&contract, &config)
        .expect("specifications");
    let file = |end: &str| {
        let found = files.iter().find(|(name, _)| name.ends_with(end));
        &found.unwrap_or_else(|| panic!("{end}")).1
    };
    let slither: serde_json::Value =
        serde_json::from_str(file("slither.config.json")).expect("a file that Slither can read");
    assert!(slither.is_object());
    has_all(file(".spec"), &["age >= 18", "rule onlyOwner_applyEffect"]);
    has_all(file("_scribble.sol"), &["age >= 18", "$result"]);
    assert!(!file("_scribble.sol").contains("result == true"));
    let invariants = file("invariants.md");
    has_all(invariants, &["applyEffect", "age >= 18"]);
    assert!(!invariants.contains("checkEligibility(inputs) == checkEligibility(inputs)"));
    // There is nothing to specify in a contract without a rule or an owner.
    let empty = GeneratedContract {
        name: "Empty".to_string(),
        source: "contract Empty {}".to_string(),
        ..contract.clone()
    };
    assert!(
        solidity()
            .generate_formal_verification(&empty, &config)
            .is_err()
    );
}

/// Everybody was eligible for, or could register with, these contracts.
#[test]
fn libraries_facets_and_children_check_the_statute() {
    let aid = minimum_age("aid", 21);
    let g = solidity();
    let library = g.generate_modular(&aid).expect("contracts").libraries;
    assert!(library[0].source.contains("age >= 21"));
    let child = g
        .generate_with_inheritance(&aid, &["Ownable", "Pausable"])
        .expect("a contract");
    has_all(
        &child.source,
        &[
            "require(age >= 21, ",
            "\"@openzeppelin/contracts/access/Ownable.sol\"",
            "\"@openzeppelin/contracts/utils/Pausable.sol\"",
        ],
    );
    let facets = g.generate_diamond(&[aid]).expect("facets");
    let facet = &facets[1].source;
    assert!(facet.contains("require(age >= 21, "), "{facet}");
    for write in facet.match_indices(".eligible[").map(|(at, _)| at) {
        assert!(facet[..write].contains("require(msg.sender == ds.owner"));
    }
}

/// Printed the id of another program, or built with one.
#[test]
fn a_solana_program_is_deployed_under_its_own_id() {
    let g = ContractGenerator::new(TargetPlatform::Solana);
    let program = g.generate(&minimum_age("aid", 18)).expect("a program");
    assert!(
        program
            .source
            .contains("if !(age >= 18) { return Ok(false); }")
    );
    let script = g
        .generate_deployment_script(
            &program,
            &DeploymentConfig {
                network: "devnet".to_string(),
                gas_limit: None,
                gas_price: None,
            },
        )
        .expect("a script");
    let sync = script.find("anchor keys sync").expect("the id is set");
    assert!(sync < script.find("anchor build").expect("a build"));
    assert!(!script.contains("target/deploy/keypair.json"));
}

/// The first statement of a function has to be about the caller.
fn assert_restricted(contract: &GeneratedContract, function: &str) {
    let text = body(contract, function);
    assert!(
        text.contains("msg.sender") || text.contains("only"),
        "{function} is open: {text}"
    );
}

#[test]
fn roles_are_granted_by_an_admin() {
    let acl = solidity()
        .generate_acl(&AclConfig::default())
        .expect("a contract");
    assert_restricted(&acl, "grantRole");
    assert_restricted(&acl, "revokeRole");
    has_all(&acl.source, &["OPERATOR", "keccak256(\"OPERATOR\")"]);
}

#[test]
fn an_intent_is_executed_by_paying_for_it() {
    let intents = solidity()
        .generate_intent_contract(&IntentConfig::default())
        .expect("a contract");
    assert_restricted(&intents, "authorizeSolver");
    has_all(&intents.source, &["safeTransferFrom(", "safeTransfer("]);
}

#[test]
fn a_bundler_contract_hands_operations_to_the_entry_point() {
    let bundler = solidity()
        .generate_bundler_entry_point(&BundlerConfig::default())
        .expect("a contract");
    assert_restricted(&bundler, "setBundlerAuthorization");
    assert!(bundler.source.contains(".handleOps("));
}

#[test]
fn an_average_price_is_weighted_by_time_and_nobody_states_it() {
    let oracle = solidity()
        .generate_twap_oracle(&TwapConfig::default())
        .expect("a contract");
    assert!(!oracle.source.contains("updatePrice(uint256 newPrice)"));
    has_all(
        &oracle.source,
        &["latestRoundData", "* (block.timestamp - "],
    );
}

#[test]
fn a_multisig_has_the_configured_signers_and_delay() {
    let signers = [
        "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed",
        "0xfB6916095ca1df60bB79Ce92cE3Ea74c37c5d359",
    ];
    let mut config = MultisigThresholdConfig {
        signers: signers.iter().map(ToString::to_string).collect(),
        timelock: true,
        timelock_delay: 7200,
        ..MultisigThresholdConfig::default()
    };
    let wallet = solidity()
        .generate_multisig_threshold(&config)
        .expect("a contract");
    has_all(&wallet.source, &signers);
    has_all(&wallet.source, &["7200", "Duplicate signer"]);
    config.threshold = 3;
    assert!(solidity().generate_multisig_threshold(&config).is_err());
}

#[test]
fn a_module_can_be_executed() {
    let account = solidity()
        .generate_modular_account(&ModularAccountConfig::default())
        .expect("a contract");
    assert_restricted(&account, "executeModule");
}

#[test]
fn a_passed_proposal_does_something() {
    let governance = solidity().generate_governance().expect("a contract");
    has_all(body(&governance, "execute").as_str(), &[".call("]);
    assert!(!governance.source.contains("logic here"));
}

#[test]
fn a_test_suite_knows_the_facts_of_the_contract() {
    let aid = statute("aid", "Aid", vec![attribute("resident")]);
    let contract = solidity().generate(&aid).expect("a contract");
    for framework in ["foundry", "hardhat"] {
        let config = TestSuiteConfig {
            fuzzing_tests: framework == "foundry",
            framework: framework.to_string(),
            ..TestSuiteConfig::default()
        };
        let tests = solidity()
            .generate_test_suite(&contract, &config)
            .expect("tests");
        assert!(!tests.contains("25, 50000"), "{tests}");
        assert!(tests.contains("checkEligibility(bool)"), "{tests}");
    }
    let config = TestSuiteConfig {
        framework: "no such framework".to_string(),
        ..TestSuiteConfig::default()
    };
    assert!(solidity().generate_test_suite(&contract, &config).is_err());
}

#[test]
fn a_contract_for_a_rollup_has_what_its_comment_says() {
    let contract = solidity()
        .generate(&minimum_age("aid", 18))
        .expect("a contract");
    let optimized = solidity()
        .generate_layer2_optimized(&Layer2Config::default(), &contract)
        .expect("a contract");
    has_all(&optimized.source, &["function multicall(", "fallback("]);
}

#[test]
fn a_ceremony_has_a_secret() {
    let g = ContractGenerator::new(TargetPlatform::Circom);
    let circuit = g.generate(&minimum_age("aid", 18)).expect("a circuit");
    let config = DeploymentConfig {
        network: "testnet".to_string(),
        gas_limit: None,
        gas_price: None,
    };
    let script = g
        .generate_deployment_script(&circuit, &config)
        .expect("a script");
    assert!(!script.contains("random entropy"), "{script}");
    assert!(script.contains("zkey contribute"), "{script}");
}

#[test]
fn a_pipeline_does_what_was_asked_for() {
    for pipeline_type in [
        PipelineType::GitHubActions,
        PipelineType::GitLabCi,
        PipelineType::CircleCi,
    ] {
        let config = CiCdConfig {
            pipeline_type,
            auto_test: true,
            auto_deploy: true,
            gas_reporting: true,
            security_scan: true,
        };
        let text = solidity()
            .generate_cicd_pipeline(&config)
            .expect("a pipeline");
        has_all(
            &text,
            &["forge test", "--gas-report", "slither", "forge script"],
        );
    }
    let config = ModernTestingConfig {
        mutation_testing: true,
        differential_testing: true,
        ..ModernTestingConfig::default()
    };
    let text = solidity()
        .generate_modern_testing(&config)
        .expect("a configuration");
    assert!(!text.contains("totalSupply"), "{text}");
    has_all(&text, &["## Mutation", "## Differential"]);
}

#[test]
fn proxies_use_functions_that_openzeppelin_has() {
    for pattern in [ProxyPattern::Uups, ProxyPattern::Beacon] {
        let source = solidity()
            .generate_proxy_with_pattern("Register", pattern)
            .expect("a contract")
            .source;
        for gone in ["__Ownable_init();", "UpgradeableBeacon(implementation)"] {
            assert!(!source.contains(gone), "{gone}: {source}");
        }
    }
}
