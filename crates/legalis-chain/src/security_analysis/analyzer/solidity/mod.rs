//! The rules for Solidity.
//!
//! Each function that can be called from outside is followed in the order in
//! which it runs, with the modifiers in its head and the functions of the
//! same source that it calls. Along the way the walk keeps where a value
//! comes from (an argument, the caller, the state), whether the caller has
//! been asked, and whether another contract has had control.
//!
//! * Reentrancy, cross-contract reentrancy: a state variable is written after
//!   a call that can call back, without a lock. The second when others can
//!   read the variable meanwhile.
//! * Access control: money or a foreign call goes where the caller says, new
//!   tokens are made, or the contract is destroyed, and nobody asked who
//!   calls. The state changes for an account or to a value that the caller
//!   names, without a question about the caller or a condition on the state.
//!   Verifiers that return `true` whatever they are given.
//! * Privilege escalation: an open function writes a variable that decides
//!   who may call; a decision by `tx.origin`.
//! * Unchecked calls: the result of a low-level call or of a token's
//!   `transfer` is dropped.
//! * Overflow: arithmetic under a pragma that admits compilers before 0.8.
//! * Oracles: spot prices of a pool, Chainlink rounds without a look at their
//!   age, prices of one source that nothing bounds.
//! * Flash loans: a decision by the tokens that the caller has right now.
//! * Front-running: a secret that is revealed by claiming its reward, and an
//!   initialization that the first caller wins.
//! * MEV: swaps without a lower limit or without a deadline.
//! * Denial of service: payments in a loop over a list of the state that can
//!   grow, where one failure stops all.
//!
//! Limits. Loops are followed once. Modifiers and functions of bases that are
//! not in the source count as a question about the caller when their name
//! begins with `only`, `auth` or `requiresAuth`, `_check`, `_authorize`; other
//! ones are not known and make no finding. Assembly is read as words.
//! `unchecked` blocks are not looked at.

mod names;
mod value;
mod walk;

use std::collections::BTreeSet;

use super::{Findings, is_verifier};
use crate::contract_graph::canonical;
use crate::functions::ChainResult;
use crate::solidity::ast::*;
use crate::solidity::lexer;
use crate::solidity::scope::{Id, Sources};
use crate::types::{Severity, VulnerabilityType as Kind};
use crate::types_19::{ChainError, GeneratedContract};
use value::*;
pub(super) use value::{checks_a_proof, reads_only, text_has};

/// Whether a function that returns `bool` answers `true` to everything: it
/// looks at its arguments for their length or for zero at most.
fn accepts_everything(function: &Function) -> bool {
    let Some(body) = &function.body else {
        return false;
    };
    let answers =
        matches!(function.returns.as_slice(), [only] if is_elementary(Some(&only.kind), "bool"));
    if !is_verifier(&function.name) || function.parameters.is_empty() || !answers {
        return false;
    }
    let result = function.returns.first().and_then(|r| r.name.as_deref());
    let names: BTreeSet<&str> = function
        .parameters
        .iter()
        .filter_map(|p| p.name.as_deref())
        .collect();
    let mut yes = false;
    let mut other = false;
    let is_true = |e: &Expr| e.bare().name() == Some("true");
    for statement in body {
        statement.walk(&mut |s| match &s.kind {
            StatementKind::Return(Some(e)) if is_true(e) => yes = true,
            StatementKind::Return(Some(_)) | StatementKind::Assembly(_) => other = true,
            StatementKind::Expression(e) => match &e.kind {
                ExprKind::Assign(op, left, right)
                    if op == "=" && left.name().is_some() && left.name() == result =>
                {
                    if is_true(right) {
                        yes = true;
                    } else {
                        other = true;
                    }
                }
                _ => other |= uses(e, &names),
            },
            StatementKind::Emit(_) | StatementKind::Revert(_) => {}
            _ => other |= s.expressions().iter().any(|e| uses(e, &names)),
        });
    }
    yes && !other && !function.modifiers.iter().any(|m| !m.arguments.is_empty())
}

