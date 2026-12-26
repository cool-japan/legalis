//! What each configuration writes, and what is refused. The contracts
//! themselves were run in an EVM; `tests/golden/contracts/control_*` holds
//! the sources that ran.

use crate::*;

const SIGNERS: [&str; 3] = [
    "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed",
    "0xfB6916095ca1df60bB79Ce92cE3Ea74c37c5d359",
    "0xdbF03B407c01E7cD3CBea99509d93f8DDDC8C6FB",
];

fn solidity() -> ContractGenerator {
    ContractGenerator::new(TargetPlatform::Solidity)
}

fn acl(rbac: bool, abac: bool, role_hierarchy: bool, time_based: bool) -> AclConfig {
    AclConfig {
        name: "Access".to_string(),
        rbac,
        abac,
        role_hierarchy,
        time_based,
        ..AclConfig::default()
    }
}

fn wallet(signers: &[&str], threshold: u32, timelock: bool) -> MultisigThresholdConfig {
    MultisigThresholdConfig {
        name: "Wallet".to_string(),
        signers: signers.iter().map(ToString::to_string).collect(),
        threshold,
        timelock,
        timelock_delay: 3600,
    }
}

fn twap(cumulative_price: bool) -> TwapConfig {
    TwapConfig {
        name: "Average".to_string(),
        cumulative_price,
        ..TwapConfig::default()
    }
}

fn intents(all: bool) -> IntentConfig {
    IntentConfig {
        name: "Intents".to_string(),
        verify_intents: all,
        solver_integration: all,
        max_validity: 86_400,
        partial_fills: all,
    }
}

fn bundler(version: usize, relay: bool, batch: bool, sponsor: bool) -> BundlerConfig {
    BundlerConfig {
        entry_point: super::ENTRY_POINTS[version].1.to_string(),
        bundler_compatible: relay,
        batch_operations: batch,
        gas_sponsorship: sponsor,
    }
}

fn account(plugins: bool, modules: &[&str], permissions: bool, list: bool) -> ModularAccountConfig {
    ModularAccountConfig {
        name: "Account".to_string(),
        plugin_system: plugins,
        module_registry: list,
        modules: modules.iter().map(ToString::to_string).collect(),
        permissions,
    }
}

/// `(file, contract)`: the default configurations and those with other parts.
pub(crate) fn samples() -> Vec<(String, GeneratedContract)> {
    let g = solidity();
    let all = [
        ("acl", g.generate_acl(&acl(true, false, true, false))),
        ("acl_full", g.generate_acl(&acl(true, true, true, true))),
        ("acl_flat", g.generate_acl(&acl(true, false, false, false))),
        (
            "acl_attributes",
            g.generate_acl(&acl(false, true, true, true)),
        ),
        (
            "multisig",
            g.generate_multisig_threshold(&wallet(&[], 2, false)),
        ),
        (
            "multisig_fixed",
            g.generate_multisig_threshold(&wallet(&SIGNERS, 2, true)),
        ),
        ("twap", g.generate_twap_oracle(&twap(true))),
        ("twap_sum", g.generate_twap_oracle(&twap(false))),
        ("intents", g.generate_intent_contract(&intents(true))),
        ("intents_plain", g.generate_intent_contract(&intents(false))),
        (
            "bundler_v6",
            g.generate_bundler_entry_point(&bundler(0, true, true, true)),
        ),
        (
            "bundler_v7",
            g.generate_bundler_entry_point(&bundler(1, true, true, true)),
        ),
        (
            "bundler_v8_single",
            g.generate_bundler_entry_point(&bundler(2, true, false, false)),
        ),
        (
            "bundler_paymaster",
            g.generate_bundler_entry_point(&bundler(2, false, false, true)),
        ),
        (
            "account",
            g.generate_modular_account(&account(true, &["Daily limit", "Heirs"], true, true)),
        ),
        (
            "account_open",
            g.generate_modular_account(&account(true, &[], false, false)),
        ),
        (
            "account_plain",
            g.generate_modular_account(&account(false, &[], true, true)),
        ),
        ("governance", g.generate_governance()),
    ];
    all.into_iter()
        .map(|(name, contract)| {
            let contract = contract.unwrap_or_else(|e| panic!("{name}: {e}"));
            (format!("control_{name}.sol.txt"), contract)
        })
        .collect()
}

