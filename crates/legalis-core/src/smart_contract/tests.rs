#![allow(clippy::unwrap_used)]

use super::*;
use crate::applicability::{Applicability, assess};
use crate::{
    AttributeBasedContext, ComparisonOp, Effect, EffectType, StatuteException, TemporalValidity,
};
use chrono::NaiveDate;
use std::collections::HashMap;

mod exec;
mod uplc;

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

fn grant(id: &str) -> Statute {
    Statute::new(id, id, Effect::new(EffectType::Grant, "Grant benefit"))
}

const EXECUTABLE: [ContractPlatform; 6] = [
    ContractPlatform::Ethereum,
    ContractPlatform::Cardano,
    ContractPlatform::Solana,
    ContractPlatform::Polkadot,
    ContractPlatform::Algorand,
    ContractPlatform::Wasm,
];

/// Statutes covering every supported condition kind and operator,
/// exceptions and periods of validity.
fn corpus() -> Vec<Statute> {
    let age = Condition::age;
    let income = Condition::income;
    vec![
        grant("empty"),
        grant("adult").with_precondition(age(ComparisonOp::GreaterOrEqual, 18)),
        grant("two")
            .with_precondition(age(ComparisonOp::GreaterOrEqual, 18))
            .with_precondition(income(ComparisonOp::LessThan, 50_000)),
        grant("ops")
            .with_precondition(age(ComparisonOp::NotEqual, 20))
            .with_precondition(age(ComparisonOp::LessOrEqual, 65).or(age(ComparisonOp::Equal, 0)))
            .with_precondition(income(ComparisonOp::GreaterThan, 49_999))
            .with_precondition(Condition::Not(Box::new(income(
                ComparisonOp::Equal,
                u64::MAX,
            )))),
        grant("attrs")
            .with_precondition(Condition::has_attribute("citizen"))
            .with_precondition(
                Condition::AttributeEquals {
                    key: "status".into(),
                    value: "resident".into(),
                }
                .or(Condition::AttributeEquals {
                    key: "status".into(),
                    value: "refugee".into(),
                }),
            ),
        grant("exceptions")
            .with_precondition(age(ComparisonOp::GreaterOrEqual, 18))
            .with_exception(StatuteException::new(
                "seniors",
                "",
                age(ComparisonOp::GreaterThan, 64),
            ))
            .with_exception(StatuteException::new(
                "rich",
                "",
                income(ComparisonOp::GreaterOrEqual, 50_001),
            )),
        grant("dated")
            .with_temporal_validity(
                TemporalValidity::new()
                    .with_effective_date(date(2020, 1, 1))
                    .with_expiry_date(date(2025, 12, 31)),
            )
            .with_precondition(Condition::DateRange {
                start: None,
                end: Some(date(2024, 6, 30)),
            }),
        grant("wide-income")
            .with_precondition(income(ComparisonOp::GreaterOrEqual, u64::MAX - 1))
            .with_precondition(age(ComparisonOp::LessThan, u32::MAX)),
    ]
}

/// One world: the facts an assessment and a contract call both see.
#[derive(Debug, Clone)]
pub(super) struct World {
    pub(super) age: u32,
    pub(super) income: u64,
    pub(super) day: NaiveDate,
    pub(super) attrs: HashMap<String, String>,
}

impl World {
    pub(super) fn epoch_day(&self) -> u32 {
        u32::try_from((self.day - date(1970, 1, 1)).num_days()).unwrap()
    }

    /// The flag values under `inputs`, derived from the attributes.
    pub(super) fn flags(&self, inputs: &ContractInputs) -> Vec<bool> {
        inputs
            .flags
            .iter()
            .map(|f| match f {
                ContractFlag::HasAttribute(k) => self.attrs.contains_key(k),
                ContractFlag::AttributeEquals { key, value } => self.attrs.get(key) == Some(value),
            })
            .collect()
    }

    fn applies(&self, statute: &Statute) -> bool {
        let mut attrs = self.attrs.clone();
        attrs.insert("age".into(), self.age.to_string());
        attrs.insert("income".into(), self.income.to_string());
        attrs.insert(
            "current_date".into(),
            self.day.format("%Y-%m-%d").to_string(),
        );
        match assess(statute, &AttributeBasedContext::new(attrs)) {
            Applicability::Applies => true,
            Applicability::DoesNotApply(_) => false,
            Applicability::Undetermined(why) => panic!("undetermined world {self:?}: {why:?}"),
        }
    }
}

