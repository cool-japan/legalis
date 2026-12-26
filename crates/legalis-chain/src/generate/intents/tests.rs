//! What the contracts of intents ask for, and configurations that no
//! contract can keep. (`tests/defects_agents.rs` has what 0.1.6 pretended.)

use crate::*;

const HOLDER: &str = "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed";
const BOTH: [TargetPlatform; 2] = [TargetPlatform::Solidity, TargetPlatform::Vyper];

fn intent(id: &str) -> IntentSpecification {
    IntentSpecification {
        id: id.to_string(),
        outcome: "The deposit is returned".to_string(),
        preconditions: Vec::new(),
        postconditions: vec![IntentCondition {
            condition_type: IntentConditionType::Balance,
            target: HOLDER.to_string(),
            operator: ">=".to_string(),
            value: "1000".to_string(),
        }],
        constraints: Vec::new(),
        deadline: Some(4_000_000_000),
        solver_preferences: SolverPreferences::default(),
    }
}

fn waits_for(id: &str) -> IntentCondition {
    IntentCondition {
        condition_type: IntentConditionType::State,
        target: id.to_string(),
        operator: "==".to_string(),
        value: "completed".to_string(),
    }
}

fn composition(intents: Vec<IntentSpecification>) -> IntentComposition {
    IntentComposition {
        id: "tenancy".to_string(),
        intents,
        execution_order: ExecutionOrder::DependencyBased,
        atomic: false,
        failure_handling: FailureHandling::Continue,
    }
}

fn composed(composition: &IntentComposition) -> [ChainResult<GeneratedContract>; 2] {
    BOTH.map(|platform| ContractGenerator::new(platform).generate_intent_composition(composition))
}

#[test]
fn compositions_that_cannot_be_carried_out_are_refused() {
    let names = |count: usize| (0..count).map(|i| intent(&format!("i{i}"))).collect();
    let mut selfish = intent("a");
    selfish.preconditions = vec![waits_for("a")];
    let (mut first, mut second) = (intent("a"), intent("b"));
    first.preconditions = vec![waits_for("b")];
    second.preconditions = vec![waits_for("a")];
    let mut parallel = composition(vec![first.clone(), intent("b")]);
    assert!(composed(&parallel).iter().all(Result::is_ok));
    parallel.execution_order = ExecutionOrder::Parallel;
    let mut atomic = composition(names(2));
    atomic.atomic = true;
    for (index, wrong) in [
        composition(Vec::new()),
        composition(names(33)),
        composition(vec![intent("a"), intent("a")]),
        composition(vec![selfish]),
        composition(vec![first, second]),
        parallel,
        atomic,
    ]
    .iter()
    .enumerate()
    {
        for result in composed(wrong) {
            assert!(!result.unwrap_err().is_unsupported(), "{index}");
        }
    }
    assert!(composed(&composition(names(32))).iter().all(Result::is_ok));
    let mut other_state = intent("a");
    other_state.preconditions = vec![IntentCondition {
        value: "failed".to_string(),
        ..waits_for("b")
    }];
    for result in composed(&composition(vec![other_state, intent("b")])) {
        assert!(result.unwrap_err().is_unsupported());
    }
}

/// The strategies differ in more than a comment.
#[test]
fn every_way_to_fail_and_every_order_has_its_own_contract() {
    for platform in BOTH {
        let mut sources = Vec::new();
        for execution_order in [
            ExecutionOrder::Sequential,
            ExecutionOrder::Parallel,
            ExecutionOrder::DependencyBased,
        ] {
            for failure_handling in [
                FailureHandling::RevertAll,
                FailureHandling::Continue,
                FailureHandling::Partial,
            ] {
                let contract = ContractGenerator::new(platform)
                    .generate_intent_composition(&IntentComposition {
                        execution_order: execution_order.clone(),
                        failure_handling,
                        ..composition(vec![intent("a"), intent("b")])
                    })
                    .unwrap();
                let code: Vec<String> = contract
                    .source
                    .lines()
                    .filter(|line| !line.trim_start().starts_with(['/', '#']))
                    .map(ToString::to_string)
                    .collect();
                sources.push(code.join("\n"));
            }
        }
        // Without dependencies the third order is the second one.
        assert_eq!(sources[3..6], sources[6..9]);
        sources.truncate(6);
        sources.sort();
        sources.dedup();
        assert_eq!(sources.len(), 6, "{platform:?}");
    }
}

#[test]
fn other_platforms_have_no_intents() {
    let generator = ContractGenerator::new(TargetPlatform::Move);
    let network = SolverNetworkConfig {
        name: "leases".to_string(),
        registry_address: String::new(),
        settlement_address: String::new(),
        supported_chains: Vec::new(),
        mev_protection: true,
    };
    for result in [
        generator.generate_intent_spec_contract(&intent("a")),
        generator.generate_mev_protected_intent(&intent("a"), MevProtectionStrategy::Twap),
        generator.generate_intent_composition(&composition(vec![intent("a")])),
        generator.generate_solver_network_contract(&network),
    ] {
        assert!(result.unwrap_err().is_unsupported());
    }
}

#[test]
fn networks_that_contradict_themselves_are_refused() {
    let network = |chains: &[&str], address: &str| SolverNetworkConfig {
        name: "leases".to_string(),
        registry_address: address.to_string(),
        settlement_address: String::new(),
        supported_chains: chains.iter().map(ToString::to_string).collect(),
        mev_protection: false,
    };
    for platform in BOTH {
        let generator = ContractGenerator::new(platform);
        let result = |config| generator.generate_solver_network_contract(&config);
        assert!(result(network(&["ethereum", "base"], HOLDER)).is_ok());
        assert!(result(network(&["base", "base"], HOLDER)).is_err());
        assert!(result(network(&["base"], "the registry")).is_err());
    }
}
