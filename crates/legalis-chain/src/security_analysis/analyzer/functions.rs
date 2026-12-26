//! The rules for languages whose sources are read as functions made of words.
//!
//! For Vyper, Move, Cairo, Sway, FunC, Clarity, Leo and the Rust frameworks:
//!
//! * An open function that changes the state or sends money, itself or
//!   through functions of the source, without a word about the caller, and
//!   without a condition on the state that it only carries out. Its caller is asked when a statement other than an event or a payment
//!   mentions it, when a function named like an owner check is called, or
//!   when a proof or signature is checked. That it is asked the right
//!   question is not shown.
//! * The same for a function that writes an owner or administrator.
//! * A verifier that returns true and looks at none of its arguments, or at
//!   their length only.
//! * Rust: `unwrap()` and `expect()`, which end in a panic.
//! * Vyper: writes after a call that can call back without `@nonreentrant`,
//!   calls whose failure is dropped, and swaps without a limit.

use std::collections::BTreeSet;

use super::solidity::{checks_a_proof, reads_only, text_has};
use super::text::{self, Word, after_group, called, has, inside, parts, text_at};
use super::{Findings, is_verifier};
use crate::functions::ChainResult;
use crate::types::{Severity, VulnerabilityType as Kind};
use crate::types_19::{ChainError, TargetPlatform};

struct Function<'a> {
    name: &'a str,
    line: usize,
    /// Anybody can call it.
    open: bool,
    /// Its head shows that the caller holds something.
    entitled: bool,
    /// Names and types.
    parameters: Vec<(&'a str, Vec<&'a str>)>,
    head: Vec<&'a str>,
    body: Vec<Word<'a>>,
}

/// What a language calls things.
struct Language {
    /// Expressions of the caller.
    caller: &'static [&'static str],
    /// Sequences that change the state.
    writes: &'static [&'static str],
    /// Functions that move money of the contract or make tokens.
    pays: &'static [&'static str],
    /// A payment that names the caller takes the caller's money.
    caller_pays: bool,
    /// Sequences that read the state.
    reads: &'static [&'static str],
}

const RUST_PAYS: &[&str] = &[
    "transfer",
    "transfer_from",
    "transfer_eth",
    "mint",
    "mint_to",
    "invoke",
    "invoke_signed",
    "terminate_contract",
    "add_message",
    "send",
];

fn language(platform: TargetPlatform) -> Language {
    match platform {
        TargetPlatform::Vyper => Language {
            caller: &["msg . sender"],
            writes: &[". append (", ". pop ("],
            pays: &["send", "raw_call", "selfdestruct", "transfer", "mint"],
            caller_pays: false,
            reads: &["self ."],
        },
        TargetPlatform::Move => Language {
            caller: &["signer :: address_of", "tx_context :: sender", ". sender ("],
            writes: &[
                "borrow_global_mut",
                "move_from",
                "move_to",
                "upsert",
                "borrow_mut",
            ],
            pays: &["transfer", "public_transfer", "withdraw", "mint", "take"],
            caller_pays: true,
            reads: &[],
        },
        TargetPlatform::Cairo => Language {
            caller: &["get_caller_address", "from_address"],
            writes: &[". write (", "replace_class_syscall"],
            pays: &["transfer", "transfer_from", "mint"],
            caller_pays: false,
            reads: &[". read ("],
        },
        TargetPlatform::Sway => Language {
            caller: &["msg_sender"],
            writes: &[
                ". write (",
                ". insert (",
                ". remove (",
                ". push (",
                ". clear (",
            ],
            pays: &["transfer", "mint", "mint_to"],
            caller_pays: false,
            reads: &["storage ."],
        },
        TargetPlatform::Ton => Language {
            caller: &[
                "equal_slices",
                "equal_slice_bits",
                "equal_slices_bits",
                "same_address",
                "check_signature",
                "check_data_signature",
            ],
            writes: &["set_data", "set_code"],
            pays: &["send_raw_message", "send_message"],
            caller_pays: true,
            reads: &[],
        },
        TargetPlatform::Leo => Language {
            caller: &["self . caller", "ctx :: caller", "self . signer"],
            writes: &[
                ". set (",
                ". remove (",
                "Mapping :: set",
                "Mapping :: remove",
            ],
            pays: &[
                "transfer_public",
                "transfer_public_to_private",
                "mint_public",
            ],
            caller_pays: true,
            reads: &[". get (", ". get_or_use (", ". contains ("],
        },
        TargetPlatform::Near => Language {
            caller: &["predecessor_account_id", "signer_account_id"],
            writes: &[
                ". insert (",
                ". remove (",
                ". push (",
                ". set (",
                ". clear (",
            ],
            pays: RUST_PAYS,
            caller_pays: false,
            reads: &[],
        },
        TargetPlatform::ArbitrumStylus => Language {
            caller: &["msg_sender", "msg :: sender"],
            writes: &[
                ". set (",
                ". setter (",
                ". insert (",
                ". push (",
                ". delete (",
            ],
            pays: RUST_PAYS,
            caller_pays: false,
            reads: &[". get ("],
        },
        TargetPlatform::Solana => Language {
            caller: &["require_keys_eq", "is_signer", ". key ("],
            writes: &[],
            pays: RUST_PAYS,
            caller_pays: false,
            reads: &[],
        },
        TargetPlatform::CosmWasm => Language {
            caller: &["info . sender"],
            writes: &[
                ". save (",
                ". update (",
                ". remove (",
                "storage . set (",
                "storage . remove (",
            ],
            pays: RUST_PAYS,
            caller_pays: false,
            reads: &[". load (", "state ."],
        },
        _ => Language {
            caller: &[". caller ("],
            writes: &[". insert (", ". remove (", ". push (", "set_code_hash"],
            pays: RUST_PAYS,
            caller_pays: false,
            reads: &[],
        },
    }
}

