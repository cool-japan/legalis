//! The size of a compiled contract, measured by a Solidity compiler.
//!
//! This crate has no compiler. [`SolidityCompiler`] is the interface of one,
//! and [`SolcCommand`] runs a `solc` of the user's with `--standard-json`,
//! without a shell and within a time limit.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::functions::ChainResult;
use super::ident::comment;
use super::process::{self, Program};
use super::types_19::{ChainError, GeneratedContract};

/// Largest runtime code of a contract on Ethereum, in bytes (EIP-170).
pub const MAX_RUNTIME_BYTES: usize = 24_576;
/// Largest creation code of a contract on Ethereum, in bytes (EIP-3860).
pub const MAX_CREATION_BYTES: usize = 49_152;
/// Longest answer of a compiler that is read.
pub const MAX_ANSWER_BYTES: u64 = 64 * 1024 * 1024;

/// How to compile.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CompilerSettings {
    /// The `runs` of the optimizer, `None` to switch it off.
    pub optimizer_runs: Option<u32>,
    /// Compile through the intermediate language Yul.
    pub via_ir: bool,
    /// Leave out the texts of `require` and `revert`.
    pub strip_revert_texts: bool,
}

impl CompilerSettings {
    /// The optimizer with the given number of runs.
    #[must_use]
    pub fn optimized(runs: u32) -> Self {
        Self {
            optimizer_runs: Some(runs),
            via_ir: false,
            strip_revert_texts: false,
        }
    }

    /// The compiler without its optimizer.
    #[must_use]
    pub fn unoptimized() -> Self {
        Self {
            optimizer_runs: None,
            ..Self::optimized(0)
        }
    }

    /// The same, through Yul.
    #[must_use]
    pub fn through_ir(mut self) -> Self {
        self.via_ir = true;
        self
    }

    /// The same, without the texts of `require` and `revert`.
    #[must_use]
    pub fn without_revert_texts(mut self) -> Self {
        self.strip_revert_texts = true;
        self
    }
}

/// The code of one contract.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CompiledSize {
    /// The name of the contract in the source.
    pub contract: String,
    /// Length of the code on the chain, 0 for interfaces and abstract
    /// contracts.
    pub runtime_bytes: usize,
    /// Length of the code that creates it, without constructor arguments.
    pub creation_bytes: usize,
}

impl CompiledSize {
    /// A size measured by an own [`SolidityCompiler`].
    #[must_use]
    pub fn new(contract: impl Into<String>, runtime_bytes: usize, creation_bytes: usize) -> Self {
        Self {
            contract: contract.into(),
            runtime_bytes,
            creation_bytes,
        }
    }

    /// Whether Ethereum accepts the contract (EIP-170 and EIP-3860).
    #[must_use]
    pub fn fits(&self) -> bool {
        self.runtime_bytes <= MAX_RUNTIME_BYTES && self.creation_bytes <= MAX_CREATION_BYTES
    }
}

/// A compiler for Solidity.
pub trait SolidityCompiler {
    /// The name that a report gives the compiler.
    fn name(&self) -> &str;

    /// The sizes of the contracts in the source of `contract`, without those
    /// that it imports.
    ///
    /// # Errors
    ///
    /// An error when the source does not compile.
    fn sizes(
        &self,
        contract: &GeneratedContract,
        settings: &CompilerSettings,
    ) -> ChainResult<Vec<CompiledSize>>;

    /// The gas that the compiler expects the contracts in the source of
    /// `contract` to need, without those that it imports.
    ///
    /// # Errors
    ///
    /// An error when the source does not compile, and, unless a compiler has
    /// its own version of this function, always one that
    /// [`ChainError::is_unsupported`] recognises.
    fn gas(
        &self,
        contract: &GeneratedContract,
        settings: &CompilerSettings,
    ) -> ChainResult<Vec<CompiledGas>> {
        let _ = (contract, settings);
        Err(ChainError::unsupported(format!(
            "gas estimates of the compiler {}",
            self.name()
        )))
    }
}

/// The gas that a compiler expects one contract to need: an upper bound for
/// each, or `None` where it finds none, as for loops and texts of any length.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CompiledGas {
    /// The name of the contract in the source.
    pub contract: String,
    /// To store the code on the chain.
    pub code_deposit: Option<u64>,
    /// To run the constructor.
    pub construction: Option<u64>,
    /// By the signature of each function that can be called, without the
    /// 21000 of a transaction and the price of its data.
    pub functions: Vec<(String, Option<u64>)>,
}

