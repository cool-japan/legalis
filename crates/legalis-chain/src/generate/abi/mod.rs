//! The JSON ABI of a generated contract, read from its source, so that it
//! has what the contract has and nothing else.
//!
//! Solidity is read with [`crate::solidity`]. What a contract inherits from
//! OpenZeppelin is taken from `openzeppelin.sol`, which holds the interfaces
//! of version 5.6. The errors that a library reverts with are not listed.

#[cfg(test)]
mod tests;
mod vyper;

use serde_json::{Map, Value, json};

use crate::functions::ChainResult;
use crate::solidity::ast::{Function, FunctionKind, Mutability, Parameter, TypeName};
use crate::solidity::interface::interface;
use crate::solidity::scope::{Id, Sources, Type, Types, Unknown};
use crate::types_19::{ChainError, GeneratedContract, TargetPlatform};

const OPENZEPPELIN: &str = include_str!("openzeppelin.sol");

/// The ABI of the contract `name` of `source` as JSON.
///
/// # Errors
///
/// An error for a source that cannot be read, and for a base or a type that
/// is neither in it nor in `openzeppelin.sol`: an ABI is complete or none.
pub(crate) fn of(source: &str, name: &str, platform: TargetPlatform) -> ChainResult<String> {
    let entries = if platform == TargetPlatform::Vyper {
        vyper::entries(source)?
    } else {
        solidity(source, name, platform)?
    };
    Ok(format!("{:#}", Value::Array(entries)))
}

/// `contract` with the ABI of its source.
///
/// # Errors
///
/// As [`of`].
pub(crate) fn described(
    name: String,
    source: String,
    platform: TargetPlatform,
) -> ChainResult<GeneratedContract> {
    let abi = of(&source, &name, platform)?;
    Ok(super::contract(name, source, platform, Some(abi)))
}

fn unknown(name: &str, why: &Unknown) -> ChainError {
    ChainError::GenerationError(format!("no ABI for {name}: {why}"))
}

fn solidity(source: &str, name: &str, platform: TargetPlatform) -> ChainResult<Vec<Value>> {
    let units = [
        (name, source, platform),
        ("OpenZeppelin", OPENZEPPELIN, TargetPlatform::Solidity),
    ]
    .map(|(name, source, platform)| {
        super::contract(name.to_string(), source.to_string(), platform, None)
    });
    let sources = Sources::read(&units, "an ABI")?;
    let main = sources.main(0)?;
    let known = interface(&sources, main)?;
    if let Some(why) = known.unknown.first() {
        return Err(unknown(name, why));
    }
    let refuse = |why: Unknown| unknown(name, &why);
    let mut out = Vec::new();
    let constructor = sources.contract(main).members.functions.iter();
    for function in constructor.filter(|f| f.kind == FunctionKind::Constructor) {
        let inputs = parameters(&mut Types::of(&sources, main)?, &function.parameters, false);
        out.push(json!({
            "type": "constructor",
            "inputs": inputs.map_err(refuse)?,
            "stateMutability": mutability(function.mutability),
        }));
    }
    for entry in &known.entries {
        let members = &sources.contract(entry.owner).members;
        let mut types = Types::of(&sources, entry.owner)?;
        let (inputs, outputs) = match entry.function {
            Some(index) => {
                let function = &members.functions[index];
                (
                    parameters(&mut types, &function.parameters, false).map_err(refuse)?,
                    parameters(&mut types, &function.returns, false).map_err(refuse)?,
                )
            }
            None => {
                let variable = members
                    .variables
                    .iter()
                    .find(|v| v.name == entry.name)
                    .ok_or_else(|| refuse(format!("{} has no declaration", entry.name)))?;
                let kind = types.resolve(&variable.kind).map_err(refuse)?;
                getter(kind, &variable.kind).map_err(refuse)?
            }
        };
        out.push(json!({
            "type": "function",
            "name": entry.name,
            "inputs": inputs,
            "outputs": outputs,
            "stateMutability": mutability(entry.mutability),
        }));
    }
    let order = sources.lineage(main)?.order;
    out.extend(without_name(&sources, &order));
    for id in order {
        let members = &sources.contract(id).members;
        let mut types = Types::of(&sources, id)?;
        for (event, all) in [(true, &members.events), (false, &members.errors)] {
            for (name, declared, _) in all {
                let mut entry = Map::new();
                entry.insert("type".into(), json!(if event { "event" } else { "error" }));
                entry.insert("name".into(), json!(name));
                let inputs = parameters(&mut types, declared, event).map_err(refuse)?;
                entry.insert("inputs".into(), Value::Array(inputs));
                if event {
                    entry.insert("anonymous".into(), json!(false));
                }
                let entry = Value::Object(entry);
                if !out.contains(&entry) {
                    out.push(entry);
                }
            }
        }
    }
    Ok(out)
}

