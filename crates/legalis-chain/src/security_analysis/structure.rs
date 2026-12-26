//! Findings from the structure of a Solidity source: which function writes
//! which state variable, what it calls, and in which order.
//!
//! The source is split into tokens, so comments and strings play no part. A
//! function's effects are taken in the order of the text, with those of the
//! functions of the same source that it calls put in their place. Branches
//! are not told apart, types are not resolved, and inherited code of other
//! files is not seen. An external call is one of the names in `EXTERNAL`;
//! calls of other functions of other contracts are not recognised. What is
//! reported needs a look, and what is not reported is not shown to be safe.

use std::collections::{BTreeMap, BTreeSet};

use super::{FindingCategory, SecurityFinding};
use crate::solidity::lexer::{self, Kind};
use crate::tokenization::is_evm_target;
use crate::types::Severity;
use crate::types_19::GeneratedContract;

/// Members whose call hands control to another contract. `transfer` and
/// `send` of an address forward too little gas for a re-entry today, but a
/// token's `transfer` does not, and the source does not tell them apart.
const EXTERNAL: [&str; 9] = [
    "call",
    "delegatecall",
    "send",
    "transfer",
    "transferFrom",
    "safeTransfer",
    "safeTransferFrom",
    "sendValue",
    "functionCall",
];
/// Most effects followed for one function.
const MAX_EFFECTS: usize = 20_000;

#[derive(Debug, Clone, Copy)]
struct Token<'a> {
    text: &'a str,
    line: usize,
}

#[derive(Debug, Clone)]
enum Effect<'a> {
    External(&'a str, usize),
    Write(&'a str, usize),
    Internal(&'a str),
}

#[derive(Debug)]
struct Function<'a> {
    name: &'a str,
    line: usize,
    /// Everything between the parameter list and the body.
    header: Vec<&'a str>,
    body: Vec<Token<'a>>,
}

impl Function<'_> {
    fn is_entry(&self) -> bool {
        self.header
            .iter()
            .any(|w| matches!(*w, "external" | "public"))
    }

    fn is_read_only(&self) -> bool {
        self.header.iter().any(|w| matches!(*w, "view" | "pure"))
    }

    /// Whether the header names something besides the words of the language:
    /// a modifier.
    fn has_modifier(&self) -> bool {
        let mut depth = 0_usize;
        let mut returns = false;
        self.header.iter().any(|word| {
            match *word {
                "(" => depth += 1,
                ")" => {
                    depth = depth.saturating_sub(1);
                    returns &= depth > 0;
                }
                "returns" | "override" => returns = true,
                "external" | "public" | "payable" | "virtual" | "view" | "pure" => {}
                word => return depth == 0 && !returns && is_identifier(word),
            }
            false
        })
    }

    fn is_locked(&self) -> bool {
        self.header.iter().any(|word| {
            let word = word.to_ascii_lowercase();
            word.contains("nonreentrant") || word == "lock" || word == "locked"
        })
    }
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$'
}

fn is_identifier(text: &str) -> bool {
    text.starts_with(|c: char| is_word(c) && !c.is_ascii_digit())
}

/// Words and symbols of a source without comments; a string literal is one
/// token `"`. `None` when the source is not Solidity.
fn tokens(source: &str) -> Option<Vec<Token<'_>>> {
    let all = lexer::tokens(source).ok()?;
    Some(
        all.into_iter()
            .map(|t| Token {
                text: if t.kind == Kind::Text { "\"" } else { t.text },
                line: t.line,
            })
            .collect(),
    )
}

/// Index after the bracket that closes the one at `open`.
fn after_group(tokens: &[Token<'_>], open: usize) -> usize {
    let mut depth = 0_usize;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        match token.text {
            "(" | "{" | "[" => depth += 1,
            ")" | "}" | "]" => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return index + 1;
                }
            }
            _ => {}
        }
    }
    tokens.len()
}

/// The state variables and functions of one contract.
#[derive(Debug, Default)]
struct Contract<'a> {
    variables: BTreeSet<&'a str>,
    functions: Vec<Function<'a>>,
}

fn contracts<'a>(tokens: &[Token<'a>]) -> Vec<Contract<'a>> {
    let mut out = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        if tokens[index].text == "contract"
            && let Some(open) = tokens[index..].iter().position(|t| t.text == "{")
        {
            let open = index + open;
            let end = after_group(tokens, open);
            out.push(members(
                &tokens[open + 1..end.saturating_sub(1).max(open + 1)],
            ));
            index = end;
        } else {
            index += 1;
        }
    }
    out
}

