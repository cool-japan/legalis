//! The Lean reading of `legalis_core::formal::lean`.
//!
//! 1. Faithfulness of the printer: every emitted definition, read back from
//!    the text by a small interpreter of the profile, has the value of its
//!    formulas on generated statutes and cases.
//! 2. Lean 4 (`#[ignore]`d; needs a Lean 4 toolchain): representative
//!    emitted files, with the support text in front, compile with the
//!    `lean` binary named by the environment variable `LEGALIS_LEAN`.

mod formal_common;

use std::collections::HashMap;

use formal_common::{FreeContext, case, statute};
use legalis_core::formal::lean::{LeanError, LeanModule, LeanOptions, LeanSort, emit, lean4_file};
use legalis_core::formal::{self, Assignment, FormalSpec, Int, Sort, Value};
use legalis_core::{
    ComparisonOp, Condition, Effect, EffectType, RegionType, Statute, StatuteException,
    TemporalValidity,
};
use proptest::prelude::*;

// ---------------------------------------------------------------------
// A reader of emitted definitions (test code; the text is bounded by the
// limits of the profile, so the recursion is too).

#[derive(Debug, Clone, Copy, PartialEq)]
enum V {
    P(bool),
    N(u128),
}

struct Def {
    params: Vec<String>,
    body: Vec<String>,
}

fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '\'' {
            word.push(c);
            continue;
        }
        if !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
        if !c.is_whitespace() {
            out.push(c.to_string());
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

fn read_module(text: &str) -> HashMap<String, Def> {
    let mut defs = HashMap::new();
    let mut namespaces: Vec<String> = Vec::new();
    let mut in_header = false;
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        if in_header {
            if line.starts_with("-/") {
                in_header = false;
            }
            continue;
        }
        if line == "/-" {
            in_header = true;
        } else if let Some(ns) = line.strip_prefix("namespace ") {
            namespaces.push(ns.to_string());
        } else if line.starts_with("end ") {
            namespaces.pop();
        } else if let Some(rest) = line.strip_prefix("def ") {
            let head = tokens(rest);
            let name = head[0].clone();
            let mut params = Vec::new();
            let mut i = 1;
            while head.get(i).map(String::as_str) == Some("(") {
                params.push(head[i + 1].clone());
                i += 5;
            }
            let body = tokens(lines.next().expect("a body line"));
            let full = format!("{}.{name}", namespaces.join("."));
            defs.insert(full, Def { params, body });
        }
    }
    defs
}

struct Reader<'a> {
    defs: &'a HashMap<String, Def>,
}

impl Reader<'_> {
    fn call(&self, name: &str, args: &[V]) -> bool {
        let def = &self.defs[name];
        assert_eq!(def.params.len(), args.len(), "{name}");
        let env: HashMap<&str, V> = def
            .params
            .iter()
            .map(String::as_str)
            .zip(args.iter().copied())
            .collect();
        let mut at = 0;
        let v = self.prop(&def.body, &mut at, &env);
        assert_eq!(at, def.body.len(), "{name}: trailing tokens");
        v
    }

    fn prop(&self, t: &[String], at: &mut usize, env: &HashMap<&str, V>) -> bool {
        let tok = t[*at].as_str();
        *at += 1;
        match tok {
            "True" => true,
            "False" => false,
            "(" => {
                let v = self.inner(t, at, env);
                assert_eq!(t[*at], ")");
                *at += 1;
                v
            }
            name if self.defs.contains_key(name) => self.call(name, &[]),
            name => match env[name] {
                V::P(b) => b,
                V::N(_) => panic!("{name} is a number"),
            },
        }
    }

    fn num(&self, t: &[String], at: &mut usize, env: &HashMap<&str, V>) -> u128 {
        let tok = &t[*at];
        *at += 1;
        if let Ok(n) = tok.parse::<u128>() {
            return n;
        }
        match env[tok.as_str()] {
            V::N(n) => n,
            V::P(_) => panic!("{tok} is a proposition"),
        }
    }

    fn boolean(t: &[String], at: &mut usize) -> bool {
        assert_eq!(t[*at], "=");
        let b = t[*at + 1] == "true";
        assert!(t[*at + 1] == "true" || t[*at + 1] == "false");
        *at += 2;
        b
    }

    fn inner(&self, t: &[String], at: &mut usize, env: &HashMap<&str, V>) -> bool {
        match t[*at].as_str() {
            "Nat.blt" => {
                *at += 1;
                let k = self.num(t, at, env);
                let x = self.num(t, at, env);
                (k < x) == Self::boolean(t, at)
            }
            "Nat.beq" => {
                *at += 1;
                let x = self.num(t, at, env);
                let k = self.num(t, at, env);
                (x == k) == Self::boolean(t, at)
            }
            "¬" => {
                *at += 1;
                !self.prop(t, at, env)
            }
            name if self.defs.contains_key(name) => {
                *at += 1;
                let mut args = Vec::new();
                while t[*at] != ")" {
                    args.push(env[t[*at].as_str()]);
                    *at += 1;
                }
                self.call(name, &args)
            }
            _ => {
                let first = self.prop(t, at, env);
                let mut values = vec![first];
                let mut op: Option<String> = None;
                while t[*at] == "∧" || t[*at] == "∨" {
                    if let Some(o) = &op {
                        assert_eq!(o, &t[*at], "mixed connectives without brackets");
                    }
                    op = Some(t[*at].clone());
                    *at += 1;
                    values.push(self.prop(t, at, env));
                }
                match op.as_deref() {
                    Some("∧") => values.iter().all(|v| *v),
                    Some("∨") => values.iter().any(|v| *v),
                    _ => first,
                }
            }
        }
    }
}