fn is_rust(platform: TargetPlatform) -> bool {
    matches!(
        platform,
        TargetPlatform::RustWasm
            | TargetPlatform::Ink
            | TargetPlatform::PolkadotAssetHub
            | TargetPlatform::CosmWasm
            | TargetPlatform::ArbitrumStylus
            | TargetPlatform::Near
            | TargetPlatform::Solana
    )
}

/// The parameters `name: type` of a list.
fn parameters<'a>(list: &[Word<'a>]) -> Vec<(&'a str, Vec<&'a str>)> {
    parts(list)
        .into_iter()
        .filter_map(|part| {
            let colon = part.iter().position(|w| w.text == ":")?;
            let name = part[..colon].last()?.text;
            Some((name, part[colon + 1..].iter().map(|w| w.text).collect()))
        })
        .collect()
}

/// Whether a word begins a function.
fn begins(platform: TargetPlatform, word: &str) -> bool {
    match platform {
        TargetPlatform::Move => word == "fun",
        TargetPlatform::Leo => matches!(word, "fn" | "function" | "transition"),
        _ => word == "fn",
    }
}

/// The functions of a language with braces and `fn` or the like.
fn braced<'a>(platform: TargetPlatform, words: &[Word<'a>]) -> Vec<Function<'a>> {
    let mut out: Vec<Function<'a>> = Vec::new();
    // The heads of the blocks around the present place.
    let mut around: Vec<Vec<&str>> = Vec::new();
    let (mut at, mut start) = (0, 0);
    while at < words.len() {
        match words[at].text {
            "[" | "(" => {
                at = after_group(words, at);
                continue;
            }
            "{" => {
                let head: Vec<&str> = words[start..at].iter().map(|w| w.text).collect();
                if head.windows(2).any(|w| w == ["cfg", "("])
                    && head.contains(&"test")
                    && head.contains(&"mod")
                {
                    at = after_group(words, at);
                    start = at;
                    continue;
                }
                around.push(head);
                start = at + 1;
            }
            "}" => {
                around.pop();
                start = at + 1;
            }
            ";" => start = at + 1,
            word if begins(platform, word) => {
                let open = words[at..]
                    .iter()
                    .take(200)
                    .position(|w| matches!(w.text, "(" | ";" | "{"))
                    .map(|n| at + n)
                    .filter(|open| words[*open].text == "(");
                let Some(open) = open else {
                    at += 1;
                    continue;
                };
                let after = after_group(words, open);
                let body = words[after..]
                    .iter()
                    .position(|w| matches!(w.text, ";" | "{"))
                    .map(|n| after + n)
                    .filter(|body| words[*body].text == "{");
                let Some(body) = body else {
                    at = after;
                    continue;
                };
                let head: Vec<&str> = words[start..=at].iter().map(|w| w.text).collect();
                let list = parameters(inside(words, open));
                let first: Vec<&str> = words[open + 1..after]
                    .iter()
                    .take(4)
                    .map(|w| w.text)
                    .collect();
                out.push(Function {
                    name: text_at(words, at + 1),
                    line: words[at].line,
                    open: is_open(platform, &head, &around, &first, text_at(words, at + 1)),
                    entitled: list.iter().any(|(_, kind)| holds(platform, kind)),
                    parameters: list,
                    head,
                    body: inside(words, body).to_vec(),
                });
                at = after_group(words, body);
                start = at;
                continue;
            }
            _ => {}
        }
        at += 1;
    }
    out
}