/// Whether an expression uses one of the names for more than its length or a
/// comparison with zero.
fn uses(e: &Expr, names: &BTreeSet<&str>) -> bool {
    match &e.kind {
        ExprKind::Name(name) => names.contains(name.as_str()),
        ExprKind::Member(of, member) if member == "length" && of.name().is_some() => false,
        ExprKind::Binary(first, rest) if rest.len() == 1 => {
            let zero = |e: &Expr| match &e.bare().kind {
                ExprKind::Number(n, _) => n.trim_start_matches("0x").chars().all(|c| c == '0'),
                ExprKind::Call(_, inner, _) => matches!(
                    inner.first().map(|e| &e.kind),
                    Some(ExprKind::Number(n, _)) if n.trim_start_matches("0x").chars().all(|c| c == '0')
                ),
                _ => false,
            };
            let plain = |e: &Expr| e.bare().name().is_some();
            let (operator, second) = &rest[0];
            let compares = matches!(operator.as_str(), "==" | "!=" | ">" | "<" | ">=" | "<=");
            if compares && ((plain(first) && zero(second)) || (zero(first) && plain(second))) {
                return false;
            }
            uses(first, names) || uses(second, names)
        }
        _ => e.children().into_iter().any(|child| uses(child, names)),
    }
}

/// The oldest compiler that a version pragma admits, `None` for any.
fn oldest(pragma: &str) -> Option<(u32, u32, u32)> {
    let version = |text: &str| {
        let mut numbers = text
            .trim_start_matches(|c: char| !c.is_ascii_digit())
            .split('.')
            .map(|n| n.trim().parse::<u32>().unwrap_or(0));
        (
            numbers.next().unwrap_or(0),
            numbers.next().unwrap_or(0),
            numbers.next().unwrap_or(0),
        )
    };
    let mut lowest: Option<(u32, u32, u32)> = None;
    for part in pragma.split("||") {
        // The strictest of the lower limits of one alternative.
        let mut limit = None;
        let mut rest = part.trim();
        while let Some(at) = rest.find(|c: char| c.is_ascii_digit()) {
            let operator = rest[..at].trim();
            let end = rest[at..]
                .find(|c: char| !c.is_ascii_digit() && c != '.' && c != '*' && c != 'x')
                .map_or(rest.len(), |end| at + end);
            let upper = operator.ends_with('<') || operator.ends_with("<=") || operator == "-";
            if !upper {
                limit = limit.max(Some(version(&rest[at..end])));
            }
            rest = rest[end..].trim_start();
        }
        let limit = limit?;
        lowest = Some(lowest.map_or(limit, |old| old.min(limit)));
    }
    lowest
}

fn compiler(
    contract: &GeneratedContract,
    sources: &Sources<'_>,
    out: &mut Findings,
) -> ChainResult<()> {
    let tokens = lexer::tokens(&contract.source)?;
    let Some(at) = tokens
        .windows(2)
        .position(|w| w[0].text == "pragma" && w[1].text == "solidity")
    else {
        return Ok(());
    };
    let words = tokens[at + 2..].iter().map(|t| t.text);
    let pragma: Vec<&str> = words.take_while(|t| *t != ";").collect();
    // Numbers and dots may be several tokens; the source has them as written.
    let first = tokens.get(at + 2);
    let last = tokens.get(at + 1 + pragma.len());
    let text = match (first, last) {
        (Some(first), Some(last)) => contract
            .source
            .get(first.start..last.end())
            .unwrap_or_default(),
        _ => "",
    };
    if oldest(text).is_some_and(|v| v >= (0, 8, 0)) {
        return Ok(());
    }
    let mut computes = false;
    let tree = &sources.units[0].tree;
    let contracts = tree.contracts.iter().flat_map(|c| &c.members.functions);
    for function in contracts.chain(&tree.free.functions) {
        walk_expressions(function.body.as_deref().unwrap_or_default(), &mut |e| {
            computes |= match &e.kind {
                ExprKind::Binary(_, rest) => rest
                    .iter()
                    .any(|(op, _)| matches!(op.as_str(), "+" | "-" | "*" | "**")),
                ExprKind::Assign(op, ..) => matches!(op.as_str(), "+=" | "-=" | "*="),
                ExprKind::Prefix(op, _) | ExprKind::Postfix(op, _) => {
                    matches!(op.as_str(), "++" | "--")
                }
                _ => false,
            };
        });
    }
    if computes {
        out.add(
            Kind::IntegerOverflow,
            Severity::High,
            tokens[at].line,
            format!(
                "`{}` admits compilers before 0.8.0, whose arithmetic wraps around",
                text.replace('`', "'")
            ),
            "Require a compiler from 0.8.0 on",
        );
    }
    Ok(())
}

