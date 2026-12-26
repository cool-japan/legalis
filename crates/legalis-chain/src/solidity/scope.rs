//! Names and types over a set of sources: which contract a name means, in
//! which order a contract inherits, and how large a type is.

use std::collections::HashMap;

use num_bigint::BigInt;

use super::ast::*;
use super::parser::parse;
use crate::functions::ChainResult;
use crate::types_19::{ChainError, GeneratedContract};

/// Most types resolved for one question; nested structs can double at every
/// level.
const MAX_TYPES: usize = 20_000;

/// How deep types and constants are followed, over all the declarations that
/// they lead to. The stack of a thread bounds it.
const MAX_DEPTH: usize = 128;

/// Most contracts that one can inherit from, itself included.
const MAX_LINEAGE: usize = 256;

/// Why something cannot be told from the supplied sources.
pub(crate) type Unknown = String;

/// One source and its tree.
#[derive(Debug)]
pub(crate) struct Unit<'s> {
    /// The name that the caller gave the contract.
    pub(crate) name: &'s str,
    pub(crate) source: &'s str,
    pub(crate) tree: SourceUnit,
}

/// The sources that are read together.
#[derive(Debug)]
pub(crate) struct Sources<'s> {
    pub(crate) units: Vec<Unit<'s>>,
    /// For every unit, the contracts by their names.
    names: Vec<HashMap<String, usize>>,
    /// For every contract, its lineage. A contract without one does not stop
    /// the reading of the others.
    lineages: Vec<Vec<Known>>,
}

/// A contract of a [`Sources`]: the index of its unit and its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Id {
    pub(crate) unit: usize,
    pub(crate) index: usize,
}

/// A contract and everything it inherits from.
#[derive(Debug, Clone)]
pub(crate) struct Lineage {
    /// The contract first, the most basic one last (C3 linearisation).
    pub(crate) order: Vec<Id>,
    /// Bases whose source was not supplied.
    pub(crate) missing: Vec<String>,
}

/// A lineage, or the line and the reason why there is none.
type Known = Result<Lineage, (usize, String)>;

impl<'s> Sources<'s> {
    /// Reads the sources of `contracts`.
    ///
    /// # Errors
    ///
    /// An error for a source that is not Solidity or cannot be read.
    pub(crate) fn read(
        contracts: impl IntoIterator<Item = &'s GeneratedContract>,
        what: &str,
    ) -> ChainResult<Self> {
        let units = contracts
            .into_iter()
            .map(|contract| {
                super::check_language(contract, what)?;
                let tree = parse(&contract.source).map_err(|e| {
                    ChainError::GenerationError(format!(
                        "{}: {}",
                        crate::ident::comment(&contract.name),
                        match e {
                            ChainError::GenerationError(message) => message,
                            other => other.to_string(),
                        }
                    ))
                })?;
                Ok(Unit {
                    name: &contract.name,
                    source: &contract.source,
                    tree,
                })
            })
            .collect::<ChainResult<Vec<Unit<'s>>>>()?;
        let names = units
            .iter()
            .map(|unit| {
                let mut names = HashMap::new();
                for (index, contract) in unit.tree.contracts.iter().enumerate() {
                    names.entry(contract.name.clone()).or_insert(index);
                }
                names
            })
            .collect();
        let mut sources = Self {
            units,
            names,
            lineages: Vec::new(),
        };
        sources.lineages = sources.all_lineages();
        Ok(sources)
    }

    pub(crate) fn contract(&self, id: Id) -> &Contract {
        &self.units[id.unit].tree.contracts[id.index]
    }

