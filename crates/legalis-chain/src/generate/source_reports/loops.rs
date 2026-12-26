//! Loops with a number of rounds that the source fixes.

use num_bigint::BigInt;

use super::{Edit, Suggestion, heading, listed};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::solidity::ast::*;
use crate::solidity::scope::{Id, Sources, Type, Types, Unknown};
use crate::solidity::usage::expression_writes;
use crate::types_19::GeneratedContract;

/// Most rounds that are written out.
const MAX_ROUNDS: usize = 8;
/// Longest text of the rounds, in bytes.
const MAX_TEXT: usize = 4096;
/// Most rounds that are counted.
const MAX_COUNT: usize = 100_000;

/// A loop over a counter with known values.
struct Rounds {
    counter: String,
    /// The type of the counter as written.
    kind: String,
    values: Vec<BigInt>,
}

/// The value of a bound: a constant, or the length of a fixed array of the
/// contract.
fn bound(types: &mut Types<'_, '_>, lineage: &[&Contract], e: &Expr) -> Result<BigInt, Unknown> {
    if let ExprKind::Member(of, member) = &e.bare().kind
        && member == "length"
        && let Some(name) = of.name()
        && let Some(variable) = lineage
            .iter()
            .flat_map(|c| &c.members.variables)
            .find(|v| v.name == name)
        && let Type::Array(_, length) = types.resolve(&variable.kind)?
    {
        return Ok(length);
    }
    types.constant(e)
}

/// The least and the greatest value of an integer type.
fn range(kind: &str) -> Option<(BigInt, BigInt)> {
    let one = || BigInt::from(1);
    if let Some(bits) = kind.strip_prefix("uint") {
        let bits: u32 = bits.parse().ok()?;
        Some((BigInt::from(0), (one() << bits) - 1))
    } else {
        let bits: u32 = kind.strip_prefix("int")?.parse().ok()?;
        Some((-(one() << (bits - 1)), (one() << (bits - 1)) - 1))
    }
}

/// How the counter changes from round to round.
fn step_of(types: &mut Types<'_, '_>, counter: &str, step: &Expr) -> Result<BigInt, Unknown> {
    let own = |e: &Expr| e.name() == Some(counter);
    let other = || Err("the step is not a constant".to_string());
    match &step.kind {
        ExprKind::Prefix(op, of) | ExprKind::Postfix(op, of) if own(of) => match op.as_str() {
            "++" => Ok(BigInt::from(1)),
            "--" => Ok(BigInt::from(-1)),
            _ => other(),
        },
        ExprKind::Assign(op, left, right) if own(left) => match (op.as_str(), &right.kind) {
            ("+=", _) => types.constant(right),
            ("-=", _) => Ok(-types.constant(right)?),
            ("=", ExprKind::Binary(first, rest)) if own(first) && rest.len() == 1 => {
                let value = types.constant(&rest[0].1)?;
                match rest[0].0.as_str() {
                    "+" => Ok(value),
                    "-" => Ok(-value),
                    _ => other(),
                }
            }
            _ => other(),
        },
        _ => other(),
    }
}

/// Whether the body leaves or skips rounds of this loop itself.
fn jumps(body: &Statement) -> bool {
    match &body.kind {
        StatementKind::Break | StatementKind::Continue => true,
        // Those of an inner loop are its own.
        StatementKind::For { .. } | StatementKind::While(..) => false,
        _ => body.statements().into_iter().any(jumps),
    }
}

fn rounds(
    types: &mut Types<'_, '_>,
    lineage: &[&Contract],
    init: Option<&Statement>,
    condition: Option<&Expr>,
    step: Option<&Expr>,
    body: &Statement,
) -> Result<Rounds, Unknown> {
    let (declared, first) = match init.map(|s| &s.kind) {
        Some(StatementKind::Declare(names, value)) => match (names.as_slice(), value) {
            ([Some(name)], Some(value)) => (name, bound(types, lineage, value)?),
            ([Some(name)], None) => (name, BigInt::from(0)),
            _ => return Err("it declares no single counter".to_string()),
        },
        _ => return Err("its counter is not declared in the loop".to_string()),
    };
    let counter = declared.name.clone().unwrap_or_default();
    let TypeName::Elementary(kind) = &declared.kind else {
        return Err("its counter is no integer".to_string());
    };
    let (least, greatest) = range(kind).ok_or("its counter is no integer")?;
    let Some(ExprKind::Binary(left, rest)) = condition.map(|e| &e.bare().kind) else {
        return Err("its condition is no comparison".to_string());
    };
    let [(op, right)] = rest.as_slice() else {
        return Err("its condition is no single comparison".to_string());
    };
    let (op, limit) = if left.name() == Some(&counter) {
        (op.as_str(), right)
    } else if right.name() == Some(&counter) {
        let turned = match op.as_str() {
            "<" => ">",
            ">" => "<",
            "<=" => ">=",
            ">=" => "<=",
            op => op,
        };
        (turned, &**left)
    } else {
        return Err("its condition does not compare the counter".to_string());
    };
    let limit = bound(types, lineage, limit)
        .map_err(|reason| format!("the number of rounds is not fixed: {reason}"))?;
    let step = step_of(types, &counter, step.ok_or("it has no step")?)?;
    let mut changed = std::collections::BTreeSet::new();
    let mut shadowed = false;
    let mut assembly = false;
    body.walk(&mut |s| {
        for e in s.expressions() {
            expression_writes(e, &mut changed);
        }
        shadowed |= s
            .declared()
            .iter()
            .any(|p| p.name.as_deref() == Some(&counter));
        assembly |= matches!(s.kind, StatementKind::Assembly(_));
    });
    if changed.contains(&counter) || shadowed {
        return Err("its body changes the counter".to_string());
    }
    if assembly {
        return Err("its body contains assembly".to_string());
    }
    let mut values = Vec::new();
    let mut now = first;
    loop {
        if now < least || now > greatest {
            return Err("its counter leaves the range of its type".to_string());
        }
        let goes_on = match op {
            "<" => now < limit,
            "<=" => now <= limit,
            ">" => now > limit,
            ">=" => now >= limit,
            "!=" => now != limit,
            _ => return Err("its condition is no comparison of size".to_string()),
        };
        if !goes_on {
            break;
        }
        if values.len() >= MAX_COUNT {
            return Err(format!("it runs more than {MAX_COUNT} rounds"));
        }
        values.push(now.clone());
        now += &step;
    }
    Ok(Rounds {
        counter,
        kind: kind.clone(),
        values,
    })
}

