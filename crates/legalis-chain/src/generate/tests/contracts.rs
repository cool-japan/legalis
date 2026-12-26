//! The contracts that rely on proofs and signed statements: reviewed files,
//! hostile configurations and refusals.

use legalis_core::Statute;

use super::golden::statutes;
use crate::verifiers::{Groth16VerifyingKey, PlonkVerifyingKey, groth16_verifier, plonk_verifier};
use crate::*;

pub(super) const ORACLE: &str = "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed";

/// The key of the circuit of `private_statute_circuit`, made with snarkjs.
pub(crate) const KEY: &str = include_str!("../../../tests/fixtures/private_statute_vk.json");

/// The key of a circuit with the six public inputs of the rollup helper, made
/// with snarkjs. It is a toy: it binds the new state root to the old one and
/// to the digest of the batch, but executes nothing.
const ROLLUP_KEY: &str = include_str!("../../../tests/fixtures/rollup_vk.json");

fn solidity() -> ContractGenerator {
    ContractGenerator::new(TargetPlatform::Solidity)
}

fn vyper() -> ContractGenerator {
    ContractGenerator::new(TargetPlatform::Vyper)
}

pub(crate) fn support() -> Statute {
    statutes().remove(0)
}

fn private(system: ZkProofSystem, hide_effects: bool) -> PrivateStatuteConfig {
    PrivateStatuteConfig {
        proof_system: system,
        hide_effects,
        ..PrivateStatuteConfig::default()
    }
}

fn zk_privacy(system: ZkProofSystem) -> ZkProofConfig {
    ZkProofConfig {
        proof_system: system,
        ..ZkProofConfig::default()
    }
}

/// A configuration whose free texts are all `text`.
fn model(mode: InferenceMode, text: &str) -> AiModelConfig {
    AiModelConfig {
        model_id: text.to_string(),
        model_type: AiModelType::RiskAssessment,
        input_params: vec![text.to_string()],
        output_type: text.to_string(),
        inference_mode: mode,
        oracle_address: None,
    }
}

fn monitoring(text: &str, oracle: Option<&str>) -> ComplianceMonitoringConfig {
    let mut model_config = model(InferenceMode::Oracle, text);
    model_config.oracle_address = oracle.map(ToString::to_string);
    ComplianceMonitoringConfig {
        scope: text.to_string(),
        rules: vec![ComplianceRule {
            rule_id: text.to_string(),
            description: text.to_string(),
            rule_type: ComplianceRuleType::TransactionLimit,
            severity: ComplianceSeverity::High,
        }],
        model_config,
        alert_threshold: 30,
        monitoring_frequency: 100,
        auto_enforcement: true,
    }
}

fn regulatory(text: &str) -> SelfExecutingRegulatoryConfig {
    SelfExecutingRegulatoryConfig {
        framework_name: text.to_string(),
        jurisdiction: text.to_string(),
        rules: vec![RegulatoryRule {
            rule_id: text.to_string(),
            description: text.to_string(),
            requirement: text.to_string(),
            verification_method: VerificationMethod::Oracle,
        }],
        compliance_interval: 100,
        auto_remediation: true,
        audit_trail: true,
        reporting_frequency: 1000,
    }
}

fn intent(text: &str) -> (IntentSpecification, CrossChainSettlementConfig) {
    (
        IntentSpecification {
            id: text.to_string(),
            outcome: text.to_string(),
            preconditions: Vec::new(),
            postconditions: Vec::new(),
            constraints: Vec::new(),
            deadline: None,
            solver_preferences: SolverPreferences::default(),
        },
        CrossChainSettlementConfig {
            source_chain: text.to_string(),
            target_chain: text.to_string(),
            bridge_protocol: text.to_string(),
            settlement_delay: 20,
            verification_method: text.to_string(),
        },
    )
}

const STRATEGIES: [(&str, AdaptationStrategy); 5] = [
    ("adaptive_market", AdaptationStrategy::MarketBased),
    ("adaptive_usage", AdaptationStrategy::UsageBased),
    ("adaptive_ai", AdaptationStrategy::AiDriven),
    ("adaptive_governance", AdaptationStrategy::GovernanceBased),
    ("adaptive_hybrid", AdaptationStrategy::Hybrid),
];

fn oracle_model(text: &str, oracle: Option<&str>) -> AiModelConfig {
    AiModelConfig {
        oracle_address: oracle.map(ToString::to_string),
        ..model(InferenceMode::Oracle, text)
    }
}

pub(crate) fn dispute(text: &str, fixed: Option<&str>) -> DisputeResolutionConfig {
    DisputeResolutionConfig {
        dispute_type: text.to_string(),
        model_config: oracle_model(text, fixed),
        evidence_types: vec![text.to_string(), text.to_string()],
        resolution_threshold: 60,
        allow_appeal: true,
        escalation_address: fixed.map(ToString::to_string),
    }
}

