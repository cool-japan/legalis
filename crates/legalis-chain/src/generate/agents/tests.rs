//! Conditions of rules, and configurations that no contract can keep.

use num_bigint::BigUint;
use proptest::prelude::*;

use super::condition::{Condition, Limit};
use crate::generate::tests::distant::contracts;
use crate::*;

fn solidity() -> ContractGenerator {
    ContractGenerator::new(TargetPlatform::Solidity)
}

fn written(text: &str) -> String {
    Condition::read(text).unwrap().written(false)
}

#[test]
fn conditions_keep_their_meaning() {
    for (text, expected) in [
        ("balance < 1000", "account.balance < 1000"),
        (
            "BALANCE<1",
            "metrics[keccak256(\"BALANCE\")][account].value < 1",
        ),
        (
            "score >= limit",
            "metrics[keccak256(\"score\")][account].value >= parameters[keccak256(\"limit\")]",
        ),
        // `and` binds more tightly than `or`, and `not` than both.
        (
            "balance > 1 or balance < 3 and not balance == 2",
            "account.balance > 1 || (account.balance < 3 && !(account.balance == 2))",
        ),
        (
            "(balance > 1 || balance < 3) && ! (balance != 2)",
            "(account.balance > 1 || account.balance < 3) && !(account.balance != 2)",
        ),
        ("balance \u{2264} 007", "account.balance <= 7"),
    ] {
        assert_eq!(written(text), expected, "{text}");
    }
    let condition = Condition::read("score < limit and balance < 5 or score > most").unwrap();
    assert_eq!(
        condition.metrics().into_iter().collect::<Vec<_>>(),
        ["score"]
    );
    let parameters: Vec<_> = condition.parameters().into_iter().collect();
    assert_eq!(parameters, ["limit", "most"]);
    assert_eq!(
        condition.known(true),
        "self._has(keccak256(\"score\"), account) and \
         self.is_parameter_set[keccak256(\"limit\")] and self.is_parameter_set[keccak256(\"most\")]"
    );
    assert_eq!(Condition::read("balance < 5").unwrap().known(false), "");
}

#[test]
fn conditions_that_nothing_can_check_are_unsupported() {
    let deep = format!("{}balance < 1{}", "(".repeat(16), ")".repeat(16));
    let long = format!("balance < {}", "0".repeat(256));
    for text in [
        "",
        "the tenant pays in time",
        "balance",
        "balance <",
        "< 5",
        "5 > balance",
        "balance < 5 and",
        "balance < 5 balance > 1",
        "(balance < 5",
        "balance < 5)",
        "balance = 5",
        "score < balance",
        "balance < 1.5",
        "balance < -1",
        "balance < 1 & balance > 0",
        "balance < 115792089237316195423570985008687907853269984665640564039457584007913129639936",
        "a_name_that_is_longer_than_a_slot < 5",
        "x\"); evil(); // < 5",
        &deep,
        &long,
    ] {
        let error = Condition::read(text).unwrap_err();
        assert!(error.is_unsupported(), "{text}: {error}");
    }
}

fn conditions() -> impl Strategy<Value = Condition> {
    let operator = prop::sample::select(vec!["<", "<=", ">", ">=", "==", "!="]);
    let metric = prop::sample::select(vec!["balance", "score", "arrears_2"]);
    let limit = prop_oneof![
        any::<u64>().prop_map(|n| Limit::Number(BigUint::from(n))),
        Just(Limit::Parameter("most".to_string())),
    ];
    let test = (metric, operator, limit).prop_map(|(metric, operator, limit)| Condition::Test {
        metric: metric.to_string(),
        operator,
        limit,
    });
    test.prop_recursive(4, 12, 3, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 2..4).prop_map(Condition::Any),
            prop::collection::vec(inner.clone(), 2..4).prop_map(Condition::All),
            inner.prop_map(|c| Condition::Not(Box::new(c))),
        ]
    })
}

