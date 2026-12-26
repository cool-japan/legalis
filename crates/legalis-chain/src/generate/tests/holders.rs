//! The contracts of the modules `guarded`, `registers` and `accounts` in every
//! configuration. Each was compiled (solc 0.8.30, vyper 0.3.10). A part of the
//! configurations ran in Foundry, the accounts with the entry points v0.7 to
//! v0.9; `tests/golden/contracts` holds some of the sources.

use crate::*;

fn solidity() -> ContractGenerator {
    ContractGenerator::new(TargetPlatform::Solidity)
}

fn bits(n: u32, i: u32) -> Vec<bool> {
    (0..n).map(|b| i >> b & 1 == 1).collect()
}

/// `name_010`: which options are on.
fn tag(name: &str, on: &[bool]) -> String {
    let on: String = on.iter().map(|on| if *on { '1' } else { '0' }).collect();
    format!("{name}_{on}")
}

/// Every combination of the options, `(name, contract)`.
fn all() -> Vec<(String, GeneratedContract)> {
    let mut out = Vec::new();
    let mut put = |name: &str, contract: ChainResult<GeneratedContract>| {
        let contract = contract.unwrap_or_else(|e| panic!("{name}: {e}"));
        let suffix = match contract.platform {
            TargetPlatform::Vyper => "vy",
            _ => "sol",
        };
        out.push((format!("{name}.{suffix}.txt"), contract));
    };
    let s = solidity();
    let v = ContractGenerator::new(TargetPlatform::Vyper);
    for i in 0..16 {
        let b = bits(4, i);
        if b[0] && !b[2] && !b[3] {
            continue;
        }
        let c = CircuitBreakerConfig {
            name: "Breaker".into(),
            auto_trigger: b[0],
            time_based: b[1],
            max_volume_threshold: b[2].then_some(1000),
            max_tx_per_block: b[3].then_some(3),
            cooldown_period: 3600,
        };
        put(&tag("breaker", &b), s.generate_circuit_breaker(&c));
        put(&tag("breaker", &b), v.generate_circuit_breaker(&c));
    }
    for i in 0..8 {
        let b = bits(3, i);
        let c = MevProtectionConfig {
            name: "Router".into(),
            sandwich_protection: b[0],
            frontrun_protection: b[1],
            commit_reveal: b[2],
            max_slippage_bps: 100,
            min_block_delay: 2,
        };
        put(&tag("mev", &b), s.generate_mev_protection(&c));
        put(&tag("mev", &b), v.generate_mev_protection(&c));
    }
    put("plasma", s.generate_plasma_contract("Fast"));
    put("channel", s.generate_state_channel("Fast"));
    for l in [None, Some(1000)] {
        put(
            &format!("wallet_{}", l.is_some()),
            s.generate_multisig(&MultisigConfig {
                name: "Team".into(),
                owners: [
                    "0x0000000000000000000000000000000000001001",
                    "0x0000000000000000000000000000000000001002",
                    "0x0000000000000000000000000000000000001003",
                ]
                .map(String::from)
                .to_vec(),
                required_confirmations: 2,
                daily_limit: l,
            }),
        );
    }
    for i in 0..4 {
        let b = bits(2, i);
        put(
            &tag("health", &b),
            s.generate_health_data_contract(
                "Health",
                &HealthDataConfig {
                    data_type: HealthDataType::VitalSigns,
                    hipaa_compliant: b[0],
                    encrypted: b[1],
                    oracle_address: None,
                },
            ),
        );
        for (n, l) in [
            ("ctl", GeneticPrivacyLevel::ControlledAccess),
            ("psd", GeneticPrivacyLevel::Pseudonymization),
            ("zk", GeneticPrivacyLevel::ZeroKnowledge),
            ("anon", GeneticPrivacyLevel::FullAnonymization),
        ] {
            if n == "anon" && b[0] {
                continue;
            }
            put(
                &tag(&format!("genetic_{n}"), &b),
                s.generate_genetic_privacy_contract(
                    "Genes",
                    &GeneticPrivacyConfig {
                        privacy_level: l,
                        consent_management: b[0],
                        audit_logging: b[1],
                        retention_period: 30,
                    },
                ),
            );
        }
        put(
            &tag("life", &b),
            s.generate_life_event_trigger_contract(
                "Will",
                &LifeEventTriggerConfig {
                    event_type: LifeEventType::Death,
                    auto_execute: b[0],
                    require_attestations: b[1],
                    min_attestations: 2,
                },
            ),
        );
        put(
            &tag("carbon", &b),
            s.generate_carbon_credit_contract(
                "Credits",
                &CarbonCreditConfig {
                    credit_type: CarbonCreditType::Removal,
                    verification_oracle: b[0],
                    retirement_tracking: b[1],
                    co2_per_token: 1000,
                    oracle_address: None,
                },
            ),
        );
        put(
            &tag("iot", &b),
            s.generate_iot_sensor_contract(
                "Sensors",
                &IoTSensorConfig {
                    sensor_type: IoTSensorType::Temperature,
                    realtime_monitoring: b[0],
                    data_validation: b[1],
                    alert_threshold: 40,
                    oracle_address: None,
                },
            ),
        );
        for m in [
            vec![EnvironmentalMetric::WaterUsage],
            vec![
                EnvironmentalMetric::BiodiversityIndex,
                EnvironmentalMetric::CarbonEmissions,
            ],
        ] {
            put(
                &tag(&format!("env{}", m.len()), &b),
                s.generate_environmental_monitoring_contract(
                    "Nature",
                    &EnvironmentalMonitoringConfig {
                        metrics: m,
                        auto_compliance: b[0],
                        alerts_enabled: b[1],
                        reporting_interval: 3600,
                    },
                ),
            );
        }
        if !b[0] || b[1] {
            put(
                &tag("meta", &b),
                s.generate_metaverse_portability_contract(
                    "Portal",
                    &MetaversePortabilityConfig {
                        platforms: vec![
                            MetaversePlatform::Decentraland,
                            MetaversePlatform::TheSandbox,
                        ],
                        format_conversion: b[0],
                        metadata_preservation: b[1],
                        bridge_enabled: true,
                    },
                ),
            );
        }
    }
    for i in 0..8 {
        let b = bits(3, i);
        put(
            &tag("bio", &b),
            s.generate_biodiversity_offset_contract(
                "Offsets",
                &BiodiversityOffsetConfig {
                    habitat_tracking: b[0],
                    species_monitoring: b[1],
                    verification_enabled: b[2],
                    offset_ratio: (3, 2),
                },
            ),
        );
        put(
            &tag("property", &b),
            s.generate_virtual_property_contract(
                "Lots",
                &VirtualPropertyConfig {
                    property_type: VirtualPropertyType::Land,
                    cross_platform: b[0],
                    rental_enabled: b[1],
                    subdivision_enabled: b[2],
                },
            ),
        );
    }
    for i in 0..16 {
        let b = bits(4, i);
        put(
            &tag("circular", &b),
            s.generate_circular_economy_contract(
                "Loop",
                &CircularEconomyConfig {
                    material_tracking: b[0],
                    recycling_verification: b[1],
                    lifecycle_tracking: b[2],
                    supply_chain_transparency: b[3],
                },
            ),
        );
    }
    let all = [
        AvatarRightType::Identity,
        AvatarRightType::Commercial,
        AvatarRightType::Privacy,
        AvatarRightType::Portability,
    ];
    for i in 0..128 {
        let b = bits(7, i);
        put(
            &tag("avatar", &b),
            s.generate_avatar_rights_contract(
                "Persona",
                &AvatarRightsConfig {
                    rights: all
                        .iter()
                        .zip(&b)
                        .filter(|(_, w)| **w)
                        .map(|(r, _)| *r)
                        .collect(),
                    cross_platform_identity: b[4],
                    biometric_binding: b[5],
                    reputation_tracking: b[6],
                },
            ),
        );
    }

    let g = |n: usize| {
        (1..=n)
            .map(|i| format!("0x{:040x}", 0x1000 + i))
            .collect::<Vec<_>>()
    };
    for i in 0..16 {
        let b = bits(4, i);
        put(
            &tag("acct", &b),
            s.generate_smart_account(&AccountAbstractionConfig {
                name: "Wallet".into(),
                session_keys: b[0],
                social_recovery: b[1],
                guardians: if b[1] { g(3) } else { vec![] },
                spending_limits: b[2],
                paymaster: b[3],
            }),
        );
    }
    for (t, k) in [
        ("ver", PaymasterType::Verifying),
        ("tok", PaymasterType::Token),
        ("dep", PaymasterType::Deposit),
    ] {
        for d in [None, Some(1000)] {
            let tokens = if t == "tok" { g(2) } else { vec![] };
            put(
                &format!("pay_{t}_{}", d.is_some()),
                s.generate_paymaster(&PaymasterConfig {
                    name: "Payer".into(),
                    paymaster_type: k,
                    initial_deposit: d,
                    token_payment: t == "tok",
                    allowed_tokens: tokens,
                }),
            );
        }
    }
    out
}

