//! Hostile and large inputs are read in time that grows with their size.

use super::*;
use crate::*;
use std::time::Duration;

const LIMIT: Duration = Duration::from_secs(20);

fn seeds() -> Vec<String> {
    [
        "(",
        ")",
        "\"",
        "'",
        "`",
        "<a ",
        "<a>",
        "<a/>",
        "\"\"\"",
        "/*",
        "//",
        "require(",
        "NOT ",
        "NOT(",
        "function f(",
        "function f();",
        "fun f(",
        "fun f() {}\n",
        "def f():\n",
        "@external\ndef f():\n    pass\n",
        "IF age >= 1 ",
        "RULE a WHEN x THEN y MAY z\n",
        "RULE ",
        "shall no ",
        "If ",
        "{{#if ",
        "[[",
        "[",
        "{",
        "[[a]] ",
        "{\"a\":",
        "[1,",
        "&lt;",
        "&#x",
        "scope A:\n",
        "scope A:\n  rule b under condition input.age >= 1 consequence fulfilled\n",
        "agreement A(B, C) {\n}\n",
        "when ",
        "- a: ",
        "It is obligatory that ",
        "## A\n\nThe party shall pay.\n\n",
        "MIT AND ",
        "(MIT OR ",
        "contract A {",
        "struct A {",
        "年齢 ",
        "\u{301}",
        "\u{0130}",
        "T",
        "2026-01-01T",
        "if a, ",
        "1,",
        "x IS y AND ",
        "module a::b {",
        "=",
        "@statute a\n",
        "statute \"a\" {\n",
        "at (0,0,0)\n",
        "#",
        "\\",
        "\r",
        "_",
        ".",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// 40 KB of one repeated fragment: no importer panics or needs more than 4 s (debug build).
#[test]
fn importers_stay_fast_on_repeated_fragments() {
    let mut bad = vec![];
    for f in formats() {
        for seed in seeds() {
            for (pre, post) in [("", ""), ("contract C {\n", "\n}"), ("<a><b>", "</b></a>")] {
                let text = format!("{pre}{}{post}", seed.repeat(40_000 / seed.len()));
                if let Err(e) = within(Duration::from_secs(4), move || {
                    let _ = LegalConverter::new().import(&text, f);
                }) {
                    eprintln!("{f:?} {pre:?} {seed:?}: {e}");
                    bad.push(format!("{f:?} {pre:?} {seed:?}: {e}"));
                    break;
                }
            }
        }
    }
    assert!(bad.is_empty(), "{} cases\n{}", bad.len(), bad.join("\n"));
}

/// Damaged PDF files are read in time that grows with their size.
#[test]
fn pdf_search_is_not_quadratic() {
    let mut bad = vec![];
    for seed in [
        "1 0 obj(",
        "1 0 obj<</a(",
        "trailer(",
        "trailer[(",
        "1 0 obj ",
        "1 0 obj<<>>stream ",
        "1 0 obj[",
        "endstream",
        "%",
        "obj 1 0 ",
    ] {
        let text = format!("%PDF-1.7\n{}", seed.repeat(400_000 / seed.len()));
        match within(LIMIT, move || {
            let _ = pdf_legal::PdfLegalImporter::new().import_pdf(text.as_bytes());
        }) {
            Ok((_, t)) if t > Duration::from_secs(5) => bad.push(format!("{seed:?}: {t:?}")),
            Ok(_) => {}
            Err(e) => bad.push(format!("{seed:?}: {e}")),
        }
    }
    assert!(bad.is_empty(), "400 KB files\n{}", bad.join("\n"));
}

/// Every importer survives cutting and multi-byte replacement at any place of a valid document.
#[test]
fn importers_survive_mutated_documents() {
    let mut c = LegalConverter::new();
    let mut bad = std::collections::BTreeSet::new();
    std::panic::set_hook(Box::new(|_| {}));
    for f in formats() {
        let s = [st(
            "rule_a",
            legalis_core::EffectType::Obligation,
            "Pay the tax",
        )
        .with_precondition(age(18))
        .with_precondition(legalis_core::Condition::has_attribute("member"))];
        let Ok((text, _)) = c.export(&s, f) else {
            continue;
        };
        let at: Vec<usize> = text.char_indices().map(|(n, _)| n).collect();
        for step in (0..at.len()).step_by((at.len() / 300).max(1)) {
            let n = at[step];
            for ins in [
                "",
                "\u{0130}",
                "年",
                "\"",
                "<",
                "(",
                "99999999999999999999999",
                "-",
                "\0",
                "{",
                "T",
            ] {
                for text in [
                    format!("{}{ins}{}", &text[..n], &text[n..]),
                    format!("{}{ins}", &text[..n]),
                    format!(
                        "{}{ins}{}",
                        &text[..n],
                        text[n..].chars().skip(1).collect::<String>()
                    ),
                ] {
                    if std::panic::catch_unwind(|| {
                        let _ = LegalConverter::new().import(&text, f);
                    })
                    .is_err()
                    {
                        bad.insert(format!("{f:?} at {n} {ins:?}"));
                    }
                }
            }
        }
    }
    let _ = std::panic::take_hook();
    assert!(
        bad.is_empty(),
        "{} panics\n{}",
        bad.len(),
        bad.iter().take(40).cloned().collect::<Vec<_>>().join("\n")
    );
}

/// 5000 functions with one name (60 KB).
#[test]
fn many_functions_with_one_name() {
    let mut bad = vec![];
    for (f, text) in [
        (
            LegalFormat::Solidity,
            format!(
                "pragma solidity ^0.8.0;\ncontract C {{\n{}}}",
                "function f() public {}\n".repeat(5000)
            ),
        ),
        (
            LegalFormat::Vyper,
            format!(
                "# @version 0.3\n{}",
                "@external\ndef f():\n    pass\n".repeat(5000)
            ),
        ),
        (
            LegalFormat::Cadence,
            format!("pub contract C {{\n{}}}", "pub fun f() {}\n".repeat(5000)),
        ),
        (
            LegalFormat::Move,
            format!("module 0x1::C {{\n{}}}", "public fun f() {}\n".repeat(5000)),
        ),
    ] {
        match within(LIMIT, move || {
            LegalConverter::new().import(&text, f).map(|r| r.0.len())
        }) {
            Ok((_, t)) if t > Duration::from_secs(5) => bad.push(format!("{f:?}: {t:?}")),
            Ok(_) => {}
            Err(e) => bad.push(format!("{f:?}: {e}")),
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
