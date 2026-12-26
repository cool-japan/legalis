//! The rules for TEAL.
//!
//! Every path from the start of the program is followed, through branches
//! and subroutines. On each, the walk keeps whether the sender was compared,
//! whether the kind of the call (`OnCompletion`) was looked at, and whether
//! it is the path that creates the application. Findings are writes and
//! payments on a path that never compared the sender, and paths that approve
//! without a look at either, on which anybody can replace or delete the
//! program.

use std::collections::{BTreeMap, BTreeSet};

use super::Findings;
use super::text::error;
use crate::functions::ChainResult;
use crate::solidity::MAX_SOURCE_BYTES;
use crate::types::{Severity, VulnerabilityType as Kind};

struct Step<'a> {
    line: usize,
    words: Vec<&'a str>,
}

impl Step<'_> {
    fn is(&self, text: &str) -> bool {
        self.words.join(" ") == text
    }

    fn operation(&self) -> &str {
        self.words.first().copied().unwrap_or_default()
    }

    fn pushes(&self) -> Option<&str> {
        matches!(self.operation(), "int" | "pushint")
            .then(|| self.words.get(1).copied())
            .flatten()
    }
}

/// A line without its comment. `//` within a string is none.
fn code(line: &str) -> &str {
    let mut quoted = false;
    let mut escaped = false;
    let bytes = line.as_bytes();
    for (at, c) in line.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '/' if !quoted && bytes.get(at + 1) == Some(&b'/') => return &line[..at],
            _ => {}
        }
    }
    line
}

/// What was asked on the way to a step.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Asked {
    sender: bool,
    completion: bool,
    creation: bool,
}

/// Whether the branch at `at` follows a question whether the application is
/// just created, and if so whether it jumps when it is.
fn asks_creation(steps: &[Step<'_>], at: usize) -> Option<bool> {
    let jumps = match steps[at].operation() {
        "bnz" => true,
        "bz" => false,
        _ => return None,
    };
    let before =
        |back: usize, text: &str| at.checked_sub(back).is_some_and(|at| steps[at].is(text));
    if before(1, "txn ApplicationID") {
        return Some(!jumps);
    }
    let compared = (before(1, "==") && before(2, "int 0") && before(3, "txn ApplicationID"))
        || (before(1, "==") && before(2, "txn ApplicationID") && before(3, "int 0"))
        || (before(1, "!") && before(2, "txn ApplicationID"));
    compared.then_some(jumps)
}

pub(super) fn analyze(source: &str, out: &mut Findings) -> ChainResult<()> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(error(1, "the source is too long"));
    }
    let mut steps: Vec<Step<'_>> = Vec::new();
    let mut labels = BTreeMap::new();
    for (at, line) in source.lines().enumerate() {
        for part in code(line).split(';') {
            let words: Vec<&str> = part.split_whitespace().collect();
            match words.first() {
                None => {}
                Some(word) if word.starts_with('#') => {}
                Some(word) if word.ends_with(':') && words.len() == 1 => {
                    labels.insert(word.trim_end_matches(':'), steps.len());
                }
                Some(_) => steps.push(Step {
                    line: at + 1,
                    words,
                }),
            }
        }
    }
    if steps.is_empty() {
        return Err(error(1, "the program has no instruction"));
    }
    let jump = |step: &Step<'_>, name: &str| {
        labels
            .get(name)
            .copied()
            .ok_or_else(|| error(step.line, "a branch to a label that does not exist"))
    };
    let compares = |at: usize| steps[at..].iter().skip(1).take(4).any(|s| s.is("=="));
    let mut seen = BTreeSet::new();
    let mut work = vec![(0_usize, Asked::default())];
    while let Some((at, mut asked)) = work.pop() {
        if !seen.insert((at, asked)) {
            continue;
        }
        let last = at.checked_sub(1).map(|at| &steps[at]);
        let approves = last
            .and_then(Step::pushes)
            .is_some_and(|n| n.parse::<u64>().is_ok_and(|n| n != 0));
        let end = steps.get(at).is_none_or(|s| s.operation() == "return");
        if end {
            if approves && asked == Asked::default() {
                out.add(
                    Kind::AccessControl,
                    Severity::Critical,
                    last.map_or(1, |s| s.line),
                    "The program approves without a look at the sender or at OnCompletion, so anyone can replace or delete it",
                    "Approve only the kinds of call that the program serves, and changes of the program only from its creator",
                );
            }
            continue;
        }
        let step = &steps[at];
        match step.operation() {
            "err" => continue,
            "txn" | "gtxn" | "txna" => {
                asked.completion |= step.is("txn OnCompletion");
                asked.sender |= step.is("txn Sender") && compares(at);
            }
            // The other operand came first.
            "ed25519verify" | "ed25519verify_bare" | "ecdsa_verify" => asked.sender = true,
            "app_global_put" | "app_global_del" | "app_local_put" | "box_put" | "box_replace"
            | "box_create" | "box_del" | "itxn_submit"
                if !asked.sender && !asked.creation =>
            {
                let pays = step.operation() == "itxn_submit";
                out.add(
                    Kind::AccessControl,
                    if pays {
                        Severity::High
                    } else {
                        Severity::Medium
                    },
                    step.line,
                    format!(
                        "Anyone can reach {}, which {}",
                        step.operation(),
                        if pays {
                            "sends money"
                        } else {
                            "changes the state"
                        }
                    ),
                    "Compare txn Sender with the account that may do this",
                );
            }
            _ => {}
        }
        match step.operation() {
            "b" => {
                for name in step.words.iter().skip(1).take(1) {
                    work.push((jump(step, name)?, asked));
                }
                continue;
            }
            "bnz" | "bz" => {
                let creation = asks_creation(&steps, at);
                for name in step.words.iter().skip(1).take(1) {
                    let mut there = asked;
                    there.creation |= creation == Some(true);
                    work.push((jump(step, name)?, there));
                }
                asked.creation |= creation == Some(false);
            }
            "switch" | "match" => {
                for name in step.words.iter().skip(1) {
                    work.push((jump(step, name)?, asked));
                }
            }
            "callsub" => {
                for name in step.words.iter().skip(1).take(1) {
                    let begin = jump(step, name)?;
                    work.push((begin, asked));
                    // What the subroutine asks holds after it.
                    let body = steps[begin..].iter().enumerate();
                    let mut body = body.take_while(|(_, s)| s.operation() != "retsub");
                    asked.sender |= body.any(|(n, s)| s.is("txn Sender") && compares(begin + n));
                }
            }
            "retsub" => continue,
            _ => {}
        }
        work.push((at + 1, asked));
    }
    Ok(())
}
