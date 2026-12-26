//! What every target writes for each of the six comparisons.

use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};

use super::PLATFORMS;
use crate::{ContractGenerator, TargetPlatform};

/// The comparisons with the symbol that most languages share.
const OPERATORS: [(ComparisonOp, &str); 6] = [
    (ComparisonOp::Equal, "=="),
    (ComparisonOp::NotEqual, "!="),
    (ComparisonOp::GreaterThan, ">"),
    (ComparisonOp::GreaterOrEqual, ">="),
    (ComparisonOp::LessThan, "<"),
    (ComparisonOp::LessOrEqual, "<="),
];

/// The line with which `age <symbol> 18` is enforced, written down by hand
/// from the reference of each language.
fn line(platform: TargetPlatform, symbol: &str) -> String {
    let refused = "Age requirement not met";
    match platform {
        TargetPlatform::Solidity
        | TargetPlatform::ZkSyncEra
        | TargetPlatform::Base
        | TargetPlatform::PolygonZkEvm
        | TargetPlatform::Scroll
        | TargetPlatform::Linea
        | TargetPlatform::AvalancheSubnet
        | TargetPlatform::Sway => format!("require(age {symbol} 18, \"{refused}\");"),
        TargetPlatform::Vyper => format!("assert age {symbol} 18, \"{refused}\""),
        TargetPlatform::RustWasm
        | TargetPlatform::Ink
        | TargetPlatform::PolkadotAssetHub
        | TargetPlatform::Near => format!("if !(age {symbol} 18) {{ return false; }}"),
        TargetPlatform::Solana => format!("if !(age {symbol} 18) {{ return Ok(false); }}"),
        TargetPlatform::ArbitrumStylus => {
            format!("if !(age {symbol} U256::from(18u64)) {{ return false; }}")
        }
        TargetPlatform::CosmWasm => format!("if !(age {symbol} 18) {{"),
        TargetPlatform::Move => format!("assert!(age {symbol} 18, 1);"),
        TargetPlatform::Cairo => format!("assert(age {symbol} 18, '{refused}');"),
        TargetPlatform::Ton => format!("throw_unless(101, age {symbol} 18);"),
        TargetPlatform::Leo => format!("assert(age {symbol} 18u64);"),
        TargetPlatform::Noir => format!("eligible = eligible & (age {symbol} 18);"),
        TargetPlatform::Teal => {
            format!("txna ApplicationArgs 0\n    btoi\n    int 18\n    {symbol}\n    assert")
        }
        TargetPlatform::Clarity => {
            let test = match symbol {
                "==" => "(is-eq age u18)".to_string(),
                "!=" => "(not (is-eq age u18))".to_string(),
                _ => format!("({symbol} age u18)"),
            };
            format!("(asserts! {test} ERR-INVALID-PARAM)")
        }
        // The comparator of circomlib, and the signal that takes its output:
        // `!=` is the complement of `IsEqual`.
        TargetPlatform::Circom => {
            let (component, output) = match symbol {
                "==" => ("IsEqual()", "s_1.out"),
                "!=" => ("IsEqual()", "(1 - s_1.out)"),
                ">" => ("GreaterThan(64)", "s_1.out"),
                ">=" => ("GreaterEqThan(64)", "s_1.out"),
                "<" => ("LessThan(64)", "s_1.out"),
                _ => ("LessEqThan(64)", "s_1.out"),
            };
            format!(
                "component s_1 = {component};\n    s_1.in[0] <== age;\n    s_1.in[1] <== 18;\n    \
                 signal condition_1;\n    condition_1 <== {output};"
            )
        }
    }
}

#[test]
fn every_comparison_has_its_symbol_on_every_target() {
    for platform in PLATFORMS {
        let mut sources = Vec::new();
        for (operator, symbol) in OPERATORS {
            let statute = Statute::new("aid", "Aid", Effect::new(EffectType::Grant, "Aid"))
                .with_precondition(Condition::Age {
                    operator,
                    value: 18,
                });
            let source = ContractGenerator::new(platform)
                .generate(&statute)
                .unwrap()
                .source;
            let wanted = line(platform, symbol);
            assert!(
                source.contains(&wanted),
                "{platform:?} {operator:?}: no {wanted} in {source}"
            );
            assert!(
                !sources.contains(&source),
                "{platform:?} {operator:?}: the same as another operator"
            );
            sources.push(source);
        }
    }
}
