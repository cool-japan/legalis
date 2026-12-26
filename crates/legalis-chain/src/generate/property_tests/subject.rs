//! What the source of a contract says that a test can check.

use std::collections::{BTreeMap, BTreeSet};

use num_bigint::BigInt;

use super::PropertyTestOptions;
use crate::functions::ChainResult;
use crate::ident::{checked_name, comment};
use crate::lowering::{Expr as Test, Input};
use crate::solidity::ast::*;
use crate::solidity::interface::{Entry, interface};
use crate::solidity::parser::parse_expression;
use crate::solidity::scope::{Lineage, Sources, Type, number};
use crate::solidity::usage::{function_names, function_writes, writes_any_slot};
use crate::types_19::{ChainError, GeneratedContract};

/// A function that a test calls.
#[derive(Debug, Clone)]
pub(super) struct Call {
    /// Its name, with a number when it is overloaded.
    pub(super) label: String,
    pub(super) signature: String,
    /// The types of the parameters in the ABI.
    pub(super) types: Vec<String>,
    pub(super) payable: bool,
    /// Only the owner may call it.
    pub(super) guarded: bool,
    /// The text, as a literal, that everybody else is refused with. `None`
    /// when something else may fail first.
    pub(super) refusal: Option<String>,
    /// It can be called as a function of a derived contract.
    pub(super) from_inside: bool,
    pub(super) changes_owner: bool,
}

impl Call {
    /// `uint256 a0, string memory a1`
    pub(super) fn parameters(&self) -> String {
        self.types
            .iter()
            .enumerate()
            .map(|(i, kind)| format!("{} a{i}", in_memory(kind)))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The call data for the parameters of [`Self::parameters`].
    pub(super) fn data(&self) -> String {
        let names: Vec<String> = (0..self.types.len()).map(|i| format!("a{i}")).collect();
        encoded(&self.signature, &names)
    }

    /// The call data for fixed values, other ones for another `number`.
    pub(super) fn sample(&self, number: u8) -> Option<String> {
        let values: Option<Vec<String>> = self.types.iter().map(|t| sample(t, number)).collect();
        Some(encoded(&self.signature, &values?))
    }
}

/// `abi.encodeWithSignature("f(uint256)", a)`
pub(super) fn encoded(signature: &str, arguments: &[String]) -> String {
    let arguments: String = arguments.iter().map(|a| format!(", {a}")).collect();
    format!("abi.encodeWithSignature(\"{signature}\"{arguments})")
}

/// The type of a parameter in memory.
pub(super) fn in_memory(kind: &str) -> String {
    if kind.ends_with(']') || matches!(kind, "string" | "bytes") {
        format!("{kind} memory")
    } else {
        kind.to_string()
    }
}

/// A value other than zero of a type of the ABI.
fn sample(kind: &str, number: u8) -> Option<String> {
    Some(match kind {
        "address" => format!("address(uint160(0xB0B00 + {number}))"),
        "bool" => number.is_multiple_of(2).to_string(),
        "string" => format!("string(\"sample {number}\")"),
        "bytes" => format!("bytes(hex\"{number:02x}\")"),
        kind if kind.ends_with("[]") && !kind[..kind.len() - 2].ends_with(']') => {
            format!("new {kind}(1)")
        }
        kind if kind.ends_with(']') => return None,
        kind if kind.starts_with("uint") || kind.starts_with("int") => format!("{kind}({number})"),
        kind if kind.starts_with("bytes") => {
            let bits = kind[5..].parse::<u32>().ok()? * 8;
            format!("{kind}(uint{bits}({number}))")
        }
        _ => return None,
    })
}

/// The rule of `checkEligibility`.
#[derive(Debug, Clone)]
pub(super) struct Rule {
    pub(super) call: Call,
    /// `(name, ABI type)` of every fact.
    pub(super) facts: Vec<(String, String)>,
    /// The expected rule over the names of the facts.
    text: String,
    condition: Expr,
    /// The texts that a fact is compared with, where the statute names them.
    texts: BTreeMap<String, BTreeSet<String>>,
    /// The function writes to no variable.
    pub(super) only_reads: bool,
    /// Where the rule was taken from.
    pub(super) origin: &'static str,
}

impl Rule {
    /// The rule with each fact, and the `block`, in the words that `write`
    /// gives.
    pub(super) fn condition(&self, write: impl Fn(&str) -> String) -> String {
        self.rewritten(&self.condition, &write)
    }