pub(crate) fn adaptive(
    text: &str,
    strategy: AdaptationStrategy,
    oracle: Option<&str>,
) -> AdaptiveParameterConfig {
    AdaptiveParameterConfig {
        parameter_name: text.to_string(),
        initial_value: "500".to_string(),
        strategy,
        update_frequency: 10,
        model_config: Some(oracle_model(text, oracle)),
        min_value: Some("100".to_string()),
        max_value: Some("900".to_string()),
    }
}

pub(crate) fn dao(text: &str, emergency_enabled: bool) -> DaoStatuteGovernanceConfig {
    DaoStatuteGovernanceConfig {
        statute_id: text.to_string(),
        voting_period: 100,
        quorum_percentage: 40,
        approval_threshold: 66,
        proposal_cooldown: 10,
        emergency_enabled,
        timelock_delay: 3600,
    }
}

/// The contracts whose configuration holds free texts, with their file
/// names.
fn with_texts(text: &str) -> Vec<(String, GeneratedContract)> {
    let (goal, settlement) = intent(text);
    let mut all = Vec::new();
    for (suffix, generator) in [("sol", solidity()), ("vy", vyper())] {
        let mut add = |name: &str, contract: ChainResult<GeneratedContract>| {
            all.push((format!("{name}.{suffix}.txt"), contract.unwrap()));
        };
        add(
            "compliance_monitor",
            generator.generate_compliance_monitor_contract(&monitoring(text, None)),
        );
        add(
            "cross_chain_intent",
            generator.generate_cross_chain_intent(&goal, &settlement),
        );
        add(
            "ai_model_on_chain",
            generator.generate_ai_model_contract(&model(InferenceMode::OnChain, text)),
        );
        add(
            "oracle_ai",
            generator.generate_oracle_ai_contract(&model(InferenceMode::Oracle, text)),
        );
        add(
            "ai_dispute",
            generator.generate_dispute_resolution_contract(&dispute(text, None)),
        );
        add(
            "dao",
            generator.generate_dao_statute_governance(&dao(text, false)),
        );
        add(
            "dao_emergency",
            generator.generate_dao_statute_governance(&dao(text, true)),
        );
        for (name, strategy) in STRATEGIES {
            add(
                name,
                generator.generate_adaptive_contract(&adaptive(text, strategy, None)),
            );
        }
    }
    let mut add = |name: &str, contract: ChainResult<GeneratedContract>| {
        all.push((format!("{name}.sol.txt"), contract.unwrap()));
    };
    add(
        "ai_model_oracle",
        solidity().generate_ai_model_contract(&model(InferenceMode::Oracle, text)),
    );
    add(
        "ai_model_hybrid",
        solidity().generate_ai_model_contract(&model(InferenceMode::Hybrid, text)),
    );
    add(
        "regulatory",
        solidity().generate_self_executing_regulatory(&regulatory(text)),
    );
    let mut statute = Statute::new(text, text, support().effect);
    statute.preconditions = support().preconditions;
    add(
        "recursive_verifier",
        solidity().generate_recursive_proof_verifier(&statute, &RecursiveProofConfig::default()),
    );
    let mut config = private(ZkProofSystem::Groth16, false);
    config.verifier_name = text.to_string();
    add(
        "private_statute_texts",
        solidity().generate_private_statute_contract(&statute, &config),
    );
    add(
        "private_statute_texts_circuit",
        solidity().generate_private_statute_circuit(&statute, &config),
    );
    all
}

fn condition(
    condition_type: IntentConditionType,
    target: &str,
    operator: &str,
    value: &str,
) -> IntentCondition {
    IntentCondition {
        condition_type,
        target: target.to_string(),
        operator: operator.to_string(),
        value: value.to_string(),
    }
}

/// The remaining generators whose configuration holds free texts.
fn others_with_texts(text: &str) -> Vec<GeneratedContract> {
    let mut goal = intent(text).0;
    goal.preconditions = vec![
        condition(IntentConditionType::Timestamp, text, ">=", "1000"),
        condition(IntentConditionType::Balance, ORACLE, "<", "5"),
    ];
    goal.postconditions = vec![condition(IntentConditionType::Balance, ORACLE, "!=", "0")];
    let mut all = Vec::new();
    for generator in [solidity(), vyper()] {
        all.extend([
            generator.generate_intent_spec_contract(&goal).unwrap(),
            generator
                .generate_mev_protected_intent(&goal, MevProtectionStrategy::CommitReveal)
                .unwrap(),
            generator.generate_factory(&[text]).unwrap(),
        ]);
    }
    let generator = solidity();
    all.extend([
        generator
            .generate_natural_language_contract_with(
                "Lease",
                text,
                &NaturalLanguageContractConfig {
                    language: text.to_string(),
                    ..NaturalLanguageContractConfig::default()
                },
                Some(&crate::generate::documents::tests::model(text)),
            )
            .unwrap(),
        generator
            .generate_legal_clause_optimization_contract(
                "Clauses",
                &LegalClauseOptimizationConfig {
                    jurisdiction: text.to_string(),
                    ..LegalClauseOptimizationConfig::default()
                },
            )
            .unwrap(),
        generator
            .generate_token(&TokenConfig {
                symbol: text.to_string(),
                ..TokenConfig::default()
            })
            .unwrap(),
        vyper()
            .generate_token(&TokenConfig {
                symbol: text.to_string(),
                ..TokenConfig::default()
            })
            .unwrap(),
    ]);
    all
}