/// Whether a parameter of this type shows that the caller holds something.
fn holds(platform: TargetPlatform, kind: &[&str]) -> bool {
    let last = kind.iter().rev().find(|w| {
        w.starts_with(|c: char| c.is_alphabetic()) && !matches!(**w, "public" | "private")
    });
    match platform {
        // Capabilities of Move, records of Leo.
        TargetPlatform::Move => {
            last.is_some_and(|w| w.ends_with("Cap") || w.ends_with("Capability"))
        }
        TargetPlatform::Leo => {
            last.is_some_and(|w| w.starts_with(|c: char| c.is_ascii_uppercase()))
        }
        _ => false,
    }
}

fn is_open(
    platform: TargetPlatform,
    head: &[&str],
    around: &[Vec<&str>],
    first: &[&str],
    name: &str,
) -> bool {
    let head_has = |word: &str| head.contains(&word);
    let around_has = |word: &str| around.last().is_some_and(|h| h.contains(&word));
    let changes = first.starts_with(&["&", "mut", "self"]);
    if head_has("test") {
        return false;
    }
    match platform {
        TargetPlatform::Move => {
            let public = head
                .iter()
                .position(|w| *w == "public")
                .is_some_and(|at| head.get(at + 1) != Some(&"("));
            (public || head_has("entry")) && !head_has("test_only") && !head_has("view")
        }
        TargetPlatform::Cairo => {
            !head_has("constructor")
                && first.starts_with(&["ref", "self"])
                && (head_has("external") || head_has("l1_handler") || around_has("embed_v0"))
        }
        TargetPlatform::Sway => around_has("impl") && around_has("Contract"),
        TargetPlatform::Leo => {
            around_has("program") && (head_has("transition") || head.last() == Some(&"fn"))
        }
        TargetPlatform::CosmWasm => head_has("entry_point") && name == "execute",
        TargetPlatform::Near => {
            let framework = around_has("near") || around_has("near_bindgen");
            changes
                && framework
                && around_has("impl")
                && (head_has("pub") || around_has("for"))
                && !head_has("private")
                && !head_has("init")
        }
        TargetPlatform::Ink | TargetPlatform::PolkadotAssetHub => changes && head_has("message"),
        TargetPlatform::ArbitrumStylus => {
            changes
                && around_has("impl")
                && (around_has("public") || around_has("external"))
                && head_has("pub")
                && !head_has("constructor")
        }
        TargetPlatform::Solana => around_has("program") && head_has("pub"),
        _ => false,
    }
}

/// The functions of a FunC source: a block after a list of parameters.
fn func<'a>(words: &[Word<'a>]) -> Vec<Function<'a>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < words.len() {
        if words[at].text != "{" {
            at += 1;
            continue;
        }
        let end = after_group(words, at);
        // Back over `impure inline method_id(5)` to the parameters.
        let mut close = at;
        loop {
            while close > 0 && words[close - 1].text != ")" {
                close -= 1;
                if matches!(words[close].text, ";" | "}") {
                    close = 0;
                }
            }
            if close == 0 {
                break;
            }
            let mut depth = 0_usize;
            let open = words[..close].iter().rposition(|w| {
                match w.text {
                    ")" => depth += 1,
                    "(" => depth = depth.saturating_sub(1),
                    _ => {}
                }
                depth == 0
            });
            let Some(open) = open.filter(|open| *open > 0) else {
                break;
            };
            let name = words[open - 1];
            if name.text == "method_id" {
                close = open - 1;
                continue;
            }
            out.push(Function {
                name: name.text,
                line: name.line,
                open: matches!(name.text, "recv_internal" | "recv_external"),
                entitled: false,
                parameters: parts(&words[open + 1..close - 1])
                    .iter()
                    .filter_map(|p| Some((p.last()?.text, p.iter().map(|w| w.text).collect())))
                    .collect(),
                head: words[close..at].iter().map(|w| w.text).collect(),
                body: inside(words, at).to_vec(),
            });
            break;
        }
        at = end;
    }
    out
}

/// The definitions of a Clarity source.
fn clarity<'a>(words: &[Word<'a>]) -> Vec<Function<'a>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < words.len() {
        let kind = text_at(words, at + 1);
        let end = after_group(words, at).max(at + 1);
        if words[at].text == "("
            && matches!(
                kind,
                "define-public" | "define-private" | "define-read-only"
            )
            && text_at(words, at + 2) == "("
        {
            let after = after_group(words, at + 2);
            let mut list = Vec::new();
            let mut next = at + 4;
            while next < after && text_at(words, next) == "(" {
                let of = inside(words, next);
                list.push((text_at(of, 0), of.iter().skip(1).map(|w| w.text).collect()));
                next = after_group(words, next);
            }
            out.push(Function {
                name: text_at(words, at + 3),
                line: words[at].line,
                open: kind == "define-public",
                entitled: false,
                parameters: list,
                head: vec![kind],
                body: words
                    .get(after..end.saturating_sub(1).max(after))
                    .unwrap_or_default()
                    .to_vec(),
            });
        }
        at = end;
    }
    out
}