/// The condition as a person writes it.
fn text(condition: &Condition) -> String {
    let all = |parts: &[Condition], word: &str| {
        let parts: Vec<_> = parts.iter().map(|p| format!("({})", text(p))).collect();
        parts.join(word)
    };
    match condition {
        Condition::Any(parts) => all(parts, " or "),
        Condition::All(parts) => all(parts, "&&"),
        Condition::Not(inner) => format!("not({})", text(inner)),
        Condition::Test {
            metric,
            operator,
            limit,
        } => match limit {
            Limit::Number(number) => format!("{metric}{operator}{number}"),
            Limit::Parameter(name) => format!("{metric} {operator} {name}"),
        },
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        rng_seed: proptest::test_runner::RngSeed::Fixed(17),
        ..ProptestConfig::default()
    })]

    #[test]
    fn a_written_condition_is_read_again(condition in conditions()) {
        let text = text(&condition);
        match Condition::read(&text) {
            Ok(read) => prop_assert_eq!(read, condition),
            Err(_) => prop_assert!(text.len() > 256, "{}", text),
        }
    }

    #[test]
    fn no_text_makes_the_reader_panic(text in "[a-z0-9 ()<>=!&|\\PC]{0,80}") {
        if let Ok(condition) = Condition::read(&text) {
            let code = condition.written(false);
            prop_assert!(!code.contains([';', '{', '\n']), "{}", code);
        }
    }
}

fn agent(rules: Vec<EnforcementRule>) -> AutonomousEnforcementConfig {
    AutonomousEnforcementConfig {
        agent_id: "escrow".to_string(),
        rules,
        monitoring_interval: 100,
        execution_threshold: 80,
        grace_period: 60,
        notification_addresses: Vec::new(),
        escalation_enabled: false,
    }
}

fn rule(id: &str, action: EnforcementAction) -> EnforcementRule {
    EnforcementRule {
        rule_id: id.to_string(),
        condition: "balance < 1".to_string(),
        action,
        severity: EnforcementSeverity::High,
    }
}

#[test]
fn agents_without_a_meaning_are_refused() {
    use EnforcementAction::{Escalate, Freeze, Notify};
    let good = agent(vec![rule("a", Freeze)]);
    let many: Vec<_> = (0..17).map(|i| rule(&i.to_string(), Freeze)).collect();
    for platform in [TargetPlatform::Solidity, TargetPlatform::Vyper] {
        let generator = ContractGenerator::new(platform);
        assert!(generator.generate_autonomous_enforcement(&good).is_ok());
        for wrong in [
            agent(Vec::new()),
            agent(many.clone()),
            agent(vec![rule("a", Freeze), rule("a", Freeze)]),
            agent(vec![rule("a", Notify)]),
            agent(vec![rule("a", Escalate)]),
            AutonomousEnforcementConfig {
                execution_threshold: 101,
                ..good.clone()
            },
            AutonomousEnforcementConfig {
                monitoring_interval: 0,
                ..good.clone()
            },
            AutonomousEnforcementConfig {
                notification_addresses: vec!["the landlord".to_string()],
                ..good.clone()
            },
        ] {
            let error = generator
                .generate_autonomous_enforcement(&wrong)
                .unwrap_err();
            assert!(!error.is_unsupported(), "{error}");
        }
    }
    let error = ContractGenerator::new(TargetPlatform::Move)
        .generate_autonomous_enforcement(&good)
        .unwrap_err();
    assert!(error.is_unsupported());
}

fn treasury() -> AiManagedTreasuryConfig {
    let limit = |name: &str, min_percentage, max_percentage| AllocationConstraint {
        asset_type: name.to_string(),
        min_percentage,
        max_percentage,
    };
    AiManagedTreasuryConfig {
        treasury_name: "fund".to_string(),
        strategy: TreasuryStrategy::AiOptimized,
        risk_tolerance: 30,
        rebalancing_frequency: 100,
        allocation_constraints: vec![limit("a", 20, 70), limit("b", 10, 80)],
        performance_targets: Vec::new(),
        emergency_withdrawal: false,
    }
}

fn target(value: &str, timeframe: u64) -> PerformanceTarget {
    PerformanceTarget {
        target_name: "growth".to_string(),
        target_value: value.to_string(),
        timeframe,
    }
}

#[test]
fn growth_is_a_percentage() {
    for (value, bps) in [
        ("5", "500"),
        ("5%", "500"),
        (" 5.25 % ", "525"),
        ("0.5", "50"),
        ("12.05", "1205"),
        ("999999.99", "99999999"),
    ] {
        let config = AiManagedTreasuryConfig {
            performance_targets: vec![target(value, 10)],
            ..treasury()
        };
        let source = solidity()
            .generate_ai_managed_treasury(&config)
            .unwrap()
            .source;
        assert!(
            source.contains(&format!("return (\"growth\", {bps}, 10);")),
            "{value}"
        );
    }
}