/// The contracts whose only text is their name.
fn named(name: &str) -> Vec<ChainResult<GeneratedContract>> {
    let generator = solidity();
    let quantum = |pattern, security_level, hybrid_mode| QuantumResistantConfig {
        pattern,
        security_level,
        hybrid_mode,
    };
    let hash = |hash_function, output_length| QuantumSafeHashConfig {
        hash_function,
        output_length,
        use_salt: false,
        rounds: None,
    };
    let court = |arbitration_type, appeal_enabled| DecentralizedArbitrationConfig {
        arbitration_type,
        appeal_enabled,
        num_arbitrators: 3,
        evidence_period: 100,
        ..DecentralizedArbitrationConfig::default()
    };
    let status = |require_attestations| PortableLegalStatusConfig {
        status_type: LegalStatusType::Residency,
        cross_border: require_attestations,
        require_attestations,
        min_attestations: 2,
    };
    let key = Groth16VerifyingKey::from_snarkjs(KEY).unwrap();
    vec![
        generator.generate_dna_identity_contract(
            name,
            &DnaIdentityConfig {
                ancestry_verification: true,
                oracle_address: Some(ORACLE.to_string()),
                ..DnaIdentityConfig::default()
            },
        ),
        generator.generate_biometric_contract(name, &BiometricConfig::default()),
        generator
            .generate_personal_legal_agent_contract(name, &PersonalLegalAgentConfig::default()),
        generator.generate_ssi_contract(
            name,
            &SsiConfig {
                registry_address: Some(ORACLE.to_string()),
                ..SsiConfig::default()
            },
        ),
        generator.generate_ml_risk_assessment_contract(name, &MLRiskAssessmentConfig::default()),
        generator.generate_predictive_compliance_contract(
            name,
            &PredictiveComplianceConfig {
                auto_remediation: true,
                ..PredictiveComplianceConfig::default()
            },
        ),
        generator.generate_quantum_resistant_contract(
            name,
            &quantum(QuantumResistantPattern::Dilithium, 3, true),
        ),
        generator.generate_quantum_resistant_contract(
            name,
            &quantum(QuantumResistantPattern::Falcon, 1, false),
        ),
        generator.generate_rollup_helper(name),
        generator.generate_zk_privacy(&ZkProofConfig {
            name: name.to_string(),
            ..zk_privacy(ZkProofSystem::Groth16)
        }),
        generator.generate_zk_privacy(&ZkProofConfig {
            name: name.to_string(),
            ..zk_privacy(ZkProofSystem::Plonk)
        }),
        groth16_verifier(name, &key),
        generator.generate_concentrated_liquidity_amm(name),
        generator.generate_perpetual_futures(name),
        generator.generate_options_contract(name),
        generator.generate_lending_protocol(name),
        generator.generate_yield_aggregator(name),
        generator.generate_liquid_staking(name),
        generator.generate_algorithmic_stablecoin(name),
        generator.generate_rwa_tokenization(name),
        generator.generate_cross_chain_message_passing(name),
        generator.generate_chainlink_ccip(name),
        generator.generate_hyperlane_integration(name),
        generator.generate_virtual_governance_contract(name, &VirtualGovernanceConfig::default()),
        generator.generate_legal_clause_optimization_contract(
            name,
            &LegalClauseOptimizationConfig::default(),
        ),
        generator.generate_lattice_crypto_contract(name, &LatticeCryptoConfig::default()),
        generator.generate_lattice_crypto_contract(
            name,
            &LatticeCryptoConfig {
                pattern: LatticeCryptoPattern::NtruPrime,
                kem_mode: false,
                ..LatticeCryptoConfig::default()
            },
        ),
        generator.generate_qkd_contract(name, &QkdConfig::default()),
        generator.generate_qkd_contract(
            name,
            &QkdConfig {
                qrng_enabled: false,
                oracle_address: Some(ORACLE.to_string()),
                ..QkdConfig::default()
            },
        ),
        generator.generate_quantum_safe_hash_contract(name, &QuantumSafeHashConfig::default()),
        generator.generate_quantum_safe_hash_contract(name, &hash(QuantumSafeHash::Sha3, 512)),
        generator.generate_quantum_safe_hash_contract(name, &hash(QuantumSafeHash::Shake256, 2048)),
        generator.generate_quantum_safe_hash_contract(name, &hash(QuantumSafeHash::Blake3, 1048)),
        generator.generate_arbitration_contract(name, &court(ArbitrationType::Custom, true)),
        generator.generate_arbitration_contract(name, &court(ArbitrationType::Custom, false)),
        generator.generate_arbitration_contract(name, &court(ArbitrationType::Kleros, true)),
        generator.generate_arbitration_contract(name, &court(ArbitrationType::AragonCourt, true)),
        generator.generate_arbitration_contract(name, &court(ArbitrationType::AragonCourt, false)),
        generator.generate_arbitration_contract(name, &court(ArbitrationType::MultiSig, true)),
        generator.generate_arbitration_contract(name, &court(ArbitrationType::MultiSig, false)),
        generator.generate_portable_legal_status_contract(name, &status(true)),
        generator.generate_portable_legal_status_contract(name, &status(false)),
    ]
}