/// The functions of a Vyper source, by their indentation.
fn vyper<'a>(words: &[Word<'a>]) -> Vec<Function<'a>> {
    let mut out = Vec::new();
    let mut marks: Vec<&str> = Vec::new();
    let mut at = 0;
    while at < words.len() {
        let first_of_line = at == 0 || words[at - 1].line != words[at].line;
        if words[at].column != 0 || !first_of_line {
            at += 1;
            continue;
        }
        match words[at].text {
            "@" => {
                marks.push(text_at(words, at + 1));
                at += 2;
            }
            "def" => {
                let open = at + 2;
                let after = after_group(words, open);
                let colon = words[after..].iter().position(|w| w.text == ":");
                let begin = colon.map_or(words.len(), |n| after + n + 1);
                let end = words[begin..]
                    .iter()
                    .position(|w| w.column == 0)
                    .map_or(words.len(), |n| begin + n);
                let name = text_at(words, at + 1);
                let has = |mark: &str| marks.contains(&mark);
                out.push(Function {
                    name,
                    line: words[at].line,
                    open: has("external") && !has("view") && !has("pure") && name != "__init__",
                    entitled: false,
                    parameters: parameters(inside(words, open)),
                    head: std::mem::take(&mut marks),
                    body: words[begin..end].to_vec(),
                });
                at = end;
            }
            _ => {
                marks.clear();
                at += 1;
            }
        }
    }
    out
}

/// The arms of `match msg` in `execute`, each with what is before the match.
fn arms<'a>(execute: &Function<'a>) -> Vec<Function<'a>> {
    let body = &execute.body;
    let Some(at) = body
        .windows(3)
        .position(|w| w[0].text == "match" && w[1].text == "msg" && w[2].text == "{")
    else {
        return Vec::new();
    };
    let list = inside(body, at + 2);
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(arrow) = list[from..].iter().position(|w| w.text == "=>") {
        let arrow = from + arrow;
        let pattern = &list[from..arrow];
        let end = if text_at(list, arrow + 1) == "{" {
            after_group(list, arrow + 1)
        } else {
            let mut end = arrow + 1;
            while end < list.len() && list[end].text != "," {
                end = if matches!(list[end].text, "(" | "[" | "{") {
                    after_group(list, end)
                } else {
                    end + 1
                };
            }
            end
        };
        let name = pattern
            .iter()
            .position(|w| w.text == "::")
            .map_or("execute", |at| text_at(pattern, at + 1));
        let mut words = body[..at].to_vec();
        words.extend_from_slice(&list[arrow + 1..end]);
        out.push(Function {
            name,
            line: pattern.first().map_or(execute.line, |w| w.line),
            open: true,
            entitled: false,
            parameters: Vec::new(),
            head: Vec::new(),
            body: words,
        });
        from = end;
        if text_at(list, from) == "," {
            from += 1;
        }
    }
    out
}

/// The statements of a body: lines for Vyper, else what is between `;` and
/// braces.
fn statements<'w, 'a>(platform: TargetPlatform, body: &'w [Word<'a>]) -> Vec<&'w [Word<'a>]> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut depth = 0_usize;
    for (at, word) in body.iter().enumerate() {
        if platform == TargetPlatform::Vyper {
            if at > start && depth == 0 && body[at - 1].line != word.line {
                out.push(&body[start..at]);
                start = at;
            }
            match word.text {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth = depth.saturating_sub(1),
                _ => {}
            }
        } else if matches!(word.text, ";" | "{" | "}") {
            out.push(&body[start..at]);
            start = at + 1;
        }
    }
    out.push(&body[start.min(body.len())..]);
    out.retain(|s| !s.is_empty());
    out
}

fn assigns(word: &str) -> bool {
    matches!(
        word,
        "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "|=" | "&=" | "^="
    )
}