pub(super) fn analyze(contract: &GeneratedContract, out: &mut Findings) -> ChainResult<()> {
    let sources = Sources::read([contract], "a security analysis")?;
    let tree = &sources.units[0].tree;
    if tree.contracts.is_empty() && tree.free.functions.is_empty() {
        return Err(ChainError::GenerationError(
            "the source declares no contract and no function".to_string(),
        ));
    }
    compiler(contract, &sources, out)?;
    let contracts = tree.contracts.iter().flat_map(|c| &c.members.functions);
    for function in contracts.chain(&tree.free.functions) {
        if accepts_everything(function) {
            out.accepts_everything(&function.name, function.span.line);
        }
    }
    let mut steps = 0;
    for id in sources.ids() {
        let kind = sources.contract(id).kind;
        let is_base = || sources.ids().any(|other| sources.inherits(other, id));
        if kind == ContractKind::Contract || (kind == ContractKind::Abstract && !is_base()) {
            whole_contract(&sources, id, out, &mut steps)?;
        }
    }
    Ok(())
}

fn whole_contract<'s>(
    sources: &Sources<'s>,
    id: Id,
    out: &mut Findings,
    steps: &mut usize,
) -> ChainResult<()> {
    let order = sources.lineage(id)?.order;
    let mut seen = BTreeSet::new();
    let mut runs = Vec::new();
    let mut roles = BTreeSet::new();
    for owner in &order {
        for function in &sources.contract(*owner).members.functions {
            let from_outside = matches!(
                function.kind,
                FunctionKind::Function | FunctionKind::Receive | FunctionKind::Fallback
            ) && matches!(
                function.visibility,
                Visibility::External | Visibility::Public
            );
            let types: Vec<String> = function
                .parameters
                .iter()
                .map(|p| canonical(&p.kind, sources.source(*owner)))
                .collect();
            let first = seen.insert((function.name.as_str(), types));
            if !from_outside || !first || function.body.is_none() {
                continue;
            }
            let mut walk = Walk {
                sources,
                order: &order,
                out: &mut *out,
                roles: std::mem::take(&mut roles),
                run: Run {
                    of: function,
                    acts: Vec::new(),
                    late: Vec::new(),
                    locked: false,
                    own: false,
                    unknown: false,
                    secret: None,
                    prices: Vec::new(),
                    price_checked: false,
                    rounds: Vec::new(),
                    age_checked: false,
                    loan: None,
                    stuck: Vec::new(),
                    conditioned: false,
                    approved: Vec::new(),
                },
                state: State::default(),
                frames: Vec::new(),
                scope: 0,
                checked: BTreeSet::new(),
                latched: BTreeSet::new(),
                unset: BTreeSet::new(),
                growing_loops: 0,
                steps: &mut *steps,
                nesting: 0,
            };
            let arguments = (0..function.parameters.len())
                .map(|argument| Value {
                    argument: Some(argument),
                    from: 1 << argument.min(63),
                    ..Value::of(Origin::Given)
                })
                .collect();
            walk.enter(Some(*owner), function, arguments)?;
            roles = walk.roles;
            runs.push(walk.run);
        }
    }
    let variable = |name: &str| {
        order.iter().find_map(|id| {
            let members = &sources.contract(*id).members;
            members.variables.iter().find(|v| v.name == name)
        })
    };
    let visible = |name: &str| {
        variable(name).is_none_or(|v| v.visibility == Visibility::Public)
            || order.iter().any(|id| {
                sources.contract(*id).members.functions.iter().any(|f| {
                    matches!(f.mutability, Mutability::View)
                        && matches!(f.visibility, Visibility::External | Visibility::Public)
                        && crate::solidity::usage::function_names(f).contains(name)
                })
            })
    };
    // What decides who may call: compared with the caller, or named so.
    let is_role = |name: &str, keyed: bool| {
        variable(name).is_some_and(|v| {
            let plain = is_elementary(Some(&v.kind), "address");
            let marks = is_elementary(Some(mapped(&v.kind)), "bool");
            let named = text_has(
                name,
                &[
                    "owner",
                    "admin",
                    "governor",
                    "governance",
                    "controller",
                    "guardian",
                    "operator",
                ],
            );
            if keyed {
                marks && !plain && roles.contains(name)
            } else {
                plain && (roles.contains(name) || named)
            }
        })
    };
    // What only the right callers write, and nobody for itself.
    let guarded = |name: &str| {
        let mut any = false;
        let all = runs.iter().flat_map(|run| &run.acts).all(|done| {
            let Act::Write { variable, keys, .. } = &done.act else {
                return true;
            };
            let other = *variable != name;
            any |= !other;
            other || (done.authority && !keys.iter().any(|k| k.caller))
        });
        any && all
    };
    for run in &runs {
        judge(run, &visible, &is_role, &guarded, out);
    }
    Ok(())
}