/// Those with a reviewed file: nothing, and everything, that can be asked for.
pub(crate) fn samples() -> Vec<(String, GeneratedContract)> {
    all()
        .into_iter()
        .filter(|(name, _)| {
            let options = name.split('.').next().unwrap().rsplit('_').next().unwrap();
            !options.contains('0') || !options.contains('1')
        })
        .collect()
}

#[test]
fn no_mark_is_left_and_the_rules_find_nothing() {
    let all = all();
    let sources: std::collections::BTreeSet<&str> =
        all.iter().map(|(_, c)| c.source.as_str()).collect();
    assert_eq!(all.len(), sources.len(), "an option changes nothing");
    for (name, contract) in &all {
        let source = &contract.source;
        for mark in ["//[", "//!", "__NAME", "___"] {
            assert!(!source.contains(mark), "{name}: {mark}\n{source}");
        }
        assert!(
            !source
                .lines()
                .any(|l| l.starts_with("//") && l.ends_with(']')),
            "{name}"
        );
        let found = SecurityAnalyzer::try_analyze(contract).unwrap();
        assert!(
            found.vulnerabilities.is_empty(),
            "{name}: {:?}",
            found.vulnerabilities
        );
    }
}

/// Item by item: what the breaker of 0.1.6 let through is a finding.
#[test]
fn a_breaker_without_its_question_is_found() {
    let breakers: Vec<_> = all()
        .into_iter()
        .filter(|(name, _)| name.starts_with("breaker") && name.ends_with("sol.txt"))
        .collect();
    assert!(!breakers.is_empty());
    for (name, mut contract) in breakers {
        let before = contract.source.len();
        contract.source = contract.source.replace("external onlyOperator", "external");
        assert_ne!(contract.source.len(), before, "{name}");
        let found = SecurityAnalyzer::try_analyze(&contract).unwrap();
        assert!(
            found
                .vulnerabilities
                .iter()
                .any(|v| v.vulnerability_type == VulnerabilityType::AccessControl),
            "{name}"
        );
    }
}

