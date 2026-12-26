//! Small evaluators for the TEAL program and the Clarity check that the
//! generators write, compared with the evaluator of legalis-core. Both panic
//! on anything they do not know, so that a new form of output cannot pass
//! unseen.

use std::collections::BTreeMap;

use legalis_core::applicability::assess;
use proptest::prelude::*;

use crate::lowering::tests::{Facts, Value as Fact, facts, statute};
use crate::lowering::{Rule, lower};
use crate::{ContractGenerator, TargetPlatform};

/// The bytes of a `0x` literal.
fn bytes(literal: &str) -> Vec<u8> {
    let digits = literal.strip_prefix("0x").expect("a hexadecimal literal");
    assert_eq!(digits.len() % 2, 0);
    (0..digits.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&digits[at..at + 2], 16).unwrap())
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
enum Item {
    Int(u64),
    Bytes(Vec<u8>),
}

/// A big-endian number without its leading zeros, as `b+` returns it.
fn number(value: u128) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    let start = bytes.iter().position(|b| *b != 0).unwrap_or(bytes.len());
    bytes[start..].to_vec()
}

fn wide(bytes: &[u8]) -> u128 {
    assert!(bytes.len() <= 16, "wider than these tests need");
    bytes.iter().fold(0, |n, b| (n << 8) | u128::from(*b))
}

/// Runs the program as the call of an existing application, from its first
/// line: `None` when it stops with an error, or else whether it approves.
fn teal(source: &str, arguments: &[Vec<u8>], time: u64) -> Option<bool> {
    let lines: Vec<&str> = source
        .lines()
        .map(|line| line.split("//").next().unwrap_or_default().trim())
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    let mut stack: Vec<Item> = Vec::new();
    let mut at = 0;
    loop {
        // A program that ends without `return` is rejected by the chain.
        let line = lines.get(at).expect("ran past the end of the program");
        at += 1;
        let int = |stack: &mut Vec<Item>| match stack.pop() {
            Some(Item::Int(value)) => value,
            other => panic!("{line}: {other:?} is not an integer"),
        };
        let raw = |stack: &mut Vec<Item>| match stack.pop() {
            Some(Item::Bytes(value)) => value,
            other => panic!("{line}: {other:?} is not a byte string"),
        };
        let words: Vec<&str> = line.split_whitespace().collect();
        let result = match words.as_slice() {
            [label] if label.ends_with(':') => continue,
            // An application that exists has an ID.
            ["txn", "ApplicationID"] => Item::Int(7),
            ["txn", "OnCompletion"] | ["int", "NoOp"] => Item::Int(0),
            ["global", "LatestTimestamp"] => Item::Int(time),
            ["txna", "ApplicationArgs", index] => {
                Item::Bytes(arguments[index.parse::<usize>().unwrap()].clone())
            }
            ["int", value] => Item::Int(value.parse().unwrap()),
            ["byte", literal] => Item::Bytes(bytes(literal)),
            ["btoi"] => {
                let value = raw(&mut stack);
                assert!(value.len() <= 8);
                Item::Int(u64::try_from(wide(&value)).unwrap())
            }
            ["itob"] => Item::Bytes(int(&mut stack).to_be_bytes().to_vec()),
            ["bnz", label] => {
                if int(&mut stack) != 0 {
                    let label = format!("{label}:");
                    at = lines.iter().position(|l| *l == label).expect("a label");
                }
                continue;
            }
            ["assert"] => {
                if int(&mut stack) == 0 {
                    return None;
                }
                continue;
            }
            ["err"] => return None,
            ["return"] => {
                let approved = int(&mut stack) != 0;
                assert!(stack.is_empty(), "left on the stack: {stack:?}");
                return Some(approved);
            }
            ["=="] | ["!="] => {
                let (right, left) = (stack.pop().unwrap(), stack.pop().unwrap());
                assert_eq!(
                    std::mem::discriminant(&left),
                    std::mem::discriminant(&right),
                    "{line} of two types"
                );
                Item::Int(u64::from((left == right) == (words[0] == "==")))
            }
            [symbol @ ("b+" | "b*" | "b==" | "b!=" | "b<" | "b<=" | "b>" | "b>=")] => {
                let (right, left) = (wide(&raw(&mut stack)), wide(&raw(&mut stack)));
                match *symbol {
                    "b+" => Item::Bytes(number(left.checked_add(right).unwrap())),
                    "b*" => Item::Bytes(number(left.checked_mul(right).unwrap())),
                    "b==" => Item::Int(u64::from(left == right)),
                    "b!=" => Item::Int(u64::from(left != right)),
                    "b<" => Item::Int(u64::from(left < right)),
                    "b<=" => Item::Int(u64::from(left <= right)),
                    "b>" => Item::Int(u64::from(left > right)),
                    _ => Item::Int(u64::from(left >= right)),
                }
            }
            [symbol] => {
                let (right, left) = (int(&mut stack), int(&mut stack));
                Item::Int(match *symbol {
                    "+" => left.checked_add(right).unwrap(),
                    "*" => left.checked_mul(right).unwrap(),
                    "<" => u64::from(left < right),
                    "<=" => u64::from(left <= right),
                    ">" => u64::from(left > right),
                    ">=" => u64::from(left >= right),
                    "&&" => u64::from(left != 0 && right != 0),
                    "||" => u64::from(left != 0 || right != 0),
                    _ => panic!("unknown opcode {line}"),
                })
            }
            _ => panic!("unknown line {line}"),
        };
        stack.push(result);
    }
}