fn judge(
    run: &Run<'_>,
    visible: &dyn Fn(&str) -> bool,
    is_role: &dyn Fn(&str, bool) -> bool,
    guarded: &dyn Fn(&str) -> bool,
    out: &mut Findings,
) {
    let name = match run.of.kind {
        FunctionKind::Receive => "receive",
        FunctionKind::Fallback => "fallback",
        _ => run.of.name.as_str(),
    };
    let line = run.of.span.line;
    let reads = matches!(run.of.mutability, Mutability::View | Mutability::Pure);
    if !run.price_checked {
        for at in &run.prices {
            out.add(
                Kind::OracleManipulation,
                Severity::Medium,
                *at,
                format!("{name} takes a price from one source and does not question it"),
                "Bound the price, or compare several sources",
            );
        }
    }
    if !run.age_checked {
        for at in &run.rounds {
            out.add(
                Kind::OracleManipulation,
                Severity::Medium,
                *at,
                format!("{name} does not look at the age of the answer of the price feed"),
                "Require that updatedAt is recent",
            );
        }
    }
    if reads {
        return;
    }
    if let Some((variable, at, called)) = (!run.locked)
        .then(|| {
            run.late
                .iter()
                .max_by_key(|(_, at, c)| (!c.weak, std::cmp::Reverse(*at)))
        })
        .flatten()
    {
        let seen = visible(variable);
        // A contract that its own deployment or administration chose.
        let ours = if called.fixed {
            Severity::Low
        } else {
            Severity::Medium
        };
        let (kind, severity) = match (called.weak, seen, called.foreign) {
            (true, ..) => (Kind::Reentrancy, Severity::Low),
            (_, true, true) => (Kind::CrossContractReentrancy, Severity::Critical),
            (_, true, false) => (Kind::CrossContractReentrancy, ours),
            (_, false, true) => (Kind::Reentrancy, Severity::High),
            (_, false, false) => (Kind::Reentrancy, ours),
        };
        let gas = if called.weak {
            "; only the small amount of gas it forwards stands against that"
        } else {
            ""
        };
        out.add(
            kind,
            severity,
            *at,
            format!(
                "{name} writes {variable} after {} in line {}, which can call back while the old value stands{gas}",
                called.what, called.line
            ),
            "Write the state before the call, or use a reentrancy guard",
        );
    }
    if let Some(at) = run.loan {
        out.add(
            Kind::FlashLoan,
            Severity::High,
            at,
            format!("{name} decides by the tokens that the caller has at this moment, which can be borrowed for one transaction"),
            "Use a balance of an earlier block, or tokens that were deposited before",
        );
    }
    for (at, what) in &run.stuck {
        out.add(
            Kind::DenialOfService,
            Severity::Medium,
            *at,
            format!("One receiver that refuses the {what} stops {name} for everybody in a list that can grow"),
            "Let each receiver fetch its own payment",
        );
    }
    let open: Vec<&Done<'_>> = run
        .acts
        .iter()
        .filter(|d| !d.authority && !run.unknown)
        .collect();
    access(run, name, line, &open, is_role, out);
    for done in &open {
        let Act::Write {
            variable,
            keys,
            value,
        } = &done.act
        else {
            continue;
        };
        let keyed = !keys.is_empty();
        if !is_role(variable, keyed) || keys.iter().any(|k| k.caller) {
            continue;
        }
        // Somebody with the right to it has approved what is written.
        let approved = run
            .approved
            .iter()
            .any(|(by, of)| value.from != 0 && value.from & !of == 0 && guarded(by));
        if approved {
            continue;
        }
        if done.once {
            if value.origin >= Origin::Caller {
                out.add(
                    Kind::FrontRunning,
                    Severity::Low,
                    line,
                    format!("The first caller of {name} decides {variable}"),
                    "Set it in the constructor, or in the transaction that deploys the contract",
                );
            }
        } else {
            out.add(
                Kind::PrivilegeEscalation,
                Severity::Critical,
                line,
                format!("Anyone can change {variable} through {name}, and {variable} decides who may call"),
                "Restrict the function to the present holder of the role",
            );
        }
    }
    if let Some((at, hashed)) = run.secret
        && open.iter().any(|done| match &done.act {
            Act::Send { target, .. } => {
                target.origin >= Origin::Caller && target.from & !hashed == target.from
            }
            Act::Write { value, .. } => value.caller,
            _ => false,
        })
    {
        out.add(
            Kind::FrontRunning,
            Severity::High,
            at,
            format!("Whoever sees the secret in a pending call of {name} can send it first"),
            "Hash the secret together with the caller, or let callers commit first",
        );
    }
    let lower = name.to_ascii_lowercase();
    let trades = (lower.starts_with("swap") || lower.starts_with("exchange"))
        && run
            .of
            .parameters
            .iter()
            .any(|p| is_elementary(Some(&p.kind), "uint"));
    if trades {
        let has = |words: &[&str]| {
            let mut names = run.of.parameters.iter().filter_map(|p| p.name.as_deref());
            names.any(|n| text_has(n, words))
        };
        if !has(&["min", "max", "limit", "slippage", "bound", "expected"]) {
            out.add(
                Kind::Mev,
                Severity::High,
                line,
                format!("{name} gives the caller no way to limit the price, so others can trade around it"),
                "Take the smallest amount that the caller accepts, and a deadline",
            );
        } else if !has(&["deadline", "expir", "until", "validto", "before"]) {
            out.add(
                Kind::Mev,
                Severity::Low,
                line,
                format!(
                    "{name} has no deadline, so it can be held back until the price suits others"
                ),
                "Take a deadline from the caller",
            );
        }
    }
}