fn members<'a>(tokens: &[Token<'a>]) -> Contract<'a> {
    let mut out = Contract::default();
    let mut start = 0;
    while start < tokens.len() {
        let mut end = start;
        // A member ends with `;` or with its body.
        while end < tokens.len() {
            match tokens[end].text {
                ";" => {
                    end += 1;
                    break;
                }
                "{" => {
                    end = after_group(tokens, end);
                    // `x = f{value: 1}();` goes on after the braces.
                    if tokens.get(end).is_none_or(|t| t.text != "(") {
                        break;
                    }
                }
                "(" | "[" => end = after_group(tokens, end),
                _ => end += 1,
            }
        }
        let member = &tokens[start..end];
        start = end;
        match member.first().map(|t| t.text) {
            Some("function" | "receive" | "fallback") => out.functions.extend(function(member)),
            Some(
                "constructor" | "modifier" | "event" | "error" | "struct" | "enum" | "using"
                | "type",
            )
            | None => {}
            Some(_) => {
                let declared = member
                    .iter()
                    .position(|t| matches!(t.text, "=" | ";"))
                    .and_then(|end| end.checked_sub(1))
                    .map(|last| member[last].text);
                let fixed = member
                    .iter()
                    .any(|t| matches!(t.text, "constant" | "immutable"));
                if let Some(name) = declared.filter(|name| is_identifier(name) && !fixed) {
                    out.variables.insert(name);
                }
            }
        }
    }
    out
}

fn function<'a>(member: &[Token<'a>]) -> Option<Function<'a>> {
    let first = member.first()?;
    let open = member.iter().position(|t| t.text == "(")?;
    let name = if first.text == "function" {
        member.get(1).filter(|t| is_identifier(t.text))?.text
    } else {
        first.text
    };
    let header = after_group(member, open);
    let body = header + member[header..].iter().position(|t| t.text == "{")?;
    Some(Function {
        name,
        line: first.line,
        header: member[header..body].iter().map(|t| t.text).collect(),
        body: member[body..].to_vec(),
    })
}

/// What a body does, in the order of its text.
fn effects<'a>(body: &[Token<'a>], variables: &BTreeSet<&'a str>) -> Vec<Effect<'a>> {
    let mut out = Vec::new();
    for (index, token) in body.iter().enumerate() {
        let previous = index.checked_sub(1).map_or("", |i| body[i].text);
        let next = body.get(index + 1).map_or("", |t| t.text);
        if previous == "." {
            if EXTERNAL.contains(&token.text) && matches!(next, "(" | "{") {
                out.push(Effect::External(token.text, token.line));
            }
            continue;
        }
        if !is_identifier(token.text) {
            continue;
        }
        if next == "(" {
            out.push(Effect::Internal(token.text));
            continue;
        }
        if !variables.contains(token.text) {
            continue;
        }
        // Skip `[key]` and `.member` to the operator.
        let mut end = index + 1;
        let mut last_member = "";
        while let Some(token) = body.get(end) {
            match token.text {
                "[" => end = after_group(body, end),
                "." => {
                    last_member = body.get(end + 1).map_or("", |t| t.text);
                    end += 2;
                }
                _ => break,
            }
        }
        let operator = body.get(end).map_or("", |t| t.text);
        let assigned = operator == "="
            || matches!(operator, "++" | "--")
            || (operator.ends_with('=') && !matches!(operator, "==" | "!=" | "<=" | ">="));
        if assigned
            || matches!(previous, "delete" | "++" | "--")
            || (operator == "(" && matches!(last_member, "push" | "pop"))
        {
            out.push(Effect::Write(token.text, token.line));
        }
    }
    out
}

/// The effects of a function with those of the functions it calls.
fn expand<'a>(
    name: &'a str,
    own: &BTreeMap<&'a str, Vec<Effect<'a>>>,
    active: &mut Vec<&'a str>,
    out: &mut Vec<Effect<'a>>,
) {
    let Some(effects) = own.get(name) else { return };
    if active.contains(&name) || active.len() > 32 {
        return;
    }
    active.push(name);
    for effect in effects {
        if out.len() >= MAX_EFFECTS {
            break;
        }
        match effect {
            Effect::Internal(called) => expand(called, own, active, out),
            effect => out.push(effect.clone()),
        }
    }
    active.pop();
}

/// State variables that are compared with the caller anywhere in the source.
fn roles<'a>(tokens: &[Token<'a>], variables: &BTreeSet<&'a str>) -> BTreeSet<&'a str> {
    let text = |index: usize| tokens.get(index).map_or("", |t| t.text);
    let is_sender = |index: usize| {
        text(index) == "msg" && text(index + 1) == "." && text(index + 2) == "sender"
    };
    let mut out = BTreeSet::new();
    for index in 0..tokens.len() {
        if !matches!(text(index), "==" | "!=") {
            continue;
        }
        if index >= 3 && is_sender(index - 3) {
            out.extend(variables.get(text(index + 1)));
        }
        if index >= 1 && is_sender(index + 1) {
            out.extend(variables.get(text(index - 1)));
        }
    }
    out
}

