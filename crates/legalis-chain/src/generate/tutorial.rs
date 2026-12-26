//! A first use of a contract, step by step: the functions that its source
//! has, called with ethers 6.

use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::{checked_name, comment};
use crate::solidity::ast::{FunctionKind, Mutability, Parameter};
use crate::solidity::check_language;
use crate::solidity::interface::{Entry, interface};
use crate::solidity::scope::{Id, Sources, Type, Types};
use crate::types_19::{ChainError, GeneratedContract};

/// Most places of an array of a fixed length that are written out.
const MAX_PLACES: usize = 32;

/// A value of a type for ethers 6, `None` for a type that no function takes
/// from outside.
fn example(of: &Type) -> Option<String> {
    Some(match of {
        Type::Value { abi, .. } => match abi.as_deref()? {
            "bool" => "true".to_string(),
            "address" => "account.address".to_string(),
            kind if kind.starts_with("uint") || kind.starts_with("int") => "1n".to_string(),
            kind => {
                let bytes: usize = match kind.strip_prefix("bytes") {
                    Some(bytes) => bytes.parse().ok()?,
                    None if kind == "function" => 24,
                    None => return None,
                };
                format!("\"0x{}\"", "00".repeat(bytes))
            }
        },
        Type::Text("bytes") => "\"0x\"".to_string(),
        Type::Text(_) => "\"text\"".to_string(),
        Type::List(of) => format!("[{}]", example(of)?),
        Type::Array(of, length) => {
            let length = usize::try_from(length).ok().filter(|n| *n <= MAX_PLACES)?;
            format!("[{}]", vec![example(of)?; length].join(", "))
        }
        Type::Struct { members, .. } => {
            let members: Option<Vec<String>> =
                members.iter().map(|(_, member)| example(member)).collect();
            format!("[{}]", members?.join(", "))
        }
        Type::Mapping(..) | Type::Recursive(_) => return None,
    })
}

/// `/* name */ value` for each parameter.
fn arguments(kinds: &[Type], names: &[String]) -> Option<String> {
    let all: Option<Vec<String>> = kinds
        .iter()
        .enumerate()
        .map(|(at, kind)| {
            let value = example(kind)?;
            Some(match names.get(at).filter(|name| !name.is_empty()) {
                Some(name) => format!("/* {name} */ {value}"),
                None => value,
            })
        })
        .collect();
    Some(all?.join(", "))
}

fn names(of: &[Parameter]) -> Vec<String> {
    of.iter()
        .map(|p| p.name.clone().unwrap_or_default())
        .collect()
}

/// The constructor of a contract: names and types of its parameters.
fn constructor(sources: &Sources<'_>, id: Id) -> ChainResult<(Vec<String>, Vec<Type>)> {
    let found = sources
        .contract(id)
        .members
        .functions
        .iter()
        .find(|f| f.kind == FunctionKind::Constructor);
    let Some(found) = found else {
        return Ok((Vec::new(), Vec::new()));
    };
    let mut types = Types::of(sources, id)?;
    let kinds: Result<Vec<Type>, String> = found
        .parameters
        .iter()
        .map(|p| types.resolve(&p.kind).map_err(|reason| reason.to_string()))
        .collect();
    let kinds = kinds.map_err(|reason| {
        ChainError::GenerationError(format!(
            "a parameter of the constructor is unknown: {reason}"
        ))
    })?;
    Ok((names(&found.parameters), kinds))
}

/// The call of a function, or why there is none.
fn call(sources: &Sources<'_>, entry: &Entry) -> String {
    let declared = entry
        .function
        .map(|index| &sources.contract(entry.owner).members.functions[index]);
    let names = declared.map(|f| names(&f.parameters)).unwrap_or_default();
    let mut out = format!("// {}", entry.signature);
    let modifiers: Vec<&str> = declared
        .iter()
        .flat_map(|f| &f.modifiers)
        .map(|m| m.name.as_str())
        .collect();
    if !modifiers.is_empty() {
        out.push_str(&format!(", under {}", modifiers.join(", ")));
    }
    out.push('\n');
    let Some(mut given) = arguments(&entry.parameters, &names) else {
        out.push_str("// Its arguments are too long to write out here.\n");
        return out;
    };
    let function = format!("contract[\"{}\"]", entry.signature);
    match entry.mutability {
        Mutability::View | Mutability::Pure => {
            out.push_str(&format!("console.log(await {function}({given}));\n"));
        }
        mutability => {
            if mutability == Mutability::Payable {
                if !given.is_empty() {
                    given.push_str(", ");
                }
                given.push_str("{ value: 1n }");
            }
            out.push_str(&format!("await (await {function}({given})).wait();\n"));
        }
    }
    out
}