/// `self.x = ` and the like, and for Solana `account.x = `.
fn assigned<'a>(platform: TargetPlatform, statement: &[Word<'a>]) -> Option<&'a str> {
    let at = statement.iter().position(|w| assigns(w.text))?;
    let left = &statement[..at];
    let state = match platform {
        TargetPlatform::Vyper
        | TargetPlatform::Near
        | TargetPlatform::Ink
        | TargetPlatform::PolkadotAssetHub => text_at(left, 0) == "self" && text_at(left, 1) == ".",
        TargetPlatform::Solana => text_at(left, 0) != "let" && left.iter().any(|w| w.text == "."),
        _ => false,
    };
    if !state {
        return None;
    }
    // `self.owner`, `account.owner`.
    let dot = if platform == TargetPlatform::Solana {
        left.iter().rposition(|w| w.text == ".")
    } else {
        Some(1)
    };
    dot.map(|dot| text_at(left, dot + 1))
}

fn is_event(statement: &[Word<'_>]) -> bool {
    matches!(text_at(statement, 0), "log" | "emit" | "print")
        || called(statement).any(|name| {
            matches!(
                name,
                "add_attribute" | "add_attributes" | "emit" | "emit_event" | "log_str" | "msg"
            )
        })
        || statement
            .windows(2)
            .any(|w| matches!(w[0].text, "emit" | "msg" | "log") && w[1].text == "!")
}

fn owner_check(name: &str) -> bool {
    let asks = ["assert", "ensure", "check", "require", "validate", "only"];
    let whom = [
        "owner",
        "admin",
        "role",
        "auth",
        "caller",
        "sender",
        "governance",
    ];
    (text_has(name, &asks) && text_has(name, &whom)) || text_has(name, &["authorize"])
}

struct Facts<'a> {
    asks: bool,
    writes: bool,
    pays: bool,
    /// A payment goes to the caller, or to an argument.
    chosen: bool,
    /// A condition looks at the state.
    conditioned: bool,
    /// An owner or the like that is written.
    role: Option<&'a str>,
    calls: Vec<&'a str>,
    /// Functions that are called with an argument of this one.
    passes: Vec<&'a str>,
}

fn facts<'a>(platform: TargetPlatform, language: &Language, of: &Function<'a>) -> Facts<'a> {
    let mut out = Facts {
        asks: of.entitled,
        writes: false,
        pays: false,
        chosen: false,
        conditioned: false,
        role: None,
        calls: called(&of.body).collect(),
        passes: Vec::new(),
    };
    if platform == TargetPlatform::Clarity {
        clarity_facts(of, &mut out);
        return out;
    }
    // The signer of Move is the caller itself.
    let mut names: BTreeSet<&str> = of
        .parameters
        .iter()
        .filter(|(name, kind)| {
            // Leo hands the caller on to the part that changes the state.
            kind.contains(&"signer")
                || (platform == TargetPlatform::Leo
                    && !of.open
                    && matches!(*name, "caller" | "signer" | "sender"))
        })
        .map(|(name, _)| *name)
        .collect();
    for statement in statements(platform, &of.body) {
        let names_role = || {
            statement.iter().map(|w| w.text).find(|w| {
                text_has(w, &["owner", "admin", "governor"]) && !w.starts_with(['"', '\''])
            })
        };
        let assigned = assigned(platform, statement);
        let writes = assigned.is_some() || language.writes.iter().any(|w| has(statement, w));
        out.writes |= writes;
        let role = match assigned {
            Some(name) => Some(name).filter(|n| text_has(n, &["owner", "admin", "governor"])),
            None if writes => {
                let end = statement
                    .iter()
                    .position(|w| matches!(w.text, "write" | "set" | "save"));
                names_role().filter(|_| {
                    end.is_some_and(|end| {
                        statement[..end]
                            .iter()
                            .any(|w| text_has(w.text, &["owner", "admin", "governor"]))
                    })
                })
            }
            None => None,
        };
        out.role = out.role.or(role);
        // Money that came with the call is the caller's own.
        let pays = called(statement).any(|name| language.pays.contains(&name))
            && !has(statement, "msg . value");
        out.pays |= pays;
        let names_argument = statement.iter().enumerate().any(|(at, w)| {
            // `list[id]` is what the state has under a number.
            let key = at > 0 && statement[at - 1].text == "[";
            let named = |(name, _): &(&str, _)| *name == w.text && *name != "self";
            !key && of.parameters.iter().any(named)
        });
        if names_argument {
            out.passes.extend(called(statement));
        }
        out.chosen |= pays && (names_argument || language.caller.iter().any(|c| has(statement, c)));
        // Whether an address has been set is no term of the contract.
        let only_set = has(statement, "empty ( address )") || has(statement, "is_non_zero");
        out.conditioned |= statement.iter().any(|w| {
            matches!(w.text, "if" | "elif" | "ensure")
                || w.text.starts_with("assert")
                || w.text.starts_with("require")
        }) && !only_set
            && language.reads.iter().any(|r| has(statement, r));
        out.asks |= called(statement).any(|name| {
            (owner_check(name) && !names_getter(name))
                // A commitment fixes what can be passed.
                || text_has(name, &["commitment"])
                || (checks_a_proof(name) && !name.starts_with("get"))
        });
        let mentions = language.caller.iter().any(|c| has(statement, c))
            || statement.iter().enumerate().any(|(at, w)| {
                names.contains(w.text) && (at == 0 || statement[at - 1].text != ".")
            });
        let hands_on = platform == TargetPlatform::Leo && text_at(statement, 0) == "return";
        if !mentions || is_event(statement) || hands_on {
            continue;
        }
        // `let caller = ...` only gives the caller a name.
        let binds = text_at(statement, 0) == "let"
            || (platform == TargetPlatform::Vyper
                && text_at(statement, 1) == ":"
                && statement.iter().any(|w| w.text == "="));
        if binds && !statement.iter().any(|w| matches!(w.text, "==" | "!=")) {
            let equals = statement.iter().position(|w| w.text == "=");
            let left = &statement[..equals.unwrap_or(statement.len())];
            let end = left
                .iter()
                .position(|w| w.text == ":")
                .unwrap_or(left.len());
            let name = left[..end]
                .iter()
                .rev()
                .find(|w| w.text.starts_with(|c: char| c.is_alphabetic() || c == '_'));
            names.extend(name.map(|w| w.text).filter(|n| *n != "let"));
            continue;
        }
        let from_caller = called(statement).any(|n| {
            matches!(
                n,
                "transfer_from" | "transferFrom" | "safeTransferFrom" | "burn" | "burn_from"
            )
        });
        if !pays || language.caller_pays || from_caller || writes {
            out.asks = true;
        }
    }
    out
}

