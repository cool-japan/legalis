//! Reports on storage: the layout, the comparison of two versions, gaps and
//! the order of the variables.

use num_bigint::BigInt;

use super::heading;
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::comment;
use crate::solidity::ast::{FunctionKind, Struct, Variable};
use crate::solidity::layout::{Position, Room, layout, place, room, stored};
use crate::solidity::scope::{Id, Sources, Type, Types};
use crate::solidity::usage::writes_any_slot;
use crate::storage_layout::{StorageLayout, StorageVariable, compare_storage};
use crate::types_19::{ChainError, GeneratedContract};

fn table(variables: &[StorageVariable]) -> String {
    if variables.is_empty() {
        return "none\n".to_string();
    }
    let rows: String = variables
        .iter()
        .map(|v| {
            format!(
                "| {} | {} | {}.{} | `{}` |\n",
                v.slot, v.offset, v.contract, v.name, v.type_name
            )
        })
        .collect();
    format!("| Slot | Byte | Variable | Type |\n|------|------|----------|------|\n{rows}")
}

fn describe(layout: &StorageLayout) -> String {
    let mut out = table(&layout.variables);
    for namespace in &layout.namespaces {
        out.push_str(&format!(
            "\nNamespace `{}`, from slot {}:\n\n{}",
            comment(&namespace.id),
            namespace.slot,
            table(&namespace.variables)
        ));
        if let Some(wrong) = &namespace.wrong_slot {
            out.push_str(&format!(
                "\n**Wrong slot**: the source uses {wrong} for this namespace.\n"
            ));
        }
    }
    out
}

/// The number of slots that variables open in the order given. The rest of a
/// slot that a base contract has begun is free.
fn measure<'t>(start: &Position, all: impl Iterator<Item = &'t Type>) -> Option<BigInt> {
    let mut at = start.clone();
    for kind in all {
        place(&mut at, kind)?;
    }
    Some(at.next_free() - start.next_free())
}

/// An order of the items that takes fewer slots, with the two counts.
struct Packing {
    now: BigInt,
    best: BigInt,
    /// Fewer than this many slots are impossible.
    least: BigInt,
    order: Option<Vec<usize>>,
}

/// Fills slots with the largest items first (first-fit decreasing), and keeps
/// the present order unless the result is really shorter.
fn pack(start: &Position, items: &[Type]) -> Option<Packing> {
    let now = measure(start, items.iter())?;
    let mut small = Vec::new();
    let mut whole = Vec::new();
    let mut bytes = BigInt::from(start.offset);
    let mut slots = BigInt::from(0);
    for (index, kind) in items.iter().enumerate() {
        match room(kind)? {
            Room::Bytes(size) => {
                bytes += size;
                small.push((size, index));
            }
            Room::Slots(count) => {
                slots += count;
                whole.push(index);
            }
        }
    }
    let begun = u8::from(start.offset > 0);
    let least = (bytes + 31) / 32 - begun + slots;
    small.sort_by_key(|(size, index)| (std::cmp::Reverse(*size), *index));
    let mut bins: Vec<(u8, Vec<usize>)> = vec![(start.offset, Vec::new())];
    for (size, index) in small {
        match bins.iter_mut().find(|(used, _)| used + size <= 32) {
            Some((used, bin)) => {
                *used += size;
                bin.push(index);
            }
            None => bins.push((size, vec![index])),
        }
    }
    let order: Vec<usize> = bins
        .into_iter()
        .flat_map(|(_, bin)| bin)
        .chain(whole)
        .collect();
    let best = measure(start, order.iter().map(|index| &items[*index]))?;
    let shorter = best < now;
    Some(Packing {
        best: if shorter { best } else { now.clone() },
        now,
        least,
        order: shorter.then_some(order),
    })
}

fn packing_text(found: &Packing, what: &str, declarations: &[String]) -> String {
    let tight = if found.best == found.least {
        "No order needs fewer.".to_string()
    } else {
        format!(
            "No order can need fewer than {}; a shorter one than this was not found.",
            found.least
        )
    };
    match &found.order {
        None => format!(
            "{what} take {} slots in their present order. {tight}\n\n",
            found.now
        ),
        Some(order) => {
            let lines: String = order
                .iter()
                .map(|index| format!("{}\n", declarations[*index]))
                .collect();
            format!(
                "{what} take {} slots now and {} in this order, {} fewer. {tight}\n\n\
                 ```solidity\n{lines}```\n\n",
                found.now,
                found.best,
                &found.now - &found.best
            )
        }
    }
}

/// The variables of a contract in a shorter order, with their indices.
pub(super) struct ContractPacking {
    pub(super) order: Option<Vec<usize>>,
    pub(super) text: String,
    /// Bases or types that are not known.
    unknown: Option<String>,
}