    /// The parts of the rule that all have to hold.
    pub(super) fn conditions(&self, write: impl Fn(&str) -> String) -> Vec<String> {
        self.parts()
            .into_iter()
            .map(|e| self.rewritten(e, &write))
            .collect()
    }

    /// The trees of [`Self::conditions`].
    pub(super) fn parts(&self) -> Vec<&Expr> {
        let mut open = vec![&self.condition];
        let mut out = Vec::new();
        while let Some(e) = open.pop() {
            match &e.bare().kind {
                ExprKind::Binary(first, rest) if rest.iter().all(|(o, _)| o == "&&") => {
                    open.extend(rest.iter().rev().map(|(_, e)| e));
                    open.push(first);
                }
                _ => out.push(e.bare()),
            }
        }
        out
    }

    fn rewritten(&self, of: &Expr, write: &impl Fn(&str) -> String) -> String {
        let mut places = Vec::new();
        of.walk(&mut |e| {
            if let Some(name) = e.name()
                && (name == "block" || self.facts.iter().any(|(fact, _)| fact == name))
            {
                places.push((e.span, name.to_string()));
            }
        });
        places.sort_by_key(|(span, _)| span.start);
        let mut out = String::new();
        let mut at = of.span.start;
        for (span, name) in places {
            out.push_str(&self.text[at..span.start]);
            out.push_str(&write(&name));
            at = span.end;
        }
        out.push_str(&self.text[at..of.span.end]);
        out
    }

    pub(super) fn uses_block(&self) -> bool {
        let mut found = false;
        self.condition
            .walk(&mut |e| found |= e.name() == Some("block"));
        found
    }

    /// Zero and the numbers that a fact, or the `block`, is compared with.
    /// Where a comparison has several numbers, their quotients count too:
    /// `2 * a < 3000` turns at 1500.
    pub(super) fn numbers_of(&self, fact: &str) -> BTreeSet<BigInt> {
        let mut out = BTreeSet::from([BigInt::from(0)]);
        self.condition.walk(&mut |e| {
            let ExprKind::Binary(_, rest) = &e.kind else {
                return;
            };
            if !matches!(rest[0].0.as_str(), "<" | "<=" | ">" | ">=" | "==" | "!=") {
                return;
            }
            let mut here = false;
            let mut numbers = BTreeSet::new();
            e.walk(&mut |e| match &e.kind {
                ExprKind::Name(name) => here |= name == fact,
                ExprKind::Number(digits, unit) => {
                    numbers.extend(number(digits, unit.as_deref()));
                }
                _ => {}
            });
            if here {
                for divisor in numbers.iter().filter(|n| **n > BigInt::from(1)) {
                    let greater = numbers.iter().filter(|n| *n > divisor);
                    out.extend(greater.map(|n| n / divisor));
                }
                out.append(&mut numbers);
            }
        });
        out
    }

    pub(super) fn texts_of(&self, fact: &str) -> Option<&BTreeSet<String>> {
        self.texts.get(fact)
    }

    /// Whether random facts can ever meet the rule. They do not meet the hash
    /// of a text that nobody has named, and a test that only ever sees
    /// refusals would pass for a rule that is wrong.
    pub(super) fn can_be_met_by_chance(&self) -> bool {
        self.by_chance(&self.condition) != Some(false)
    }

    /// The value of a condition when no text has a hash that is asked for,
    /// `None` when it depends on the other facts.
    fn by_chance(&self, e: &Expr) -> Option<bool> {
        match &e.bare().kind {
            ExprKind::Name(name) if name == "true" => Some(true),
            ExprKind::Name(name) if name == "false" => Some(false),
            ExprKind::Prefix(operator, of) if operator == "!" => self.by_chance(of).map(|v| !v),
            ExprKind::Binary(first, rest) => match rest[0].0.as_str() {
                // One `false` settles `&&`, and one `true` settles `||`.
                operator @ ("&&" | "||") => {
                    let settles = operator == "||";
                    let all: Vec<Option<bool>> = std::iter::once(&**first)
                        .chain(rest.iter().map(|(_, e)| e))
                        .map(|e| self.by_chance(e))
                        .collect();
                    if all.contains(&Some(settles)) {
                        Some(settles)
                    } else if all.contains(&None) {
                        None
                    } else {
                        Some(!settles)
                    }
                }
                operator @ ("==" | "!=") if self.hashes_unknown_text(e) => Some(operator == "!="),
                _ => None,
            },
            _ => None,
        }
    }