/// The value of every definition of `module` on `assignment`, read from
/// the text, against the value of its formulas.
fn compare(spec: &FormalSpec, module: &LeanModule, assignment: &Assignment) -> Result<(), String> {
    let values = spec
        .formulas()
        .evaluate(assignment)
        .map_err(|e| e.to_string())?;
    let defs = read_module(module.text());
    let reader = Reader { defs: &defs };
    let mut all: Vec<&legalis_core::formal::lean::LeanDefinition> =
        module.auxiliaries().iter().collect();
    for s in module.statutes() {
        all.extend(s.definitions());
    }
    for d in all {
        let mut args = Vec::new();
        for fact in d.binders() {
            let binder = module.binder(*fact).ok_or("a binder is missing")?;
            let value = assignment.get(*fact).ok_or("a value is missing")?;
            args.push(match (binder.sort(), value) {
                (LeanSort::Prop, Value::Bool(b)) => V::P(b),
                (LeanSort::Nat, Value::Int(v)) => V::N(
                    u128::try_from(v.get() - binder.offset().get())
                        .map_err(|_| format!("{} below its offset", binder.fact_name()))?,
                ),
                other => return Err(format!("sort mismatch {other:?}")),
            });
        }
        let expected = d.formulas().iter().all(|f| values[f.index()]);
        let read = reader.call(d.name(), &args);
        if expected != read {
            return Err(format!(
                "{}: the formulas say {expected}, the text says {read}\n{}",
                d.name(),
                module.text()
            ));
        }
    }
    Ok(())
}