#[test]
fn treasuries_without_a_meaning_are_refused() {
    let change = |edit: &dyn Fn(&mut AiManagedTreasuryConfig)| {
        let mut config = treasury();
        edit(&mut config);
        solidity().generate_ai_managed_treasury(&config)
    };
    assert!(change(&|_| ()).is_ok());
    let wrong: [&dyn Fn(&mut AiManagedTreasuryConfig); 11] = [
        &|c| c.allocation_constraints.clear(),
        &|c| c.allocation_constraints.truncate(1),
        &|c| c.allocation_constraints[1].asset_type = "a".to_string(),
        &|c| c.allocation_constraints[0].max_percentage = 101,
        &|c| c.risk_tolerance = 0,
        &|c| c.risk_tolerance = 101,
        &|c| c.rebalancing_frequency = 0,
        &|c| c.performance_targets = vec![target("5", 0)],
        &|c| c.performance_targets = vec![target("much", 5)],
        &|c| c.performance_targets = vec![target("-5", 5)],
        &|c| c.performance_targets = vec![target("5.255", 5)],
    ];
    for (index, edit) in wrong.iter().enumerate() {
        assert!(change(edit).is_err(), "{index}");
    }
    assert!(
        ContractGenerator::new(TargetPlatform::Vyper)
            .generate_ai_managed_treasury(&treasury())
            .unwrap_err()
            .is_unsupported()
    );
}

#[test]
fn reputation_without_a_meaning_is_refused() {
    let tier = |name: &str, min_reputation| AccessTier {
        tier_name: name.to_string(),
        min_reputation,
        permissions: Vec::new(),
    };
    let metric = |name: &str, weight| ReputationMetric {
        metric_name: name.to_string(),
        weight,
        calculation_method: ReputationCalculation::StakingBased,
    };
    let good = ReputationAccessControlConfig {
        system_name: "tenants".to_string(),
        metrics: vec![metric("a", 40), metric("b", 60)],
        tiers: vec![tier("low", 1), tier("high", 2)],
        decay_rate: 100,
        update_frequency: 1,
        slashing_enabled: true,
    };
    let generate = |config: ReputationAccessControlConfig| {
        solidity().generate_reputation_access_control(&config)
    };
    assert!(generate(good.clone()).is_ok());
    for (index, wrong) in [
        ReputationAccessControlConfig {
            decay_rate: 101,
            ..good.clone()
        },
        ReputationAccessControlConfig {
            update_frequency: 0,
            ..good.clone()
        },
        ReputationAccessControlConfig {
            tiers: vec![tier("low", 2), tier("high", 2)],
            ..good.clone()
        },
        ReputationAccessControlConfig {
            metrics: vec![metric("a", 40)],
            ..good.clone()
        },
    ]
    .into_iter()
    .enumerate()
    {
        assert!(generate(wrong).is_err(), "{index}");
    }
    // Without decay the period has no meaning, and 0 does no harm.
    let steady = ReputationAccessControlConfig {
        decay_rate: 0,
        update_frequency: 0,
        ..good
    };
    assert!(!generate(steady).unwrap().source.contains("_power"));
}

/// The functions that change something say who may call them.
#[test]
fn changes_have_a_check_of_the_caller() {
    let of = |name: &str| {
        let all = contracts("");
        let found = all.into_iter().find(|(file, _)| file == name);
        found.unwrap().1.source
    };
    let treasury = of("treasury_full.sol.txt");
    for (function, role) in [
        ("executeRebalancing", "AI_ORACLE_ROLE"),
        ("spend", "TREASURY_MANAGER_ROLE"),
        ("emergencyWithdraw", "TREASURY_MANAGER_ROLE"),
        ("resume", "DEFAULT_ADMIN_ROLE"),
    ] {
        let rest = &treasury[treasury.find(&format!("function {function}(")).unwrap()..];
        let head = &rest[..rest.find('{').unwrap()];
        assert!(head.contains(&format!("onlyRole({role})")), "{function}");
    }
    let reputation = of("rep_decay.sol.txt");
    for function in ["updateReputation", "slashReputation"] {
        let rest = &reputation[reputation.find(&format!("function {function}(")).unwrap()..];
        let head = &rest[..rest.find('{').unwrap()];
        assert!(
            head.contains("onlyRole(REPUTATION_MANAGER_ROLE)"),
            "{function}"
        );
    }
}