    fn hashes_unknown_text(&self, e: &Expr) -> bool {
        let unknown = self.unknown_texts();
        let (mut hash, mut text) = (false, false);
        e.walk(&mut |e| {
            hash |= e.name() == Some("keccak256");
            text |= e.name().is_some_and(|name| unknown.contains(&name));
        });
        hash && text
    }

    /// Facts that are compared with the hash of a text nobody has named.
    pub(super) fn unknown_texts(&self) -> Vec<&str> {
        self.facts
            .iter()
            .filter(|(name, kind)| {
                matches!(kind.as_str(), "string" | "bytes") && !self.texts.contains_key(name)
            })
            .map(|(name, _)| name.as_str())
            .collect()
    }
}

/// The texts in a lowered test.
fn texts(of: &Test, inputs: &[Input], out: &mut BTreeMap<String, BTreeSet<String>>) {
    match of {
        Test::Text { input, values, .. } => {
            if let Some(input) = inputs.get(*input) {
                let known = out.entry(input.name.clone()).or_default();
                known.extend(values.iter().cloned());
            }
        }
        Test::Score { terms, .. } => terms.iter().for_each(|(_, t)| texts(t, inputs, out)),
        Test::All(parts) | Test::Any(parts) => parts.iter().for_each(|t| texts(t, inputs, out)),
        Test::Const(_) | Test::Fact { .. } | Test::Contains { .. } | Test::Compare { .. } => {}
    }
}

/// What `applyEffect` leaves behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Record {
    /// `eligible(beneficiary)` or `effectApplied(beneficiary)`.
    Flag(&'static str),
    /// `paid(beneficiary)`, in ether that the call carries.
    PaidCoin,
    /// `paid(beneficiary)`, in a token of the owner.
    PaidToken,
}

/// The function that applies the effect of a statute.
#[derive(Debug, Clone)]
pub(super) struct Effect {
    pub(super) record: Record,
    /// Functions for everybody that may write to the record as well.
    pub(super) other_writers: Vec<String>,
    /// `applyEffect` itself asks `checkEligibility`.
    pub(super) asks_for_eligibility: bool,
}

/// How a contract is upgraded.
#[derive(Debug, Clone)]
pub(super) struct Upgradeable {
    pub(super) initializer: Call,
    /// The arguments, or why they are not known.
    initializer_arguments: Result<Vec<String>, String>,
    /// The contract has `upgradeToAndCall` itself (UUPS); otherwise a
    /// transparent proxy upgrades it.
    pub(super) by_itself: bool,
    /// Functions that run once per version.
    pub(super) reinitializers: Vec<Call>,
    /// The constructor closes the initializer of the implementation.
    pub(super) disabled: bool,
}

impl Upgradeable {
    /// The arguments of the initializer.
    pub(super) fn arguments(&self) -> ChainResult<&[String]> {
        self.initializer_arguments
            .as_deref()
            .map_err(ChainError::not_configured)
    }
}

/// A contract under test.
#[derive(Debug)]
pub(super) struct Subject {
    pub(super) name: String,
    /// The file below `src` without its extension.
    pub(super) file: String,
    /// The arguments, or why they are not known.
    constructor_arguments: Result<String, String>,
    /// `owner` or `owner()`, for a derived contract; `None` when it comes from
    /// a base that is not here.
    pub(super) owner_from_inside: Option<&'static str>,
    /// The contract has `owner()`.
    pub(super) has_owner: bool,
    /// No function can change the owner.
    pub(super) owner_is_fixed: bool,
    /// The functions that can change something, but for `checkEligibility`
    /// and initializers.
    pub(super) actions: Vec<Call>,
    /// Functions without parameters that only read, and getters.
    pub(super) views: Vec<Call>,
    /// Functions and getters with parameters that only read.
    pub(super) lookups: Vec<Call>,
    /// `checkEligibility`, whether its rule is known or not.
    pub(super) check: Option<Call>,
    pub(super) rule: Option<Rule>,
    /// There is a `checkEligibility`, but its rule is not in the source.
    pub(super) rule_is_unknown: bool,
    pub(super) effect: Option<Effect>,
    pub(super) upgradeable: Option<Upgradeable>,
    /// Functions whose parameters a test cannot make up.
    pub(super) skipped: Vec<String>,
    /// The source of every base was supplied.
    pub(super) bases_are_known: bool,
    /// Some code of the contract can send ether away.
    pub(super) sends_ether: bool,
    /// Entries for the specification of a prover.
    pub(super) entries: Vec<Entry>,
}

/// Whether the text of a function has a way to send ether: the option
/// `value`, `transfer` or `send`, `selfdestruct`, or assembly.
fn sends_ether(function: &Function) -> bool {
    let body = function.body.as_deref().unwrap_or_default();
    let mut found = false;
    walk_expressions(body, &mut |e| {
        found |= match &e.kind {
            ExprKind::Options(_, options) => options.iter().any(|(name, _)| name == "value"),
            ExprKind::Call(of, arguments, _) => match &of.kind {
                ExprKind::Member(_, name) => {
                    matches!(name.as_str(), "transfer" | "send" | "sendValue")
                        && arguments.len() < 3
                }
                ExprKind::Name(name) => name == "selfdestruct",
                _ => false,
            },
            _ => false,
        };
    });
    for statement in body {
        statement.walk(&mut |s| found |= matches!(s.kind, StatementKind::Assembly(_)));
    }
    found
}

fn is_sender(e: &Expr) -> bool {
    match &e.bare().kind {
        ExprKind::Member(of, member) => member == "sender" && of.name() == Some("msg"),
        ExprKind::Call(of, arguments, _) => of.name() == Some("_msgSender") && arguments.is_empty(),
        _ => false,
    }
}

/// The text of `require(msg.sender == owner, "text")`: `None` for another
/// statement, `Some(None)` without a text.
fn requires_owner(statement: &Statement) -> Option<Option<String>> {
    let StatementKind::Expression(e) = &statement.kind else {
        return None;
    };
    let ExprKind::Call(of, arguments, _) = &e.kind else {
        return None;
    };
    let is_owner = |e: &Expr| match &e.bare().kind {
        ExprKind::Name(name) => name == "owner",
        ExprKind::Call(of, arguments, _) => of.name() == Some("owner") && arguments.is_empty(),
        _ => false,
    };
    let holds = of.name() == Some("require")
        && arguments.first().is_some_and(|condition| {
            matches!(
                &condition.bare().kind,
                ExprKind::Binary(left, rest)
                    if rest.len() == 1
                        && rest[0].0 == "=="
                        && ((is_sender(left) && is_owner(&rest[0].1))
                            || (is_owner(left) && is_sender(&rest[0].1)))
            )
        });
    holds.then(|| match arguments.get(1).map(|e| &e.kind) {
        Some(ExprKind::Text(parts)) => Some(parts.join(" ")),
        _ => None,
    })
}

/// The check for the owner among the first statements of a body, and whether
/// it is the very first.
fn owner_check(body: Option<&[Statement]>) -> Option<(bool, Option<String>)> {
    // Checks before the one for the owner do not weaken it, and writes would
    // be undone.
    body?
        .iter()
        .take_while(|s| matches!(s.kind, StatementKind::Expression(_)))
        .enumerate()
        .find_map(|(at, s)| requires_owner(s).map(|text| (at == 0, text)))
}

struct Reader<'a, 's> {
    sources: &'a Sources<'s>,
    lineage: Lineage,
}

impl Reader<'_, '_> {
    fn functions(&self) -> impl Iterator<Item = &Function> {
        self.lineage
            .order
            .iter()
            .flat_map(|id| &self.sources.contract(*id).members.functions)
    }

