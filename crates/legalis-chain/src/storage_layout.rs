//! Where the state variables of a Solidity contract lie in storage, and
//! whether a new version of a contract still finds them there.
//!
//! The rules are those of "Layout of State Variables in Storage" in the
//! Solidity documentation; the tests compare the result with solc. A proxy
//! keeps its storage when the implementation behind it is replaced, so every
//! variable of the old version must have the same place and type in the new
//! one. [`compare_storage`] checks that.
//!
//! Structs of an ERC-7201 namespace (`@custom:storage-location erc7201:<id>`)
//! are compared member by member. What the code computes itself, such as slots
//! in assembly, is not seen, and enums are compared by name, not by the order
//! of their values.

use num_bigint::BigInt;

use super::evm::{erc7201_slot, hex_literal};
use super::functions::ChainResult;
use super::ident::comment;
use super::solidity::ast::{ExprKind, Location, StatementKind, Storage, TypeName};
use super::solidity::layout::{Room, layout, place, room};
use super::solidity::scope::{Id, Sources, Type, Types, number};
use super::types_19::{ChainError, GeneratedContract};

/// A state variable, or a member of a namespace, and its place.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StorageVariable {
    /// The contract that declares it.
    pub contract: String,
    /// Its name.
    pub name: String,
    /// Its type in Solidity, with aliases such as `uint` written out.
    pub type_name: String,
    /// The slot as a decimal number, counted from the start of the namespace
    /// for members of one.
    pub slot: String,
    /// The first byte within the slot, counted from the lowest.
    pub offset: u8,
    kind: Type,
    /// First byte and length over all slots.
    from: BigInt,
    length: BigInt,
}

/// The variables of one ERC-7201 namespace.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StorageNamespace {
    /// The identifier after `erc7201:`.
    pub id: String,
    /// The first slot, computed from the identifier.
    pub slot: String,
    /// The slot that the source uses, when it is a literal that differs.
    pub wrong_slot: Option<String>,
    /// The members of the struct.
    pub variables: Vec<StorageVariable>,
}

/// The storage of one contract with everything it inherits.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StorageLayout {
    /// The name of the contract in the source.
    pub contract: String,
    /// The variables in the order of their places.
    pub variables: Vec<StorageVariable>,
    /// The namespaces of ERC-7201.
    pub namespaces: Vec<StorageNamespace>,
}

/// What happened to a variable between two versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum StorageChangeKind {
    /// The variable has another place.
    Moved,
    /// The variable has a type that reads its bytes differently.
    Retyped,
    /// The variable is gone, and its bytes keep their value.
    Removed,
    /// Another variable has taken the place.
    Replaced,
    /// A namespace has another slot than its identifier gives, or is gone.
    Namespace,
    /// Same place and type under another name.
    Renamed,
    /// A new variable in unused storage.
    Added,
}

/// One difference between two versions.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StorageChange {
    /// What happened.
    pub kind: StorageChangeKind,
    /// The variable, as `Contract.name`.
    pub variable: String,
    /// What was and what is now.
    pub detail: String,
}

impl StorageChange {
    /// Whether the new version misreads what the old one stored. A renamed or
    /// an added variable does not.
    #[must_use]
    pub fn is_collision(&self) -> bool {
        !matches!(
            self.kind,
            StorageChangeKind::Renamed | StorageChangeKind::Added
        )
    }
}

fn variable(
    contract: &str,
    name: &str,
    kind: Type,
    slot: &BigInt,
    offset: u8,
) -> Option<StorageVariable> {
    let length = match room(&kind)? {
        Room::Bytes(bytes) => BigInt::from(bytes),
        Room::Slots(slots) => slots * 32,
    };
    Some(StorageVariable {
        contract: contract.to_string(),
        name: name.to_string(),
        type_name: kind.name(),
        slot: slot.to_string(),
        offset,
        from: slot * 32 + offset,
        kind,
        length,
    })
}