fn worlds() -> Vec<World> {
    let ages = [0, 17, 18, 19, 20, 21, 64, 65, 66, u32::MAX - 1, u32::MAX];
    let incomes = [0, 49_999, 50_000, 50_001, u64::MAX - 1, u64::MAX];
    let days = [
        date(1970, 1, 1),
        date(2019, 12, 31),
        date(2020, 1, 1),
        date(2024, 6, 30),
        date(2024, 7, 1),
        date(2025, 12, 31),
        date(2026, 1, 1),
    ];
    let attr_sets: Vec<Vec<(&str, &str)>> = vec![
        vec![],
        vec![("citizen", "yes")],
        vec![("citizen", ""), ("status", "resident")],
        vec![("status", "refugee")],
        vec![("citizen", "no"), ("status", "refugee")],
        vec![("citizen", "yes"), ("status", "tourist")],
    ];
    let mut out = Vec::new();
    for &age in &ages {
        for &income in &incomes {
            for &day in &days {
                for set in &attr_sets {
                    out.push(World {
                        age,
                        income,
                        day,
                        attrs: set
                            .iter()
                            .map(|(k, v)| (k.to_string(), v.to_string()))
                            .collect(),
                    });
                }
            }
        }
    }
    out
}

#[test]
fn every_target_agrees_with_assess_on_every_world() {
    let worlds = worlds();
    for statute in corpus() {
        let inputs = SmartContractCompiler::new(ContractPlatform::Wasm)
            .input_layout(&statute)
            .unwrap();
        let compiled: Vec<(ContractPlatform, CompiledContract)> = EXECUTABLE
            .iter()
            .map(|&p| (p, SmartContractCompiler::new(p).compile(&statute).unwrap()))
            .collect();
        let runners: Vec<(ContractPlatform, exec::Runner)> = compiled
            .iter()
            .map(|(p, c)| (*p, exec::Runner::new(*p, c, &inputs)))
            .collect();
        for world in &worlds {
            let expected = world.applies(&statute);
            for (platform, runner) in &runners {
                assert_eq!(
                    runner.run(world, &inputs),
                    expected,
                    "{platform:?} disagrees with assess for statute {} in {world:?}",
                    statute.id
                );
            }
        }
    }
}

#[test]
fn wasm_module_validates_and_wat_lists_the_same_instructions() {
    let statute = &corpus()[3];
    let c = SmartContractCompiler::new(ContractPlatform::Wasm)
        .compile(statute)
        .unwrap();
    let bytes = c.bytecode.as_ref().unwrap();
    wasmparser::validate(bytes).unwrap();
    assert!(c.source_code.contains("i64.gt_u"));
    assert!(c.source_code.contains("i32.le_u"));
    assert!(!c.source_code.contains("i32.const 1\n  )"));
}

#[test]
fn solidity_has_every_precondition_a_real_abi_and_no_gas_guess() {
    let statute = &corpus()[2];
    let c = SmartContractCompiler::new(ContractPlatform::Ethereum)
        .compile(statute)
        .unwrap();
    assert!(c.source_code.contains("(age >= 18)"), "{}", c.source_code);
    assert!(
        c.source_code.contains("(income < 50000)"),
        "{}",
        c.source_code
    );
    assert!(!c.source_code.contains("mapping("));
    assert_eq!(c.estimated_gas, None);
    let abi: serde_json::Value = serde_json::from_str(c.abi.as_deref().unwrap()).unwrap();
    let evaluate = abi
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "evaluate")
        .unwrap();
    let types: Vec<&str> = evaluate["inputs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["type"].as_str().unwrap())
        .collect();
    assert_eq!(types, vec!["uint256", "uint256", "uint256", "bool[]"]);
    for entry in abi.as_array().unwrap() {
        for input in entry["inputs"].as_array().unwrap() {
            assert!(!input["type"].as_str().unwrap().contains("mapping"));
        }
    }
}