fn access(
    run: &Run<'_>,
    name: &str,
    line: usize,
    open: &[&Done<'_>],
    is_role: &dyn Fn(&str, bool) -> bool,
    out: &mut Findings,
) {
    let mut changes = None;
    for done in open {
        let what = match &done.act {
            Act::Send {
                target,
                amount,
                what,
            } => {
                let drains = match target.origin {
                    // Not when the state keeps the amount for that account.
                    Origin::Given => target.from & amount.kept == 0 || target.argument.is_none(),
                    Origin::Caller => {
                        amount.whole || (amount.origin == Origin::Given && !amount.owned)
                    }
                    _ => false,
                };
                if !drains || run.own || amount.paid || amount.owned || done.once {
                    continue;
                }
                format!(
                    "lets the caller choose where the {what} in line {} goes",
                    done.line
                )
            }
            Act::Take => format!(
                "takes tokens in line {} from an account that the caller names",
                done.line
            ),
            // The next number of a register is no amount.
            Act::Mint { amount } if run.own || done.once || amount.origin != Origin::Given => {
                continue;
            }
            Act::Mint { .. } => format!("makes new tokens in line {}", done.line),
            Act::Destroy => format!("destroys the contract in line {}", done.line),
            Act::Delegate => format!(
                "runs code that the caller chooses on its own state in line {}",
                done.line
            ),
            Act::Write {
                variable,
                keys,
                value,
            } => {
                let given = |v: &Value<'_>| v.origin == Origin::Given;
                let chosen = keys.iter().any(given) || (keys.is_empty() && given(value));
                // The state itself may say when anybody can do it.
                let role = is_role(variable, !keys.is_empty());
                // Who pays in may say for whom.
                let gift = value.paid && value.stored;
                if chosen && !role && !gift && !run.own && !run.conditioned && !done.once {
                    changes = changes.or(Some(*variable));
                }
                continue;
            }
        };
        out.add(
            Kind::AccessControl,
            Severity::Critical,
            line,
            format!("Anyone can call {name}, which {what}"),
            "Compare the caller with the account that may do this, or check its signature",
        );
        return;
    }
    if let Some(variable) = changes {
        out.open(
            name,
            line,
            Severity::Medium,
            &format!("changes {variable} as the caller says"),
        );
    }
}