/// The rounds one after another, with the counter replaced by its value.
fn unrolled(source: &str, found: &Rounds, body: &Statement) -> String {
    let mut places = Vec::new();
    let mut add = |e: &Expr| {
        e.walk(&mut |e| {
            if e.name() == Some(&found.counter) {
                places.push((e.span.start, e.span.end));
            }
        });
    };
    body.walk(&mut |s| s.expressions().into_iter().for_each(&mut add));
    places.sort_unstable();
    places.dedup();
    let braces = !matches!(body.kind, StatementKind::Block(_));
    let rounds: Vec<String> = found
        .values
        .iter()
        .map(|value| {
            // The cast keeps the type: a bare literal divides and encodes
            // differently.
            let value = format!("{}({value})", found.kind);
            let mut out = String::new();
            let mut at = body.span.start;
            for (start, end) in &places {
                out.push_str(&source[at..*start]);
                out.push_str(&value);
                at = *end;
            }
            out.push_str(&source[at..body.span.end]);
            if braces { format!("{{ {out} }}") } else { out }
        })
        .collect();
    // One block, so that the result is one statement as the loop was.
    format!("{{\n{}\n}}", rounds.join("\n"))
}

pub(super) fn suggestions(sources: &Sources<'_>, id: Id) -> ChainResult<Vec<Suggestion>> {
    let source = sources.source(id);
    let lineage: Vec<&Contract> = sources
        .lineage(id)?
        .order
        .into_iter()
        .map(|id| sources.contract(id))
        .collect();
    let mut types = Types::of(sources, id)?;
    let mut out = Vec::new();
    for function in &sources.contract(id).members.functions {
        for statement in function.body.iter().flatten() {
            statement.walk(&mut |statement| {
                let StatementKind::For {
                    init,
                    condition,
                    step,
                    body,
                } = &statement.kind
                else {
                    return;
                };
                let place = format!("a loop in {}", function.name);
                let found = rounds(
                    &mut types,
                    &lineage,
                    init.as_deref(),
                    condition.as_ref(),
                    step.as_ref(),
                    body,
                );
                let note = |what: String| Suggestion::note(statement.span, what);
                out.push(match found {
                    Err(reason) => note(format!("{place}: {reason}")),
                    Ok(found) => {
                        let count = found.values.len();
                        let place = format!("{place} runs {count} rounds");
                        let text = if count <= MAX_ROUNDS {
                            unrolled(source, &found, body)
                        } else {
                            String::new()
                        };
                        if jumps(body) {
                            note(format!(
                                "{place} at most; `break` or `continue` keeps it from being \
                                 written out"
                            ))
                        } else if count > MAX_ROUNDS || text.len() > MAX_TEXT {
                            note(format!("{place}, too many or too long to write out"))
                        } else {
                            Suggestion::change(
                                statement.span,
                                format!("{place} and can be written out"),
                                Edit {
                                    start: statement.span.start,
                                    end: statement.span.end,
                                    text,
                                },
                            )
                        }
                    }
                });
            });
        }
    }
    Ok(out)
}

impl ContractGenerator {
    /// The `for` loops of a source: how many rounds they run where the source
    /// fixes the number, and the rounds written out where there are few.
    ///
    /// A loop is written out only when its counter runs through constant
    /// values, the body does not change it and does not leave the loop.
    ///
    /// # Errors
    ///
    /// An error for sources that are not Solidity or cannot be read.
    pub fn generate_loop_unrolling_suggestions(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        let sources = Sources::read([contract], "loop analysis")?;
        let mut all = Vec::new();
        for id in sources.ids() {
            all.extend(suggestions(&sources, id)?);
        }
        let mut report = heading("Loop Unrolling", contract);
        report.push_str(&format!(
            "## Loops\n\n{}\n",
            listed(all.iter(), "The source has no `for` loop.")
        ));
        for (line, edit) in all
            .iter()
            .filter_map(|s| s.edit.as_ref().map(|edit| (s.line, edit)))
        {
            report.push_str(&format!(
                "## Line {line}\n\nBefore:\n\n```solidity\n{}\n```\n\n\
                 After:\n\n```solidity\n{}\n```\n\n",
                &contract.source[edit.start..edit.end],
                edit.text
            ));
        }
        report.push_str(
            "Written out, a loop saves the counter and the comparison of every round and makes\n\
             the contract larger. Which counts for more depends on the calls: measure it.\n",
        );
        Ok(report)
    }
}
