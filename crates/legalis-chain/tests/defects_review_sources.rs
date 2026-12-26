//! Sources that made a reader take exponential or quadratic time, or run out
//! of stack. Every reader ends within seconds, with a result or an error.

use std::time::{Duration, Instant};

use legalis_chain::contract_graph::ContractGraph;
use legalis_chain::storage_layout::StorageLayout;
use legalis_chain::*;

fn of(source: String) -> GeneratedContract {
    GeneratedContract {
        name: "C".to_string(),
        source,
        platform: TargetPlatform::Solidity,
        abi: None,
        deployment_script: None,
    }
}

/// Runs every reader on a thread with the stack of a spawned one.
fn read(source: String) {
    let readers = || {
        let of = of(source);
        let g = ContractGenerator::new(TargetPlatform::Solidity);
        let one = std::slice::from_ref(&of);
        let mut slow = Vec::new();
        let mut time = |what: &str, reader: &dyn Fn()| {
            let start = Instant::now();
            reader();
            let taken = start.elapsed();
            println!("{what}: {taken:?}");
            if taken > Duration::from_secs(15) {
                slow.push(format!("{what}: {taken:?}"));
            }
        };
        time("layout", &|| drop(StorageLayout::of(&of, &[])));
        time("graph", &|| drop(ContractGraph::of(&of, &[])));
        time("analyzer", &|| drop(SecurityAnalyzer::try_analyze(&of)));
        time("scan", &|| drop(analyze_security(&of)));
        time("constants", &|| drop(g.generate_constant_propagation(&of)));
        time("packing", &|| {
            drop(g.generate_storage_packing_optimization(&of))
        });
        time("loops", &|| {
            drop(g.generate_loop_unrolling_suggestions(&of))
        });
        time("calldata", &|| {
            drop(g.generate_calldata_memory_optimization(&of))
        });
        time("dead code", &|| drop(g.generate_dead_code_elimination(&of)));
        time("order", &|| drop(g.deployment_order(one)));
        time("abi", &|| drop(g.generate_optimized_abi(&of)));
        time("properties", &|| {
            drop(g.generate_foundry_invariant_tests(&of))
        });
        for model_type in [
            ThreatModelingType::Stride,
            ThreatModelingType::Pasta,
            ThreatModelingType::AttackTrees,
            ThreatModelingType::DataFlow,
        ] {
            let config = ThreatModelingConfig {
                model_type,
                ..ThreatModelingConfig::default()
            };
            time(&format!("threats {:?}", config.model_type), &|| {
                drop(g.generate_threat_model(&of, &config))
            });
        }
        let rules = IntelligentAuditConfig {
            ai_powered: false,
            comparative_analysis: false,
            ..IntelligentAuditConfig::default()
        };
        time("audit", &|| {
            let report = g.generate_intelligent_audit(&of, &rules);
            assert!(report.is_ok(), "{report:?}");
        });
        time("playbook", &|| {
            drop(g.generate_incident_response_playbook(&of, &IncidentResponseConfig::default()))
        });
        time("preparation", &|| {
            drop(g.generate_audit_preparation_guide(&of, &AuditPreparationConfig::default()))
        });
        time("drawing", &|| {
            drop(g.generate_contract_visualization(&of, &ContractVisualizationConfig::default()))
        });
        time("advice", &|| drop(g.generate_bytecode_optimization(&of)));
        time("tutorial", &|| drop(g.generate_interactive_tutorial(&of)));
        slow
    };
    let slow = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(readers)
        .unwrap()
        .join()
        .unwrap();
    assert!(slow.is_empty(), "{slow:?}");
}

/// Two ways lead from every step of a ladder to the next.
#[test]
fn a_ladder_of_diamonds_is_read_once_per_contract() {
    let mut s = "contract A0 {} contract B0 {}\n".to_string();
    for i in 1..60 {
        let below = i - 1;
        s += &format!("contract A{i} is A{below}, B{below} {{}}\n");
        s += &format!("contract B{i} is A{below}, B{below} {{}}\n");
    }
    read(s + "contract C is A59, B59 { uint x; }");
}