    pub(crate) fn source(&self, id: Id) -> &'s str {
        self.units[id.unit].source
    }

    /// Every contract of every source.
    pub(crate) fn ids(&self) -> impl Iterator<Item = Id> + '_ {
        self.units
            .iter()
            .enumerate()
            .flat_map(|(unit, u)| (0..u.tree.contracts.len()).map(move |index| Id { unit, index }))
    }

    /// The contract that a unit is about: the one with the name of the unit,
    /// or else the only one that can be deployed.
    ///
    /// # Errors
    ///
    /// An error when there is no such contract.
    pub(crate) fn main(&self, unit: usize) -> ChainResult<Id> {
        let of = &self.units[unit];
        let all = &of.tree.contracts;
        if let Some(index) = all.iter().position(|c| c.name == of.name) {
            return Ok(Id { unit, index });
        }
        let mut concrete = (0..all.len()).filter(|i| all[*i].kind == ContractKind::Contract);
        match (concrete.next(), concrete.next()) {
            (Some(index), None) => Ok(Id { unit, index }),
            _ => Err(ChainError::GenerationError(format!(
                "the source has no contract named {}, and not exactly one contract",
                crate::ident::comment(of.name)
            ))),
        }
    }

    /// The contract that `name` means in a unit. A name of another source
    /// counts when only one source declares it.
    pub(crate) fn find(&self, unit: usize, name: &str) -> Option<Id> {
        let within = |unit: usize, name: &str| {
            self.names[unit].get(name).map(|index| Id {
                unit,
                index: *index,
            })
        };
        if let Some(id) = within(unit, name) {
            return Some(id);
        }
        // `Alias.Name` of a whole-file import, and renamed symbols.
        let name = name.rsplit('.').next().unwrap_or(name);
        let name = self.units[unit]
            .tree
            .imports
            .iter()
            .flat_map(|import| &import.symbols)
            .find(|(_, local)| local == name)
            .map_or(name, |(original, _)| original);
        let mut found = (0..self.units.len()).filter_map(|other| within(other, name));
        let first = found.next();
        if found.next().is_some() { None } else { first }
    }

    /// The contract with everything it inherits from.
    ///
    /// # Errors
    ///
    /// An error when the bases have no linearisation, or one inherits from
    /// itself.
    pub(crate) fn lineage(&self, id: Id) -> ChainResult<Lineage> {
        self.lineages[id.unit][id.index]
            .clone()
            .map_err(|(line, why)| super::error(line, why))
    }

    /// Computes every lineage once, those of the bases first. (Each on its own
    /// would take twice as long with every level of diamonds.)
    fn all_lineages(&self) -> Vec<Vec<Known>> {
        let mut known: HashMap<Id, Known> = HashMap::new();
        for start in self.ids() {
            // The contracts from `start` down, with whether their bases are done.
            let mut stack = vec![(start, false)];
            let mut active = std::collections::HashSet::new();
            while let Some((id, bases_done)) = stack.pop() {
                if known.contains_key(&id) {
                    continue;
                }
                if bases_done {
                    active.remove(&id);
                    let lineage = self.linearize(id, &known);
                    known.insert(id, lineage);
                    continue;
                }
                active.insert(id);
                stack.push((id, true));
                for base in &self.contract(id).bases {
                    match self.find(id.unit, &base.name) {
                        // Without a lineage when `linearize` asks for it.
                        Some(base) if active.contains(&base) => {}
                        Some(base) => stack.push((base, false)),
                        None => {}
                    }
                }
            }
        }
        (0..self.units.len())
            .map(|unit| {
                (0..self.units[unit].tree.contracts.len())
                    .map(|index| {
                        let id = Id { unit, index };
                        known.remove(&id).unwrap_or_else(|| Err(self.circular(id)))
                    })
                    .collect()
            })
            .collect()
    }

    fn circular(&self, id: Id) -> (usize, String) {
        let contract = self.contract(id);
        (
            contract.span.line,
            format!("{} inherits from itself", contract.name),
        )
    }

    /// The lineage of a contract from those of its bases.
    fn linearize(&self, id: Id, known: &HashMap<Id, Known>) -> Known {
        let contract = self.contract(id);
        let error = |what: String| (contract.span.line, what);
        let too_many = || {
            error(format!(
                "{} inherits from too many contracts",
                contract.name
            ))
        };
        let mut missing = Vec::new();
        let mut lists: Vec<std::iter::Peekable<std::vec::IntoIter<Id>>> = Vec::new();
        let mut direct = Vec::new();
        // How often each contract stands behind the first place of a list.
        let mut behind: HashMap<Id, usize> = HashMap::new();
        if contract.bases.len() > MAX_LINEAGE {
            return Err(too_many());
        }
        for base in contract.bases.iter().rev() {
            match self.find(id.unit, &base.name) {
                Some(base) => {
                    direct.push(base);
                    let lineage = known.get(&base).ok_or_else(|| self.circular(id))?.clone()?;
                    missing.extend(lineage.missing);
                    lists.push(lineage.order.into_iter().peekable());
                }
                None => missing.push(base.name.clone()),
            }
        }
        lists.push(direct.into_iter().peekable());
        for list in &lists {
            for other in list.clone().skip(1) {
                *behind.entry(other).or_default() += 1;
            }
        }
        let mut order = vec![id];
        loop {
            lists.retain_mut(|list| list.peek().is_some());
            if lists.is_empty() {
                break;
            }
            let next = lists
                .iter_mut()
                .filter_map(|list| list.peek().copied())
                .find(|head| behind.get(head).is_none_or(|count| *count == 0))
                .ok_or_else(|| {
                    error(format!(
                        "the bases of {} have no linear order",
                        contract.name
                    ))
                })?;
            order.push(next);
            if order.len() > MAX_LINEAGE {
                return Err(too_many());
            }
            for list in &mut lists {
                if list.next_if_eq(&next).is_some()
                    && let Some(head) = list.peek()
                    && let Some(count) = behind.get_mut(head)
                {
                    *count -= 1;
                }
            }
        }
        missing.sort();
        missing.dedup();
        Ok(Lineage { order, missing })
    }

    /// Whether `a` inherits from `b`, as far as known.
    pub(crate) fn inherits(&self, a: Id, b: Id) -> bool {
        a != b
            && self.lineages[a.unit][a.index]
                .as_ref()
                .is_ok_and(|lineage| lineage.order.contains(&b))
    }

    /// Whether one of two contracts inherits from the other, as far as known.
    pub(crate) fn related(&self, a: Id, b: Id) -> bool {
        a == b || self.inherits(a, b) || self.inherits(b, a)
    }
}

