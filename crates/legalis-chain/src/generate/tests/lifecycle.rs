//! Tokens of assets, contracts that change and that look after themselves,
//! assets on several chains, and templates: every text of their
//! configurations, and what they did in an EVM.

use super::contracts::{ORACLE, shape};
use super::injection::PAYLOADS;
use crate::*;

/// Another account.
const SECOND: &str = "0xfB6916095ca1df60bB79Ce92cE3Ea74c37c5d359";

fn solidity() -> ContractGenerator {
    ContractGenerator::new(TargetPlatform::Solidity)
}

type Made = (&'static str, ChainResult<GeneratedContract>);

/// Every generator, with `name` for the contract, `text` wherever a text is
/// free, and `account` wherever an address is.
fn made(name: &str, text: &str, account: &str) -> Vec<Made> {
    let g = solidity();
    let s = ToString::to_string;
    let (name, text, account) = (s(name), s(text), s(account));
    let jurisdiction = Jurisdiction::Us;
    vec![
        (
            "asset_real_estate",
            g.generate_real_estate_token(&RealEstateToken {
                name: name.clone(),
                symbol: text.clone(),
                property_type: PropertyType::Residential,
                property_identifier: text.clone(),
                appraised_value: 1_000_000,
                total_shares: 1000,
                jurisdiction,
                kyc_required: true,
                rental_income_enabled: true,
                transfer_lockup_days: 30,
                dividend_token: Some(account.clone()),
            }),
        ),
        (
            "asset_commodity",
            g.generate_commodity_token(&CommodityToken {
                name: name.clone(),
                symbol: text.clone(),
                commodity_type: CommodityType::Custom(text.clone()),
                unit_label: text.clone(),
                backing_units_per_token: 31_103_476,
                custodian: text.clone(),
                redemption: RedemptionPolicy::Both,
                proof_of_reserves: true,
                jurisdiction,
            }),
        ),
        (
            "asset_ip",
            g.generate_ip_nft(&IpNft {
                name: name.clone(),
                symbol: text.clone(),
                asset_type: IpAssetType::Patent,
                registration_number: text.clone(),
                jurisdiction,
                licensing_enabled: true,
                royalty_basis_points: 500,
                royalty_receiver: account.clone(),
                expiry_timestamp: Some(4_000_000_000),
                transferable: true,
            }),
        ),
        (
            "asset_revenue",
            g.generate_revenue_share(&RevenueShareContract {
                name: name.clone(),
                payment_token: None,
                allocations: [(account.clone(), 6000), (s(SECOND), 4000)]
                    .into_iter()
                    .map(|(holder, basis_points)| OwnershipAllocation {
                        holder,
                        basis_points,
                    })
                    .collect(),
                distribution_frequency: RevenueDistributionFrequency::Weekly,
                pull_payments: true,
                jurisdiction,
            }),
        ),
        (
            "asset_fraction",
            g.generate_fractional_ownership(&FractionalOwnership {
                name: name.clone(),
                symbol: text.clone(),
                underlying_nft: account.clone(),
                underlying_token_id: 7,
                total_fractions: 100,
                reserve_price: 1000,
                curator: s(SECOND),
                curator_fee_basis_points: 100,
                buyout_enabled: true,
                jurisdiction,
            }),
        ),
        (
            "evolve_governance",
            g.generate_upgrade_governance(&UpgradeGovernanceConfig {
                name: name.clone(),
                governance_token: account.clone(),
                proxy: s(SECOND),
                proxy_kind: ProxyKind::Uups,
                voting_delay_blocks: 1,
                voting_period_blocks: 100,
                proposal_threshold: 1,
                quorum_basis_points: 400,
                timelock_delay_seconds: 172_800,
                jurisdiction,
            }),
        ),
        (
            "evolve_flags",
            g.generate_feature_flags(&FeatureFlagConfig {
                name: name.clone(),
                flags: vec![FeatureFlag {
                    key: text.clone(),
                    description: text.clone(),
                    default_enabled: true,
                }],
                admin_model: FlagAdminModel::Roles,
                global_kill_switch: true,
                per_address_overrides: true,
                jurisdiction,
            }),
        ),
        (
            "evolve_ab_test",
            g.generate_ab_test(&AbTestConfig {
                name: name.clone(),
                experiment_key: text.clone(),
                variants: vec![
                    AbVariant {
                        label: text.clone(),
                        weight_basis_points: 5000,
                        implementation: Some(account.clone()),
                    },
                    AbVariant {
                        label: s("control"),
                        weight_basis_points: 5000,
                        implementation: None,
                    },
                ],
                assignment: VariantAssignment::Sticky,
                measure_conversions: true,
                jurisdiction,
            }),
        ),
        (
            "evolve_rollout",
            g.generate_gradual_rollout(&GradualRolloutConfig {
                name: name.clone(),
                strategy: RolloutStrategy::Canary,
                start_basis_points: 0,
                target_basis_points: 10_000,
                step_basis_points: 1000,
                step_interval_seconds: 3600,
                guardian_rollback: true,
                jurisdiction,
            }),
        ),
        (
            "evolve_pause",
            g.generate_emergency_pause(&EmergencyPauseConfig {
                name: name.clone(),
                scopes: vec![text.clone(), s("withdrawals")],
                guardians: vec![account.clone()],
                governance: s(SECOND),
                max_pause_seconds: 86_400,
                unpause_delay_seconds: 3600,
                jurisdiction,
            }),
        ),
        (
            "auto_healing",
            g.generate_self_healing(&SelfHealingConfig {
                name: name.clone(),
                invariants: vec![HealthInvariant {
                    key: text.clone(),
                    description: text.clone(),
                    min_value: 10,
                    max_value: 100,
                }],
                checkpoint_enabled: true,
                recover_after_seconds: 3600,
                keeper_reward_wei: 1000,
                jurisdiction,
            }),
        ),
        (
            "auto_optimizer",
            g.generate_auto_optimizer(&AutoOptimizerConfig {
                name: name.clone(),
                parameter_label: text.clone(),
                initial_value: 50,
                min_value: 10,
                max_value: 100,
                metric_label: text.clone(),
                target_value: 80,
                step_value: 5,
                sense: ControlSense::Direct,
                cooldown_seconds: 60,
                jurisdiction,
            }),
        ),
        (
            "auto_resources",
            g.generate_resource_manager(&ResourceManagerConfig {
                name: name.clone(),
                bucket_capacity: 100,
                refill_per_second: 1,
                cost_per_op: 10,
                epoch_seconds: 86_400,
                epoch_budget: 1000,
                per_caller: true,
                jurisdiction,
            }),
        ),
        (
            "auto_monitor",
            g.generate_performance_monitor(&PerformanceMonitorConfig {
                name: name.clone(),
                operations: vec![text.clone(), s("settle")],
                ema_alpha_bps: 2000,
                emit_events: true,
                health_score: true,
                gas_budget_per_op: 100_000,
                jurisdiction,
            }),
        ),
        (
            "auto_costs",
            g.generate_cost_optimizer(&CostOptimizerConfig {
                name: name.clone(),
                max_batch_size: 10,
                base_tx_gas: 21_000,
                basefee_ceiling_wei: 50_000_000_000,
                enable_refunds: true,
                jurisdiction,
            }),
        ),
        ("cross_chain_token", g.generate_cross_chain_token(&name)),
        ("cross_chain_nft", g.generate_cross_chain_nft(&name)),
        ("cross_chain_pool", g.generate_unified_liquidity(&name)),
        (
            "cross_chain_layerzero",
            g.generate_layerzero_integration(&name),
        ),
        ("cross_chain_axelar", g.generate_axelar_integration(&name)),
    ]
}

/// The templates of the crate, with `text` for the name of the token.
fn templates(name: &str, text: &str, account: &str) -> Vec<Made> {
    let library = TemplateLibrary::with_builtins();
    let render = |id: &str, values: &[(&str, &str)]| {
        let values = values
            .iter()
            .chain(&[("contract_name", name)])
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        library.render(id, &values)
    };
    vec![
        (
            "template_token",
            render(
                "erc20_capped",
                &[("token_name", text), ("symbol", "SMP"), ("cap", "1000")],
            ),
        ),
        (
            "template_vault",
            render("pausable_vault", &[("asset", account)]),
        ),
        (
            "template_escrow",
            render(
                "timelock_escrow",
                &[("beneficiary", account), ("release_after", "3600")],
            ),
        ),
    ]
}

fn all(name: &str, text: &str, account: &str) -> Vec<Made> {
    let mut all = made(name, text, account);
    all.extend(templates(name, text, account));
    all
}

/// The contracts of an ordinary configuration, with their file names.
pub(super) fn contracts() -> Vec<(String, GeneratedContract)> {
    let mut all = all("Sample", "payments", ORACLE);
    all.push((
        "compliance_kyc",
        solidity().generate_kyc_aml_contract(&KycAmlConfig {
            verification_level: 2,
            address_verification: true,
            source_of_funds: true,
            pep_screening: true,
            sanctions_screening: true,
            transaction_monitoring: false,
            suspicious_activity_reporting: false,
        }),
    ));
    all.push((
        "shared_library",
        solidity().generate_shared_library_deployment("Sample"),
    ));
    all.into_iter()
        .map(|(file, contract)| (format!("{file}.sol.txt"), contract.unwrap()))
        .collect()
}

#[test]
fn hostile_texts_stay_inert() {
    for payload in PAYLOADS {
        let honest = all("Sample", "x.y", ORACLE);
        for ((file, hostile), (_, honest)) in all("Sample", payload, ORACLE).iter().zip(honest) {
            let hostile = hostile.as_ref().unwrap();
            assert_eq!(
                shape(hostile.platform, &hostile.source),
                shape(hostile.platform, &honest.unwrap().source),
                "{file}: {}",
                hostile.source
            );
        }
    }
}

#[test]
fn names_and_addresses_that_are_code_are_refused() {
    for name in [
        "",
        "1A",
        "A B",
        "A {} contract B",
        "A\nB",
        "a/**/b",
        "\u{e9}",
    ] {
        for (file, contract) in all(name, "text", ORACLE) {
            assert!(contract.is_err(), "{file} {name:?}");
        }
    }
    let without_account = [
        "asset_commodity",
        "evolve_flags",
        "evolve_rollout",
        "auto_healing",
        "auto_optimizer",
        "auto_resources",
        "auto_monitor",
        "auto_costs",
        "cross_chain_token",
        "cross_chain_nft",
        "cross_chain_pool",
        "cross_chain_layerzero",
        "cross_chain_axelar",
        "template_token",
    ];
    for account in [
        "address(0)) { } function evil() public { x(",
        "0x12",
        "",
        "0x5AAeb6053F3E94C9b9A09f33669435E7Ef1BeAed",
    ] {
        for (file, contract) in all("Sample", "text", account) {
            assert_eq!(
                contract.is_err(),
                !without_account.contains(&file),
                "{file} {account:?}"
            );
        }
    }
}

/// Reserves, lock-ups, the vault of a curator, licences, revenue, pauses,
/// recovery, escrow, the linked library, and transfers and messages between chains: run in
/// Foundry on the reviewed sources.
#[test]
fn the_contracts_did_what_they_say() {
    super::evm::assert_passed(
        include_str!("../../../tests/fixtures/lifecycle_evm.json"),
        include_str!("../../../tests/fixtures/lifecycle.t.sol"),
        16,
    );
}