impl CompiledGas {
    /// Estimates of an own [`SolidityCompiler`].
    #[must_use]
    pub fn new(
        contract: impl Into<String>,
        code_deposit: Option<u64>,
        construction: Option<u64>,
        functions: Vec<(String, Option<u64>)>,
    ) -> Self {
        Self {
            contract: contract.into(),
            code_deposit,
            construction,
            functions,
        }
    }
}

const ROLE: &str = "Solidity compiler";
const FILE: &str = "contract.sol";

fn failed(what: &str) -> ChainError {
    process::failed(ROLE, what)
}

/// A `solc` that the user installed.
#[derive(Debug, Clone)]
pub struct SolcCommand {
    program: PathBuf,
    base_path: Option<PathBuf>,
    include_paths: Vec<PathBuf>,
    remappings: Vec<String>,
    timeout: Duration,
}

impl SolcCommand {
    /// The compiler behind `program`.
    #[must_use]
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            base_path: None,
            include_paths: Vec::new(),
            remappings: Vec::new(),
            timeout: Duration::from_secs(120),
        }
    }

    /// A compiler from an optional setting.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_not_configured`] recognises when
    /// `program` is `None`.
    pub fn from_config(program: Option<PathBuf>) -> ChainResult<Self> {
        program
            .map(Self::new)
            .ok_or_else(|| ChainError::not_configured("Solidity compiler (a solc program)"))
    }

    /// The folder where imports are looked up first (`--base-path`).
    #[must_use]
    pub fn with_base_path(mut self, folder: impl Into<PathBuf>) -> Self {
        self.base_path = Some(folder.into());
        self
    }

    /// Further folders for imports, for example `node_modules`
    /// (`--include-path`). They need a base path.
    #[must_use]
    pub fn with_include_paths(mut self, folders: Vec<PathBuf>) -> Self {
        self.include_paths = folders;
        self
    }

    /// Remappings such as `@openzeppelin/=lib/openzeppelin/`.
    #[must_use]
    pub fn with_remappings(mut self, remappings: Vec<String>) -> Self {
        self.remappings = remappings;
        self
    }

    /// Time for one compilation.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The program.
    #[must_use]
    pub fn program(&self) -> &Path {
        &self.program
    }

    fn arguments(&self) -> ChainResult<Vec<String>> {
        let text = |path: &Path| {
            path.to_str()
                .map(ToString::to_string)
                .ok_or_else(|| failed("a folder whose name is not Unicode"))
        };
        let mut out = vec!["--standard-json".to_string()];
        if let Some(base) = &self.base_path {
            out.extend(["--base-path".to_string(), text(base)?]);
        } else if !self.include_paths.is_empty() {
            return Err(failed("include paths need a base path"));
        }
        for folder in &self.include_paths {
            out.extend(["--include-path".to_string(), text(folder)?]);
        }
        Ok(out)
    }

    fn request(&self, source: &str, settings: &CompilerSettings, outputs: &[&str]) -> Value {
        json!({
            "language": "Solidity",
            "sources": { FILE: { "content": source } },
            "settings": {
                "remappings": self.remappings,
                "optimizer": {
                    "enabled": settings.optimizer_runs.is_some(),
                    "runs": settings.optimizer_runs.unwrap_or(200),
                },
                "viaIR": settings.via_ir,
                "debug": {
                    "revertStrings": if settings.strip_revert_texts { "strip" } else { "default" },
                },
                "outputSelection": {
                    FILE: { "*": outputs },
                },
            },
        })
    }

    fn run(
        &self,
        contract: &GeneratedContract,
        settings: &CompilerSettings,
        outputs: &[&str],
    ) -> ChainResult<Vec<u8>> {
        let request = self
            .request(&contract.source, settings, outputs)
            .to_string();
        Program {
            role: ROLE,
            path: &self.program,
            arguments: &self.arguments()?,
            timeout: self.timeout,
            limit: MAX_ANSWER_BYTES,
        }
        .run(request.into_bytes())
    }
}

impl SolidityCompiler for SolcCommand {
    fn name(&self) -> &str {
        self.program
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("solc")
    }

    fn sizes(
        &self,
        contract: &GeneratedContract,
        settings: &CompilerSettings,
    ) -> ChainResult<Vec<CompiledSize>> {
        let outputs = ["evm.bytecode.object", "evm.deployedBytecode.object"];
        read_answer(&self.run(contract, settings, &outputs)?)
    }