/// `receive` and `fallback`, the most derived one of each.
fn without_name(sources: &Sources<'_>, order: &[Id]) -> Vec<Value> {
    [
        (FunctionKind::Receive, "receive"),
        (FunctionKind::Fallback, "fallback"),
    ]
    .into_iter()
    .filter_map(|(kind, name)| {
        let found: Option<&Function> = order
            .iter()
            .flat_map(|id| &sources.contract(*id).members.functions)
            .find(|f| f.kind == kind);
        found.map(|f| json!({ "type": name, "stateMutability": mutability(f.mutability) }))
    })
    .collect()
}

fn mutability(mutability: Mutability) -> &'static str {
    match mutability {
        Mutability::Pure => "pure",
        Mutability::View => "view",
        Mutability::Nonpayable => "nonpayable",
        Mutability::Payable => "payable",
    }
}

fn parameters(
    types: &mut Types<'_, '_>,
    declared: &[Parameter],
    event: bool,
) -> Result<Vec<Value>, Unknown> {
    declared
        .iter()
        .map(|parameter| {
            let name = parameter.name.as_deref().unwrap_or_default();
            let mut out = value(name, &types.resolve(&parameter.kind)?)?;
            if event {
                out.insert("indexed".into(), json!(parameter.indexed));
            }
            Ok(Value::Object(out))
        })
        .collect()
}

/// A value of the ABI. Structs are tuples with components.
fn value(name: &str, kind: &Type) -> Result<Map<String, Value>, Unknown> {
    let mut out = Map::new();
    out.insert("name".into(), json!(name));
    match kind {
        Type::List(of) | Type::Array(of, _) => {
            let mut inner = value("", of)?;
            let length = match kind {
                Type::Array(_, length) => length.to_string(),
                _ => String::new(),
            };
            let of = inner
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default();
            out.insert("type".into(), json!(format!("{of}[{length}]")));
            if let Some(components) = inner.remove("components") {
                out.insert("components".into(), components);
            }
        }
        Type::Struct { members, .. } => {
            out.insert("type".into(), json!("tuple"));
            let components = members
                .iter()
                .map(|(name, member)| value(name, member).map(Value::Object))
                .collect::<Result<Vec<_>, _>>()?;
            out.insert("components".into(), Value::Array(components));
        }
        _ => {
            let kind = kind
                .abi()
                .ok_or_else(|| format!("{} has no external form", kind.name()))?;
            out.insert("type".into(), json!(kind));
        }
    }
    Ok(out)
}

/// Inputs and outputs of the getter of a public variable, with the names that
/// its mappings give. A struct is returned member by member, without its
/// mappings and arrays.
fn getter(mut kind: Type, mut declared: &TypeName) -> Result<(Vec<Value>, Vec<Value>), Unknown> {
    let mut inputs = Vec::new();
    let mut of_value = "";
    loop {
        let mut of_key = "";
        match declared {
            TypeName::Mapping(_, inner, [key, value]) => {
                of_key = key.as_deref().unwrap_or_default();
                of_value = value.as_deref().unwrap_or_default();
                declared = inner;
            }
            TypeName::Array(inner, _) => declared = inner,
            _ => {}
        }
        match kind {
            Type::Mapping(key, of) => {
                inputs.push(Value::Object(value(of_key, &key)?));
                kind = *of;
            }
            Type::List(of) | Type::Array(of, _) => {
                inputs.push(json!({ "name": "", "type": "uint256" }));
                kind = *of;
            }
            Type::Struct { members, .. } => {
                let outputs = members
                    .iter()
                    .filter(|(_, m)| {
                        !matches!(m, Type::Mapping(..) | Type::List(_) | Type::Array(..))
                    })
                    .map(|(name, member)| value(name, member).map(Value::Object))
                    .collect::<Result<_, _>>()?;
                return Ok((inputs, outputs));
            }
            other => return Ok((inputs, vec![Value::Object(value(of_value, &other)?)])),
        }
    }
}