fn section(title: &str, about: &str, calls: &[String]) -> String {
    if calls.is_empty() {
        return format!("## {title}\n\nThe source has no such function.\n\n");
    }
    format!(
        "## {title}\n\n{about}\n\n```javascript\n{}```\n\n",
        calls.join("\n")
    )
}

impl ContractGenerator {
    /// Generates a tutorial for a Solidity contract: how it is deployed, and
    /// a call of each function that its source has, for the console of
    /// Hardhat 2 with ethers 6. The arguments are examples of the right type,
    /// not values that the contract accepts.
    ///
    /// # Errors
    ///
    /// An unsupported error for other languages, and an error for a source
    /// that cannot be read, that has nothing to deploy, and for a name that is
    /// no identifier.
    pub fn generate_interactive_tutorial(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        checked_name("contract name", &contract.name)?;
        check_language(contract, "tutorial")?;
        let sources = Sources::read([contract], "a tutorial")?;
        let id = sources.main(0)?;
        let name = &sources.contract(id).name;
        if sources.contract(id).kind != crate::solidity::ast::ContractKind::Contract {
            return Err(ChainError::GenerationError(format!(
                "{name} is not a contract that can be deployed"
            )));
        }
        let (names, kinds) = constructor(&sources, id)?;
        let given = arguments(&kinds, &names).ok_or_else(|| {
            ChainError::GenerationError("the arguments of the constructor are too long".to_string())
        })?;
        let found = interface(&sources, id)?;
        let is_read = |e: &&Entry| matches!(e.mutability, Mutability::View | Mutability::Pure);
        let (reads, writes): (Vec<&Entry>, Vec<&Entry>) = found.entries.iter().partition(is_read);
        let calls = |all: &[&Entry]| -> Vec<String> {
            all.iter().map(|entry| call(&sources, entry)).collect()
        };
        let constructor = if given.is_empty() {
            "The constructor takes no arguments.".to_string()
        } else {
            "The constructor takes the arguments below: put in your own.".to_string()
        };
        let mut out = format!(
            r#"# Tutorial: {name}

Every value below is an example of the right type. Replace it by one that makes sense for the
contract: a call that the contract refuses fails with its reason.

## Step 1: Set Up

A folder with Node.js 20 or later:

```bash
npm install --save-dev "hardhat@^2" "@nomicfoundation/hardhat-toolbox@^5" @openzeppelin/contracts@^5
```

Put `require("@nomicfoundation/hardhat-toolbox");` into `hardhat.config.js` with the version of the
compiler, save the contract as `contracts/{name}.sol`, and open a console on a local chain, whose
accounts have ether for tests:

```bash
npx hardhat compile
npx hardhat console
```

## Step 2: Deploy

{constructor}

```javascript
const [account] = await ethers.getSigners();
const contract = await ethers.deployContract("{name}", [{given}]);
await contract.waitForDeployment();
console.log(await contract.getAddress());
```

"#
        );
        out.push_str(&section(
            "Step 3: Read",
            "These functions change nothing, and cost nothing when they are called from outside.",
            &calls(&reads),
        ));
        out.push_str(&section(
            "Step 4: Change",
            "Each of these is a transaction, which costs gas.",
            &calls(&writes),
        ));
        let events: Vec<String> = sources
            .lineage(id)?
            .order
            .iter()
            .flat_map(|owner| &sources.contract(*owner).members.events)
            .map(|(event, _, _)| {
                format!(
                    "console.log(await contract.queryFilter(contract.getEvent(\"{event}\")));\n"
                )
            })
            .collect();
        if !events.is_empty() {
            out.push_str(&section(
                "Step 5: Look at the Events",
                "What the calls left in the log of the chain.",
                &events,
            ));
        }
        if !found.unknown.is_empty() {
            let unknown: Vec<String> = found.unknown.iter().map(|u| comment(u)).collect();
            out.push_str(&format!(
                "Not shown, because it is not in the source that was given: {}.\n",
                unknown.join("; ")
            ));
        }
        Ok(out.trim_end().to_string() + "\n")
    }
}