/// A type with everything that its size and its encoding depend on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Type {
    /// A type of at most 32 bytes that shares a slot.
    Value {
        /// The name in Solidity, e.g. `uint8` or `enum Color`.
        name: String,
        bytes: u8,
        /// The type in the ABI, `None` for internal functions.
        abi: Option<String>,
    },
    /// `bytes` or `string`.
    Text(&'static str),
    Mapping(Box<Type>, Box<Type>),
    List(Box<Type>),
    Array(Box<Type>, BigInt),
    Struct {
        name: String,
        members: Vec<(String, Type)>,
    },
    /// A struct that contains itself through a mapping or a list.
    Recursive(String),
}

impl Type {
    fn value(name: &str, bytes: u8) -> Self {
        Self::Value {
            name: name.to_string(),
            bytes,
            abi: Some(name.to_string()),
        }
    }

    /// The name in Solidity, with struct names as written in the source.
    pub(crate) fn name(&self) -> String {
        match self {
            Self::Value { name, .. } => name.clone(),
            Self::Text(name) => (*name).to_string(),
            Self::Mapping(key, value) => format!("mapping({} => {})", key.name(), value.name()),
            Self::List(of) => format!("{}[]", of.name()),
            Self::Array(of, length) => format!("{}[{length}]", of.name()),
            Self::Struct { name, .. } | Self::Recursive(name) => format!("struct {name}"),
        }
    }

    /// The type in a canonical signature, `None` for types that no external
    /// function takes.
    pub(crate) fn abi(&self) -> Option<String> {
        match self {
            Self::Value { abi, .. } => abi.clone(),
            Self::Text(name) => Some((*name).to_string()),
            Self::Mapping(..) | Self::Recursive(_) => None,
            Self::List(of) => Some(format!("{}[]", of.abi()?)),
            Self::Array(of, length) => Some(format!("{}[{length}]", of.abi()?)),
            Self::Struct { members, .. } => {
                let members: Option<Vec<String>> =
                    members.iter().map(|(_, member)| member.abi()).collect();
                Some(format!("({})", members?.join(",")))
            }
        }
    }