/// Configurations that take other branches of the templates than the rest of
/// the samples.
fn variants() -> Vec<(String, GeneratedContract)> {
    let mut all = Vec::new();
    for (suffix, generator) in [("sol", solidity()), ("vy", vyper())] {
        let mut add = |name: &str, contract: ChainResult<GeneratedContract>| {
            all.push((format!("{name}.{suffix}.txt"), contract.unwrap()));
        };
        add(
            "oracle_ai_fixed",
            generator.generate_oracle_ai_contract(&oracle_model("payments", Some(ORACLE))),
        );
        add(
            "ai_dispute_fixed",
            generator.generate_dispute_resolution_contract(&DisputeResolutionConfig {
                allow_appeal: false,
                evidence_types: Vec::new(),
                ..dispute("payments", Some(ORACLE))
            }),
        );
        for (name, strategy) in [
            ("adaptive_ai_fixed", AdaptationStrategy::AiDriven),
            ("adaptive_hybrid_fixed", AdaptationStrategy::Hybrid),
        ] {
            add(
                name,
                generator.generate_adaptive_contract(&AdaptiveParameterConfig {
                    min_value: None,
                    max_value: None,
                    ..adaptive("payments", strategy, Some(ORACLE))
                }),
            );
        }
    }
    let mut add = |name: &str, contract: ChainResult<GeneratedContract>| {
        all.push((format!("{name}.sol.txt"), contract.unwrap()));
    };
    let (sha3, groestl) = (QuantumSafeHash::Sha3, QuantumSafeHash::Groestl);
    for (name, hash_function, output_length, rounds) in [
        ("hash_sha3_224", sha3, 224, None),
        ("hash_sha3_384", sha3, 384, None),
        ("hash_sha3_rounds", sha3, 256, Some(2)),
        ("hash_whirlpool", QuantumSafeHash::Whirlpool, 512, None),
        ("hash_groestl_224", groestl, 224, None),
        ("hash_groestl_256", groestl, 256, None),
        ("hash_groestl_384", groestl, 384, None),
        ("hash_groestl_512", groestl, 512, None),
    ] {
        let config = QuantumSafeHashConfig {
            hash_function,
            output_length,
            use_salt: false,
            rounds,
        };
        add(
            name,
            solidity().generate_quantum_safe_hash_contract("Sample", &config),
        );
    }
    let court = DecentralizedArbitrationConfig {
        arbitration_type: ArbitrationType::Kleros,
        appeal_enabled: false,
        ..DecentralizedArbitrationConfig::default()
    };
    add(
        "court_kleros_final",
        solidity().generate_arbitration_contract("Sample", &court),
    );
    for (name, require_attestations) in [("status_local", true), ("status_admin_border", false)] {
        let config = PortableLegalStatusConfig {
            status_type: LegalStatusType::Education,
            cross_border: !require_attestations,
            require_attestations,
            min_attestations: 1,
        };
        add(
            name,
            solidity().generate_portable_legal_status_contract("Sample", &config),
        );
    }
    let statute = support();
    let modular = solidity().generate_modular(&statute).unwrap();
    add("modular_library", Ok(modular.libraries[0].clone()));
    add("modular_main", Ok(modular.main_contract));
    add(
        "modular_interface",
        modular
            .interface
            .ok_or(ChainError::GenerationError(String::new())),
    );
    add(
        "inheritance",
        solidity().generate_with_inheritance(
            &statute,
            &[
                "Ownable",
                "Pausable",
                "AccessControl",
                "utils/ReentrancyGuard",
            ],
        ),
    );
    for contract in solidity().generate_diamond(&statutes()).unwrap() {
        add(&format!("diamond_{}", contract.name), Ok(contract));
    }
    add("diamond", solidity().generate_diamond_proxy());
    add("proxy_uups", solidity().generate_uups_proxy("register"));
    add("proxy_beacon", solidity().generate_beacon_proxy("register"));
    let base = solidity().generate(&statutes()[0]).unwrap();
    add("layer2", Ok(crate::generate::layer2::tests::sample(&base)));
    all.extend(crate::generate::control::tests::samples());
    all.extend(super::holders::samples());
    all.extend(super::lifecycle::contracts());
    all
}

