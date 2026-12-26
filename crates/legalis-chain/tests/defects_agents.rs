//! What the generators of 0.1.6 pretended about intents, agents and
//! contracts between planets. The tests use its public interface only, and
//! every one of them failed on it.

use legalis_chain::*;

const HOLDER: &str = "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed";

fn solidity() -> ContractGenerator {
    ContractGenerator::new(TargetPlatform::Solidity)
}

fn vyper() -> ContractGenerator {
    ContractGenerator::new(TargetPlatform::Vyper)
}

/// The text of a function: from its name to the next declaration.
fn body(source: &str, name: &str) -> String {
    let head = if source.starts_with('#') {
        format!("def {name}(")
    } else {
        format!("function {name}(")
    };
    let at = source
        .find(&head)
        .unwrap_or_else(|| panic!("no {head}: {source}"));
    let rest = &source[at..];
    let ends = ["\n    }\n", "\n@external", "\n@internal", "\n@view"];
    let end = ends.iter().filter_map(|end| rest.find(end)).min();
    rest[..end.unwrap_or(rest.len())].to_string()
}

/// Without comments and empty lines.
fn code(text: &str) -> String {
    text.lines()
        .map(|line| line.split("//").next().unwrap_or_default().trim_end())
        .filter(|line| !line.trim_start().starts_with(['*', '#', '/']) && !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn balance(target: &str, operator: &str, value: &str) -> IntentCondition {
    IntentCondition {
        condition_type: IntentConditionType::Balance,
        target: target.to_string(),
        operator: operator.to_string(),
        value: value.to_string(),
    }
}

fn intent(id: &str) -> IntentSpecification {
    IntentSpecification {
        id: id.to_string(),
        outcome: "The deposit is returned".to_string(),
        preconditions: Vec::new(),
        postconditions: vec![balance(HOLDER, ">=", "1000")],
        constraints: Vec::new(),
        deadline: Some(4_000_000_000),
        solver_preferences: SolverPreferences::default(),
    }
}

#[test]
fn an_intent_is_carried_out_by_its_solver() {
    let sol = solidity()
        .generate_intent_spec_contract(&intent("deposit"))
        .unwrap();
    let text = code(&sol.source);
    assert!(text.contains(".solve{"), "{}", sol.source);
    let vy = vyper()
        .generate_intent_spec_contract(&intent("deposit"))
        .unwrap();
    assert!(vy.source.contains(".solve("), "{}", vy.source);
}

#[test]
fn a_composed_intent_does_something() {
    let compose = |execution_order, failure_handling| {
        let mut second = intent("second");
        second.postconditions = vec![balance(HOLDER, ">=", "2000")];
        IntentComposition {
            id: "tenancy".to_string(),
            intents: vec![intent("first"), second],
            execution_order,
            atomic: false,
            failure_handling,
        }
    };
    for generator in [solidity(), vyper()] {
        let mut seen = std::collections::BTreeSet::new();
        for order in [
            ExecutionOrder::Sequential,
            ExecutionOrder::Parallel,
            ExecutionOrder::DependencyBased,
        ] {
            for failure in [
                FailureHandling::RevertAll,
                FailureHandling::Continue,
                FailureHandling::Partial,
            ] {
                let contract = generator
                    .generate_intent_composition(&compose(order.clone(), failure))
                    .unwrap();
                let text = code(&contract.source);
                assert!(text.contains("2000"), "a condition is lost: {text}");
                assert!(text.contains(".solve"), "{text}");
                seen.insert(text);
            }
        }
        // Without dependencies between them, intents may run in any order.
        assert!(seen.len() >= 6, "{} kinds of control flow", seen.len());
    }
}

#[test]
fn dependencies_that_cannot_be_met_are_refused() {
    let waits_for = |id: &str, other: &str| {
        let mut out = intent(id);
        out.preconditions = vec![IntentCondition {
            condition_type: IntentConditionType::State,
            target: other.to_string(),
            operator: "==".to_string(),
            value: "completed".to_string(),
        }];
        out
    };
    for intents in [
        vec![waits_for("a", "b"), waits_for("b", "a")],
        vec![waits_for("a", "a")],
        vec![waits_for("a", "nobody")],
    ] {
        let composition = IntentComposition {
            id: "tenancy".to_string(),
            intents,
            execution_order: ExecutionOrder::DependencyBased,
            atomic: false,
            failure_handling: FailureHandling::Partial,
        };
        assert!(
            solidity()
                .generate_intent_composition(&composition)
                .is_err()
        );
    }
}

#[test]
fn only_the_settlement_settles_and_only_once() {
    let config = SolverNetworkConfig {
        name: "leases".to_string(),
        registry_address: HOLDER.to_string(),
        settlement_address: HOLDER.to_string(),
        supported_chains: vec!["ethereum".to_string()],
        mev_protection: true,
    };
    let contract = solidity()
        .generate_solver_network_contract(&config)
        .unwrap();
    let settle = body(&contract.source, "settleIntent");
    assert!(settle.contains("msg.sender == settlement"), "{settle}");
    assert!(
        contract.source.contains(HOLDER),
        "the addresses are ignored"
    );
    let contract = vyper().generate_solver_network_contract(&config).unwrap();
    let settle = body(&contract.source, "settle_intent");
    assert!(settle.contains("msg.sender == self.settlement"), "{settle}");
}

#[test]
fn a_reveal_is_compared_with_its_commitment() {
    for (generator, name) in [(solidity(), "revealIntent"), (vyper(), "reveal_intent")] {
        let contract = generator
            .generate_mev_protected_intent(&intent("sale"), MevProtectionStrategy::CommitReveal)
            .unwrap();
        let reveal = body(&contract.source, name);
        for part in ["block.number", "msg.sender", "instructions", "_execute("] {
            assert!(reveal.contains(part), "no {part}: {reveal}");
        }
    }
}

#[test]
fn every_protection_against_reordering_executes_the_intent() {
    for generator in [solidity(), vyper()] {
        let mut seen = std::collections::BTreeSet::new();
        for strategy in [
            MevProtectionStrategy::CommitReveal,
            MevProtectionStrategy::PrivateMempool,
            MevProtectionStrategy::ThresholdEncryption,
            MevProtectionStrategy::BatchAuction,
            MevProtectionStrategy::Twap,
        ] {
            let contract = generator
                .generate_mev_protected_intent(&intent("sale"), strategy)
                .unwrap();
            let text = code(&contract.source);
            assert!(text.contains(".solve"), "{strategy:?}: {text}");
            assert!(seen.insert(text.replace(&format!("{strategy:?}"), "")));
        }
    }
}

fn enforcement(condition: &str) -> AutonomousEnforcementConfig {
    AutonomousEnforcementConfig {
        agent_id: "escrow".to_string(),
        rules: vec![EnforcementRule {
            rule_id: "deposit".to_string(),
            condition: condition.to_string(),
            action: EnforcementAction::Freeze,
            severity: EnforcementSeverity::High,
        }],
        monitoring_interval: 100,
        execution_threshold: 50,
        grace_period: 3600,
        notification_addresses: vec![HOLDER.to_string()],
        escalation_enabled: true,
    }
}

#[test]
fn an_agent_knows_and_checks_its_rules() {
    for generator in [solidity(), vyper()] {
        let of =
            |condition: &str| generator.generate_autonomous_enforcement(&enforcement(condition));
        let a = of("balance < 1000").unwrap();
        let b = of("balance < 2000").unwrap();
        assert_ne!(code(&a.source), code(&b.source));
        assert!(code(&a.source).contains("< 1000"), "{}", a.source);
        assert!(a.source.contains(HOLDER), "nobody is notified");
        let error = of("in good faith").unwrap_err();
        assert!(error.is_unsupported(), "{error}");
    }
}

#[test]
fn not_everybody_freezes_accounts() {
    let contract = vyper()
        .generate_autonomous_enforcement(&enforcement("balance < 1000"))
        .unwrap();
    let unfreeze = body(&contract.source, "unfreeze_account");
    assert!(unfreeze.contains("msg.sender"), "{unfreeze}");
}

#[test]
fn a_treasury_moves_its_assets() {
    let limits = |a: (u8, u8), b: (u8, u8)| AiManagedTreasuryConfig {
        treasury_name: "fund".to_string(),
        strategy: TreasuryStrategy::Balanced,
        risk_tolerance: 40,
        rebalancing_frequency: 100,
        allocation_constraints: [("stable", a), ("ether", b)]
            .into_iter()
            .map(
                |(name, (min_percentage, max_percentage))| AllocationConstraint {
                    asset_type: name.to_string(),
                    min_percentage,
                    max_percentage,
                },
            )
            .collect(),
        performance_targets: Vec::new(),
        emergency_withdrawal: true,
    };
    let contract = solidity()
        .generate_ai_managed_treasury(&limits((20, 70), (30, 80)))
        .unwrap();
    assert!(
        contract.source.contains("block.number"),
        "blocks, not seconds"
    );
    let text = code(&contract.source);
    for part in [".swap(", "latestRoundData", "targets"] {
        assert!(text.contains(part), "no {part}");
    }
    for impossible in [
        limits((70, 20), (30, 80)),
        limits((60, 70), (50, 80)),
        limits((0, 40), (0, 40)),
    ] {
        assert!(
            solidity()
                .generate_ai_managed_treasury(&impossible)
                .is_err()
        );
    }
}

#[test]
fn reputation_decays() {
    let config = |decay_rate| ReputationAccessControlConfig {
        system_name: "tenants".to_string(),
        metrics: Vec::new(),
        tiers: vec![AccessTier {
            tier_name: "trusted".to_string(),
            min_reputation: 321,
            permissions: vec!["sublet".to_string()],
        }],
        decay_rate,
        update_frequency: 100,
        slashing_enabled: true,
    };
    let contract = solidity()
        .generate_reputation_access_control(&config(5))
        .unwrap();
    assert!(contract.source.contains("321"), "the tiers are ignored");
    for reader in ["getReputation", "hasAccess"] {
        let text = body(&contract.source, reader);
        assert!(text.contains("_current("), "{text}");
    }
    assert!(
        solidity()
            .generate_reputation_access_control(&config(101))
            .is_err()
    );
}

fn space(platform: TargetPlatform) -> Vec<(&'static str, ChainResult<GeneratedContract>)> {
    let generator = ContractGenerator::new(platform);
    vec![
        (
            "confirmBlock",
            generator.generate_latency_tolerant_consensus(&LatencyTolerantConsensusConfig {
                network_name: "Earth-Mars".to_string(),
                max_latency: 1400,
                min_validators: 3,
                timeout_multiplier: 3,
                store_and_forward: true,
                optimistic_confirmation: true,
            }),
        ),
        (
            "completeVerification",
            generator.generate_delay_tolerant_verification(&DelayTolerantVerificationConfig {
                verification_name: "probe".to_string(),
                max_delay: 5000,
                method: DelayTolerantMethod::AsyncEventual,
                store_intermediate: true,
                batch_verification: false,
                priority: VerificationPriority::High,
            }),
        ),
        (
            "confirmData",
            generator.generate_satellite_oracle(&SatelliteOracleConfig {
                oracle_id: "weather".to_string(),
                constellation: SatelliteConstellation::Geo,
                data_sources: vec![SatelliteDataSource {
                    name: "storm".to_string(),
                    data_type: SatelliteDataType::Environmental,
                    interval: 60,
                }],
                update_frequency: 60,
                redundancy: 3,
                delay_compensation: true,
            }),
        ),
    ]
}

#[test]
fn a_confirmation_counts_once_and_from_members_only() {
    for (name, contract) in space(TargetPlatform::Solidity) {
        let contract = contract.unwrap();
        let text = body(&contract.source, name);
        assert!(
            text.contains("onlyMember") || text.contains("_member("),
            "{text}"
        );
        assert!(
            contract.source.contains("Already confirmed"),
            "{}",
            contract.source
        );
    }
    for (name, contract) in space(TargetPlatform::Move) {
        assert!(contract.is_err(), "{name}: Solidity that is called Move");
    }
}

fn jurisdictions(default: &str) -> MultiPlanetaryJurisdictionConfig {
    MultiPlanetaryJurisdictionConfig {
        contract_id: "habitat".to_string(),
        jurisdictions: vec![PlanetaryJurisdiction {
            name: "Mars-Colony-Alpha".to_string(),
            celestial_body: CelestialBody::Mars,
            legal_framework: "Outer Space Treaty".to_string(),
            applicable_laws: vec!["Article VIII".to_string()],
        }],
        conflict_resolution: ConflictResolutionMethod::Hierarchical,
        default_jurisdiction: default.to_string(),
        cross_enforcement: true,
    }
}

#[test]
fn a_jurisdiction_is_one_of_the_configuration() {
    let of = |default| solidity().generate_multi_planetary_jurisdiction(&jurisdictions(default));
    let contract = of("Mars-Colony-Alpha").unwrap();
    assert!(contract.source.contains("Outer Space Treaty"));
    let add = body(&contract.source, "addJurisdiction");
    assert!(
        add.contains("msg.sender") || add.contains("onlyOwner"),
        "{add}"
    );
    assert!(of("Atlantis").is_err());
}

#[test]
fn a_moving_clock_goes_slower() {
    let of = |relativistic_adjustment, velocity_factor| {
        solidity().generate_time_dilated_temporal(&TimeDilatedTemporalConfig {
            contract_name: "voyage".to_string(),
            reference_frame: "Earth-UTC".to_string(),
            relativistic_adjustment,
            velocity_factor,
            gravitational_factor: 1.0,
            sync_interval: 1000,
            drift_tolerance: 5,
        })
    };
    // sqrt(1 - 0.6^2) = 0.8
    let contract = of(true, 0.6).unwrap();
    assert!(
        contract.source.contains("800000000000000000"),
        "{}",
        contract.source
    );
    let still = of(false, 0.6).unwrap();
    assert!(still.source.contains("1000000000000000000"));
    for impossible in [f64::NAN, f64::INFINITY, -0.1, 1.0] {
        assert!(of(true, impossible).is_err());
    }
}

/// Every event and every external function of the contract's own text.
#[test]
fn an_abi_is_that_of_the_contract() {
    let generator = solidity();
    let mut contracts = vec![
        generator
            .generate_intent_spec_contract(&intent("deposit"))
            .unwrap(),
        generator
            .generate_autonomous_enforcement(&enforcement("balance < 1000"))
            .unwrap(),
        generator
            .generate_audit_trail(&AuditTrailConfig {
                immutable: true,
                comprehensive: true,
                include_sensitive_data: false,
                retention_days: 365,
                encrypted: false,
                cryptographic_proof: true,
            })
            .unwrap(),
    ];
    contracts.extend(
        space(TargetPlatform::Solidity)
            .into_iter()
            .map(|(_, contract)| contract.unwrap()),
    );
    for contract in contracts {
        let abi = contract.abi.expect("an ABI");
        let text = code(&contract.source);
        let at = text.rfind("\ncontract ").expect("a contract");
        for line in text[at..].lines() {
            let line = line.trim();
            let Some((kind, rest)) = line.split_once(' ') else {
                continue;
            };
            if kind != "event" && kind != "function" {
                continue;
            }
            let name = rest.split('(').next().unwrap_or_default();
            if kind == "function" && name.starts_with('_') {
                continue;
            }
            let hidden = body_head(&text[at..], line);
            if kind == "function" && (hidden.contains(" internal") || hidden.contains(" private")) {
                continue;
            }
            assert!(
                abi.replace(' ', "")
                    .contains(&format!("\"name\":\"{name}\"")),
                "{}: {kind} {name} is not in the ABI",
                contract.name
            );
        }
    }
}

/// The head of the function that starts with `line`.
fn body_head<'a>(text: &'a str, line: &str) -> &'a str {
    let rest = text.find(line).map_or("", |at| &text[at..]);
    &rest[..rest.find('{').unwrap_or(rest.len())]
}