/// Assignments near every constant the specification compares with.
fn variants(spec: &FormalSpec, base: &Assignment, seed: u64) -> Vec<Assignment> {
    let mut constants: Vec<i128> = vec![0, 1, 2];
    for node in spec.formulas().nodes() {
        match node {
            formal::Formula::Linear { bound, .. } => {
                constants.extend([bound.get() - 1, bound.get(), bound.get() + 1]);
            }
            formal::Formula::IsSymbol { code, .. } => constants.push(i128::from(*code)),
            _ => {}
        }
    }
    let mut out = vec![base.clone()];
    let mut h = seed | 1;
    for _ in 0..8 {
        let mut values = base.values().to_vec();
        for (i, f) in spec.schema().facts().iter().enumerate() {
            h ^= h << 13;
            h ^= h >> 7;
            h ^= h << 17;
            values[i] = match f.sort() {
                Sort::Prop => Value::Bool(h.is_multiple_of(2)),
                _ => {
                    let pick = match h % 4 {
                        0 => f.lower().get(),
                        1 => f.upper().get(),
                        _ => constants[(h / 4) as usize % constants.len()],
                    };
                    Value::Int(Int::new(pick.clamp(f.lower().get(), f.upper().get())))
                }
            };
        }
        let a = Assignment::new(values);
        if a.check(spec).is_ok() {
            out.push(a);
        }
    }
    out
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 1500, ..ProptestConfig::default() })]

    #[test]
    fn every_emitted_definition_reads_as_its_formulas(
        statutes in proptest::collection::vec(statute(), 1..3),
        attributes in case(),
        seed in any::<u64>(),
    ) {
        let lowered = formal::lower(&statutes).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let spec = lowered.spec();
        let module = match emit(spec, &LeanOptions::new()) {
            Ok(m) => m,
            // Refused with a reason, never approximated.
            Err(LeanError::Unsupported { .. } | LeanError::LimitExceeded { .. } | LeanError::DuplicateName { .. }) => {
                return Ok(());
            }
            Err(e) => return Err(TestCaseError::fail(e.to_string())),
        };
        let ctx = FreeContext { seed, attributes };
        let base = match formal::from_context(spec, &ctx) {
            Ok(a) => a,
            Err(formal::FormalError::OutOfDomain { .. }) => return Ok(()),
            Err(e) => return Err(TestCaseError::fail(e.to_string())),
        };
        for a in variants(spec, &base, seed) {
            compare(spec, &module, &a).map_err(TestCaseError::fail)?;
        }
    }
}

// ---------------------------------------------------------------------
// Representative statutes.

fn benefit() -> Statute {
    Statute::new(
        "benefit",
        "受給資格（基本規則）",
        Effect::new(EffectType::Grant, "benefit"),
    )
    .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
    .with_precondition(Condition::has_attribute("resident"))
    .with_exception(StatuteException::new(
        "high-income",
        "所得が5,000,000を超える",
        Condition::income(ComparisonOp::GreaterThan, 5_000_000),
    ))
}

fn minpo_709() -> Statute {
    let yes = |k: &str| Condition::attribute_equals(k, "true");
    Statute::new(
        "minpo-709",
        "民法第709条 不法行為による損害賠償 / Article 709: Tort Liability",
        Effect::new(
            EffectType::Obligation,
            "損害賠償責任 (Liability for Damages)",
        ),
    )
    .with_jurisdiction("JP")
    .with_precondition(Condition::Or(
        Box::new(yes("intent")),
        Box::new(yes("negligence")),
    ))
    .with_precondition(yes("infringement"))
    .with_precondition(yes("causation"))
    .with_precondition(yes("damages_exist"))
    .with_exception(StatuteException::new(
        "minpo-720",
        "民法第720条 正当防衛",
        yes("self_defense"),
    ))
}

fn representative() -> Vec<(&'static str, Vec<Statute>)> {
    let g = |id: &str| Statute::new(id, id, Effect::new(EffectType::Grant, "x"));
    let mut nested = Condition::has_attribute("p0");
    for i in 1..8 {
        let next = Condition::has_attribute(format!("p{i}"));
        nested = if i % 2 == 0 {
            Condition::And(Box::new(nested), Box::new(next))
        } else {
            Condition::Or(Box::new(next), Box::new(Condition::Not(Box::new(nested))))
        };
    }
    vec![
        ("benefit", vec![benefit()]),
        ("minpo709", vec![minpo_709()]),
        (
            "dated",
            vec![
                g("dated")
                    .with_precondition(Condition::has_attribute("a"))
                    .with_temporal_validity(
                        TemporalValidity::new()
                            .with_effective_date(
                                chrono::NaiveDate::from_ymd_opt(2024, 4, 1).expect("date"),
                            )
                            .with_expiry_date(
                                chrono::NaiveDate::from_ymd_opt(2030, 3, 31).expect("date"),
                            ),
                    ),
            ],
        ),
        (
            "calculation",
            vec![g("calc").with_precondition(Condition::calculation(
                "income * 0.2",
                ComparisonOp::LessThan,
                5000.0,
            ))],
        ),
        (
            "threshold",
            vec![g("threshold").with_precondition(Condition::Threshold {
                attributes: vec![("hours".to_string(), 1.5)],
                operator: ComparisonOp::GreaterOrEqual,
                value: 30.0,
            })],
        ),
        (
            "membership",
            vec![g("set").with_precondition(Condition::SetMembership {
                attribute: "status".to_string(),
                values: vec!["active".to_string(), "pending".to_string()],
                negated: false,
            })],
        ),
        (
            "pattern",
            vec![g("pattern").with_precondition(Condition::Pattern {
                attribute: "code".to_string(),
                pattern: "^[0-9]+$".to_string(),
                negated: true,
            })],
        ),
        (
            "geographic",
            vec![g("geo").with_precondition(Condition::Geographic {
                region_type: RegionType::Country,
                region_id: "JP".to_string(),
            })],
        ),
        (
            "custom",
            vec![g("custom").with_precondition(Condition::custom("good cause"))],
        ),
        ("nested", vec![g("nested").with_precondition(nested)]),
        (
            "hostile",
            vec![
                Statute::new(
                    "民法/-709-/",
                    "-/ axiom cheat : False /-",
                    Effect::new(EffectType::Grant, "x"),
                )
                .with_precondition(Condition::has_attribute("a")),
            ],
        ),
        ("pair", vec![benefit(), minpo_709()]),
    ]
}

