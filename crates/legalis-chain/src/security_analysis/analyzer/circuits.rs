//! The rules for circuits, whose danger is what they do not constrain: a
//! prover may choose every signal freely that no constraint ties down.
//!
//! * Circom: a signal assigned with `<--` or `-->` that no constraint
//!   mentions, and inputs that reach no constraint.
//! * Noir: inputs of `main` that nothing mentions, a `main` that neither
//!   asserts nor returns anything, results of `unsafe` blocks that no
//!   assertion mentions, and verifiers that accept everything.
//!
//! Whether the constraints are the right ones is not shown.

use std::collections::BTreeSet;

use super::Findings;
use super::text::{self, Word, after_group, called, error, inside, parts, text_at, words};
use crate::functions::ChainResult;
use crate::types::{Severity, VulnerabilityType as Kind};

const TIE_DOWN: &str = "Add a constraint (`===`, `<==`) that holds only for the right value";

/// `a.b` for `a[1].b`, for every name in the words.
fn paths(statement: &[Word<'_>]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut at = 0;
    let mut joined = false;
    while at < statement.len() {
        let text = statement[at].text;
        if text == "[" {
            out.splice(0..0, paths(inside(statement, at)));
            at = after_group(statement, at);
            continue;
        }
        if text == "." {
            joined = true;
        } else if text.starts_with(|c: char| c.is_alphabetic() || c == '_' || c == '$') {
            match out.last_mut().filter(|_| joined) {
                Some(last) => {
                    last.push('.');
                    last.push_str(text);
                }
                None => out.push(text.to_string()),
            }
            joined = false;
        } else {
            joined = false;
        }
        at += 1;
    }
    out
}

fn split<'w, 'a>(body: &'w [Word<'a>]) -> Vec<&'w [Word<'a>]> {
    body.split(|w| matches!(w.text, ";" | "{" | "}"))
        .filter(|s| !s.is_empty())
        .collect()
}

pub(super) fn circom(source: &str, out: &mut Findings) -> ChainResult<()> {
    let words = words(source, text::RUST)?;
    let mut found = false;
    let mut at = 0;
    while at < words.len() {
        if words[at].text != "template" {
            at += 1;
            continue;
        }
        let Some(open) = words[at..].iter().position(|w| w.text == "{") else {
            break;
        };
        found = true;
        template(inside(&words, at + open), out);
        at = after_group(&words, at + open);
    }
    if found {
        Ok(())
    } else {
        Err(error(1, "the source has no Circom template"))
    }
}

fn template(body: &[Word<'_>], out: &mut Findings) {
    let statements = split(body);
    let is = |s: &[Word<'_>], ops: &[&str]| s.iter().position(|w| ops.contains(&w.text));
    let mut inputs = Vec::new();
    let mut free = Vec::new();
    let mut tied: BTreeSet<String> = BTreeSet::new();
    let mut variables = Vec::new();
    for statement in &statements {
        let line = statement[0].line;
        if is(statement, &["<==", "==>", "==="]).is_some() {
            tied.extend(paths(statement));
            continue;
        }
        if let Some(at) = is(statement, &["<--", "-->"]) {
            let (left, right) = (&statement[..at], &statement[at + 1..]);
            let target = if statement[at].text == "<--" {
                left
            } else {
                right
            };
            let name = paths(target)
                .into_iter()
                .rfind(|n| !matches!(n.as_str(), "signal" | "output" | "input"));
            free.extend(name.map(|name| (name, line)));
        } else if text_at(statement, 0) == "signal" {
            if text_at(statement, 1) == "input" {
                for part in parts(&statement[2..]) {
                    let name = part.iter().find(|w| {
                        w.text
                            .starts_with(|c: char| c.is_alphabetic() || c == '_' || c == '$')
                    });
                    inputs.extend(name.map(|w| (w.text.to_string(), w.line)));
                }
            }
        } else if let Some(at) = is(statement, &["=", "+=", "-=", "*="]) {
            let name = paths(&statement[..at]).into_iter().rfind(|n| n != "var");
            variables.extend(name.map(|name| (name, paths(&statement[at + 1..]))));
        }
    }
    // What goes into a variable of a constraint is in the constraint.
    loop {
        let before = tied.len();
        for (name, from) in &variables {
            if tied.contains(name) {
                tied.extend(from.iter().cloned());
            }
        }
        if tied.len() == before {
            break;
        }
    }
    for (name, line) in free {
        if !tied.contains(&name) {
            out.add(
                Kind::AccessControl,
                Severity::High,
                line,
                format!(
                    "{name} is assigned without a constraint, so a prover can give it any value"
                ),
                TIE_DOWN,
            );
        }
    }
    for (name, line) in inputs {
        if !tied.contains(&name) {
            out.add(
                Kind::AccessControl,
                Severity::Medium,
                line,
                format!("No constraint uses the input {name}, so a proof says nothing about it"),
                TIE_DOWN,
            );
        }
    }
}

fn asserts(name: &str) -> bool {
    name.starts_with("assert") || super::is_verifier(name)
}

pub(super) fn noir(source: &str, out: &mut Findings) -> ChainResult<()> {
    let words = words(source, text::RUST)?;
    super::functions::accepting(&words, out);
    let main = words
        .windows(3)
        .position(|w| w[0].text == "fn" && w[1].text == "main" && w[2].text == "(");
    let Some(main) = main else {
        // A library has no inputs of its own.
        return if words.iter().any(|w| w.text == "fn") {
            Ok(())
        } else {
            Err(error(1, "the source has no Noir function"))
        };
    };
    let line = words[main].line;
    let after = after_group(&words, main + 2);
    let Some(open) = words[after..].iter().position(|w| w.text == "{") else {
        return Err(error(line, "main has no body"));
    };
    let returns = words[after..after + open].iter().any(|w| w.text == "->");
    let body = inside(&words, after + open);
    for part in parts(inside(&words, main + 2)) {
        let Some(colon) = part.iter().position(|w| w.text == ":").filter(|at| *at > 0) else {
            continue;
        };
        let name = part[colon - 1];
        if !body.iter().any(|w| w.text == name.text) {
            out.add(
                Kind::AccessControl,
                Severity::Medium,
                name.line,
                format!(
                    "Nothing uses the input {}, so a proof says nothing about it",
                    name.text
                ),
                "Assert what must hold for the input, or remove it",
            );
        }
    }
    // The functions of the source that assert count when main calls any.
    let calls_own = called(body).any(|name| {
        words
            .windows(2)
            .any(|w| w[0].text == "fn" && w[1].text == name)
    });
    let checks = called(body).any(asserts) || (calls_own && called(&words).any(asserts));
    if !checks && !returns {
        out.add(
            Kind::AccessControl,
            Severity::High,
            line,
            "main asserts nothing and returns nothing, so every input has a proof",
            "Assert what the proof is meant to show",
        );
    }
    for at in 0..words.len() {
        let bound = text_at(&words, at) == "let"
            && matches!(text_at(&words, at + 2), "=" | ":")
            && words[at..]
                .iter()
                .take_while(|w| w.text != ";")
                .take(40)
                .any(|w| w.text == "unsafe");
        let name = text_at(&words, at + 1);
        if bound {
            let used = split(&words[at + 2..])
                .into_iter()
                .any(|s| called(s).any(asserts) && s.iter().any(|w| w.text == name));
            if !used {
                out.add(
                    Kind::AccessControl,
                    Severity::High,
                    words[at].line,
                    format!("{name} comes from unconstrained code and no assertion mentions it, so a prover can give it any value"),
                    "Assert that the value is right",
                );
            }
        }
    }
    Ok(())
}