    /// `OwnableUpgradeable` and the like of OpenZeppelin, when their source
    /// was not supplied.
    fn inherits_missing(&self, prefix: &str) -> bool {
        self.lineage.missing.iter().any(|m| m.starts_with(prefix))
    }

    /// `Some` when a function fails for everybody but the owner, with the
    /// text of the refusal when it is certain.
    fn guard(&self, function: &Function) -> Option<Option<String>> {
        for (at, modifier) in function.modifiers.iter().enumerate() {
            let declared = self
                .functions()
                .find(|f| f.kind == FunctionKind::Modifier && f.name == modifier.name);
            match declared {
                Some(declared) => {
                    if let Some((first, text)) = owner_check(declared.body.as_deref()) {
                        return Some(text.filter(|_| first && at == 0));
                    }
                }
                None if modifier.name == "onlyOwner" && self.inherits_missing("Ownable") => {
                    return Some(None);
                }
                None => {}
            }
        }
        let (first, text) = owner_check(function.body.as_deref())?;
        Some(text.filter(|_| first && function.modifiers.is_empty()))
    }

    /// Whether a function may write to `variable`, itself or through others.
    /// `through` is what [`Self::writers`] has for the variable.
    fn may_write(&self, function: &Function, variable: &str, through: &BTreeSet<&str>) -> bool {
        function_writes(function).contains(variable)
            || function_names(function)
                .iter()
                .any(|name| through.contains(name.as_str()))
    }

