//! Where solc puts the state variables of a contract, after "Layout of State
//! Variables in Storage" of the Solidity documentation.

use num_bigint::BigInt;

use super::ast::*;
use super::scope::{Id, Lineage, Sources, Type, Types, Unknown};
use crate::functions::ChainResult;

/// A position in storage: a slot and the bytes already used of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Position {
    pub(crate) slot: BigInt,
    pub(crate) offset: u8,
}

impl Position {
    pub(crate) fn at(slot: impl Into<BigInt>) -> Self {
        Self {
            slot: slot.into(),
            offset: 0,
        }
    }

    /// The first slot of which nothing is used.
    pub(crate) fn next_free(&self) -> BigInt {
        if self.offset == 0 {
            self.slot.clone()
        } else {
            &self.slot + 1
        }
    }
}

/// How much room a type takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Room {
    /// Bytes that may share a slot.
    Bytes(u8),
    /// Whole slots.
    Slots(BigInt),
}

/// The room of a type, `None` for a struct that directly contains itself.
pub(crate) fn room(of: &Type) -> Option<Room> {
    Some(match of {
        Type::Value { bytes, .. } => Room::Bytes(*bytes),
        Type::Text(_) | Type::Mapping(..) | Type::List(_) => Room::Slots(BigInt::from(1)),
        Type::Array(item, length) => Room::Slots(match room(item)? {
            Room::Bytes(bytes) => {
                let per_slot = BigInt::from(32 / bytes.max(1));
                (length + &per_slot - 1) / per_slot
            }
            Room::Slots(slots) => length * slots,
        }),
        Type::Struct { members, .. } => {
            let mut at = Position::at(0);
            for (_, member) in members {
                place(&mut at, member)?;
            }
            Room::Slots(at.next_free().max(BigInt::from(1)))
        }
        Type::Recursive(_) => return None,
    })
}

/// Puts a type at the next possible position and moves behind it.
pub(crate) fn place(at: &mut Position, of: &Type) -> Option<Position> {
    let found;
    match room(of)? {
        Room::Bytes(bytes) => {
            if u16::from(at.offset) + u16::from(bytes) > 32 {
                *at = Position::at(&at.slot + 1);
            }
            found = at.clone();
            at.offset += bytes;
            if at.offset == 32 {
                *at = Position::at(&at.slot + 1);
            }
        }
        Room::Slots(slots) => {
            found = Position::at(at.next_free());
            *at = Position::at(&found.slot + slots);
        }
    }
    Some(found)
}

/// A state variable with its place.
#[derive(Debug, Clone)]
pub(crate) struct Placed {
    /// The contract that declares it.
    pub(crate) owner: Id,
    /// Its index among the variables of that contract.
    pub(crate) index: usize,
    pub(crate) kind: Type,
    pub(crate) at: Position,
}

/// The storage of a contract.
#[derive(Debug, Clone)]
pub(crate) struct Layout {
    pub(crate) lineage: Lineage,
    pub(crate) variables: Vec<Placed>,
    /// Where the variables of the contract itself begin.
    pub(crate) own_start: Position,
}

/// The layout of a contract.
///
/// # Errors
///
/// `Err` for sources that contradict themselves; `Ok(Err(reason))` when the
/// layout depends on something that was not supplied.
pub(crate) fn layout(sources: &Sources<'_>, id: Id) -> ChainResult<Result<Layout, Unknown>> {
    let lineage = sources.lineage(id)?;
    if !lineage.missing.is_empty() {
        return Ok(Err(format!(
            "it inherits from {}, whose source was not supplied",
            lineage.missing.join(", ")
        )));
    }
    let mut start = Position::at(0);
    if let Some(base) = &sources.contract(id).layout_at {
        match Types::of(sources, id)?.constant(base) {
            Ok(slot) => start = Position::at(slot),
            Err(reason) => return Ok(Err(format!("its layout begins at {reason}"))),
        }
    }
    let mut variables = Vec::new();
    let mut at = start;
    let mut own_start = at.clone();
    for owner in lineage.order.iter().rev() {
        if *owner == id {
            own_start = at.clone();
        }
        let mut types = Types::of(sources, *owner)?;
        for (index, variable) in stored(sources.contract(*owner)) {
            let kind = match types.resolve(&variable.kind) {
                Ok(kind) => kind,
                Err(reason) => return Ok(Err(reason)),
            };
            let Some(place) = place(&mut at, &kind) else {
                return Err(super::error(
                    variable.span.line,
                    format!("{} contains itself", variable.name),
                ));
            };
            variables.push(Placed {
                owner: *owner,
                index,
                kind,
                at: place,
            });
        }
    }
    Ok(Ok(Layout {
        lineage,
        variables,
        own_start,
    }))
}

/// The variables of a contract that live in storage, with their indices.
pub(crate) fn stored(contract: &Contract) -> impl Iterator<Item = (usize, &Variable)> {
    contract
        .members
        .variables
        .iter()
        .enumerate()
        .filter(|(_, v)| v.storage == Storage::Regular)
}