pub(super) fn contract_packing(sources: &Sources<'_>, id: Id) -> ChainResult<ContractPacking> {
    let contract = sources.contract(id);
    let (start, mut unknown) = match layout(sources, id)? {
        Ok(found) => (found.own_start, None),
        Err(reason) => (Position::at(0), Some(reason)),
    };
    let mut types = Types::of(sources, id)?;
    let stored: Vec<(usize, &Variable)> = stored(contract).collect();
    let mut kinds = Vec::new();
    for (_, variable) in &stored {
        match types.resolve(&variable.kind) {
            Ok(kind) => kinds.push(kind),
            Err(reason) => {
                unknown = Some(reason);
                break;
            }
        }
    }
    let mut out = ContractPacking {
        order: None,
        text: String::new(),
        unknown,
    };
    if stored.is_empty() || kinds.len() < stored.len() {
        return Ok(out);
    }
    let found = pack(&start, &kinds).ok_or_else(|| {
        crate::solidity::error(contract.span.line, "a struct that contains itself")
    })?;
    let source = sources.source(id);
    let declarations: Vec<String> = stored
        .iter()
        .map(|(_, v)| v.span.text(source).to_string())
        .collect();
    out.text = packing_text(&found, "The variables", &declarations);
    out.order = found
        .order
        .map(|order| order.into_iter().map(|index| stored[index].0).collect());
    Ok(out)
}

pub(super) fn struct_packing(
    sources: &Sources<'_>,
    id: Id,
    of: &Struct,
) -> ChainResult<Option<String>> {
    let mut types = Types::of(sources, id)?;
    let kinds: Result<Vec<Type>, _> = of
        .members
        .iter()
        .map(|(_, kind)| types.resolve(kind))
        .collect();
    let Ok(kinds) = kinds else { return Ok(None) };
    let declarations: Vec<String> = of
        .members
        .iter()
        .zip(&kinds)
        .map(|((name, _), kind)| {
            let kind = kind.name();
            let kind = kind
                .strip_prefix("struct ")
                .or(kind.strip_prefix("enum "))
                .or(kind.strip_prefix("contract "))
                .unwrap_or(&kind);
            format!("{kind} {name};")
        })
        .collect();
    Ok(pack(&Position::at(0), &kinds)
        .filter(|found| found.order.is_some())
        .map(|found| {
            packing_text(
                &found,
                &format!("The members of {}", of.name),
                &declarations,
            )
        }))
}

impl ContractGenerator {
    /// The storage layout of a contract: slot and byte of every variable, and
    /// the slots of its ERC-7201 namespaces.
    ///
    /// One version cannot collide with itself, so the report compares nothing
    /// with an earlier version; [`Self::generate_storage_upgrade_check`]
    /// does. It names the variables of a proxy that share slots with the
    /// implementation behind it, and namespaces at a wrong slot.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_not_configured`] recognises when the
    /// contract inherits from a source that is not part of it, and other
    /// errors for sources that are not Solidity.
    pub fn generate_storage_collision_check(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        self.solidity_reports("Storage collision detection")?;
        let found = StorageLayout::of(contract, &[])?;
        let sources = Sources::read([contract], "storage layout")?;
        let lineage = sources.lineage(sources.main(0)?)?;
        let functions = || {
            lineage
                .order
                .iter()
                .flat_map(|id| &sources.contract(*id).members.functions)
        };
        let is_proxy = functions().any(|f| f.kind == FunctionKind::Fallback)
            && functions().any(writes_any_slot);
        let mut report = heading("Storage Layout", contract);
        report.push_str(&format!("## Variables\n\n{}\n", describe(&found)));
        report.push_str("## Findings\n\n");
        if is_proxy && !found.variables.is_empty() {
            for v in &found.variables {
                report.push_str(&format!(
                    "- {}.{} is in slot {}: the contract runs the code of another contract, \
                     whose variable in that slot is the same storage\n",
                    v.contract, v.name, v.slot
                ));
            }
        } else if found.namespaces.iter().all(|n| n.wrong_slot.is_none()) {
            report.push_str("none within this version\n");
        } else {
            report.push_str("a namespace is at a wrong slot, see above\n");
        }
        report.push_str(
            "\n## Not Checked\n\n\
             This report knows one version of the contract. Whether a new version keeps the\n\
             variables of the old one in place is checked by `generate_storage_upgrade_check`,\n\
             which takes both.\n",
        );
        Ok(report)
    }