fn finding(
    rule: &str,
    severity: Severity,
    title: &str,
    why: &str,
    fix: &str,
    line: usize,
) -> SecurityFinding {
    SecurityFinding::new(
        FindingCategory::RuntimeExploit,
        rule,
        severity,
        title,
        why,
        fix,
        Some(line),
    )
}

/// Whether a body compares the caller with something or looks the caller up
/// in a mapping. Passing the caller on, for instance to an event, is no check.
fn asks_caller(body: &[Token<'_>]) -> bool {
    let text = |index: usize| body.get(index).map_or("", |t| t.text);
    (0..body.len()).any(|start| {
        let caller = (text(start) == "msg" && text(start + 2) == "sender")
            || (text(start) == "_msgSender" && text(start + 2) == ")");
        let before = start.checked_sub(1).map_or("", text);
        caller
            && (matches!(before, "==" | "!=" | "[") || matches!(text(start + 3), "==" | "!=" | "]"))
    })
}

/// Low-level calls whose result nobody looks at: statements that begin with
/// the address.
fn unchecked_calls(function: &Function<'_>, out: &mut Vec<SecurityFinding>) {
    let mut start = 0;
    for index in 0..function.body.len() {
        let text = function.body[index].text;
        if matches!(text, ";" | "{" | "}") {
            // Braces of `call{value: x}` do not begin a statement.
            let option =
                text == "{" && index > 0 && EXTERNAL.contains(&function.body[index - 1].text);
            if !option {
                start = index + 1;
            }
            continue;
        }
        let member = index > start && function.body[index - 1].text == ".";
        if !member || !matches!(text, "call" | "delegatecall" | "send") {
            continue;
        }
        let before = &function.body[start..index];
        let used = before.iter().any(|t| {
            matches!(
                t.text,
                "=" | "require" | "assert" | "if" | "return" | "while"
            )
        });
        if !used {
            out.push(finding(
                "IGNORED_CALL_RESULT",
                Severity::Medium,
                &format!("{} ignores the result of {text}", function.name),
                "a low-level call reports a failure by its result only",
                "require the success value of the call",
                function.body[index].line,
            ));
        }
    }
}

/// The findings, or `None` when the source is not Solidity with a contract.
pub(crate) fn analyze_structure(contract: &GeneratedContract) -> Option<Vec<SecurityFinding>> {
    if !is_evm_target(contract.platform) {
        return None;
    }
    let tokens = tokens(&contract.source)?;
    let contracts = contracts(&tokens);
    if contracts.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for contract in &contracts {
        analyze_contract(contract, &tokens, &mut out);
    }
    Some(out)
}

fn analyze_contract(contract: &Contract<'_>, tokens: &[Token<'_>], out: &mut Vec<SecurityFinding>) {
    let mut own: BTreeMap<&str, Vec<Effect<'_>>> = BTreeMap::new();
    for function in &contract.functions {
        // Overloads share a name and, here, their effects.
        own.entry(function.name)
            .or_default()
            .extend(effects(&function.body, &contract.variables));
    }
    let roles = roles(tokens, &contract.variables);
    for function in &contract.functions {
        unchecked_calls(function, out);
        if !function.is_entry() && !matches!(function.name, "receive" | "fallback") {
            continue;
        }
        if function.is_read_only() {
            continue;
        }
        let mut all = Vec::new();
        expand(function.name, &own, &mut Vec::new(), &mut all);
        if !function.is_locked() {
            let call = all.iter().position(|e| matches!(e, Effect::External(..)));
            if let Some(call) = call
                && let Effect::External(member, call_line) = all[call]
                && let Some((variable, line)) = all[call..].iter().find_map(|e| match e {
                    Effect::Write(variable, line) => Some((*variable, *line)),
                    _ => None,
                })
            {
                out.push(finding(
                    "WRITE_AFTER_CALL",
                    Severity::High,
                    &format!("{} writes {variable} after an external call", function.name),
                    &format!(
                        "the {member} in line {call_line} can call back while {variable} still \
                         has its old value"
                    ),
                    "write the state before the call, or use a reentrancy guard",
                    line,
                ));
            }
        }
        if !asks_caller(&function.body) && !function.has_modifier() {
            let changed: BTreeSet<&str> = all
                .iter()
                .filter_map(|e| match e {
                    Effect::Write(variable, _) if roles.contains(variable) => Some(*variable),
                    _ => None,
                })
                .collect();
            for variable in changed {
                out.push(finding(
                    "UNPROTECTED_ROLE",
                    Severity::Critical,
                    &format!("anyone can change {variable} through {}", function.name),
                    &format!("{variable} decides elsewhere who may call, and nothing checks the caller here"),
                    "restrict the function to the present holder of the role",
                    function.line,
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests;