/// The contracts of [`super::distant`] with a reviewed file: together they have
/// every part of every template.
const REVIEWED: [&str; 39] = [
    "token_erc20_full",
    "token_erc20_plain",
    "token_erc721_full",
    "token_erc721_plain",
    "token_erc1155_full",
    "token_erc1155_plain",
    "dao_full",
    "dao_plain",
    "token_bridge_full",
    "fund_full",
    "vesting_full",
    "vesting_plain",
    "intent_hard",
    "mev_commit_hard",
    "mev_relay_plain",
    "mev_threshold_plain",
    "mev_auction_plain",
    "mev_twap_hard",
    "network_true_0",
    "network_false_42",
    "comp_seq_revert",
    "comp_par_continue",
    "comp_dep_partial",
    "enf_all",
    "treasury_full",
    "rep_decay",
    "rep_metrics",
    "cons_full",
    "ver_event_full",
    "ver_check_plain",
    "ver_merkle_full",
    "ver_bundle_plain",
    "ver_fraud_plain",
    "jur_first",
    "jur_vote",
    "jur_arb",
    "dil_fast",
    "sat_lunar",
    "rbac_full",
];

pub(crate) fn samples() -> Vec<(String, String)> {
    let suffix = |c: &GeneratedContract| match c.platform {
        TargetPlatform::Vyper => "vy",
        _ => "sol",
    };
    let mut all: Vec<(String, String)> = with_texts("payments")
        .into_iter()
        .chain(variants())
        .map(|(file, contract)| (file, contract.source))
        .collect();
    for contract in others_with_texts("payments")
        .into_iter()
        .filter(|c| c.name == "IntentPayments" || c.name == "statute_factory" || c.name == "Lease")
    {
        let file = format!(
            "{}.{}.txt",
            crate::to_snake_case(&contract.name),
            suffix(&contract)
        );
        all.push((file, contract.source));
    }
    all.extend(
        super::distant::contracts("")
            .into_iter()
            .filter(|(file, _)| REVIEWED.contains(&file.split('.').next().unwrap()))
            .map(|(file, contract)| (file, contract.source)),
    );
    let names = [
        "dna_identity",
        "biometric",
        "legal_agent",
        "ssi",
        "ml_risk",
        "predictive_compliance",
        "quantum_hybrid",
        "quantum",
        "rollup",
        "zk_privacy_groth16",
        "zk_privacy_plonk",
        "groth16_verifier",
        "concentrated_amm",
        "perpetuals",
        "options",
        "lending",
        "yield_aggregator",
        "liquid_staking",
        "stablecoin",
        "rwa",
        "messenger",
        "chainlink_ccip",
        "hyperlane",
        "virtual_governance",
        "clauses",
        "lattice",
        "lattice_storage",
        "qkd",
        "qkd_without_entropy",
        "hash_sha3",
        "hash_sha3_512",
        "hash_shake256",
        "hash_blake3",
        "court_custom",
        "court_custom_final",
        "court_kleros",
        "court_aragon",
        "court_aragon_final",
        "court_multisig",
        "court_multisig_final",
        "status_attested",
        "status_admin",
    ];
    let contracts = named("Sample");
    assert_eq!(names.len(), contracts.len());
    for (file, contract) in names.iter().zip(contracts) {
        all.push((format!("{file}.sol.txt"), contract.unwrap().source));
    }
    let key = Groth16VerifyingKey::from_snarkjs(ROLLUP_KEY).unwrap();
    all.push((
        "rollup_verifier.sol.txt".to_string(),
        groth16_verifier("Sample", &key).unwrap().source,
    ));
    for (file, circuit) in [
        ("plonk_verifier", "small"),
        ("plonk_verifier_one_input", "tiny"),
        ("plonk_verifier_statute", "statute"),
    ] {
        let key = PlonkVerifyingKey::from_snarkjs(&plonk_key(circuit)).unwrap();
        let source = plonk_verifier("Sample", &key).unwrap().source;
        all.push((format!("{file}.sol.txt"), source));
    }
    let generator = solidity();
    for bridge in ["LayerZero", "Wormhole", "CCIP", "Hyperlane"] {
        all.push((
            format!("bridge_{}.sol.txt", bridge.to_lowercase()),
            generator.generate_bridge_adapter(bridge).unwrap().source,
        ));
    }
    let contract = generator.generate(&support()).unwrap();
    all.push((
        "multi_chain_deploy.js.txt".to_string(),
        generator
            .generate_multi_chain_deployment_orchestration(&contract)
            .unwrap(),
    ));
    all.push((
        "multi_chain_state.js.txt".to_string(),
        generator
            .generate_cross_chain_state_verification(&contract)
            .unwrap(),
    ));
    for (file, system, hide) in [
        ("private_statute", ZkProofSystem::Groth16, false),
        ("private_statute_hidden", ZkProofSystem::Plonk, true),
    ] {
        let config = private(system, hide);
        let contract = generator.generate_private_statute_contract(&support(), &config);
        let circuit = generator.generate_private_statute_circuit(&support(), &config);
        all.push((format!("{file}.sol.txt"), contract.unwrap().source));
        all.push((
            format!("{file}_circuit.circom.txt"),
            circuit.unwrap().source,
        ));
    }
    all
}

/// A verifying key among the proofs of `plonk_proofs.json`.
pub(crate) fn plonk_key(circuit: &str) -> String {
    let proofs: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/plonk_proofs.json")).unwrap();
    proofs[circuit]["key"].to_string()
}