/// No mark of a template is left, and every flag changes the contract.
#[test]
fn every_flag_changes_the_contract() {
    let samples = samples();
    for (file, contract) in &samples {
        for line in contract.source.lines() {
            assert!(
                !line.starts_with("//[") && !line.contains("__NAME"),
                "{file}: {line}"
            );
            assert!(
                !(line.starts_with("//") && line.ends_with(']')),
                "{file}: {line}"
            );
        }
        // What the crate itself can read.
        if let Err(e) = crate::solidity::scope::Sources::read([contract], "a test") {
            panic!("{file}: {e}");
        }
    }
    let g = solidity();
    let mut seen = std::collections::HashSet::new();
    for bits in 0..16u8 {
        let on = |bit: u8| bits & (1 << bit) != 0;
        match g.generate_acl(&acl(on(0), on(1), on(2), on(3))) {
            Ok(contract) => {
                // Hierarchy and periods are of roles.
                let new = seen.insert(contract.source);
                assert!(new || !on(0), "{bits}");
            }
            Err(_) => assert!(!on(0) && !on(1)),
        }
    }
    seen.clear();
    for bits in 0..8u8 {
        let config = IntentConfig {
            verify_intents: bits & 1 != 0,
            solver_integration: bits & 2 != 0,
            partial_fills: bits & 4 != 0,
            ..intents(true)
        };
        assert!(seen.insert(g.generate_intent_contract(&config).unwrap().source));
    }
    for permissions in [false, true] {
        for list in [false, true] {
            let config = account(true, &[], permissions, list);
            assert!(seen.insert(g.generate_modular_account(&config).unwrap().source));
        }
    }
}

#[test]
fn what_cannot_work_is_refused() {
    let g = solidity();
    let with_roles = |roles: &[&str]| AclConfig {
        roles: roles.iter().map(ToString::to_string).collect(),
        ..acl(true, false, true, false)
    };
    for roles in [&["a", "A"][..], &["a b"], &["\");x(\""], &["default_admin"]] {
        assert!(g.generate_acl(&with_roles(roles)).is_err(), "{roles:?}");
    }
    let many: Vec<String> = (0..17).map(|i| format!("R{i}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    assert!(g.generate_acl(&with_roles(&many)).is_err());

    for config in [
        wallet(&SIGNERS, 0, false),
        wallet(&SIGNERS, 4, false),
        wallet(&[SIGNERS[0], SIGNERS[0]], 1, false),
        // The same address in other letters.
        wallet(&[SIGNERS[0], &SIGNERS[0].to_lowercase()], 1, false),
        wallet(&["0x1234"], 1, false),
        wallet(&[], 51, false),
        MultisigThresholdConfig {
            timelock_delay: 0,
            ..wallet(&SIGNERS, 2, true)
        },
    ] {
        assert!(
            g.generate_multisig_threshold(&config).is_err(),
            "{config:?}"
        );
    }

    for (update_interval, window_size, min_observations) in
        [(0, 60, 1), (60, 0, 1), (300, 3600, 0), (300, 3600, 14)]
    {
        let config = TwapConfig {
            update_interval,
            window_size,
            min_observations,
            ..twap(true)
        };
        assert!(g.generate_twap_oracle(&config).is_err(), "{config:?}");
    }

    let config = IntentConfig {
        max_validity: 0,
        ..intents(true)
    };
    assert!(g.generate_intent_contract(&config).is_err());

    assert!(
        g.generate_bundler_entry_point(&bundler(0, false, true, false))
            .is_err()
    );
    let at = |entry_point: &str| BundlerConfig {
        entry_point: entry_point.to_string(),
        ..bundler(0, true, true, true)
    };
    assert!(g.generate_bundler_entry_point(&at(SIGNERS[0])).is_err());
    assert!(
        g.generate_bundler_entry_point(&at(super::ENTRY_POINT_V9))
            .is_err_and(|e| e.is_unsupported())
    );

    assert!(
        g.generate_modular_account(&account(false, &["a"], false, false))
            .is_err()
    );
    assert!(
        g.generate_modular_account(&account(true, &["a", "a"], false, false))
            .is_err()
    );
    let hostile = account(true, &["\"); selfdestruct(x); (\"\n"], false, false);
    let source = g.generate_modular_account(&hostile).unwrap().source;
    assert!(
        source.contains("_install(initialModules[0], \"\\x22); selfdestruct(x); (\\x22\\x0a\");")
    );

    let vyper = ContractGenerator::new(TargetPlatform::Vyper);
    for refused in [
        vyper.generate_acl(&acl(true, true, true, true)),
        vyper.generate_multisig_threshold(&wallet(&SIGNERS, 2, true)),
        vyper.generate_twap_oracle(&twap(true)),
        vyper.generate_intent_contract(&intents(true)),
        vyper.generate_bundler_entry_point(&bundler(0, true, true, true)),
        vyper.generate_modular_account(&account(true, &[], true, true)),
    ] {
        assert!(refused.is_err_and(|e| e.is_unsupported()));
    }
}