/// A function such as `get_role` only looks something up.
fn names_getter(name: &str) -> bool {
    name.starts_with("get") || name.starts_with("load")
}

fn clarity_facts<'a>(of: &Function<'a>, out: &mut Facts<'a>) {
    let body = &of.body;
    let mut at = 0;
    // Where the code speaks for the contract itself.
    let mut contract = 0;
    while at < body.len() {
        let text = body[at].text;
        let operator = at > 0 && body[at - 1].text == "(";
        match text {
            "print" if operator => {
                at = after_group(body, at - 1);
                continue;
            }
            "as-contract" => contract = contract.max(after_group(body, at.saturating_sub(1))),
            "map-set" | "map-insert" | "map-delete" | "var-set" if operator => {
                out.writes = true;
                let name = text_at(body, at + 1);
                if text_has(name, &["owner", "admin", "governor"]) {
                    out.role = Some(name);
                }
            }
            "stx-transfer?" | "ft-transfer?" | "nft-transfer?" | "ft-mint?" | "nft-mint?"
                if operator =>
            {
                out.pays = true;
                let list = inside(body, at - 1);
                out.chosen |= list
                    .iter()
                    .any(|w| of.parameters.iter().any(|(name, _)| *name == w.text));
            }
            "asserts!" if operator => {
                let test = inside(body, at - 1);
                out.conditioned |= test
                    .iter()
                    .any(|w| matches!(w.text, "map-get?" | "var-get"));
            }
            "contract-caller" => out.asks = true,
            "tx-sender" if at >= contract => out.asks = true,
            _ if operator && (owner_check(text) || checks_a_proof(text)) => out.asks = true,
            "secp256k1-recover?" | "secp256k1-verify" => out.asks = true,
            _ => {}
        }
        if operator {
            out.calls.push(text);
        }
        at += 1;
    }
}

/// Whether a verifier returns true and looks at its arguments for their
/// length at most.
fn accepts_everything(of: &Function<'_>) -> bool {
    if !is_verifier(of.name) || of.parameters.is_empty() {
        return false;
    }
    let body = &of.body;
    let text = |at: usize| text_at(body, at);
    let is_true =
        |at: usize| matches!(text(at), "true" | "True") || (text(at) == "-" && text(at + 1) == "1");
    let wrapped = |at: usize| {
        is_true(at) || (matches!(text(at), "Ok" | "Some") && text(at + 1) == "(" && is_true(at + 2))
    };
    let mut yes = false;
    for at in 0..body.len() {
        match text(at) {
            "return" if wrapped(at + 1) => yes = true,
            "return" if matches!(text(at + 1), "Err" | "false" | "False") => {}
            "return" => return false,
            "ok" if is_true(at + 1) => yes = true,
            _ => {}
        }
    }
    // A last expression without `return`.
    let tail = body
        .iter()
        .rposition(|w| matches!(w.text, ";" | "}" | "{"))
        .map_or(0, |at| at + 1);
    yes |= wrapped(tail);
    let looks = body.iter().enumerate().any(|(at, word)| {
        let own = of
            .parameters
            .iter()
            .any(|(name, _)| *name == word.text && *name != "self");
        let member = at > 0 && body[at - 1].text == ".";
        let length = text(at + 1) == "."
            && matches!(text(at + 2), "len" | "is_empty" | "length" | "size")
            || (at > 1 && text(at - 1) == "(" && text(at - 2) == "len")
            || (at > 0 && text(at - 1) == "len");
        own && !member && !length
    });
    yes && !looks
}

