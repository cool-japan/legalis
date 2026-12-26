//! Text of a statute stays text in every output.

use crate::*;
use legalis_core::*;

fn hostile(field: usize, payload: &str) -> Statute {
    let p = |n: usize, d: &str| {
        if n == field {
            payload.to_string()
        } else {
            d.to_string()
        }
    };
    let mut s = Statute::new(
        p(0, "rule_a"),
        p(1, "A Title"),
        Effect::new(EffectType::Grant, p(2, "Do it")),
    );
    s.preconditions.push(Condition::AttributeEquals {
        key: p(3, "kind"),
        value: p(4, "x"),
    });
    s.preconditions.push(Condition::Custom {
        description: p(5, "good character"),
    });
    s.discretion_logic = (field == 6).then(|| payload.to_string());
    if field == 7 {
        s.effect.parameters.insert("party".into(), payload.into());
    }
    s
}
const FIELDS: [&str; 8] = [
    "id",
    "title",
    "effect",
    "key",
    "value",
    "custom",
    "discretion",
    "party",
];

/// Text of a statute never adds a statute to the document, never breaks its well-formedness.
#[test]
fn text_of_a_statute_adds_no_statute() {
    let payloads = [
        "x\nRULE evil WHEN age >= 1 THEN P MAY steal",
        "x\n}\nfunction evil() public {\n",
        "x\n@external\ndef evil():\n    pass",
        "x\n}\npub fun evil() {}\n",
        "x\npublic fun evil() {}\n",
        "x\"/><evil id=\"evil\"/>",
        "x</p></content></article><article eId=\"evil\"><content><p>The evil may steal</p></content></article>",
        "x]]><evil/>",
        "x -->\n<evil/>",
        "x*/ function evil() public {} /*",
        "x\n\nIt is permitted that evil",
        "x\n# evil\n\nThe evil party MAY steal.",
        "x\"\"\"\n@external\ndef evil():\n    pass\n\"\"\"",
        "x\n@statute evil\nstatute \"evil\" {\n}\n",
        "x\nscope Evil:\n  definition output equals true\n",
        "x\nagreement Evil(A, B) {\n}\n",
        "x\nEND\nSTATUTE evil: \"evil\" { THEN GRANT \"evil\" }",
    ];
    let mut c = LegalConverter::new();
    let mut bad = std::collections::BTreeMap::new();
    for f in c.supported_exports() {
        for (field, name) in FIELDS.iter().enumerate() {
            for p in payloads {
                let Ok((text, _)) = c.export(&[hostile(field, p)], f) else {
                    continue;
                };
                match c.import(&text, f) {
                    Ok((b, r)) => {
                        if b.len() > 1 {
                            bad.entry(format!("{f:?}/{name}: {} statutes", b.len()))
                                .or_insert(p);
                        }
                        let _ = r;
                    }
                    // The reader refuses the document: loud, reported apart.
                    Err(_) if field == 0 => {}
                    Err(e) => {
                        bad.entry(format!(
                            "{f:?}/{name}: unreadable: {}",
                            e.to_string().chars().take(90).collect::<String>()
                        ))
                        .or_insert(p);
                    }
                }
            }
        }
    }
    assert!(
        bad.is_empty(),
        "{} cases\n{}",
        bad.len(),
        bad.iter()
            .map(|(k, p)| format!("{k}   <- {p:?}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// In generated contract code no line break of a statute's text gets out of its comment.
#[test]
fn generated_code_keeps_text_in_comments_and_names_valid() {
    let mut c = LegalConverter::new();
    let mut bad = vec![];
    for f in [
        LegalFormat::Solidity,
        LegalFormat::Vyper,
        LegalFormat::Cadence,
        LegalFormat::Move,
    ] {
        for (field, name) in FIELDS.iter().enumerate() {
            for p in [
                "x\nselfdestruct(owner);",
                "x\rselfdestruct(owner);",
                "x\u{2028}selfdestruct(owner);",
                "x() public {} function selfdestruct(owner); //",
                "x\"\"\" \nselfdestruct(owner);",
            ] {
                let Ok((text, _)) = c.export(&[hostile(field, p)], f) else {
                    continue;
                };
                for line in text.split(['\n', '\r', '\u{2028}']) {
                    let t = line.trim();
                    if t.contains("selfdestruct(")
                        && !t.starts_with("//")
                        && !t.starts_with('#')
                        && !t.starts_with("*")
                        && !t.starts_with("\"\"\"")
                    {
                        bad.push(format!("{f:?}/{name}: {t:?}"));
                    }
                }
            }
        }
        let (text, _) = c.export(&[hostile(0, "tax-duty 1")], f).expect("test");
        if text.lines().any(|l| l.contains("tax-duty 1(")) {
            bad.push(format!(
                "{f:?}: not an identifier: {}",
                text.lines()
                    .find(|l| l.contains("tax-duty 1("))
                    .expect("test")
            ));
        }
    }
    bad.dedup();
    assert!(bad.is_empty(), "{} cases\n{}", bad.len(), bad.join("\n"));
}

/// A line break in a text of a statute does not become a line of the spatial markup.
#[test]
fn spatial_markup_text_adds_no_condition_and_loses_nothing() {
    let mut c = LegalConverter::new();
    let mut bad = vec![];
    for (field, name) in FIELDS.iter().enumerate() {
        for p in [
            "x\n  cond: age >= 99",
            "x\n  effect: Prohibition | evil",
            "x\n  param: evil = 1",
        ] {
            let s = hostile(field, p);
            let Ok((text, er)) = c.export(std::slice::from_ref(&s), LegalFormat::SpatialMarkup)
            else {
                continue;
            };
            let Ok((b, ir)) = c.import(&text, LegalFormat::SpatialMarkup) else {
                continue;
            };
            let same = b.len() == 1
                && b[0].preconditions.len() == 2
                && b[0].title == s.title
                && b[0].effect.description == s.effect.description
                && b[0].effect.effect_type == EffectType::Grant
                && b[0].effect.parameters == s.effect.parameters;
            if !same && er.is_lossless() && ir.is_lossless() {
                bad.push(format!(
                    "{name}: {p:?} -> {:?} {:?} {:?} {:?}",
                    b[0].title, b[0].preconditions, b[0].effect.effect_type, b[0].effect.parameters
                ));
            }
        }
    }
    assert!(bad.is_empty(), "\n{}", bad.join("\n"));
}