    /// Whether a variable of the type can be `immutable`.
    pub(crate) fn is_value(&self) -> bool {
        matches!(self, Self::Value { .. })
    }
}

/// Resolves the types that are written in one contract, or outside of any.
pub(crate) struct Types<'a, 's> {
    sources: &'a Sources<'s>,
    unit: usize,
    /// The contracts whose declarations are visible.
    order: Vec<Id>,
    missing: Vec<String>,
    active: Vec<String>,
    budget: usize,
    depth: usize,
}

impl<'a, 's> Types<'a, 's> {
    /// For what is written in the contract `id`.
    pub(crate) fn of(sources: &'a Sources<'s>, id: Id) -> ChainResult<Self> {
        let lineage = sources.lineage(id)?;
        Ok(Self {
            sources,
            unit: id.unit,
            order: lineage.order,
            missing: lineage.missing,
            active: Vec::new(),
            budget: MAX_TYPES,
            depth: 0,
        })
    }

    fn elementary(name: &str) -> Type {
        let bits = |digits: &str| digits.parse::<u16>().map_or(32, |n| (n / 8).min(32) as u8);
        match name {
            "string" => Type::Text("string"),
            "bytes" => Type::Text("bytes"),
            "bool" => Type::value(name, 1),
            "address" => Type::value(name, 20),
            _ => {
                let bytes = if let Some(digits) = name.strip_prefix("uint") {
                    bits(digits)
                } else if let Some(digits) = name.strip_prefix("int") {
                    bits(digits)
                } else {
                    name.strip_prefix("bytes")
                        .and_then(|digits| digits.parse().ok())
                        .unwrap_or(32)
                };
                Type::value(name, bytes)
            }
        }
    }

    /// The type that `written` means.
    pub(crate) fn resolve(&mut self, written: &TypeName) -> Result<Type, Unknown> {
        self.deeper(|types| types.resolved(written))
    }

    /// One step further into a declaration.
    fn deeper<T>(
        &mut self,
        step: impl FnOnce(&mut Self) -> Result<T, Unknown>,
    ) -> Result<T, Unknown> {
        if self.depth >= MAX_DEPTH {
            return Err("types nested too deeply".to_string());
        }
        self.depth += 1;
        let out = step(self);
        self.depth -= 1;
        out
    }

    fn resolved(&mut self, written: &TypeName) -> Result<Type, Unknown> {
        self.budget = self
            .budget
            .checked_sub(1)
            .ok_or_else(|| "the types are too large to follow".to_string())?;
        Ok(match written {
            TypeName::Elementary(name) => Self::elementary(name),
            TypeName::Mapping(key, value, _) => {
                Type::Mapping(Box::new(self.resolve(key)?), Box::new(self.resolve(value)?))
            }
            TypeName::Array(of, None) => Type::List(Box::new(self.resolve(of)?)),
            TypeName::Array(of, Some(length)) => {
                let number = self.constant(length)?;
                if number <= BigInt::from(0) || number.bits() > 256 {
                    return Err(format!("an array length of {number}"));
                }
                Type::Array(Box::new(self.resolve(of)?), number)
            }
            TypeName::Function { external } => Type::Value {
                name: "function".to_string(),
                bytes: if *external { 24 } else { 8 },
                abi: external.then(|| "function".to_string()),
            },
            TypeName::User(name) => self.user(name)?,
        })
    }