impl StorageLayout {
    /// The layout of a contract. `dependencies` are the sources of what it
    /// imports.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_not_configured`] recognises when the
    /// layout depends on a source that is not among `dependencies`, and other
    /// errors for sources that are not Solidity or cannot be read.
    pub fn of(
        contract: &GeneratedContract,
        dependencies: &[GeneratedContract],
    ) -> ChainResult<Self> {
        let sources = Sources::read(
            std::iter::once(contract).chain(dependencies),
            "storage layout",
        )?;
        let id = sources.main(0)?;
        let name = &sources.contract(id).name;
        let found = layout(&sources, id)?.map_err(|reason| {
            ChainError::not_configured(format!("storage layout of {name}: {reason}"))
        })?;
        let recursive = || {
            ChainError::GenerationError(format!(
                "a struct in the storage of {name} contains itself"
            ))
        };
        let variables = found
            .variables
            .iter()
            .map(|v| {
                let owner = sources.contract(v.owner);
                variable(
                    &owner.name,
                    &owner.members.variables[v.index].name,
                    v.kind.clone(),
                    &v.at.slot,
                    v.at.offset,
                )
                .ok_or_else(recursive)
            })
            .collect::<ChainResult<_>>()?;
        let mut namespaces = Vec::new();
        for owner in found.lineage.order.iter().rev() {
            namespaces.extend(namespaces_of(&sources, *owner)?);
        }
        Ok(Self {
            contract: name.clone(),
            variables,
            namespaces,
        })
    }
}

/// The namespaces that a contract declares.
fn namespaces_of(sources: &Sources<'_>, id: Id) -> ChainResult<Vec<StorageNamespace>> {
    let contract = sources.contract(id);
    let mut out = Vec::new();
    for declared in &contract.members.structs {
        let Some(namespace) = &declared.namespace else {
            continue;
        };
        let refuse = |reason: String| {
            ChainError::not_configured(format!(
                "storage layout of the namespace {}: {reason}",
                comment(namespace)
            ))
        };
        let mut types = Types::of(sources, id)?;
        let mut at = super::solidity::layout::Position::at(0);
        let mut variables = Vec::new();
        for (name, written) in &declared.members {
            let kind = types.resolve(written).map_err(refuse)?;
            let member = place(&mut at, &kind)
                .and_then(|p| variable(&declared.name, name, kind, &p.slot, p.offset))
                .ok_or_else(|| refuse(format!("{name} contains itself")))?;
            variables.push(member);
        }
        let slot = erc7201_slot(namespace);
        let used = used_slot(sources, id, &declared.name);
        out.push(StorageNamespace {
            id: namespace.clone(),
            slot: hex_literal(&slot),
            wrong_slot: used
                .filter(|used| *used != BigInt::from_bytes_be(num_bigint::Sign::Plus, &slot))
                .map(|used| format!("0x{used:064x}")),
            variables,
        });
    }
    Ok(out)
}

/// The literal slot at which a function of the contract finds a struct: the
/// constant that its assembly assigns to the `slot` of the result.
fn used_slot(sources: &Sources<'_>, id: Id, name: &str) -> Option<BigInt> {
    let members = &sources.contract(id).members;
    let words = members
        .functions
        .iter()
        .filter(|f| {
            f.returns.iter().any(|r| {
                r.location == Some(Location::Storage)
                    && matches!(&r.kind, TypeName::User(path) if path.rsplit('.').next() == Some(name))
            })
        })
        .flat_map(|f| f.body.iter().flatten())
        .find_map(|statement| match &statement.kind {
            StatementKind::Assembly(words) => Some(words),
            _ => None,
        })?;
    words.iter().find_map(|word| {
        let constant = members
            .variables
            .iter()
            .find(|v| v.storage == Storage::Constant && v.name == *word)?;
        match &constant.value.as_ref()?.bare().kind {
            ExprKind::Number(digits, None) => number(digits, None),
            _ => None,
        }
    })
}

/// Whether storage written as `old` can be read as `new`. Structs behind a
/// mapping may grow at the end.
fn compatible(old: &Type, new: &Type, may_grow: bool) -> bool {
    match (old, new) {
        (
            Type::Value {
                name,
                bytes,
                abi: a,
            },
            Type::Value {
                name: other,
                bytes: size,
                abi: b,
            },
        ) => bytes == size && (name == other || (a.is_some() && a == b)),
        (Type::Text(a), Type::Text(b)) => a == b,
        (Type::Mapping(key, value), Type::Mapping(other, to)) => {
            compatible(key, other, false) && compatible(value, to, true)
        }
        (Type::List(a), Type::List(b)) => compatible(a, b, false),
        (Type::Array(a, length), Type::Array(b, other)) => {
            length == other && compatible(a, b, false)
        }
        (Type::Struct { members: a, .. }, Type::Struct { members: b, .. }) => {
            let sizes = if may_grow {
                a.len() <= b.len()
            } else {
                a.len() == b.len()
            };
            sizes
                && a.iter().zip(b).all(|((name, kind), (other, to))| {
                    let swapped = name != other && b.iter().any(|(n, _)| n == name);
                    !swapped && compatible(kind, to, false)
                })
        }
        (Type::Recursive(a), Type::Recursive(b)) => a == b,
        _ => false,
    }
}