    /// The names of the functions that may write to `variable`, themselves or
    /// through others.
    fn writers(&self, variable: &str) -> BTreeSet<&str> {
        let mut mentioned_by: BTreeMap<String, Vec<&str>> = BTreeMap::new();
        let mut out = BTreeSet::new();
        let mut open = Vec::new();
        for function in self.functions() {
            let name = function.name.as_str();
            for mentioned in function_names(function) {
                mentioned_by.entry(mentioned).or_default().push(name);
            }
            if function_writes(function).contains(variable) && out.insert(name) {
                open.push(name);
            }
        }
        while let Some(name) = open.pop() {
            for caller in mentioned_by.get(name).into_iter().flatten() {
                if out.insert(caller) {
                    open.push(caller);
                }
            }
        }
        out
    }

    /// Whether a function writes to nothing, itself or through others.
    fn writes_nothing(&self, function: &Function) -> bool {
        let mut by_name: BTreeMap<&str, Vec<&Function>> = BTreeMap::new();
        for called in self.functions() {
            by_name.entry(&called.name).or_default().push(called);
        }
        let mut names = function_names(function);
        let mut open: Vec<String> = names.iter().cloned().collect();
        if !function_writes(function).is_empty() {
            return false;
        }
        while let Some(name) = open.pop() {
            for called in by_name.get(name.as_str()).into_iter().flatten() {
                if !function_writes(called).is_empty() {
                    return false;
                }
                for next in function_names(called) {
                    if names.insert(next.clone()) {
                        open.push(next);
                    }
                }
            }
        }
        true
    }

    /// Whether nothing but the constructor writes to the owner.
    fn owner_is_fixed(&self) -> bool {
        // A base that is not here may hand the contract over.
        self.lineage.missing.is_empty()
            && self
                .functions()
                .filter(|f| f.kind != FunctionKind::Constructor)
                .all(|f| !function_writes(f).contains("owner") && !writes_any_slot(f))
    }