/// The part of a source from `head` to the end of the function.
fn function(source: &str, head: &str) -> String {
    let rest = &source[source.find(head).unwrap()..];
    rest[..rest.find("\n    }\n").unwrap()].to_string()
}

/// The function `verifyProof` of 0.1.6 returned true for every proof. A
/// signature is checked now, by the function that settles too.
#[test]
fn a_cross_chain_settlement_needs_a_signed_message() {
    let (goal, settlement) = intent("rent");
    let contract = solidity()
        .generate_cross_chain_intent(&goal, &settlement)
        .unwrap();
    let source = contract.source;
    let view = function(&source, "function verifyProof(");
    assert!(view.contains("return _isAttested(statement, deadline, signature);"));
    assert!(!view.contains("return true"));
    let settle = function(&source, "function settleIntent(");
    let attested = settle.find("_requireAttested(subject, statement, deadline, signature);");
    assert!(attested.unwrap() < settle.find("status = SettlementStatus.Settled;").unwrap());
    let check = function(&source, "function _isAttested(");
    assert!(check.contains("ecrecover(digest, v, r, s)"));
    assert!(check.contains("return signer != address(0) && isSigner[signer];"));
    // The statement is about this intent, message and turn.
    for part in [
        "bytes(intentId)",
        "messageHash,",
        "nonces[subject], deadline",
    ] {
        assert!(view.contains(part) && settle.contains(part), "{part}");
    }
}

/// `verifyInference` returned true, and anybody could replace the model.
#[test]
fn an_inference_needs_a_proof_and_a_model_its_owner() {
    let source = solidity()
        .generate_ai_model_contract(&model(InferenceMode::OnChain, "risk"))
        .unwrap()
        .source;
    let verify = function(&source, "function verifyInference(");
    assert!(verify.contains("onlyActive"));
    assert!(verify.contains("return _verify(verifier, proof, inputs);"));
    assert!(verify.contains("inputs[0] = uint256(modelHash) >> 128;"));
    let update = function(&source, "function updateModel(");
    let check = update.find("require(msg.sender == owner, \"Not authorized\");");
    assert!(check.unwrap() < update.find("modelHash = newModelHash;").unwrap());
    let refused = function(&source, "function _verify(");
    assert!(refused.contains("if (proof.length != 256) return false;"));
    assert!(refused.contains("return target.verifyProof(a, b, c, publicInputs);"));
}

/// `_checkCompliance` returned true for every rule.
#[test]
fn compliance_is_what_a_signer_found() {
    let source = solidity()
        .generate_self_executing_regulatory(&regulatory("payments"))
        .unwrap()
        .source;
    assert!(!source.contains("_checkCompliance"));
    let check = function(&source, "function executeComplianceCheck(");
    let attested = check.find("_requireAttested(subject, statement, deadline, signature);");
    let recorded = check.find("currentStatus = status;").unwrap();
    assert!(attested.unwrap() < recorded);
    assert!(check.contains("require(failedRules >> 1 == 0, \"Unknown rule\");"));
    assert!(check.contains("ComplianceStatus status = failedRules != 0"));
}

/// What a compiler sees apart from names: the punctuation outside comments
/// and string literals, whose contents are dropped by the compiler's rules.
pub(super) fn shape(platform: TargetPlatform, source: &str) -> String {
    let comment = if platform == TargetPlatform::Vyper {
        "#"
    } else {
        "//"
    };
    let mut out = String::new();
    let mut rest = source;
    while let Some(c) = rest.chars().next() {
        for (open, close, here) in [
            ("/*", "*/", comment == "//"),
            ("\"\"\"", "\"\"\"", comment == "#"),
        ] {
            if here && let Some(text) = rest.strip_prefix(open) {
                rest = &text[text.find(close).expect("a closed comment") + close.len()..];
            }
        }
        if rest.starts_with(comment) {
            rest = &rest[rest.find('\n').unwrap_or(rest.len())..];
            continue;
        }
        let c = rest.chars().next().unwrap_or(c);
        rest = &rest[c.len_utf8()..];
        if c == '"' {
            loop {
                let end = rest.find(['"', '\\', '\n']).expect("a closed literal");
                let found = rest.as_bytes()[end];
                assert_ne!(found, b'\n', "a literal that ends with the line: {source}");
                rest = &rest[end + if found == b'\\' { 2 } else { 1 }..];
                if found == b'"' {
                    break;
                }
            }
            out.push_str("\"\"");
        } else if !c.is_alphanumeric() && c != '_' {
            out.push(c);
        }
    }
    out
}

#[test]
fn hostile_texts_stay_inert_in_every_configuration() {
    for payload in super::injection::PAYLOADS {
        // Punctuation in the honest text gives it digested names too.
        for ((file, hostile), (_, honest)) in with_texts(payload).iter().zip(with_texts("x.y")) {
            assert_eq!(
                shape(hostile.platform, &hostile.source),
                shape(honest.platform, &honest.source),
                "{file}: {}",
                hostile.source
            );
            crate::ident::checked_name(file, &hostile.name).unwrap();
        }
        let honest = super::distant::contracts("x.y");
        for ((file, hostile), (_, honest)) in super::distant::contracts(payload).iter().zip(honest)
        {
            assert_eq!(
                shape(hostile.platform, &hostile.source),
                shape(honest.platform, &honest.source),
                "{file}: {}",
                hostile.source
            );
            crate::ident::checked_name(file, &hostile.name).unwrap();
        }
    }
}