#[test]
fn text_from_the_statute_cannot_escape_comments_or_strings() {
    let mut statute = grant("x").with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 1));
    statute.title = "Title\n}\ncontract Evil {".to_string();
    statute.effect.description = "say \"hi\" \\ \u{e9}\nnext".to_string();
    statute.id = "id\r\n// x".to_string();
    for platform in EXECUTABLE {
        let c = SmartContractCompiler::new(platform)
            .compile(&statute)
            .unwrap();
        for line in c.source_code.lines() {
            assert!(
                !line.trim_start().starts_with("contract Evil"),
                "{platform:?}: {}",
                c.source_code
            );
        }
    }
    let sol = SmartContractCompiler::new(ContractPlatform::Ethereum)
        .compile(&statute)
        .unwrap();
    assert!(
        sol.source_code
            .contains(r#"EFFECT_DESCRIPTION = "say \x22hi\x22 \x5c \xc3\xa9\x0anext";"#),
        "{}",
        sol.source_code
    );
}

#[test]
fn unsupported_conditions_are_errors_not_stubs() {
    let pattern = grant("p").with_precondition(Condition::Pattern {
        attribute: "n".into(),
        pattern: "x".into(),
        negated: false,
    });
    let calc = grant("c").with_precondition(Condition::Calculation {
        formula: "a+b".into(),
        operator: ComparisonOp::GreaterThan,
        value: 1.0,
    });
    let old_date = grant("d").with_precondition(Condition::DateRange {
        start: Some(date(1960, 1, 1)),
        end: None,
    });
    for platform in EXECUTABLE {
        let compiler = SmartContractCompiler::new(platform);
        assert!(matches!(
            compiler.compile(&pattern),
            Err(CompilationError::UnsupportedCondition(_))
        ));
        assert!(matches!(
            compiler.compile(&calc),
            Err(CompilationError::UnsupportedCondition(_))
        ));
        assert!(matches!(
            compiler.compile(&old_date),
            Err(CompilationError::UnsupportedCondition(_))
        ));
    }
    let mut many = grant("many");
    for i in 0..=MAX_CONTRACT_FLAGS {
        many = many.with_precondition(Condition::has_attribute(format!("a{i}")));
    }
    assert!(matches!(
        SmartContractCompiler::new(ContractPlatform::Wasm).compile(&many),
        Err(CompilationError::PlatformLimitation(_))
    ));
}

/// The `flat` encoder against the reference vector of the Aiken `uplc`
/// crate (`flat_encode_integer`): version 11.22.33, `(con integer 11)`.
#[test]
fn plutus_flat_matches_the_reference_encoding() {
    let bytes = plutus::flat((11, 22, 33), &plutus::Term::Int(11));
    assert_eq!(
        bytes,
        vec![
            0b0000_1011,
            0b0001_0110,
            0b0010_0001,
            0b0100_1000,
            0b0000_0101,
            0b1000_0001
        ]
    );
    let (version, term) = uplc::decode(&bytes).unwrap();
    assert_eq!(version, (11, 22, 33));
    assert_eq!(term, plutus::Term::Int(11));
    for n in [0, -1, 1, 63, -64, 64, i128::from(u64::MAX), -(1i128 << 100)] {
        let bytes = plutus::flat((1, 0, 0), &plutus::Term::Int(n));
        assert_eq!(uplc::decode(&bytes).unwrap().1, plutus::Term::Int(n));
    }
}

/// Review finding: Cardano returned `PlatformLimitation`. It is now a
/// Plutus validator that the test machine runs (see also
/// `every_target_agrees_with_assess_on_every_world`).
#[test]
fn cardano_validator_rejects_malformed_redeemers() {
    let c = SmartContractCompiler::new(ContractPlatform::Cardano)
        .compile(&corpus()[1])
        .unwrap();
    assert!(c.source_code.starts_with("(program 1.0.0 "));
    let (_, program) = uplc::decode(c.bytecode.as_ref().unwrap()).unwrap();
    let abi: serde_json::Value = serde_json::from_str(c.abi.as_deref().unwrap()).unwrap();
    assert_eq!(abi["statute"], "adult");
    assert_eq!(
        uplc::run_validator(&program, uplc::redeemer(40, 0, 0, 0)),
        Ok(())
    );
    assert!(uplc::run_validator(&program, uplc::redeemer(10, 0, 0, 0)).is_err());
    // Out of the input ranges of the other targets.
    for r in [
        uplc::redeemer(-1, 0, 0, 0),
        uplc::redeemer(1 << 32, 0, 0, 0),
        uplc::redeemer(40, -1, 0, 0),
        uplc::redeemer(40, 1 << 64, 0, 0),
        uplc::redeemer(40, 0, 1 << 32, 0),
        uplc::redeemer(40, 0, 0, 1 << 64),
    ] {
        assert_eq!(uplc::run_validator(&program, r), Err("error".into()));
    }
    // Wrong shapes.
    let three = uplc::Data::List(vec![uplc::Data::I(40); 3]);
    let five = uplc::Data::List(vec![uplc::Data::I(40); 5]);
    let not_int = uplc::Data::List(vec![
        uplc::Data::B(vec![1]),
        uplc::Data::I(0),
        uplc::Data::I(0),
        uplc::Data::I(0),
    ]);
    for r in [three, five, not_int, uplc::Data::I(40)] {
        assert!(uplc::run_validator(&program, r).is_err());
    }
}