    /// The conditions under which a function returns `true`, when it only
    /// checks them.
    fn rule_in_source(&self, function: &Function) -> Option<String> {
        if !function.modifiers.is_empty() {
            return None;
        }
        let mut conditions = Vec::new();
        let source = self.sources.source(*self.lineage.order.first()?);
        let (last, before) = function.body.as_deref()?.split_last()?;
        for statement in before {
            match &statement.kind {
                StatementKind::Expression(e) => {
                    let ExprKind::Call(of, arguments, _) = &e.kind else {
                        return None;
                    };
                    if of.name() != Some("require") {
                        return None;
                    }
                    conditions.push(format!("({})", arguments.first()?.span.text(source)));
                }
                StatementKind::Emit(_) => {}
                _ => return None,
            }
        }
        match &last.kind {
            StatementKind::Return(Some(e)) if e.name() == Some("true") => {}
            StatementKind::Return(Some(e)) => {
                conditions.push(format!("({})", e.span.text(source)));
            }
            _ => return None,
        }
        Some(if conditions.is_empty() {
            "true".to_string()
        } else {
            conditions.join(" && ")
        })
    }
}

/// The types of an entry in the ABI, `None` when one is a struct.
fn call_of(entry: &Entry, label: String) -> Option<Call> {
    let types: Option<Vec<String>> = entry.parameters.iter().map(Type::abi).collect();
    let types = types?;
    // A struct has no type outside of the contract, and a function type no
    // value.
    if types
        .iter()
        .any(|t| t.contains('(') || t.starts_with("function"))
    {
        return None;
    }
    Some(Call {
        label,
        signature: entry.signature.clone(),
        types,
        payable: entry.mutability == Mutability::Payable,
        guarded: false,
        refusal: None,
        from_inside: false,
        changes_owner: false,
    })
}

fn checked_arguments(what: &str, arguments: &[String]) -> ChainResult<String> {
    for argument in arguments {
        parse_expression(argument).map_err(|e| {
            ChainError::GenerationError(format!("{what} '{}': {e}", comment(argument)))
        })?;
    }
    Ok(arguments.join(", "))
}

impl Subject {
    pub(super) fn read(
        contract: &GeneratedContract,
        options: &PropertyTestOptions<'_>,
    ) -> ChainResult<Self> {
        let sources = Sources::read([contract], "property tests")?;
        let id = sources.main(0)?;
        let target = sources.contract(id);
        if target.kind != ContractKind::Contract {
            return Err(ChainError::unsupported(format!(
                "property tests of {}, which cannot be deployed",
                target.name
            )));
        }
        checked_name("file name", &contract.name)?;
        let reader = Reader {
            sources: &sources,
            lineage: sources.lineage(id)?,
        };
        let found = interface(&sources, id)?;
        let mut out = Self {
            name: target.name.clone(),
            file: contract.name.clone(),
            constructor_arguments: constructor(target, options)?,
            owner_from_inside: if reader
                .lineage
                .order
                .iter()
                .flat_map(|id| &sources.contract(*id).members.variables)
                .any(|v| v.name == "owner")
            {
                Some("owner")
            } else if reader.functions().any(|f| f.name == "owner") {
                Some("owner()")
            } else {
                None
            },
            has_owner: found
                .entries
                .iter()
                .any(|e| e.signature == "owner()" && abi(&e.returns) == ["address"])
                || reader.inherits_missing("Ownable"),
            owner_is_fixed: false,
            actions: Vec::new(),
            views: Vec::new(),
            lookups: Vec::new(),
            check: None,
            rule: None,
            rule_is_unknown: false,
            effect: None,
            upgradeable: None,
            skipped: Vec::new(),
            bases_are_known: found.unknown.is_empty(),
            sends_ether: reader.functions().any(sends_ether),
            entries: found.entries.clone(),
        };
        out.owner_is_fixed = out.has_owner && reader.owner_is_fixed();
        let owner_writers = reader.writers("owner");
        let mut reinitializers = Vec::new();
        let mut initializer = None;
        let mut used = BTreeSet::new();
        for entry in &found.entries {
            let label = if used.insert(entry.name.clone()) {
                entry.name.clone()
            } else {
                format!("{}_{}", entry.name, used.len())
            };
            let function = entry
                .function
                .map(|index| &sources.contract(entry.owner).members.functions[index]);
            let Some(mut call) = call_of(entry, label) else {
                if !matches!(entry.mutability, Mutability::View | Mutability::Pure) {
                    out.skipped.push(entry.signature.clone());
                }
                continue;
            };
            let Some(function) = function else {
                if !call.types.is_empty() {
                    out.lookups.push(call.clone());
                }
                if call.sample(0).is_some() {
                    out.views.push(call);
                }
                continue;
            };
            if out.has_owner
                && let Some(refusal) = reader.guard(function)
            {
                call.guarded = true;
                call.refusal = refusal;
            }
            call.changes_owner = reader.may_write(function, "owner", &owner_writers)
                || matches!(
                    entry.name.as_str(),
                    "transferOwnership" | "renounceOwnership"
                );
            call.from_inside = function.visibility == Visibility::Public
                && function
                    .parameters
                    .iter()
                    .all(|p| p.location != Some(Location::Calldata));
            let has = |name: &str| function.modifiers.iter().any(|m| m.name == name);
            if entry.name == "checkEligibility" {
                out.check = Some(call.clone());
                out.rule = rule(&reader, function, entry, call, options)?;
                out.rule_is_unknown = out.rule.is_none();
            } else if matches!(entry.mutability, Mutability::View | Mutability::Pure) {
                if call.types.is_empty() {
                    out.views.push(call);
                } else {
                    out.lookups.push(call);
                }
            } else if has("initializer") {
                initializer = Some((call, entry.clone()));
            } else if has("reinitializer") {
                reinitializers.push(call);
            } else {
                out.actions.push(call);
            }
        }
        if options.statute.is_some() && out.rule.is_none() {
            return Err(ChainError::GenerationError(format!(
                "{} has no checkEligibility to compare with the statute",
                out.name
            )));
        }
        if out.has_owner && !out.views.iter().any(|v| v.signature == "owner()") {
            out.views.push(Call {
                label: "owner".to_string(),
                signature: "owner()".to_string(),
                types: Vec::new(),
                payable: false,
                guarded: false,
                refusal: None,
                from_inside: false,
                changes_owner: false,
            });
        }
        out.effect = out
            .actions
            .iter()
            .find(|c| c.guarded && c.signature == "applyEffect(address)")
            .and_then(|call| {
                let has = |signature: &str| found.entries.iter().any(|e| e.signature == signature);
                let record = if has("paid(address)") && has("PAYMENT()") && call.payable {
                    Record::PaidCoin
                } else if has("paid(address)")
                    && has("paymentAmount()")
                    && has("setPaymentToken(address)")
                {
                    Record::PaidToken
                } else if has("effectApplied(address)") {
                    Record::Flag("effectApplied")
                } else if has("eligible(address)") {
                    Record::Flag("eligible")
                } else {
                    return None;
                };
                let slot = match record {
                    Record::Flag(name) => name,
                    Record::PaidCoin | Record::PaidToken => "paid",
                };
                let slot_writers = reader.writers(slot);
                let writes = |e: &&Entry| {
                    e.function.is_some_and(|at| {
                        let f = &sources.contract(e.owner).members.functions[at];
                        reader.guard(f).is_none()
                            && !matches!(e.mutability, Mutability::View | Mutability::Pure)
                            && (reader.may_write(f, slot, &slot_writers) || writes_any_slot(f))
                    })
                };
                let asks_for_eligibility = found
                    .entries
                    .iter()
                    .filter(|e| e.signature == call.signature)
                    .filter_map(|e| {
                        e.function
                            .map(|at| &sources.contract(e.owner).members.functions[at])
                    })
                    .any(|f| function_names(f).contains("checkEligibility"));
                Some(Effect {
                    record,
                    asks_for_eligibility,
                    other_writers: found
                        .entries
                        .iter()
                        .filter(writes)
                        .map(|e| e.signature.clone())
                        .collect(),
                })
            });
        if let Some((call, entry)) = initializer {
            let arguments = if !options.initializer_arguments.is_empty() {
                checked_arguments("initializer argument", &options.initializer_arguments)?;
                Ok(options.initializer_arguments.clone())
            } else if call.types.is_empty() {
                Ok(Vec::new())
            } else if call.types == ["address"] {
                Ok(vec!["OWNER".to_string()])
            } else {
                Err(format!(
                    "arguments of the initializer {} (PropertyTestOptions::initializer_arguments)",
                    entry.signature
                ))
            };
            if let Ok(arguments) = &arguments
                && arguments.len() != call.types.len()
            {
                return Err(ChainError::GenerationError(format!(
                    "{} takes {} arguments, {} were given",
                    entry.signature,
                    call.types.len(),
                    arguments.len()
                )));
            }
            out.upgradeable = Some(Upgradeable {
                initializer: call,
                initializer_arguments: arguments,
                by_itself: reader.inherits_missing("UUPSUpgradeable")
                    || found
                        .entries
                        .iter()
                        .any(|e| e.signature == "upgradeToAndCall(address,bytes)"),
                reinitializers,
                disabled: target.members.functions.iter().any(|f| {
                    f.kind == FunctionKind::Constructor
                        && function_names(f).contains("_disableInitializers")
                }),
            });
        }
        Ok(out)
    }