#[test]
fn hostile_texts_stay_inert_in_the_other_generators() {
    for payload in super::injection::PAYLOADS {
        for (hostile, honest) in others_with_texts(payload)
            .iter()
            .zip(others_with_texts("x.y"))
        {
            assert_eq!(
                shape(hostile.platform, &hostile.source),
                shape(honest.platform, &honest.source),
                "{}",
                hostile.source
            );
        }
    }
}

#[test]
fn intent_conditions_are_checked_or_refused() {
    let (mut goal, _) = intent("rent");
    goal.preconditions = vec![condition(IntentConditionType::Timestamp, "", ">=", "1000")];
    goal.postconditions = vec![condition(IntentConditionType::Balance, ORACLE, ">", "7")];
    let source = |generator: ContractGenerator, goal: &IntentSpecification| {
        generator
            .generate_intent_spec_contract(goal)
            .map(|c| c.source)
    };
    let text = source(solidity(), &goal).unwrap();
    assert!(text.contains("if (!(block.timestamp >= 1000)) return false;"));
    assert!(text.contains(&format!("if (!({ORACLE}.balance > 7)) return false;")));
    let text = source(vyper(), &goal).unwrap();
    assert!(text.contains("    if not (block.timestamp >= 1000):\n        return False"));
    assert!(text.contains(&format!(
        "    if not ({ORACLE}.balance > 7):\n        return False"
    )));
    for wrong in [
        condition(IntentConditionType::Timestamp, "", "~", "1000"),
        condition(IntentConditionType::Timestamp, "", ">=", "soon"),
        condition(IntentConditionType::Timestamp, "", ">=", &"9".repeat(78)),
        condition(IntentConditionType::Balance, "alice", ">=", "1"),
        condition(IntentConditionType::State, "open", "==", "1"),
        condition(IntentConditionType::Permission, "sign", "==", "1"),
        condition(IntentConditionType::Custom, "good faith", "==", "1"),
    ] {
        let unsupported = !matches!(
            wrong.condition_type,
            IntentConditionType::Timestamp | IntentConditionType::Balance
        );
        for before in [true, false] {
            let (mut goal, _) = intent("rent");
            if before {
                goal.preconditions = vec![wrong.clone()];
            } else {
                goal.postconditions = vec![wrong.clone()];
            }
            for generator in [solidity(), vyper()] {
                let error = source(generator, &goal).unwrap_err();
                assert_eq!(error.is_unsupported(), unsupported, "{error}");
            }
        }
    }
}

#[test]
fn factories_refuse_ids_that_collide() {
    for generator in [solidity(), vyper()] {
        assert!(generator.generate_factory(&["a-b", "a_b"]).is_err());
        assert!(generator.generate_factory(&["a-b", "a-c"]).is_ok());
    }
}

#[test]
fn addresses_that_are_none_are_refused() {
    let evil = "address(0)] = true; evil(); x[address(0)".to_string();
    let generator = solidity();
    let refused = [
        generator.generate_bridge(&BridgeConfig {
            supported_tokens: vec![evil.clone()],
            ..BridgeConfig::default()
        }),
        generator.generate_treasury(&TreasuryConfig {
            authorized_spenders: vec![evil.clone()],
            ..TreasuryConfig::default()
        }),
        generator.generate_vesting(&VestingConfig {
            beneficiary: evil.clone(),
            ..VestingConfig::default()
        }),
        generator.generate_multisig(&MultisigConfig {
            owners: vec![evil.clone()],
            ..MultisigConfig::default()
        }),
        generator.generate_token(&TokenConfig {
            name: "A { } contract B".to_string(),
            ..TokenConfig::default()
        }),
        generator.generate_bridge_adapter(&evil),
        generator.generate_state_channel(&evil),
        generator.generate_lending_protocol(&evil),
        generator.generate_carbon_credit_contract(&evil, &CarbonCreditConfig::default()),
    ];
    for (index, result) in refused.into_iter().enumerate() {
        assert!(result.is_err(), "{index}");
    }
}

#[test]
fn names_that_are_no_identifiers_are_refused() {
    for name in ["", "1A", "A B", "A {} contract B", "A\nB", "a/**/b", "é"] {
        for contract in named(name) {
            assert!(contract.is_err(), "{name:?}: {}", contract.unwrap().source);
        }
    }
}