/// The verifiers of a source with `fn` that accept everything.
pub(super) fn accepting(words: &[Word<'_>], out: &mut Findings) {
    for of in braced(TargetPlatform::Noir, words) {
        if accepts_everything(&of) {
            out.accepts_everything(of.name, of.line);
        }
    }
}

/// For Solana: whether the accounts of a function name an authority.
fn has_authority(of: &Function<'_>, words: &[Word<'_>]) -> bool {
    let kind = of.parameters.iter().find_map(|(_, kind)| {
        kind.iter()
            .position(|w| *w == "Context")
            .map(|at| (kind, at))
    });
    let Some((kind, at)) = kind else { return false };
    let Some(name) = kind[at + 1..]
        .iter()
        .find(|w| w.starts_with(|c: char| c.is_ascii_uppercase()))
    else {
        return false;
    };
    let declared = words
        .windows(2)
        .position(|w| w[0].text == "struct" && w[1].text == *name);
    let Some(open) = declared.and_then(|at| {
        words[at..]
            .iter()
            .position(|w| w.text == "{")
            .map(|n| at + n)
    }) else {
        return false;
    };
    let fields = inside(words, open);
    let has = |word: &str| fields.iter().any(|w| w.text == word);
    has("Signer")
        && [
            "has_one",
            "constraint",
            "address",
            "seeds",
            "init",
            "authority",
        ]
        .iter()
        .any(|w| has(w))
}

pub(super) fn analyze(
    platform: TargetPlatform,
    source: &str,
    out: &mut Findings,
) -> ChainResult<()> {
    let style = match platform {
        TargetPlatform::Vyper => text::VYPER,
        TargetPlatform::Cairo => text::CAIRO,
        TargetPlatform::Ton => text::FUNC,
        TargetPlatform::Clarity => text::CLARITY,
        _ => text::RUST,
    };
    let words = text::words(source, style)?;
    let mut all = match platform {
        TargetPlatform::Vyper => vyper(&words),
        TargetPlatform::Ton => func(&words),
        TargetPlatform::Clarity => clarity(&words),
        _ => braced(platform, &words),
    };
    if all.is_empty() {
        return Err(ChainError::GenerationError(format!(
            "the source has no function of the language of {platform:?}"
        )));
    }
    for of in &all {
        if accepts_everything(of) {
            out.accepts_everything(of.name, of.line);
        }
        if is_rust(platform) && !of.head.contains(&"test") {
            for w in of.body.windows(3) {
                if w[0].text == "." && matches!(w[1].text, "unwrap" | "expect") && w[2].text == "("
                {
                    out.add(
                        Kind::DenialOfService,
                        Severity::Medium,
                        w[1].line,
                        format!(
                            "{} ends in a panic where {} finds no value",
                            of.name, w[1].text
                        ),
                        "Return an error instead",
                    );
                }
            }
        }
        if platform == TargetPlatform::Vyper && of.name != "__init__" {
            vyper_rules(of, out);
        }
    }
    let language = language(platform);
    // Each arm of a message is a function of its own.
    if platform == TargetPlatform::CosmWasm
        && let Some(at) = all.iter().position(|f| f.open)
    {
        let arms = arms(&all[at]);
        if !arms.is_empty() {
            all[at].open = false;
            all.extend(arms);
        }
    }
    let facts: Vec<Facts<'_>> = all
        .iter()
        .map(|of| facts(platform, &language, of))
        .collect();
    let reach = |from: usize| {
        let mut seen = vec![false; all.len()];
        let mut work = vec![from];
        while let Some(at) = work.pop() {
            if !std::mem::replace(&mut seen[at], true) {
                let calls = &facts[at].calls;
                work.extend(
                    (0..all.len()).filter(|n| !all[*n].open && calls.contains(&all[*n].name)),
                );
            }
        }
        (0..all.len()).filter(move |at| seen[*at])
    };
    let mut open: Vec<usize> = (0..all.len()).filter(|at| all[*at].open).collect();
    // A dispatcher that asks nobody leaves the question to what it calls.
    if platform == TargetPlatform::Ton {
        let own: Vec<usize> = std::mem::take(&mut open);
        for at in own {
            if facts[at].asks {
                continue;
            }
            if facts[at].writes || facts[at].pays {
                open.push(at);
            }
            let calls = &facts[at].calls;
            open.extend((0..all.len()).filter(|n| calls.contains(&all[*n].name)));
        }
    }
    for at in open {
        let of = &all[at];
        let asks = reach(at).any(|n| facts[n].asks)
            || (platform == TargetPlatform::Solana && has_authority(of, &words));
        let once = text_has(of.name, &["init"])
            && of
                .body
                .iter()
                .any(|w| text_has(w.text, &["assert", "require"]) || w.text == "if");
        // The payment, or a function that makes one, gets an argument.
        let chosen = facts[at].chosen
            || (0..all.len()).any(|n| {
                facts[at].passes.contains(&all[n].name) && reach(n).any(|n| facts[n].pays)
            });
        if asks || once {
            continue;
        }
        if let Some(role) = reach(at).find_map(|n| facts[n].role) {
            out.add(
                Kind::PrivilegeEscalation,
                Severity::Critical,
                of.line,
                format!("Anyone can change {role} through {}", of.name),
                "Restrict the function to the present holder of the role",
            );
        } else if facts[at].conditioned && !chosen {
            // What it waits for stands in the state, such as a term that is
            // over: anybody may call it by design.
        } else if reach(at).any(|n| facts[n].pays) {
            out.open(of.name, of.line, Severity::High, "moves or makes money");
        } else if reach(at).any(|n| facts[n].writes) {
            out.open(of.name, of.line, Severity::Medium, "changes the state");
        }
    }
    Ok(())
}