#[test]
fn teal_rejects_update_delete_and_wrong_arguments() {
    let statute = &corpus()[1];
    let c = SmartContractCompiler::new(ContractPlatform::Algorand)
        .compile(statute)
        .unwrap();
    let adult = exec::TealCall::new(40, 0, 0, vec![]);
    assert_eq!(exec::run_teal(&c.source_code, &adult), Ok(true));
    // 0.1.6 approved every call, including updates and deletes.
    for on_completion in [1, 2, 3, 4, 5] {
        let mut call = adult.clone();
        call.on_completion = on_completion;
        assert!(exec::run_teal(&c.source_code, &call).is_err());
    }
    let mut short = adult.clone();
    short.args.pop();
    assert!(exec::run_teal(&c.source_code, &short).is_err());
    let mut creation = exec::TealCall::new(10, 0, 0, vec![]);
    creation.application_id = 0;
    assert_eq!(exec::run_teal(&c.source_code, &creation), Ok(true));
    let minor = exec::TealCall::new(10, 0, 0, vec![]);
    assert_eq!(exec::run_teal(&c.source_code, &minor), Ok(false));
}

#[test]
fn discretion_is_a_warning() {
    let mut statute = corpus()[1].clone();
    statute.discretion_logic = Some("judge decides".into());
    let c = SmartContractCompiler::new(ContractPlatform::Wasm)
        .compile(&statute)
        .unwrap();
    assert!(c.has_warnings());
    let c = SmartContractCompiler::new(ContractPlatform::Wasm)
        .compile(&corpus()[1])
        .unwrap();
    assert!(!c.has_warnings());
}

// ---- tests kept from 0.1.6 ----

#[test]
fn test_platform_display() {
    assert_eq!(
        ContractPlatform::Ethereum.to_string(),
        "Ethereum (Solidity)"
    );
    assert_eq!(ContractPlatform::Solana.to_string(), "Solana (Rust)");
}

#[test]
fn test_contract_with_warnings() {
    let mut contract =
        CompiledContract::new(ContractPlatform::Ethereum, "contract Test {}".to_string());
    assert!(!contract.has_warnings());
    contract.add_warning("Test warning".to_string());
    assert!(contract.has_warnings());
    assert_eq!(contract.warnings.len(), 1);
}

#[test]
fn test_sanitize_identifier() {
    let compiler = SmartContractCompiler::new(ContractPlatform::Ethereum);
    assert_eq!(compiler.sanitize_identifier("tax-001"), "tax_001Statute");
    assert_eq!(compiler.sanitize_identifier("abc.def"), "abc_defStatute");
    assert_eq!(compiler.sanitize_identifier("123test"), "testStatute");
    assert_eq!(compiler.sanitize_identifier("税-1"), "__1Statute");
}

#[test]
fn test_complex_conditions() {
    let statute = grant("complex-001").with_precondition(Condition::And(
        Box::new(Condition::age(ComparisonOp::GreaterOrEqual, 65)),
        Box::new(Condition::income(ComparisonOp::LessThan, 50000)),
    ));
    let contract = SmartContractCompiler::new(ContractPlatform::Ethereum)
        .compile(&statute)
        .unwrap();
    assert!(contract.source_code.contains("age >= 65"));
    assert!(contract.source_code.contains("income < 50000"));
    assert!(contract.source_code.contains("&&"));
}

#[test]
fn test_all_platforms() {
    let statute = grant("platform-test");
    for platform in EXECUTABLE {
        let compiler = SmartContractCompiler::new(platform);
        assert!(
            compiler.compile(&statute).is_ok(),
            "Failed to compile for {platform:?}"
        );
    }
}