#[test]
fn long_texts_are_refused_where_vyper_bounds_them() {
    let long = "x".repeat(65);
    let (goal, settlement) = intent(&long);
    assert!(
        vyper()
            .generate_cross_chain_intent(&goal, &settlement)
            .is_err()
    );
    assert!(
        vyper()
            .generate_compliance_monitor_contract(&monitoring(&long, None))
            .is_err()
    );
    assert!(
        vyper()
            .generate_ai_model_contract(&model(InferenceMode::OnChain, &long))
            .is_err()
    );
    let generator = vyper();
    for contract in [
        generator.generate_oracle_ai_contract(&oracle_model(&long, None)),
        generator.generate_dispute_resolution_contract(&dispute(&long, None)),
        generator.generate_dao_statute_governance(&dao(&long, false)),
        generator.generate_adaptive_contract(&adaptive(
            &long,
            AdaptationStrategy::UsageBased,
            None,
        )),
    ] {
        assert!(contract.is_err());
    }
}

#[test]
fn what_cannot_be_verified_is_unsupported() {
    let generator = solidity();
    let unsupported = |result: ChainResult<GeneratedContract>| {
        let error = result.unwrap_err();
        assert!(error.is_unsupported(), "{error}");
    };
    unsupported(generator.generate_zk_privacy(&zk_privacy(ZkProofSystem::Stark)));
    unsupported(vyper().generate_zk_privacy(&zk_privacy(ZkProofSystem::Groth16)));
    for config in [
        private(ZkProofSystem::Stark, false),
        PrivateStatuteConfig {
            use_zk_proofs: false,
            ..PrivateStatuteConfig::default()
        },
        PrivateStatuteConfig {
            hide_preconditions: false,
            ..PrivateStatuteConfig::default()
        },
    ] {
        unsupported(generator.generate_private_statute_contract(&support(), &config));
        unsupported(generator.generate_private_statute_circuit(&support(), &config));
    }
    unsupported(generator.generate_quantum_resistant_contract(
        "Vault",
        &QuantumResistantConfig {
            pattern: QuantumResistantPattern::Kyber,
            security_level: 3,
            hybrid_mode: false,
        },
    ));
    let mut custom = support();
    custom.preconditions.push(legalis_core::Condition::Custom {
        description: "good character".to_string(),
    });
    unsupported(
        generator
            .generate_private_statute_contract(&custom, &private(ZkProofSystem::Groth16, false)),
    );
}

#[test]
fn configurations_without_a_meaning_are_refused() {
    let generator = solidity();
    let quantum = QuantumResistantConfig {
        pattern: QuantumResistantPattern::Falcon,
        security_level: 3,
        hybrid_mode: false,
    };
    assert!(
        generator
            .generate_quantum_resistant_contract("Vault", &quantum)
            .is_err()
    );
    for threshold in [0, 101] {
        let config = BiometricConfig {
            threshold,
            ..BiometricConfig::default()
        };
        assert!(
            generator
                .generate_biometric_contract("Gate", &config)
                .is_err()
        );
    }
    for alert_threshold in [f64::NAN, -0.1, 1.1] {
        let config = PredictiveComplianceConfig {
            alert_threshold,
            ..PredictiveComplianceConfig::default()
        };
        assert!(
            generator
                .generate_predictive_compliance_contract("Watch", &config)
                .is_err()
        );
    }
    let mut rules = regulatory("payments");
    rules.rules.push(rules.rules[0].clone());
    assert!(
        generator
            .generate_self_executing_regulatory(&rules)
            .is_err()
    );
    rules.rules.clear();
    assert!(
        generator
            .generate_self_executing_regulatory(&rules)
            .is_err()
    );
    // One digit of the checksum's case is wrong; then no address at all.
    for oracle in [&ORACLE.replace("aA", "aa"), "0x12", "address(0); }"] {
        let config = BiometricConfig {
            oracle_address: Some(oracle.to_string()),
            ..BiometricConfig::default()
        };
        assert!(
            generator
                .generate_biometric_contract("Gate", &config)
                .is_err(),
            "{oracle}"
        );
        assert!(
            generator
                .generate_compliance_monitor_contract(&monitoring("payments", Some(oracle)))
                .is_err()
        );
    }
}

/// Every contract that comes with an ABI: the samples, and those with an
/// oracle that is fixed.
pub(crate) fn with_abi() -> Vec<(String, GeneratedContract)> {
    let mut all = with_texts("payments");
    all.extend(variants());
    all.extend(super::distant::contracts(""));
    for (suffix, generator) in [("sol", solidity()), ("vy", vyper())] {
        all.push((
            format!("ai_dispute_appeal_fixed.{suffix}.txt"),
            generator
                .generate_dispute_resolution_contract(&dispute("payments", Some(ORACLE)))
                .unwrap(),
        ));
    }
    all.push((
        "compliance_monitor_fixed.sol.txt".to_string(),
        solidity()
            .generate_compliance_monitor_contract(&monitoring("payments", Some(ORACLE)))
            .unwrap(),
    ));
    for (index, contract) in named("Sample").into_iter().enumerate() {
        all.push((format!("named_{index}.sol.txt"), contract.unwrap()));
    }
    all.push((
        "statute.sol.txt".to_string(),
        solidity().generate(&support()).unwrap(),
    ));
    all.retain(|(_, contract)| contract.abi.is_some());
    all
}