    /// The declarations that `name` may mean, with the place to go on from.
    fn places(&self, name: &str) -> Vec<(usize, Option<Id>, &'a Members, String)> {
        let sources = self.sources;
        let mut out = Vec::new();
        if let Some((owner, member)) = name.rsplit_once('.') {
            if let Some(id) = sources.find(self.unit, owner) {
                let order = sources.lineage(id).map(|l| l.order).unwrap_or_default();
                out.extend(order.into_iter().map(|id| {
                    let of = sources.contract(id);
                    (id.unit, Some(id), &of.members, member.to_string())
                }));
            }
            return out;
        }
        out.extend(self.order.iter().map(|id| {
            let of = sources.contract(*id);
            (id.unit, Some(*id), &of.members, name.to_string())
        }));
        let free = |unit: usize, name: &str| {
            (unit, None, &sources.units[unit].tree.free, name.to_string())
        };
        out.push(free(self.unit, name));
        let original = sources.units[self.unit]
            .tree
            .imports
            .iter()
            .flat_map(|import| &import.symbols)
            .find(|(_, local)| local == name)
            .map_or(name, |(original, _)| original);
        out.extend(
            (0..sources.units.len())
                .filter(|unit| *unit != self.unit)
                .map(|unit| free(unit, original)),
        );
        out
    }

    fn user(&mut self, name: &str) -> Result<Type, Unknown> {
        for (unit, owner, members, member) in self.places(name) {
            let full = owner.map_or_else(
                || member.clone(),
                |id| format!("{}.{member}", self.sources.contract(id).name),
            );
            if let Some(found) = members.enums.iter().find(|e| e.name == member) {
                return Ok(Type::Value {
                    name: format!("enum {full}"),
                    bytes: if found.values.len() > 256 { 2 } else { 1 },
                    abi: Some("uint8".to_string()),
                });
            }
            if let Some((_, of)) = members.value_types.iter().find(|(n, _)| *n == member) {
                return match self.resolve(of)? {
                    Type::Value { bytes, abi, .. } => Ok(Type::Value {
                        name: full,
                        bytes,
                        abi,
                    }),
                    _ => Err(format!("{full} is not a value type")),
                };
            }
            if let Some(found) = members.structs.iter().find(|s| s.name == member) {
                // Two files may declare the same name.
                let key = format!("{unit}:{full}");
                if self.active.contains(&key) {
                    return Ok(Type::Recursive(full));
                }
                if self.active.len() > 64 {
                    return Err("structs nested too deeply".to_string());
                }
                // The names of its members are those of where it is declared.
                let mut inner = match owner {
                    Some(id) => Types::of(self.sources, id).map_err(|e| e.to_string())?,
                    None => Types {
                        sources: self.sources,
                        unit,
                        order: Vec::new(),
                        missing: Vec::new(),
                        active: Vec::new(),
                        budget: 0,
                        depth: 0,
                    },
                };
                inner.active = self.active.clone();
                inner.active.push(key);
                inner.budget = self.budget;
                inner.depth = self.depth;
                let members = found
                    .members
                    .iter()
                    .map(|(name, kind)| Ok((name.clone(), inner.resolve(kind)?)))
                    .collect::<Result<_, Unknown>>();
                self.budget = inner.budget;
                return Ok(Type::Struct {
                    name: full,
                    members: members?,
                });
            }
        }
        if let Some(id) = self.sources.find(self.unit, name) {
            return Ok(Type::Value {
                name: format!("contract {}", self.sources.contract(id).name),
                bytes: 20,
                abi: Some("address".to_string()),
            });
        }
        Err(if self.missing.is_empty() {
            format!("the type {name} is not in the supplied sources")
        } else {
            format!(
                "the type {name} is not in the supplied sources (nor is {})",
                self.missing.join(", ")
            )
        })
    }

    /// The value of a constant expression of integers.
    pub(crate) fn constant(&mut self, e: &Expr) -> Result<BigInt, Unknown> {
        self.deeper(|types| types.evaluated(e))
    }