    /// Whether `new` can replace `old` behind a proxy without misreading its
    /// storage. `dependencies` are the sources of what the two import.
    ///
    /// The same check without the report is
    /// [`compare_storage`].
    ///
    /// # Errors
    ///
    /// As [`StorageLayout::of`].
    pub fn generate_storage_upgrade_check(
        &self,
        old: &GeneratedContract,
        new: &GeneratedContract,
        dependencies: &[GeneratedContract],
    ) -> ChainResult<String> {
        self.solidity_reports("Storage collision detection")?;
        let before = StorageLayout::of(old, dependencies)?;
        let after = StorageLayout::of(new, dependencies)?;
        let changes = compare_storage(&before, &after);
        let collisions = changes.iter().filter(|c| c.is_collision()).count();
        let list = |collision: bool| -> String {
            let lines: String = changes
                .iter()
                .filter(|c| c.is_collision() == collision)
                .map(|c| {
                    let what = format!("{:?}", c.kind).to_lowercase();
                    format!(
                        "- {what}: {}: {}\n",
                        comment(&c.variable),
                        comment(&c.detail)
                    )
                })
                .collect();
            if lines.is_empty() {
                "none\n".to_string()
            } else {
                lines
            }
        };
        let mut report = heading("Storage Upgrade Check", new);
        report.push_str(&format!(
            "Result: {}\n\n## Collisions\n\n{}\n## Other Changes\n\n{}\n",
            if collisions == 0 {
                "every variable of the old version keeps its place and type".to_string()
            } else {
                format!("{collisions} collisions, do not upgrade")
            },
            list(true),
            list(false)
        ));
        report.push_str(&format!(
            "## Old Layout\n\n{}\n## New Layout\n\n{}\n",
            describe(&before),
            describe(&after)
        ));
        report.push_str(
            "## Not Checked\n\n\
             Slots that the code computes in assembly, and the order of the values of an enum.\n",
        );
        Ok(report)
    }

    /// The source with a storage gap at the end of the contract, so that a
    /// later version can add variables without moving those of contracts that
    /// inherit from it.
    ///
    /// `gap_size` is the number of slots that the contract takes together
    /// with its gap (50 by convention): the gap is as much shorter as the
    /// contract has slots of its own.
    ///
    /// # Errors
    ///
    /// An error when the contract already has a gap or needs `gap_size` slots
    /// or more, when the size of its variables is not known, and for sources
    /// that are not Solidity.
    pub fn generate_storage_gaps(
        &self,
        contract: &GeneratedContract,
        gap_size: usize,
    ) -> ChainResult<String> {
        self.solidity_reports("Storage gaps")?;
        let sources = Sources::read([contract], "storage gaps")?;
        let id = sources.main(0)?;
        let target = sources.contract(id);
        if target
            .members
            .variables
            .iter()
            .any(|v| v.name.starts_with("__gap"))
        {
            return Err(ChainError::GenerationError(format!(
                "{} already has a storage gap",
                target.name
            )));
        }
        let mut types = Types::of(&sources, id)?;
        let kinds: Vec<Type> = stored(target)
            .map(|(_, v)| {
                types.resolve(&v.kind).map_err(|reason| {
                    ChainError::not_configured(format!("size of {}: {reason}", v.name))
                })
            })
            .collect::<ChainResult<_>>()?;
        let used = measure(&Position::at(0), kinds.iter()).ok_or_else(|| {
            crate::solidity::error(target.span.line, "a struct that contains itself")
        })?;
        let gap = BigInt::from(gap_size) - &used;
        if gap <= BigInt::from(0) {
            return Err(ChainError::GenerationError(format!(
                "{} takes {used} slots, which leaves no gap within {gap_size}",
                target.name
            )));
        }
        let mut out = contract.source[..target.close].trim_end().to_string();
        out.push_str(&format!(
            "\n\n    /// @dev Reserved for variables of later versions: with the {used} slots in use the\n    \
             /// contract takes {gap_size}. A new variable shortens the gap by the slots it needs.\n    \
             uint256[{gap}] private __gap;\n"
        ));
        out.push_str(&contract.source[target.close..]);
        Ok(out)
    }

    /// The slots that the variables of a contract take, and an order that
    /// takes fewer where there is one. The same for its structs.
    ///
    /// # Errors
    ///
    /// An error for sources that are not Solidity or cannot be read.
    pub fn generate_storage_packing_optimization(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        let sources = Sources::read([contract], "storage packing")?;
        let mut report = heading("Storage Packing", contract);
        for id in sources.ids() {
            let of = sources.contract(id);
            let found = contract_packing(&sources, id)?;
            let mut text = found.text;
            if let Some(reason) = found.unknown {
                text.push_str(&if text.is_empty() {
                    format!("Not measured: {reason}.\n\n")
                } else {
                    format!(
                        "Counted from an empty slot, because the start is not known: {reason}.\n\n"
                    )
                });
            }
            for declared in &of.members.structs {
                text.push_str(&struct_packing(&sources, id, declared)?.unwrap_or_default());
            }
            if !text.is_empty() {
                report.push_str(&format!("## {}\n\n{text}", of.name));
            }
        }
        if !report.contains("\n## ") {
            report.push_str("The source has no state variables.\n\n");
        }
        report.push_str(
            "A new order moves the variables. Do not change it in a new version of a contract\n\
             behind a proxy: `generate_storage_upgrade_check` would report every one of them.\n\
             Variables that are used together are cheapest in one slot, which this count does\n\
             not consider.\n",
        );
        Ok(report)
    }

    /// Refuses a generator for a target without Solidity sources.
    pub(super) fn solidity_reports(&self, what: &str) -> ChainResult<()> {
        super::super::only_solidity(self.platform, what)
    }
}