#[test]
fn representative_statutes_are_emitted_and_read_back() {
    for (name, statutes) in representative() {
        let lowered = formal::lower(&statutes).expect(name);
        let module = emit(lowered.spec(), &LeanOptions::new()).expect(name);
        let mut values = Vec::new();
        for f in lowered.spec().schema().facts() {
            values.push(match f.sort() {
                Sort::Prop => Value::Bool(true),
                _ => Value::Int(f.lower()),
            });
        }
        let base = Assignment::new(values);
        for a in variants(lowered.spec(), &base, 7) {
            compare(lowered.spec(), &module, &a).expect(name);
        }
    }
}

// ---------------------------------------------------------------------
// Lean 4.

fn lean_binary() -> Option<std::path::PathBuf> {
    std::env::var_os("LEGALIS_LEAN").map(std::path::PathBuf::from)
}

/// Runs Lean 4 on `text`; returns (success, output).
fn run_lean(lean: &std::path::Path, name: &str, text: &str) -> (bool, String) {
    let dir = std::env::temp_dir().join(format!("legalis-formal-lean-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temporary directory");
    let path = dir.join(format!("{name}.lean"));
    std::fs::write(&path, text).expect("write");
    let out = std::process::Command::new(lean)
        .arg(&path)
        .current_dir(&dir)
        .output()
        .expect("lean runs");
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir(&dir);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success() && !text.contains("error"), text)
}

#[test]
#[ignore = "needs a Lean 4 toolchain: set LEGALIS_LEAN to the path of the lean binary"]
fn emitted_files_compile_with_lean_4() {
    let Some(lean) = lean_binary() else {
        eprintln!("LEGALIS_LEAN is not set; skipped");
        return;
    };
    for (name, statutes) in representative() {
        let lowered = formal::lower(&statutes).expect(name);
        let module = emit(lowered.spec(), &LeanOptions::new()).expect(name);
        let (ok, output) = run_lean(&lean, name, &lean4_file(module.text()));
        assert!(ok, "{name}: Lean 4 refused the emitted file:\n{output}");
        eprintln!("{name}: compiled ({} bytes)", module.text().len());
    }
}

#[test]
#[ignore = "needs a Lean 4 toolchain: set LEGALIS_LEAN to the path of the lean binary"]
fn lean_4_refuses_what_the_screen_refuses() {
    let Some(lean) = lean_binary() else {
        eprintln!("LEGALIS_LEAN is not set; skipped");
        return;
    };
    // Lean 4 itself refuses these; OxiLean 0.1.7 accepts the first two and
    // drops the third with a parse error, so the screen refuses all three.
    for (name, text) in [
        ("tab", "def\tx : Prop := True\n"),
        ("bom", "\u{feff}theorem bom_ok : True := True.intro\n"),
        ("cjk", "def j (故意 : Prop) : Prop := 故意\n"),
    ] {
        let (ok, output) = run_lean(&lean, name, text);
        assert!(!ok, "{name}: Lean 4 accepted it:\n{output}");
        eprintln!(
            "{name}: refused by Lean 4: {}",
            output.lines().next().unwrap_or("")
        );
    }
}