fn teal_accepts(rule: &Rule, source: &str, facts: &Facts) -> Option<bool> {
    let values = facts.inputs(&rule.inputs)?;
    let arguments: Vec<Vec<u8>> = rule
        .inputs
        .iter()
        .map(|input| match &values[&input.name] {
            Fact::Number(value) => value.to_be_bytes().to_vec(),
            Fact::Flag(value) => u64::from(*value).to_be_bytes().to_vec(),
            Fact::Text(value) => value.as_bytes().to_vec(),
        })
        .collect();
    Some(teal(source, &arguments, facts.time) == Some(true))
}

#[derive(Debug, Clone, PartialEq)]
enum Datum {
    Uint(u128),
    Bool(bool),
    Buff(Vec<u8>),
}

#[derive(Debug)]
enum Form {
    Atom(String),
    List(Vec<Form>),
}

/// The first form of the text, without the comments.
fn form(tokens: &mut std::vec::IntoIter<String>) -> Form {
    match tokens.next().expect("a form").as_str() {
        "(" => {
            let mut parts = Vec::new();
            while tokens.as_slice().first().expect("a closing bracket") != ")" {
                parts.push(form(tokens));
            }
            tokens.next();
            Form::List(parts)
        }
        atom => Form::Atom(atom.to_string()),
    }
}

fn datum(form: &Form, facts: &BTreeMap<String, Fact>) -> Datum {
    let parts = match form {
        Form::Atom(atom) => {
            return match atom.as_str() {
                "true" => Datum::Bool(true),
                "false" => Datum::Bool(false),
                hex if hex.starts_with("0x") => Datum::Buff(bytes(hex)),
                name => match facts.get(name) {
                    Some(Fact::Number(value)) => Datum::Uint(u128::from(*value)),
                    Some(Fact::Flag(value)) => Datum::Bool(*value),
                    Some(Fact::Text(value)) => Datum::Buff(value.as_bytes().to_vec()),
                    None => {
                        let digits = name.strip_prefix('u').expect("a uint literal");
                        Datum::Uint(digits.parse().expect("a uint literal"))
                    }
                },
            };
        }
        Form::List(parts) => parts,
    };
    let Some((Form::Atom(head), rest)) = parts.split_first() else {
        panic!("no function in {parts:?}");
    };
    let arguments: Vec<Datum> = rest.iter().map(|part| datum(part, facts)).collect();
    let uints = || -> Vec<u128> {
        arguments
            .iter()
            .map(|a| match a {
                Datum::Uint(value) => *value,
                other => panic!("{head}: {other:?} is not a uint"),
            })
            .collect()
    };
    let bools = || -> Vec<bool> {
        arguments
            .iter()
            .map(|a| match a {
                Datum::Bool(value) => *value,
                other => panic!("{head}: {other:?} is not a bool"),
            })
            .collect()
    };
    let two = |holds: fn(&u128, &u128) -> bool| match uints().as_slice() {
        [left, right] => Datum::Bool(holds(left, right)),
        other => panic!("{head} of {other:?}"),
    };
    match head.as_str() {
        "and" => Datum::Bool(bools().into_iter().all(|b| b)),
        "or" => Datum::Bool(bools().into_iter().any(|b| b)),
        "not" => match bools().as_slice() {
            [value] => Datum::Bool(!value),
            other => panic!("not of {other:?}"),
        },
        "+" => Datum::Uint(uints().into_iter().sum()),
        "*" => Datum::Uint(uints().into_iter().product()),
        "is-eq" => match arguments.as_slice() {
            [left, right] => {
                assert_eq!(std::mem::discriminant(left), std::mem::discriminant(right));
                Datum::Bool(left == right)
            }
            other => panic!("is-eq of {other:?}"),
        },
        "<" => two(u128::lt),
        "<=" => two(u128::le),
        ">" => two(u128::gt),
        ">=" => two(u128::ge),
        "if" => match arguments.as_slice() {
            [Datum::Bool(test), yes, no] => if *test { yes } else { no }.clone(),
            other => panic!("if of {other:?}"),
        },
        other => panic!("unknown function {other}"),
    }
}