/// Room that a contract keeps free for later versions.
fn is_gap(variable: &StorageVariable) -> bool {
    variable.name.starts_with("__gap") && matches!(variable.kind, Type::Array(..))
}

fn overlap(a: &StorageVariable, b: &StorageVariable) -> bool {
    a.from < &b.from + &b.length && b.from < &a.from + &a.length
}

fn describe(v: &StorageVariable) -> String {
    format!("{} at slot {}, byte {}", v.type_name, v.slot, v.offset)
}

fn compare(old: &[StorageVariable], new: &[StorageVariable], out: &mut Vec<StorageChange>) {
    let name = |v: &StorageVariable| format!("{}.{}", v.contract, v.name);
    let same = |a: &StorageVariable, b: &StorageVariable| {
        a.name == b.name && (a.contract == b.contract || a.type_name == b.type_name)
    };
    let mut push = |kind, variable: &StorageVariable, detail: String| {
        out.push(StorageChange {
            kind,
            variable: name(variable),
            detail,
        });
    };
    for before in old.iter().filter(|v| !is_gap(v)) {
        let here = new.iter().find(|v| v.from == before.from && !is_gap(v));
        let was = describe(before);
        if let Some(now) = here.filter(|now| same(before, now)) {
            if !compatible(&before.kind, &now.kind, false) {
                let detail = format!("was {was}, is {}", describe(now));
                push(StorageChangeKind::Retyped, before, detail);
            }
        } else if let Some(now) = new.iter().find(|v| same(before, v)) {
            let detail = format!("was {was}, is {}", describe(now));
            push(StorageChangeKind::Moved, before, detail);
        } else if let Some(now) = here.filter(|now| compatible(&before.kind, &now.kind, false)) {
            let detail = format!("{was} is now called {}", name(now));
            push(StorageChangeKind::Renamed, before, detail);
        } else if let Some(now) = new.iter().find(|v| !is_gap(v) && overlap(before, v)) {
            let detail = format!("was {was}, where {} is now {}", name(now), describe(now));
            push(StorageChangeKind::Replaced, before, detail);
        } else {
            let detail = format!("was {was}; the old value stays there");
            push(StorageChangeKind::Removed, before, detail);
        }
    }
    for now in new.iter().filter(|v| !is_gap(v)) {
        let known = old
            .iter()
            .any(|v| !is_gap(v) && (same(v, now) || overlap(v, now)));
        if !known {
            push(StorageChangeKind::Added, now, describe(now));
        }
    }
}

/// The differences between the storage of two versions of a contract. No
/// [`StorageChange::is_collision`] among them means that the new version
/// finds every declared variable of the old one.
///
/// A gap (an array named `__gap...`) is free room: variables may appear in
/// it, and it may shrink.
#[must_use]
pub fn compare_storage(old: &StorageLayout, new: &StorageLayout) -> Vec<StorageChange> {
    let mut out = Vec::new();
    compare(&old.variables, &new.variables, &mut out);
    for before in &old.namespaces {
        match new.namespaces.iter().find(|n| n.id == before.id) {
            Some(now) => compare(&before.variables, &now.variables, &mut out),
            None => out.push(StorageChange {
                kind: StorageChangeKind::Namespace,
                variable: before.id.clone(),
                detail: "the namespace is gone".to_string(),
            }),
        }
    }
    for now in &new.namespaces {
        if let Some(wrong) = &now.wrong_slot {
            out.push(StorageChange {
                kind: StorageChangeKind::Namespace,
                variable: now.id.clone(),
                detail: format!(
                    "the source uses slot {wrong}, the identifier gives {}",
                    now.slot
                ),
            });
        }
        if !old.namespaces.iter().any(|n| n.id == now.id) {
            out.push(StorageChange {
                kind: StorageChangeKind::Added,
                variable: now.id.clone(),
                detail: format!("a new namespace at slot {}", now.slot),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests;
