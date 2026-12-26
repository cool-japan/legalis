//! Contracts of intents, agents and distant parties, and those for
//! regulations: configurations that together take every branch of their
//! templates.

use crate::*;

const HOLDER: &str = "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed";

fn balance(target: &str, operator: &str, value: &str) -> IntentCondition {
    IntentCondition {
        condition_type: IntentConditionType::Balance,
        target: target.to_string(),
        operator: operator.to_string(),
        value: value.to_string(),
    }
}
fn constraint(
    constraint_type: IntentConstraintType,
    value: &str,
    strict: bool,
) -> IntentConstraint {
    IntentConstraint {
        constraint_type,
        value: value.to_string(),
        strict,
    }
}
fn intent(text: &str, id: &str) -> IntentSpecification {
    IntentSpecification {
        id: format!("{text}{id}"),
        outcome: format!("{text}The deposit is returned"),
        preconditions: vec![],
        postconditions: vec![balance(HOLDER, ">=", "1000")],
        constraints: Vec::new(),
        deadline: Some(4_000_000_000),
        solver_preferences: SolverPreferences {
            max_fee_bps: 1000,
            ..SolverPreferences::default()
        },
    }
}
/// The contracts with their file names. Every free text of the configurations
/// begins with `text`.
pub(crate) fn contracts(text: &str) -> Vec<(String, GeneratedContract)> {
    let t = |rest: &str| format!("{text}{rest}");
    let mut all = Vec::new();
    let mut save = |name: &str, contract: ChainResult<GeneratedContract>| {
        let contract = contract.unwrap_or_else(|e| panic!("{name}: {e}"));
        let suffix = match contract.platform {
            TargetPlatform::Vyper => "vy",
            _ => "sol",
        };
        all.push((format!("{name}.{suffix}.txt"), contract));
    };

    for platform in [TargetPlatform::Solidity, TargetPlatform::Vyper] {
        let g = ContractGenerator::new(platform);
        let plain = intent(text, "plain");
        let mut hard = intent(text, "hard");
        hard.preconditions = vec![IntentCondition {
            condition_type: IntentConditionType::Timestamp,
            target: String::new(),
            operator: ">=".into(),
            value: "1000".into(),
        }];
        hard.constraints = vec![
            constraint(IntentConstraintType::MaxGasCost, "300000", true),
            constraint(IntentConstraintType::MinOutput, "500", true),
        ];
        let mut soft = intent(text, "soft");
        soft.postconditions = vec![];
        soft.constraints = vec![
            constraint(IntentConstraintType::MaxGasCost, "30000", false),
            constraint(IntentConstraintType::MinOutput, "500", false),
        ];
        for (n, i) in [("plain", &plain), ("hard", &hard), ("soft", &soft)] {
            save(&format!("intent_{n}"), g.generate_intent_spec_contract(i));
        }
        for (n, s) in [
            ("commit", MevProtectionStrategy::CommitReveal),
            ("relay", MevProtectionStrategy::PrivateMempool),
            ("threshold", MevProtectionStrategy::ThresholdEncryption),
            ("auction", MevProtectionStrategy::BatchAuction),
            ("twap", MevProtectionStrategy::Twap),
        ] {
            for (m, i) in [("plain", &plain), ("hard", &hard)] {
                save(
                    &format!("mev_{n}_{m}"),
                    g.generate_mev_protected_intent(i, s),
                );
            }
        }
        for on in [false, true] {
            for a in ["", HOLDER] {
                save(
                    &format!("network_{on}_{}", a.len()),
                    g.generate_solver_network_contract(&SolverNetworkConfig {
                        name: t("leases"),
                        registry_address: a.into(),
                        settlement_address: a.into(),
                        supported_chains: if on {
                            vec![t("ethereum"), t("base")]
                        } else {
                            vec![]
                        },
                        mev_protection: on,
                    }),
                );
            }
        }
        let mut list: Vec<IntentSpecification> = vec![
            intent(text, "first"),
            intent(text, "second"),
            intent(text, "third"),
        ];
        list[1].postconditions = vec![balance(
            "0x000000000000000000000000000000000000dEaD",
            ">=",
            "2000",
        )];
        list[2].postconditions = vec![];
        list[2].constraints = vec![
            constraint(IntentConstraintType::MaxGasCost, "300000", true),
            constraint(IntentConstraintType::MinOutput, "500", true),
        ];
        for (o, order) in [
            ("seq", ExecutionOrder::Sequential),
            ("par", ExecutionOrder::Parallel),
            ("dep", ExecutionOrder::DependencyBased),
        ] {
            for (f, failure) in [
                ("revert", FailureHandling::RevertAll),
                ("continue", FailureHandling::Continue),
                ("partial", FailureHandling::Partial),
            ] {
                let mut intents = list.clone();
                if o == "dep" {
                    // The first waits for the second.
                    intents[0].preconditions = vec![IntentCondition {
                        condition_type: IntentConditionType::State,
                        target: t("second"),
                        operator: "==".into(),
                        value: "completed".into(),
                    }];
                }
                save(
                    &format!("comp_{o}_{f}"),
                    g.generate_intent_composition(&IntentComposition {
                        id: t("tenancy"),
                        intents,
                        execution_order: order.clone(),
                        atomic: false,
                        failure_handling: failure,
                    }),
                );
            }
        }

        let rule = |id: &str, condition: &str, action, severity| EnforcementRule {
            rule_id: t(id),
            condition: condition.into(),
            action,
            severity,
        };
        use EnforcementAction as A;
        use EnforcementSeverity as S;
        let agent = |rules, threshold, escalation_enabled| AutonomousEnforcementConfig {
            agent_id: t("escrow"),
            rules,
            monitoring_interval: 100,
            execution_threshold: threshold,
            grace_period: 3600,
            notification_addresses: vec![HOLDER.into()],
            escalation_enabled,
        };
        save(
            "enf_balance",
            g.generate_autonomous_enforcement(&agent(
                vec![rule("deposit", "balance < 1000", A::Freeze, S::High)],
                50,
                true,
            )),
        );
        save(
            "enf_revert",
            g.generate_autonomous_enforcement(&agent(
                vec![rule("deposit", "balance < 1000", A::Revert, S::High)],
                80,
                false,
            )),
        );
        save(
            "enf_all",
            g.generate_autonomous_enforcement(&agent(
                vec![
                    rule(
                        "freeze",
                        "score < limit and not (tier >= 3 or tier == 0)",
                        A::Freeze,
                        S::Critical,
                    ),
                    rule("revert", "arrears > 5", A::Revert, S::High),
                    rule(
                        "penalty",
                        "balance < 1000 && noise > 7",
                        A::Penalty,
                        S::Medium,
                    ),
                    rule("notify", "balance > 5000", A::Notify, S::Low),
                    rule("escalate", "disputes != 0", A::Escalate, S::High),
                    rule("remediate", "stock <= 10", A::Remediate, S::High),
                ],
                60,
                true,
            )),
        );
    }
    let g = ContractGenerator::new(TargetPlatform::Solidity);
    let limit = |n: &str, min_percentage, max_percentage| AllocationConstraint {
        asset_type: t(n),
        min_percentage,
        max_percentage,
    };
    let mut fund = AiManagedTreasuryConfig {
        treasury_name: t("fund"),
        strategy: TreasuryStrategy::Balanced,
        risk_tolerance: 30,
        rebalancing_frequency: 100,
        allocation_constraints: vec![
            limit("stable", 20, 70),
            limit("ether", 10, 80),
            limit("gold", 0, 50),
        ],
        performance_targets: vec![PerformanceTarget {
            target_name: t("growth"),
            target_value: "5.25%".into(),
            timeframe: 1000,
        }],
        emergency_withdrawal: true,
    };
    save("treasury_full", g.generate_ai_managed_treasury(&fund));
    fund.performance_targets.clear();
    fund.emergency_withdrawal = false;
    save("treasury_plain", g.generate_ai_managed_treasury(&fund));
    let tier = |n: &str, min_reputation, p: &str| AccessTier {
        tier_name: t(n),
        min_reputation,
        permissions: vec![t(p)],
    };
    let metric = |n: &str, weight, calculation_method| ReputationMetric {
        metric_name: t(n),
        weight,
        calculation_method,
    };
    let mut r = ReputationAccessControlConfig {
        system_name: t("tenants"),
        metrics: vec![],
        tiers: vec![tier("known", 50, "rent"), tier("trusted", 321, "sublet")],
        decay_rate: 5,
        update_frequency: 100,
        slashing_enabled: true,
    };
    save("rep_decay", g.generate_reputation_access_control(&r));
    r.metrics = vec![
        metric("payments", 70, ReputationCalculation::VolumeBased),
        metric("years", 30, ReputationCalculation::TimeBased),
    ];
    r.decay_rate = 0;
    r.tiers.clear();
    r.slashing_enabled = false;
    save("rep_metrics", g.generate_reputation_access_control(&r));
    for (n, store_and_forward, optimistic_confirmation) in
        [("full", true, true), ("plain", false, false)]
    {
        save(
            &format!("cons_{n}"),
            g.generate_latency_tolerant_consensus(&LatencyTolerantConsensusConfig {
                network_name: t("lunar"),
                max_latency: 600,
                min_validators: 2,
                timeout_multiplier: 3,
                store_and_forward,
                optimistic_confirmation,
            }),
        );
    }
    for (n, method) in [
        ("event", DelayTolerantMethod::AsyncEventual),
        ("check", DelayTolerantMethod::Checkpoint),
        ("merkle", DelayTolerantMethod::MerkleAggregation),
        ("bundle", DelayTolerantMethod::BundleAndVerify),
        ("fraud", DelayTolerantMethod::OptimisticFraud),
    ] {
        for (m, on) in [("full", true), ("plain", false)] {
            save(
                &format!("ver_{n}_{m}"),
                g.generate_delay_tolerant_verification(&DelayTolerantVerificationConfig {
                    verification_name: t("deep"),
                    max_delay: 1000,
                    method: method.clone(),
                    store_intermediate: on,
                    batch_verification: on,
                    priority: VerificationPriority::High,
                }),
            );
        }
    }
    let place = |n: &str, celestial_body, laws: &[&str]| PlanetaryJurisdiction {
        name: t(n),
        celestial_body,
        legal_framework: t("Outer Space Treaty"),
        applicable_laws: laws.iter().map(|l| t(l)).collect(),
    };
    for (n, conflict_resolution) in [
        ("first", ConflictResolutionMethod::FirstJurisdiction),
        ("vote", ConflictResolutionMethod::MajorityVote),
        ("arb", ConflictResolutionMethod::Arbitration),
        ("rank", ConflictResolutionMethod::Hierarchical),
    ] {
        save(
            &format!("jur_{n}"),
            g.generate_multi_planetary_jurisdiction(&MultiPlanetaryJurisdictionConfig {
                contract_id: t("sol"),
                jurisdictions: vec![
                    place(
                        "Mars Colony",
                        CelestialBody::Mars,
                        &["Charter", "Water Act"],
                    ),
                    place("Luna", CelestialBody::Moon, &[]),
                    place(
                        "Ceres",
                        CelestialBody::Other(t("dwarf planet")),
                        &["Belt Code"],
                    ),
                ],
                cross_enforcement: n == "arb",
                conflict_resolution,
                default_jurisdiction: t("Ceres"),
            }),
        );
    }
    for (n, relativistic_adjustment, velocity_factor) in [("fast", true, 0.6), ("rest", false, 0.0)]
    {
        save(
            &format!("dil_{n}"),
            g.generate_time_dilated_temporal(&TimeDilatedTemporalConfig {
                contract_name: t("ship"),
                reference_frame: t("Sun"),
                relativistic_adjustment,
                velocity_factor,
                gravitational_factor: 1.0,
                sync_interval: 1000,
                drift_tolerance: 5,
            }),
        );
    }
    let feed = |n: &str, data_type, interval| SatelliteDataSource {
        name: t(n),
        data_type,
        interval,
    };
    for (n, constellation, delay_compensation) in [
        ("lunar", SatelliteConstellation::LunarOrbit, true),
        ("own", SatelliteConstellation::Custom(t("L2")), false),
    ] {
        save(
            &format!("sat_{n}"),
            g.generate_satellite_oracle(&SatelliteOracleConfig {
                oracle_id: t("eye"),
                constellation,
                data_sources: vec![
                    feed("ice", SatelliteDataType::ResourceAvailability, 100),
                    feed("dust", SatelliteDataType::Custom(t("dust")), 50),
                ],
                update_frequency: 60,
                redundancy: 2,
                delay_compensation,
            }),
        );
    }

    for (n, on) in [("full", true), ("plain", false)] {
        save(
            &format!("sec_{n}"),
            g.generate_sec_compliance(&SecComplianceConfig {
                regulation_d: on,
                regulation_s: on,
                regulation_a_plus: on,
                accredited_investor_check: on,
                transfer_restrictions: on,
                lockup_period_days: 365,
            }),
        );
        save(
            &format!("gdpr_{n}"),
            g.generate_gdpr_compliance(&GdprComplianceConfig {
                right_to_erasure: on,
                right_to_portability: on,
                right_to_rectification: on,
                purpose_limitation: on,
                data_minimization: on,
                consent_management: on,
            }),
        );
        save(
            &format!("kyc_{n}"),
            g.generate_kyc_aml_contract(&KycAmlConfig {
                verification_level: 2,
                address_verification: on,
                source_of_funds: on,
                pep_screening: on,
                sanctions_screening: on,
                transaction_monitoring: on,
                suspicious_activity_reporting: on,
            }),
        );
        save(
            &format!("liquidation_{n}"),
            g.generate_liquidation_cascade_prevention(&LiquidationCascadeConfig {
                circuit_breaker: on,
                max_liquidation_per_block: 10,
                price_impact_threshold: 5,
                emergency_pause: on,
                gradual_liquidation: on,
            }),
        );
        save(
            &format!("fair_launch_{n}"),
            g.generate_fair_launch(&FairLaunchConfig {
                no_premine: on,
                sale_duration_blocks: 1000,
                max_contribution_per_address: on.then_some(5_000_000),
                min_contribution: 1000,
                team_vesting_months: 12,
                anti_bot_protection: on,
            }),
        );
        save(
            &format!("rbac_{n}"),
            g.generate_enterprise_rbac(&RbacConfig {
                roles: if on {
                    vec!["Case Manager".into(), "Auditor".into()]
                } else {
                    vec![]
                },
                hierarchical: on,
                dynamic_assignment: on,
                role_expiration: on,
                audit_logging: on,
            }),
        );
        save(
            &format!("supply_chain_{n}"),
            g.generate_supply_chain_verification(&SupplyChainConfig {
                track_origin: on,
                custody_chain: on,
                qa_checkpoints: on,
                condition_monitoring: on,
                counterfeit_protection: on,
                compliance_certification: on,
            }),
        );
        save(
            &format!("audit_trail_{n}"),
            g.generate_audit_trail(&AuditTrailConfig {
                immutable: on,
                comprehensive: on,
                include_sensitive_data: on,
                retention_days: 3650,
                encrypted: on,
                cryptographic_proof: on,
            }),
        );
    }
    all.extend(crate::generate::assets::tests::contracts(text));
    all
}