#[test]
fn a_hierarchy_of_diamonds_is_linearized_once_per_contract() {
    let mut hierarchy = InheritanceHierarchy::new();
    for i in 0..60 {
        for side in ["A", "B"] {
            let parents = if i == 0 {
                Vec::new()
            } else {
                vec![format!("A{}", i - 1), format!("B{}", i - 1)]
            };
            let name = format!("{side}{i}");
            hierarchy
                .declare(InheritanceNode { name, parents })
                .unwrap();
        }
    }
    assert_eq!(hierarchy.linearize("A59").unwrap().len(), 119);
    assert_eq!(hierarchy.optimized_bases("A59").unwrap().len(), 2);
}

/// Every type is within its own limit; together they are too deep.
#[test]
fn types_that_lead_through_many_structs_are_refused() {
    let mut s = "contract C { struct S0 { uint a; }\n".to_string();
    for i in 1..60 {
        let (open, close) = ("mapping(uint => ".repeat(90), ")".repeat(90));
        s += &format!("struct S{i} {{ {open}S{}{close} a; }}\n", i - 1);
    }
    s += "S59 a; }";
    let error = StorageLayout::of(&of(s.clone()), &[]);
    let text = match error {
        Ok(layout) => format!("{layout:?}"),
        Err(e) => e.to_string(),
    };
    assert!(
        text.contains("nested too deeply"),
        "{}",
        &text[..text.len().min(400)]
    );
    read(s);
}

#[test]
fn constants_that_lead_through_many_constants_are_refused() {
    let mut s = "contract C { uint constant K0 = 1;\n".to_string();
    for i in 1..60 {
        let (open, close) = ("-(".repeat(45), ")".repeat(45));
        s += &format!("uint constant K{i} = {open}K{}{close};\n", i - 1);
    }
    read(s + "uint[K59] a; }");
}

fn functions(count: usize, head: &str) -> String {
    let f: String = (0..count)
        .map(|i| format!("function f{i}() {head} {{ f{}(); }}\n", (i + 1) % count))
        .collect();
    format!("contract C {{ uint x; {f} }}")
}

#[test]
fn many_functions_that_call_each_other_are_read_in_seconds() {
    read(functions(3000, "public"));
}

#[test]
fn a_long_chain_of_calls_is_read_in_seconds() {
    read(functions(10_000, "internal"));
}

/// Every function can be called from outside and calls the next; the last
/// writes. No two can run each other.
#[test]
fn a_long_chain_of_open_functions_is_read_in_seconds() {
    let f: String = (0..3000)
        .map(|i| match i {
            2999 => "function f2999() public { x = 1; }\n".to_string(),
            i => format!("function f{i}() public {{ f{}(); }}\n", i + 1),
        })
        .collect();
    read(format!("contract C {{ uint x; {f} }}"));
}

/// Every function writes to a variable of its own, so each may write to all
/// of them: the documents name a million variables.
#[test]
fn functions_that_each_write_their_own_variable_are_read_in_seconds() {
    let v: String = (0..1000).map(|i| format!("uint v{i};\n")).collect();
    let f: String = (0..1000)
        .map(|i| {
            let next = (i + 1) % 1000;
            format!("function f{i}() public {{ v{i} = 1; f{next}(); }}\n")
        })
        .collect();
    read(format!("contract C {{ {v} {f} }}"));
}

/// Every function checks the caller against a role of its own and hands
/// that role on.
#[test]
fn functions_that_each_hand_on_their_own_role_are_read_in_seconds() {
    let v: String = (0..1000).map(|i| format!("address a{i};\n")).collect();
    let f: String = (0..1000)
        .map(|i| {
            let next = (i + 1) % 1000;
            format!(
                "function f{i}(address to) public {{ require(msg.sender == a{i}); a{i} = to; \
                 f{next}(to); }}\n"
            )
        })
        .collect();
    read(format!("contract C {{ {v} {f} }}"));
}