    fn gas(
        &self,
        contract: &GeneratedContract,
        settings: &CompilerSettings,
    ) -> ChainResult<Vec<CompiledGas>> {
        read_gas(&self.run(contract, settings, &["evm.gasEstimates"])?)
    }
}

/// The contracts in the output of `solc --standard-json`.
fn read_contracts(answer: &[u8]) -> ChainResult<serde_json::Map<String, Value>> {
    let mut answer: Value =
        serde_json::from_slice(answer).map_err(|e| failed(&format!("no JSON answer: {e}")))?;
    // solc ends with success and reports errors in the answer.
    let errors: Vec<String> = answer["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["severity"] == "error")
        .map(|e| {
            let text = e["formattedMessage"].as_str().or(e["message"].as_str());
            text.unwrap_or("an error without a message")
                .chars()
                .take(300)
                .collect()
        })
        .take(3)
        .collect();
    if !errors.is_empty() {
        return Err(failed(&errors.join(" | ")));
    }
    match answer["contracts"][FILE].take() {
        Value::Object(all) if !all.is_empty() => Ok(all),
        _ => Err(failed("an answer without contracts")),
    }
}

/// Reads the gas estimates of `solc --standard-json`.
fn read_gas(answer: &[u8]) -> ChainResult<Vec<CompiledGas>> {
    let amount = |of: &Value, what: &str| match of.as_str() {
        Some("infinite") => Ok(None),
        Some(number) => number
            .parse()
            .map(Some)
            .map_err(|_| failed(&format!("the gas of {what} is '{number}'"))),
        None => Err(failed(&format!("an answer without the gas of {what}"))),
    };
    read_contracts(answer)?
        .iter()
        // Interfaces and abstract contracts have no estimates.
        .filter(|(_, of)| of["evm"]["gasEstimates"].is_object())
        .map(|(name, of)| {
            let of = &of["evm"]["gasEstimates"];
            let functions = of["external"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(signature, gas)| {
                    let signature = match signature.as_str() {
                        "" => "fallback or receive",
                        signature => signature,
                    };
                    Ok((signature.to_string(), amount(gas, signature)?))
                })
                .collect::<ChainResult<_>>()?;
            Ok(CompiledGas {
                contract: name.clone(),
                code_deposit: amount(&of["creation"]["codeDepositCost"], "the code")?,
                construction: amount(&of["creation"]["executionCost"], "the constructor")?,
                functions,
            })
        })
        .collect()
}

/// Reads the sizes in the output of `solc --standard-json`.
fn read_answer(answer: &[u8]) -> ChainResult<Vec<CompiledSize>> {
    read_contracts(answer)?
        .iter()
        .map(|(name, of)| {
            let size = |which: &str| {
                let code = of["evm"][which]["object"].as_str();
                // The place of a library address is as long as the address.
                code.filter(|code| code.len() % 2 == 0)
                    .map(|code| code.len() / 2)
                    .ok_or_else(|| failed(&format!("an answer without the {which} of {name}")))
            };
            Ok(CompiledSize {
                contract: name.clone(),
                runtime_bytes: size("deployedBytecode")?,
                creation_bytes: size("bytecode")?,
            })
        })
        .collect()
}

/// The report of
/// [`ContractGenerator::generate_contract_size_report`](crate::ContractGenerator::generate_contract_size_report).
pub(crate) fn size_report(
    contract: &GeneratedContract,
    compiler: &dyn SolidityCompiler,
) -> ChainResult<String> {
    let measured = |settings: &CompilerSettings| -> ChainResult<Vec<CompiledSize>> {
        let mut sizes = compiler.sizes(contract, settings)?;
        sizes.retain(|size| size.runtime_bytes > 0);
        if sizes.is_empty() {
            return Err(failed(
                "the source has only interfaces and abstract contracts, which have no code",
            ));
        }
        sizes.sort_by(|a, b| a.contract.cmp(&b.contract));
        Ok(sizes)
    };
    let usual = CompilerSettings::optimized(200);
    let sizes = measured(&usual)?;
    let mut out = format!(
        "# Contract Size\n\nContract: {}\nCompiler: {}\n\n\
         ## Limits\n\n\
         Measured with the optimizer at 200 runs. Ethereum accepts {MAX_RUNTIME_BYTES} bytes of\n\
         runtime code (EIP-170) and {MAX_CREATION_BYTES} bytes of creation code with the\n\
         constructor arguments (EIP-3860).\n\n\
         | Contract | Runtime | Left | Creation | Fits |\n\
         |----------|---------|------|----------|------|\n",
        comment(&contract.name),
        comment(compiler.name())
    );
    for size in &sizes {
        let left = MAX_RUNTIME_BYTES as i128 - size.runtime_bytes as i128;
        out.push_str(&format!(
            "| {} | {} | {left} | {} | {} |\n",
            comment(&size.contract),
            size.runtime_bytes,
            size.creation_bytes,
            if size.fits() { "yes" } else { "**no**" }
        ));
    }
    out.push_str("\n## Runtime Code under Other Settings\n\n| Settings |");
    for size in &sizes {
        out.push_str(&format!(" {} |", comment(&size.contract)));
    }
    out.push_str(&format!(
        "\n|----------|{}\n",
        "------|".repeat(sizes.len())
    ));
    for (name, settings) in [
        ("without the optimizer", CompilerSettings::unoptimized()),
        ("optimizer, 1 run", CompilerSettings::optimized(1)),
        ("optimizer, 200 runs", usual.clone()),
        (
            "optimizer, 1 run, through Yul (`viaIR`)",
            CompilerSettings::optimized(1).through_ir(),
        ),
        (
            "optimizer, 200 runs, no texts in `require` and `revert`",
            usual.without_revert_texts(),
        ),
    ] {
        out.push_str(&format!("| {name} |"));
        match measured(&settings) {
            Ok(others) => {
                for size in &sizes {
                    let found = others.iter().find(|o| o.contract == size.contract);
                    out.push_str(&found.map_or_else(
                        || " no code |".to_string(),
                        |other| format!(" {} |", other.runtime_bytes),
                    ));
                }
            }
            Err(e) => {
                let e: String = comment(&e.to_string()).chars().take(160).collect();
                out.push_str(&format!(" failed: {} |", e.replace('|', "/")));
            }
        }
        out.push('\n');
    }
    out.push_str(
        "\nThe last row is what custom errors could save at most: they replace the texts by four\n\
         bytes each. `generate_dead_code_elimination` lists what the source does not need.\n",
    );
    Ok(out)
}

#[cfg(test)]
mod tests;

/// The report of
/// [`ContractGenerator::generate_gas_report`](crate::ContractGenerator::generate_gas_report).
pub(crate) fn gas_report(
    contract: &GeneratedContract,
    compiler: &dyn SolidityCompiler,
) -> ChainResult<String> {
    let mut found = compiler.gas(contract, &CompilerSettings::optimized(200))?;
    if found.is_empty() {
        return Err(failed(
            "the source has only interfaces and abstract contracts, which have no code",
        ));
    }
    found.sort_by(|a, b| a.contract.cmp(&b.contract));
    let gas = |of: Option<u64>| of.map_or("no bound".to_string(), |gas| gas.to_string());
    let mut out = format!(
        "# Gas Estimation Report: {}\n\n\
         Compiler: {}, with the optimizer at 200 runs\n\n\
         These are the bounds that the compiler finds without running the contract. It finds none\n\
         where the gas depends on the state or the length of an argument. A transaction needs 21000\n\
         more, and the price of its data. Measure with `forge test --gas-report` or on a test\n\
         network before you rely on a number.\n",
        comment(&contract.name),
        comment(compiler.name()),
    );
    for of in &found {
        let total = of.code_deposit.zip(of.construction);
        let total = total.and_then(|(code, run)| code.checked_add(run));
        out.push_str(&format!(
            "\n## {}\n\n### Deployment\n\n| Item | Gas |\n|------|-----|\n\
             | Storing the code | {} |\n| Running the constructor | {} |\n| **Total** | {} |\n",
            comment(&of.contract),
            gas(of.code_deposit),
            gas(of.construction),
            gas(total)
        ));
        if !of.functions.is_empty() {
            out.push_str("\n### Function Calls\n\n| Function | Gas |\n|----------|-----|\n");
        }
        for (signature, amount) in &of.functions {
            out.push_str(&format!(
                "| `{}` | {} |\n",
                comment(signature),
                gas(*amount)
            ));
        }
    }
    Ok(out)
}

impl crate::ContractGenerator {
    /// What a contract needs gas for, as far as a compiler can tell: the
    /// deployment, and each function. See [`CompiledGas`].
    ///
    /// # Errors
    ///
    /// The errors of the compiler, and an unsupported error for a source that
    /// is not Solidity.
    pub fn generate_gas_report(
        &self,
        contract: &GeneratedContract,
        compiler: &dyn SolidityCompiler,
    ) -> ChainResult<String> {
        crate::solidity::check_language(contract, "gas estimates")?;
        gas_report(contract, compiler)
    }
}