/// Evaluates every `asserts!` of `check-eligibility`.
fn clarity_accepts(rule: &Rule, source: &str, facts: &Facts) -> Option<bool> {
    let values = facts.inputs(&rule.inputs)?;
    let start = source.find("(define-read-only (check-eligibility");
    let text = &source[start.expect("the check")..];
    let tokens: Vec<String> = text
        .replace('(', " ( ")
        .replace(')', " ) ")
        .split_whitespace()
        .map(str::to_string)
        .collect();
    let Form::List(definition) = form(&mut tokens.into_iter()) else {
        panic!("no definition");
    };
    let Some(Form::List(body)) = definition.last() else {
        panic!("no body");
    };
    // `begin`, or `let` and its bindings; then the checks and `(ok true)`.
    let skip = match &body[0] {
        Form::Atom(head) if head == "begin" => 1,
        Form::Atom(head) if head == "let" => 2,
        other => panic!("body starts with {other:?}"),
    };
    let (last, checks) = body[skip..].split_last().expect("a result");
    assert_eq!(format!("{last:?}"), r#"List([Atom("ok"), Atom("true")])"#);
    Some(checks.iter().all(|check| match check {
        Form::List(parts) => match parts.as_slice() {
            [Form::Atom(head), test, Form::Atom(_)] if head == "asserts!" => {
                datum(test, &values) == Datum::Bool(true)
            }
            other => panic!("not a check: {other:?}"),
        },
        other => panic!("not a check: {other:?}"),
    }))
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 1500,
        failure_persistence: None,
        rng_seed: proptest::test_runner::RngSeed::Fixed(23),
        ..ProptestConfig::default()
    })]

    /// The TEAL program and the Clarity function accept exactly when the
    /// statute applies.
    #[test]
    fn teal_and_clarity_agree_with_the_evaluator(statute in statute(false), facts in facts()) {
        let applies = assess(&statute, &facts.context()).applies();
        let rule = lower(&statute, "test").expect("lowered").with_age_and_income();
        for (platform, accepts) in [
            (TargetPlatform::Teal, teal_accepts as fn(&Rule, &str, &Facts) -> Option<bool>),
            (TargetPlatform::Clarity, clarity_accepts),
        ] {
            let source = match ContractGenerator::new(platform).generate(&statute) {
                Ok(contract) => contract.source,
                Err(e) if e.to_string().contains("a contract takes at most") => continue,
                Err(e) => panic!("{platform:?}: {e}"),
            };
            if let Some(accepted) = accepts(&rule, &source, &facts) {
                prop_assert_eq!(accepted, applies, "{:?}: {}", platform, source);
            }
        }
    }
}

/// The evaluators can tell a wrong program from a right one.
#[test]
fn the_evaluators_see_a_wrong_operator() {
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
    let statute = Statute::new("aid", "Aid", Effect::new(EffectType::Grant, "Aid"))
        .with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        });
    let rule = lower(&statute, "test").unwrap().with_age_and_income();
    let facts = |age| Facts {
        age,
        income: 0,
        time: 1_700_000_000,
        attributes: BTreeMap::new(),
        small: [0; 6],
        country: "JP".to_string(),
        married: false,
    };
    let source = |platform| {
        ContractGenerator::new(platform)
            .generate(&statute)
            .unwrap()
            .source
    };
    let (program, function) = (
        source(TargetPlatform::Teal),
        source(TargetPlatform::Clarity),
    );
    for (age, applies) in [(17, false), (18, true), (19, true)] {
        assert_eq!(teal_accepts(&rule, &program, &facts(age)), Some(applies));
        assert_eq!(
            clarity_accepts(&rule, &function, &facts(age)),
            Some(applies)
        );
    }
    let program = program.replace("    >=\n", "    >\n");
    let function = function.replace("(>= age", "(> age");
    assert_eq!(teal_accepts(&rule, &program, &facts(18)), Some(false));
    assert_eq!(clarity_accepts(&rule, &function, &facts(18)), Some(false));
}