/// A call to another contract in a statement of Vyper: its name, and whether
/// it leaves too little gas to call back.
fn leaves<'a>(statement: &[Word<'a>]) -> Option<(&'a str, bool)> {
    for (at, w) in statement.iter().enumerate() {
        if text_at(statement, at + 1) != "(" {
            continue;
        }
        let before = at.checked_sub(1).map_or("", |n| statement[n].text);
        match w.text {
            "raw_call" => return Some((w.text, false)),
            "send" if before != "." => return Some((w.text, true)),
            _ => {}
        }
        // `Token(x).transfer(`, `self.token.transfer(`.
        let interface = at > 2 && before == "." && statement[at - 2].text == ")";
        let stored = at > 3
            && before == "."
            && statement[at - 3].text == "."
            && statement[at - 4].text == "self";
        let list = matches!(w.text, "append" | "pop");
        if (interface || stored) && !list && !reads_only(w.text) {
            return Some((w.text, false));
        }
    }
    None
}

fn vyper_rules(of: &Function<'_>, out: &mut Findings) {
    let statements = statements(TargetPlatform::Vyper, &of.body);
    let mut call: Option<(&str, usize, bool)> = None;
    let locked = of.head.contains(&"nonreentrant");
    for statement in &statements {
        let line = statement[0].line;
        if text_at(statement, 0) == "raw_call" && has(statement, "revert_on_failure = False") {
            out.add(
                Kind::UncheckedExternalCall,
                Severity::Medium,
                line,
                "Nobody looks at the success value of a call, so its failure goes unnoticed",
                "Require that the call succeeded",
            );
        }
        if let (Some((what, at, weak)), Some(variable), false) =
            (call, assigned(TargetPlatform::Vyper, statement), locked)
        {
            out.add(
                Kind::Reentrancy,
                if weak { Severity::Low } else { Severity::High },
                line,
                format!(
                    "{} writes {variable} after {what} in line {at}, which can call back while the old value stands",
                    of.name
                ),
                "Write the state before the call, or use @nonreentrant",
            );
            break;
        }
        if let Some((what, weak)) = leaves(statement)
            && call.is_none_or(|(_, _, old)| old)
        {
            call = Some((what, line, weak));
        }
    }
    let trades = of.name.starts_with("swap") || of.name.starts_with("exchange");
    let limited = of.parameters.iter().any(|(name, kind)| {
        // The limit may be a part of a struct.
        text_has(name, &["min", "max", "limit", "slippage", "expected"])
            || kind.first().is_some_and(|k| {
                k.starts_with(char::is_uppercase) && !matches!(*k, "DynArray" | "Bytes" | "String")
            })
    });
    if of.open && trades && !of.parameters.is_empty() && !limited {
        out.add(
            Kind::Mev,
            Severity::High,
            of.line,
            format!(
                "{} gives the caller no way to limit the price, so others can trade around it",
                of.name
            ),
            "Take the smallest amount that the caller accepts, and a deadline",
        );
    }
}