    fn evaluated(&mut self, e: &Expr) -> Result<BigInt, Unknown> {
        self.budget = self
            .budget
            .checked_sub(1)
            .ok_or_else(|| "the constants are too large to follow".to_string())?;
        let unknown = || "a value that is not a constant of integers".to_string();
        match &e.bare().kind {
            ExprKind::Number(digits, unit) => number(digits, unit.as_deref()).ok_or_else(unknown),
            ExprKind::Name(name) => {
                for (unit, owner, members, member) in self.places(name) {
                    let found = members
                        .variables
                        .iter()
                        .find(|v| v.name == member && v.storage == Storage::Constant);
                    if let Some(value) = found.and_then(|v| v.value.as_ref()) {
                        let key = format!("{unit}:{owner:?}:{member}");
                        if self.active.contains(&key) || self.active.len() > 64 {
                            return Err(format!("the constant {name} refers to itself"));
                        }
                        self.active.push(key);
                        let out = self.constant(value);
                        self.active.pop();
                        return out;
                    }
                }
                Err(format!("{name} is not a known constant"))
            }
            // A cast of a literal that fits.
            ExprKind::Call(to, arguments, None) if arguments.len() == 1 => {
                let kind = to.name().filter(|n| super::parser::is_elementary(n));
                let kind = kind.ok_or_else(unknown)?;
                let value = self.constant(&arguments[0])?;
                if kind.starts_with("uint") && value >= BigInt::from(0) && {
                    let bits = kind[4..].parse::<u64>().unwrap_or(256);
                    value.bits() <= bits
                } {
                    Ok(value)
                } else {
                    Err(unknown())
                }
            }
            ExprKind::Prefix(op, of) if op == "-" => Ok(-self.constant(of)?),
            ExprKind::Binary(first, rest) => {
                let mut left = self.constant(first)?;
                for (op, right) in rest {
                    let right = self.constant(right)?;
                    left = apply(op, &left, &right).ok_or_else(unknown)?;
                }
                Ok(left)
            }
            _ => Err(unknown()),
        }
    }
}

/// `left op right`, `None` where the result is no integer of 256 bits.
fn apply(op: &str, left: &BigInt, right: &BigInt) -> Option<BigInt> {
    let zero = BigInt::from(0);
    let small = || u32::try_from(right).ok().filter(|n| *n <= 512);
    let out = match op {
        "+" => left + right,
        "-" => left - right,
        "*" => left * right,
        // Literals are rational numbers in Solidity, integers are not: only
        // where both agree is the result certain.
        "/" if *right != zero && left % right == zero => left / right,
        "%" if *right > zero && *left >= zero => left % right,
        "**" => {
            let power = small()?;
            if left.bits().saturating_mul(u64::from(power)) > 600 {
                return None;
            }
            left.pow(power)
        }
        "<<" => left << small()?,
        ">>" if *left >= zero => left >> small()?,
        _ => return None,
    };
    (out.bits() <= 512).then_some(out)
}

/// The integer that a literal such as `1_000`, `0xff` or `1.5 ether` means.
pub(crate) fn number(digits: &str, unit: Option<&str>) -> Option<BigInt> {
    let factor: u64 = match unit {
        None | Some("wei" | "seconds") => 1,
        Some("gwei") => 1_000_000_000,
        Some("ether") => 1_000_000_000_000_000_000,
        Some("minutes") => 60,
        Some("hours") => 3_600,
        Some("days") => 86_400,
        Some("weeks") => 604_800,
        Some(_) => return None,
    };
    let digits: String = digits.chars().filter(|c| *c != '_').collect();
    if digits.len() > 200 {
        return None;
    }
    if let Some(hex) = digits.strip_prefix("0x") {
        return BigInt::parse_bytes(hex.as_bytes(), 16).map(|n| n * factor);
    }
    let lower = digits.to_ascii_lowercase();
    let (mantissa, exponent) = lower.split_once('e').unwrap_or((&lower, "0"));
    let exponent: i32 = exponent.parse().ok().filter(|e: &i32| e.abs() <= 200)?;
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let value = BigInt::parse_bytes(format!("0{whole}{fraction}").as_bytes(), 10)? * factor;
    let shift = exponent - i32::try_from(fraction.len()).ok()?;
    let power = BigInt::from(10).pow(shift.unsigned_abs());
    if shift >= 0 {
        Some(value * power)
    } else if &value % &power == BigInt::from(0) {
        Some(value / power)
    } else {
        None
    }
}