    /// The rule, for a test with random facts.
    pub(super) fn rule_by_chance(&self) -> Option<&Rule> {
        self.rule.as_ref().filter(|r| r.can_be_met_by_chance())
    }

    /// A comment line on a rule that random facts cannot test.
    pub(super) fn left_to_chance(&self) -> String {
        match &self.rule {
            Some(rule) if !rule.can_be_met_by_chance() => format!(
                "// Not tested: checkEligibility. The source has only hashes of the texts for {}, which\n\
                 // random facts never meet. Pass the statute to generate_property_tests.\n",
                rule.unknown_texts().join(", ")
            ),
            _ => String::new(),
        }
    }

    /// An error when there is nothing that a test could find wrong; `rule` is
    /// the rule that it can use.
    pub(super) fn require_property(&self, rule: Option<&Rule>) -> ChainResult<()> {
        if self.actions.iter().any(|c| c.guarded) || rule.is_some() {
            Ok(())
        } else {
            Err(ChainError::GenerationError(format!(
                "no property of {} can be derived from its source: it has no function that only \
                 an owner() may call, and no checkEligibility with a rule that the test can meet",
                self.name
            )))
        }
    }

    /// Comment lines on what the tests leave out.
    pub(super) fn left_out(&self) -> String {
        let mut out: String = self
            .skipped
            .iter()
            .map(|s| format!("// Not called, because it takes a struct or a function: {s}\n"))
            .collect();
        if self.rule_is_unknown {
            out.push_str(
                "// Not tested: checkEligibility, whose rule is more than checks of its facts\n",
            );
        }
        for writer in self.effect.iter().flat_map(|e| &e.other_writers) {
            out.push_str(&format!(
                "// Anybody may call {writer}, which can change the record of applyEffect\n"
            ));
        }
        out
    }