fn smart(change: impl Fn(&mut AccountAbstractionConfig)) -> ChainResult<GeneratedContract> {
    let mut config = AccountAbstractionConfig::default();
    change(&mut config);
    solidity().generate_smart_account(&config)
}

fn payer(change: impl Fn(&mut PaymasterConfig)) -> ChainResult<GeneratedContract> {
    let mut config = PaymasterConfig::default();
    change(&mut config);
    solidity().generate_paymaster(&config)
}

#[test]
fn accounts_that_cannot_keep_their_promise_are_refused() {
    const GUARDIAN: &str = "0x0000000000000000000000000000000000001001";
    smart(|_| ()).unwrap();
    payer(|_| ()).unwrap();
    for refused in [
        smart(|c| c.name = "A { } contract B".into()),
        smart(|c| c.guardians = vec![GUARDIAN.into()]),
        smart(|c| {
            c.social_recovery = true;
            c.guardians = vec![GUARDIAN.into(), GUARDIAN.into()];
        }),
        smart(|c| {
            c.social_recovery = true;
            c.guardians = vec!["the bank".into()];
        }),
        payer(|c| c.paymaster_type = PaymasterType::Token),
        payer(|c| c.token_payment = true),
        payer(|c| c.allowed_tokens = vec![GUARDIAN.into()]),
        payer(|c| {
            c.paymaster_type = PaymasterType::Token;
            c.allowed_tokens = vec!["USDC".into()];
        }),
    ] {
        assert!(refused.is_err(), "{refused:?}");
    }
    let vyper = ContractGenerator::new(TargetPlatform::Vyper);
    assert!(
        vyper
            .generate_smart_account(&AccountAbstractionConfig::default())
            .is_err()
    );
    assert!(
        vyper
            .generate_paymaster(&PaymasterConfig::default())
            .is_err()
    );
}

/// What the account of 0.1.6 did: approve any call of a session key, use the
/// old form of an operation, and forget the guardians.
#[test]
fn an_account_asks_before_it_acts() {
    let contract = smart(|c| {
        c.social_recovery = true;
        c.guardians = vec!["0x0000000000000000000000000000000000001001".into()];
    })
    .unwrap();
    let source = &contract.source;
    for part in [
        "PackedUserOperation calldata userOp",
        "!permitted[session.grant][target][selector]",
        "_addGuardian(0x0000000000000000000000000000000000001001)",
        "RECOVERY_DELAY = 2 days",
        "require(msg.sender == entryPoint, \"Only the entry point\")",
    ] {
        assert!(source.contains(part), "{part}");
    }
    // The signer approves the operation, not a hash that holds the approval.
    let source = payer(|_| ()).unwrap().source;
    assert!(source.contains("approvalHash(userOp, validUntil, validAfter)"));
    assert!(source.contains("INITIAL_DEPOSIT = 1000000000000000000"));
}