    /// The arguments of the constructor.
    pub(super) fn constructor_arguments(&self) -> ChainResult<&str> {
        self.constructor_arguments
            .as_deref()
            .map_err(ChainError::not_configured)
    }

    /// Creates the contract; one with an initializer behind a proxy, because
    /// its own constructor sets nothing up.
    pub(super) fn creation(&self) -> ChainResult<String> {
        self.creation_as(&self.name)
    }

    /// [`Self::creation`] of the contract under another `name`.
    pub(super) fn creation_as(&self, name: &str) -> ChainResult<String> {
        let plain = format!("new {name}({})", self.constructor_arguments()?);
        let Some(upgradeable) = &self.upgradeable else {
            return Ok(plain);
        };
        let setup = encoded(&upgradeable.initializer.signature, upgradeable.arguments()?);
        Ok(format!(
            "{name}(payable(address(new ERC1967Proxy(address({plain}), {setup}))))"
        ))
    }

    /// The import that [`Self::creation`] needs.
    pub(super) fn creation_import(&self) -> &'static str {
        if self.upgradeable.is_some() {
            "import {ERC1967Proxy} from \"@openzeppelin/contracts/proxy/ERC1967/ERC1967Proxy.sol\";\n"
        } else {
            ""
        }
    }

    pub(super) fn guarded(&self) -> impl Iterator<Item = &Call> {
        self.actions.iter().filter(|c| c.guarded)
    }
}

fn abi(types: &[Type]) -> Vec<String> {
    types.iter().filter_map(Type::abi).collect()
}

fn constructor(
    target: &Contract,
    options: &PropertyTestOptions<'_>,
) -> ChainResult<Result<String, String>> {
    let wanted = target
        .members
        .functions
        .iter()
        .find(|f| f.kind == FunctionKind::Constructor)
        .map_or(0, |f| f.parameters.len());
    let given = options.constructor_arguments.len();
    if wanted > 0 && given == 0 {
        return Ok(Err(format!(
            "arguments of the constructor of {} (PropertyTestOptions::constructor_arguments)",
            target.name
        )));
    }
    if wanted != given {
        return Err(ChainError::GenerationError(format!(
            "the constructor of {} takes {wanted} arguments, {given} were given",
            target.name
        )));
    }
    checked_arguments("constructor argument", &options.constructor_arguments).map(Ok)
}

fn rule(
    reader: &Reader<'_, '_>,
    function: &Function,
    entry: &Entry,
    call: Call,
    options: &PropertyTestOptions<'_>,
) -> ChainResult<Option<Rule>> {
    let facts: Vec<(String, String)> = function
        .parameters
        .iter()
        .map(|p| p.name.clone().unwrap_or_default())
        .zip(call.types.clone())
        .collect();
    if abi(&entry.returns) != ["bool"] {
        return Ok(None);
    }
    let mut known = BTreeMap::new();
    let (text, origin) = if let Some(statute) = options.statute {
        let checks = crate::generate::solidity::sorted(statute)?;
        let wanted: Vec<(String, String)> = checks
            .parameters()
            .iter()
            .map(|(name, kind)| ((*name).to_string(), kind.replace(" memory", "")))
            .collect();
        if wanted != facts {
            let list = |all: &[(String, String)]| {
                all.iter()
                    .map(|(name, kind)| format!("{kind} {name}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            return Err(ChainError::GenerationError(format!(
                "{} takes ({}), but the statute needs ({})",
                entry.signature,
                list(&facts),
                list(&wanted)
            )));
        }
        for check in &checks.rule.checks {
            texts(check, &checks.rule.inputs, &mut known);
        }
        (checks.expression()?, "the statute")
    } else {
        match reader.rule_in_source(function) {
            Some(text) => (text, "the source of the contract"),
            None => return Ok(None),
        }
    };
    let condition = parse_expression(&text)?;
    // The rule is evaluated outside of the contract, where its state is not.
    let mut foreign = false;
    condition.walk(&mut |e| {
        if let Some(name) = e.name() {
            foreign |= !facts.iter().any(|(fact, _)| fact == name)
                && !matches!(name, "true" | "false" | "block" | "keccak256")
                && !crate::solidity::parser::is_elementary(name);
        }
    });
    if foreign || facts.iter().any(|(name, _)| name.is_empty()) {
        return Ok(None);
    }
    Ok(Some(Rule {
        call,
        facts,
        text,
        condition,
        texts: known,
        only_reads: reader.writes_nothing(function)
            && !writes_any_slot(function)
            && !function_names(function).contains("delegatecall"),
        origin,
    }))
}
