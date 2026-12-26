//! Suites for Hardhat that a developer runs beside the tests of a rule: what
//! the compiler makes of a source, the deployment, the gas, and the
//! security properties that the source shows.
//!
//! Every test calls functions that the contract has, with facts that its
//! rule accepts or misses. A property that a contract does not have gets a
//! comment instead of a test. The suites are for Hardhat 2 with ethers 6,
//! for contracts in Solidity and in Vyper.

use num_bigint::BigInt;
use serde_json::Value as Json;

use super::examples::{Example, Value, holds};
use super::subject::{Record, Rule, Subject};
use super::suite::{REFUSAL, cases, hardhat_ask, rule_in_solidity, vyper_function, without_cases};
use super::{PropertyTestOptions, suite};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::generate::abi;
use crate::ident::{checked_name, quoted};
use crate::types_19::{ChainError, GeneratedContract, TargetPlatform};

/// Most bytes of the code of a contract (EIP-170).
const MAX_CODE: usize = 24_576;

/// A function that nobody but the owner may call.
struct Guarded {
    signature: String,
    types: Vec<String>,
    /// The text of the refusal as a JavaScript literal, when it is certain.
    refusal: Option<String>,
}

/// What a suite needs to know about a contract, in either language.
struct Target {
    name: String,
    vyper: bool,
    owned: bool,
    /// The signatures of all functions that the source shows, and whether
    /// these are all there are.
    functions: Vec<String>,
    complete: bool,
    /// Variables that can be read without a parameter.
    getters: Vec<String>,
    /// The signature of the check, and its rule where it is known.
    check: Option<String>,
    rule: Option<Rule>,
    /// The signature of the function that applies the effect.
    apply: Option<(String, Record)>,
    refuses_nobody: bool,
    guarded: Vec<Guarded>,
    /// Functions that change something, but for the check.
    actions: Vec<String>,
    sends_ether: bool,
    constructor_takes_arguments: bool,
    has_initializer: bool,
}

impl Target {
    fn read(contract: &GeneratedContract) -> ChainResult<Self> {
        if contract.platform == TargetPlatform::Vyper {
            Self::vyper(contract)
        } else {
            Self::solidity(contract)
        }
    }

    fn solidity(contract: &GeneratedContract) -> ChainResult<Self> {
        let subject = Subject::read(contract, &PropertyTestOptions::default())?;
        let getters = subject
            .entries
            .iter()
            .filter(|e| e.function.is_none() && e.signature.ends_with("()"))
            .map(|e| e.signature.clone())
            .collect();
        Ok(Self {
            vyper: false,
            owned: subject.has_owner,
            functions: subject
                .entries
                .iter()
                .map(|e| e.signature.clone())
                .collect(),
            complete: subject.bases_are_known,
            getters,
            check: subject.check.as_ref().map(|c| c.signature.clone()),
            apply: subject
                .effect
                .as_ref()
                .map(|e| ("applyEffect(address)".to_string(), e.record)),
            refuses_nobody: contract
                .source
                .contains("require(beneficiary != address(0), \"Invalid beneficiary\")"),
            guarded: subject
                .guarded()
                .map(|call| Guarded {
                    signature: call.signature.clone(),
                    types: call.types.clone(),
                    refusal: call.refusal.clone().filter(|text| text.starts_with('"')),
                })
                .collect(),
            actions: subject
                .actions
                .iter()
                .map(|c| c.signature.clone())
                .chain(subject.skipped.iter().cloned())
                .collect(),
            sends_ether: subject.sends_ether,
            constructor_takes_arguments: subject.constructor_arguments().is_err(),
            has_initializer: subject.upgradeable.is_some(),
            name: subject.name,
            rule: subject.rule,
        })
    }

    fn vyper(contract: &GeneratedContract) -> ChainResult<Self> {
        checked_name("contract", &contract.name)?;
        let source = contract.source.as_str();
        let entries: Vec<Json> =
            serde_json::from_str(&abi::of(source, &contract.name, TargetPlatform::Vyper)?)
                .map_err(|e| ChainError::GenerationError(e.to_string()))?;
        let mut functions = Vec::new();
        let mut getters = Vec::new();
        let mut guarded = Vec::new();
        let mut actions = Vec::new();
        for entry in entries.iter().filter(|e| e["type"] == "function") {
            let name = entry["name"].as_str().unwrap_or_default();
            let types: Vec<String> = entry["inputs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|input| input["type"].as_str().map(str::to_string))
                .collect();
            let signature = format!("{name}({})", types.join(","));
            functions.push(signature.clone());
            let Some((_, body)) = vyper_function(source, name) else {
                if types.is_empty() {
                    getters.push(signature);
                }
                continue;
            };
            if matches!(entry["stateMutability"].as_str(), Some("view" | "pure"))
                || name == "check_eligibility"
            {
                continue;
            }
            actions.push(signature.clone());
            let first = body
                .iter()
                .find(|line| !line.is_empty() && !line.starts_with(['#', '"']));
            if let Some(rest) =
                first.and_then(|line| line.strip_prefix("assert msg.sender == self.owner"))
            {
                guarded.push(Guarded {
                    signature,
                    types,
                    refusal: rest
                        .strip_prefix(", ")
                        .filter(|text| text.starts_with('"') && text.ends_with('"'))
                        .map(str::to_string),
                });
            }
        }
        let has = |signature: &str| functions.iter().any(|f| f == signature);
        let constructor = vyper_function(source, "__init__");
        let owned = has("owner()")
            && constructor
                .as_ref()
                .is_some_and(|(_, body)| body.contains(&"self.owner = msg.sender"));
        let apply = "apply_effect(address)";
        let record = if has("paid(address)") && has("PAYMENT()") {
            Some(Record::PaidCoin)
        } else if has("paid(address)") && has("payment_amount()") {
            Some(Record::PaidToken)
        } else if has("effect_applied(address)") {
            Some(Record::Flag("effect_applied"))
        } else if has("eligible(address)") {
            Some(Record::Flag("eligible"))
        } else {
            None
        };
        let read = rule_in_solidity(contract)
            .map(|c| Subject::read(&c, &PropertyTestOptions::default()))
            .transpose()?;
        Ok(Self {
            name: contract.name.clone(),
            vyper: true,
            check: functions
                .iter()
                .find(|f| f.starts_with("check_eligibility("))
                .cloned(),
            rule: read.and_then(|subject| subject.rule),
            apply: record
                .filter(|_| owned && guarded.iter().any(|g| g.signature == apply))
                .map(|record| (apply.to_string(), record)),
            refuses_nobody: source
                .contains("assert beneficiary != empty(address), \"Invalid beneficiary\""),
            guarded: if owned { guarded } else { Vec::new() },
            owned,
            functions,
            complete: true,
            getters,
            actions,
            sends_ether: ["raw_call(", "send("].iter().any(|c| source.contains(c)),
            constructor_takes_arguments: constructor
                .is_some_and(|(parameters, _)| !parameters.trim().is_empty()),
            has_initializer: false,
        })
    }

    /// Everything before the first test: the libraries and, for a suite that
    /// deploys the contract, how it does that.
    fn head(&self, title: &str, suite: &str, deploys: bool) -> ChainResult<String> {
        let name = &self.name;
        let vyper = if self.vyper {
            "//   and for Vyper: npm install --save-dev @nomiclabs/hardhat-vyper@3\n"
        } else {
            ""
        };
        let mut out = format!(
            "// {title} for {name}, derived from its source.\n\
             // Needs: npm install --save-dev hardhat@2 @nomicfoundation/hardhat-toolbox@hh2\n{vyper}\
             // Run with: npx hardhat test\n\
             const {{ expect }} = require(\"chai\");\n"
        );
        if deploys {
            if self.has_initializer {
                return Err(ChainError::unsupported(format!(
                    "a hardhat suite that deploys {name}, which has an initializer; \
                     generate_property_tests writes tests for it"
                )));
            }
            if self.constructor_takes_arguments {
                return Err(ChainError::not_configured(format!(
                    "the arguments of the constructor of {name}; generate_test_suite_with takes them"
                )));
            }
            out.push_str(&format!(
                "const {{ ethers }} = require(\"hardhat\");\n\
                 {HELPERS}\n\n\
                 describe(\"{name} {suite}\", function () {{\n  \
                 async function deploy() {{\n    \
                 const [owner, stranger, beneficiary] = await ethers.getSigners();\n    \
                 const ContractFactory = await ethers.getContractFactory(\"{name}\");\n    \
                 const contract = await ContractFactory.deploy();\n    \
                 await contract.waitForDeployment();\n    \
                 return {{ ContractFactory, contract, owner, stranger, beneficiary }};\n  }}\n"
            ));
        } else {
            out.push_str(&format!(
                "const {{ artifacts, ethers }} = require(\"hardhat\");\n\n\
                 describe(\"{name} {suite}\", function () {{\n"
            ));
        }
        Ok(out)
    }

    /// The signature of the check, its rule and its cases.
    fn cases(&self) -> Option<(&str, &Rule, suite::Cases)> {
        let rule = self.rule.as_ref()?;
        Some((self.check.as_deref()?, rule, cases(rule)?))
    }

    /// Why the check has no test.
    fn no_cases(&self) -> String {
        if self.check.is_some() {
            without_cases(self.rule.as_ref(), "  //")
        } else {
            "  // Not tested: a check of facts. The contract has none.\n".to_string()
        }
    }
}

/// The import of the helpers; [`finished`] leaves out those without a use.
const HELPERS: &str =
    "const { loadFixture, setCode, time } = require(\"@nomicfoundation/hardhat-network-helpers\");";

/// The end of a suite that deploys the contract.
fn finished(suite: String) -> String {
    let used: Vec<&str> = [
        ("loadFixture", "loadFixture(deploy)"),
        ("setCode", "setCode("),
        ("time", "time."),
    ]
    .into_iter()
    .filter(|(_, call)| suite.contains(call))
    .map(|(name, _)| name)
    .collect();
    let import = HELPERS.replace("loadFixture, setCode, time", &used.join(", "));
    format!("{}}});\n", suite.replace(HELPERS, &import))
}

/// `it("title", ...)` with the lines of `body`.
fn test(title: &str, body: &str) -> String {
    let title = quoted(title);
    format!("\n  it(\"{title}\", async function () {{\n{body}  }});\n")
}

/// A value of an ABI type in JavaScript, where `stranger` is an account.
fn sample(kind: &str) -> Option<String> {
    Some(match kind {
        "address" => "stranger.address".to_string(),
        "bool" => "true".to_string(),
        "string" => "\"sample\"".to_string(),
        "bytes" => "\"0x01\"".to_string(),
        kind if kind.ends_with(']') => {
            let (of, size) = kind.strip_suffix(']')?.rsplit_once('[')?;
            let size = if size.is_empty() {
                1
            } else {
                size.parse().ok()?
            };
            format!("[{}]", vec![sample(of)?; size].join(", "))
        }
        kind if kind.starts_with("uint") || kind.starts_with("int") => "1n".to_string(),
        kind if kind.starts_with("bytes") => {
            format!("\"0x{}\"", "01".repeat(kind[5..].parse().ok()?))
        }
        _ => return None,
    })
}

fn compilation(target: &Target) -> ChainResult<String> {
    let name = &target.name;
    let mut out = target.head("Compilation test suite", "Compilation Tests", false)?;
    out.push_str(&test(
        "should compile to code that a chain accepts",
        &format!(
            "    const artifact = await artifacts.readArtifact(\"{name}\");\n    \
             const size = (artifact.deployedBytecode.length - 2) / 2;\n    \
             expect(size).to.be.greaterThan(0);\n    \
             // EIP-170 limits the code of a contract\n    \
             expect(size).to.be.at.most({MAX_CODE});\n"
        ),
    ));
    if !target.functions.is_empty() {
        let list: String = target
            .functions
            .iter()
            .map(|f| format!("      \"{f}\",\n"))
            .collect();
        let others = if target.complete {
            "    // and no others\n    \
             const found = artifact.abi.filter((entry) => entry.type === \"function\");\n    \
             expect(found.length).to.equal(wanted.length);\n"
        } else {
            "    // It also has those of its bases, which are not in the source\n"
        };
        out.push_str(&test(
            "should have the functions of the source",
            &format!(
                "    const artifact = await artifacts.readArtifact(\"{name}\");\n    \
                 const abi = new ethers.Interface(artifact.abi);\n    \
                 const wanted = [\n{list}    ];\n    \
                 for (const signature of wanted) {{\n      \
                 expect(abi.getFunction(signature), signature).to.not.equal(null);\n    }}\n{others}"
            ),
        ));
    }
    out.push_str("});\n");
    Ok(out)
}

fn deployment(target: &Target) -> ChainResult<String> {
    let mut out = target.head(
        "Deployment simulation test suite",
        "Deployment Simulation",
        true,
    )?;
    out.push_str(&test(
        "should deploy code that is not empty",
        "    const { contract } = await loadFixture(deploy);\n    \
         expect(await contract.getDeployedCode()).to.not.equal(null);\n",
    ));
    if target.owned {
        out.push_str(&test(
            "should belong to who deployed it",
            "    const { ContractFactory, contract, owner, stranger } = await loadFixture(deploy);\n    \
             expect(await contract.owner()).to.equal(owner.address);\n    \
             const other = await ContractFactory.connect(stranger).deploy();\n    \
             expect(await other.owner()).to.equal(stranger.address);\n",
        ));
    }
    if !target.getters.is_empty() {
        let list: String = target
            .getters
            .iter()
            .map(|g| format!("      \"{g}\",\n"))
            .collect();
        out.push_str(&test(
            "should answer for each of its variables",
            &format!(
                "    const {{ contract }} = await loadFixture(deploy);\n    \
                 for (const getter of [\n{list}    ]) {{\n      \
                 expect(typeof (await contract[getter]()), getter).to.not.equal(\"undefined\");\n    }}\n"
            ),
        ));
    }
    Ok(finished(out))
}

fn benchmarks(target: &Target) -> ChainResult<String> {
    let mut out = target.head("Gas usage benchmarks", "Gas Benchmarks", true)?;
    out.push_str(
        "\n  const results = {};\n\n  after(function () {\n    \
         console.log(\"Gas Usage Summary:\");\n    \
         for (const [name, gas] of Object.entries(results)) console.log(`  ${name}: ${gas}`);\n  });\n",
    );
    out.push_str(&test(
        "benchmark: deployment",
        "    const { contract } = await loadFixture(deploy);\n    \
         const receipt = await contract.deploymentTransaction().wait();\n    \
         expect(receipt.status).to.equal(1);\n    \
         results.deployment = receipt.gasUsed;\n",
    ));
    match target.cases() {
        Some((signature, _, cases)) => {
            let (setup, values) = hardhat_ask(&cases.accepted);
            out.push_str(&test(
                &format!("benchmark: {signature}"),
                &format!(
                    "    const {{ contract }} = await loadFixture(deploy);\n{setup}    \
                     const facts = [{values}];\n    \
                     expect(await contract[\"{signature}\"].staticCall(...facts)).to.equal(true);\n    \
                     // As a transaction, whether it changes anything or not\n    \
                     results[\"{signature}\"] = await contract[\"{signature}\"].estimateGas(...facts);\n"
                ),
            ));
        }
        None => out.push_str(&format!(
            "\n{}",
            target.no_cases().replace("Not tested", "Not measured")
        )),
    }
    let mut measured = None;
    if let Some((signature, record)) = &target.apply {
        let (payment, options) = match record {
            Record::PaidCoin => (
                "    const value = await contract.PAYMENT();\n",
                ", { value }",
            ),
            _ => ("", ""),
        };
        if matches!(record, Record::PaidToken) {
            out.push_str(&format!(
                "\n  // Not measured: {signature}, which needs the token of the payments\n"
            ));
        } else {
            out.push_str(&test(
                &format!("benchmark: {signature}"),
                &format!(
                    "    const {{ contract, beneficiary }} = await loadFixture(deploy);\n{payment}    \
                     const tx = await contract[\"{signature}\"](beneficiary{options});\n    \
                     const receipt = await tx.wait();\n    \
                     expect(receipt.status).to.equal(1);\n    \
                     results[\"{signature}\"] = receipt.gasUsed;\n"
                ),
            ));
        }
        measured = Some(signature);
    }
    for action in target.actions.iter().filter(|a| Some(*a) != measured) {
        out.push_str(&format!(
            "\n  // Not measured: {action}. What it needs is not in the source.\n"
        ));
    }
    Ok(finished(out))
}

/// The runtime code of an account that, when it is paid, asks the contract
/// what it has on record for it, and keeps the answer.
///
/// ```text
/// mstore(0, shl(224, selector))  mstore(4, address())
/// sstore(1, staticcall(gas(), caller(), 0, 36, 0, 32))
/// sstore(0, mload(0))
/// ```
const WITNESS: &str = "[\n      \"0x63\", ethers.id(\"paid(address)\").slice(2, 10), \"60e01b600052\", \"30600452\",\n      \
                       \"602060006024600033\", \"5afa\", \"600155\", \"600051600055\", \"00\",\n    ].join(\"\")";

fn security(target: &Target) -> ChainResult<String> {
    let mut out = target.head("Security test suite", "Security Tests", true)?;
    let mut asks = String::new();
    // Access control
    for guarded in &target.guarded {
        let signature = &guarded.signature;
        let samples: Option<Vec<String>> = guarded.types.iter().map(|t| sample(t)).collect();
        let Some(samples) = samples else {
            asks.push_str(&format!(
                "\n  // Not tested: that only the owner can call {signature}, which takes a struct\n"
            ));
            continue;
        };
        let refused = match &guarded.refusal {
            Some(text) => format!("revertedWith({text})"),
            None => "reverted".to_string(),
        };
        asks.push_str(&test(
            &format!("access control: refuses strangers in {signature}"),
            &format!(
                "    const {{ contract, stranger }} = await loadFixture(deploy);\n    \
                 const call = contract.connect(stranger)[\"{signature}\"]({});\n    \
                 await expect(call).to.be.{refused};\n",
                samples.join(", ")
            ),
        ));
    }
    if let Some((signature, record)) = &target.apply {
        asks.push_str(&match record {
            Record::Flag(flag) => test(
                "access control: lets the owner apply the effect, for the beneficiary only",
                &format!(
                    "    const {{ contract, stranger, beneficiary }} = await loadFixture(deploy);\n    \
                     await contract[\"{signature}\"](beneficiary);\n    \
                     expect(await contract.{flag}(beneficiary)).to.equal(true);\n    \
                     expect(await contract.{flag}(stranger)).to.equal(false);\n"
                ),
            ),
            Record::PaidCoin => {
                test(
                    "payments: pays the beneficiary what was sent, and takes no other amount",
                    &format!(
                        "    const {{ contract, beneficiary }} = await loadFixture(deploy);\n    \
                         const value = await contract.PAYMENT();\n    \
                         await expect(contract[\"{signature}\"](beneficiary, {{ value: value - 1n }})).to.be.reverted;\n    \
                         await expect(contract[\"{signature}\"](beneficiary, {{ value: value + 1n }})).to.be.reverted;\n    \
                         await expect(contract[\"{signature}\"](beneficiary, {{ value }}))\n      \
                         .to.changeEtherBalance(beneficiary, value);\n"
                    ),
                ) + &test(
                    "reentrancy: has a payment on record before the money leaves",
                    &format!(
                        "    const {{ contract }} = await loadFixture(deploy);\n    \
                         // An account that asks for paid(itself) while it is being paid\n    \
                         const witness = \"0x000000000000000000000000000000000000c0de\";\n    \
                         await setCode(witness, {WITNESS});\n    \
                         const value = await contract.PAYMENT();\n    \
                         await contract[\"{signature}\"](witness, {{ value }});\n    \
                         expect(await ethers.provider.getBalance(witness)).to.equal(value);\n    \
                         expect(BigInt(await ethers.provider.getStorage(witness, 1)), \"was not called\").to.equal(1n);\n    \
                         expect(BigInt(await ethers.provider.getStorage(witness, 0))).to.equal(value);\n"
                    ),
                )
            }
            Record::PaidToken => test(
                "payments: pays nothing before the owner has set the token",
                &format!(
                    "    const {{ contract, beneficiary }} = await loadFixture(deploy);\n    \
                     await expect(contract[\"{signature}\"](beneficiary)).to.be.reverted;\n    \
                     expect(await contract.paid(beneficiary)).to.equal(0n);\n"
                ),
            ) + "\n  // Not tested: the payment itself, which needs a token contract. \
                 generate_test_suite has a\n  // test with one for Foundry.\n",
        });
        if target.refuses_nobody {
            let value = if matches!(record, Record::PaidCoin) {
                ", { value: await contract.PAYMENT() }"
            } else {
                ""
            };
            asks.push_str(&test(
                "input validation: refuses the zero address as the beneficiary",
                &format!(
                    "    const {{ contract }} = await loadFixture(deploy);\n    \
                     const call = contract[\"{signature}\"](ethers.ZeroAddress{value});\n    \
                     await expect(call).to.be.revertedWith(\"Invalid beneficiary\");\n"
                ),
            ));
        }
    }
    let paid_in_coin = matches!(target.apply, Some((_, Record::PaidCoin)));
    if !paid_in_coin {
        asks.push_str(if target.sends_ether {
            "\n  // Not tested: reentrancy. The contract sends ether in a way that this generator does not know.\n"
        } else {
            "\n  // Not tested: reentrancy. The contract sends no ether.\n"
        });
    }
    // The check
    let mut asked = false;
    match target.cases() {
        Some((signature, rule, cases)) => {
            asked = true;
            asks.push_str(&facts(
                "input validation: accepts facts that meet every condition",
                signature,
                &cases.accepted,
                true,
            ));
            for (condition, case) in &cases.refused {
                asks.push_str(&facts(
                    &format!("input validation: refuses facts that miss: {condition}"),
                    signature,
                    case,
                    false,
                ));
            }
            for (at, (name, kind)) in rule.facts.iter().enumerate() {
                let Some(bits) = kind.strip_prefix("uint") else {
                    continue;
                };
                let mut case = cases.accepted.clone();
                let largest = (BigInt::from(1) << bits.parse().unwrap_or(256u32)) - 1;
                if let Some(value) = case.values.get_mut(at) {
                    *value = Value::Number(largest);
                }
                let accepted = holds(rule, &case);
                asks.push_str(&facts(
                    &format!(
                        "overflow: {} the largest number as {name}",
                        if accepted { "accepts" } else { "refuses" }
                    ),
                    signature,
                    &case,
                    accepted,
                ));
            }
        }
        None => asks.push_str(&format!("\n{}", target.no_cases())),
    }
    if asked {
        out.push_str(&format!("\n{REFUSAL}"));
    }
    out.push_str(&asks);
    suite::with_tests(finished(out), "\n  it(\"")
}

/// A test that asks the check about facts.
fn facts(title: &str, signature: &str, case: &Example, accepted: bool) -> String {
    let (setup, values) = hardhat_ask(case);
    let expected = if accepted {
        "expect(await answer).to.equal(true)"
    } else {
        "expect(await answer.catch(refusal)).to.equal(false)"
    };
    test(
        title,
        &format!(
            "    const {{ contract }} = await loadFixture(deploy);\n{setup}    \
             const answer = contract[\"{signature}\"].staticCall({values});\n    {expected};\n"
        ),
    )
}

impl ContractGenerator {
    /// The suite of [`Self::generate_compilation_tests`]: the compiler's code
    /// is there and fits on a chain, and its ABI has the functions of the
    /// source.
    ///
    /// # Errors
    ///
    /// An error for a source that cannot be read.
    pub fn generate_evm_compilation_tests(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        compilation(&Target::read(contract)?)
    }

    /// The suite of [`Self::generate_deployment_simulation_tests`]: the
    /// contract is there, belongs to who deployed it if it has an owner, and
    /// answers for its variables.
    ///
    /// # Errors
    ///
    /// An error for a source that cannot be read; one that
    /// [`ChainError::is_not_configured`] recognises for a contract whose
    /// constructor takes arguments, and one that [`ChainError::is_unsupported`]
    /// recognises for one with an initializer.
    pub fn generate_evm_deployment_sim_tests(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        deployment(&Target::read(contract)?)
    }

    /// The suite of [`Self::generate_gas_benchmarks`]: it prints the gas of
    /// the deployment, of the check with facts that its rule accepts, and of
    /// applying the effect. It names what it does not measure.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_evm_deployment_sim_tests`].
    pub fn generate_evm_gas_benchmarks(&self, contract: &GeneratedContract) -> ChainResult<String> {
        benchmarks(&Target::read(contract)?)
    }

    /// The suite of [`Self::generate_security_test_suite`]: strangers are
    /// refused where the source checks for the owner, facts that miss a
    /// condition are refused, the largest numbers get the answer of the rule,
    /// and a payment is on record before the money leaves.
    ///
    /// The rule is that of the source: the suite notices a later change, but
    /// not a rule that was wrong from the start.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_evm_deployment_sim_tests`], and an error for a
    /// contract that has none of these properties.
    pub fn generate_evm_security_tests(&self, contract: &GeneratedContract) -> ChainResult<String> {
        security(&Target::read(contract)?)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};

    fn statute(id: &str, effect: Effect) -> Statute {
        Statute::new(id, "Support", effect)
            .with_precondition(Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: 18,
            })
            .with_precondition(Condition::HasAttribute {
                key: "resident".to_string(),
            })
    }

    fn paid() -> Effect {
        Effect::new(EffectType::MonetaryTransfer, "Support")
            .with_parameter("amount", "0.5")
            .with_parameter("currency", "ETH")
    }

    /// `(file, source)`: the suites that Hardhat ran against their contracts.
    pub(crate) fn samples() -> Vec<(String, String)> {
        let grant = || Effect::new(EffectType::Grant, "Support");
        let mut out = Vec::new();
        for (platform, statute) in [
            (TargetPlatform::Solidity, statute("adult-grant", grant())),
            (TargetPlatform::Solidity, statute("adult-payment", paid())),
            (TargetPlatform::Vyper, statute("adult-grant", grant())),
        ] {
            let g = ContractGenerator::new(platform);
            let contract = g.generate(&statute).unwrap();
            for (kind, suite) in [
                ("compilation", g.generate_compilation_tests(&contract)),
                (
                    "deployment",
                    g.generate_deployment_simulation_tests(&contract),
                ),
                ("gas", g.generate_gas_benchmarks(&contract)),
                ("security", g.generate_security_test_suite(&contract)),
            ] {
                out.push((format!("{}.{kind}.js.txt", contract.name), suite.unwrap()));
            }
        }
        out
    }

    fn contract(source: &str) -> GeneratedContract {
        GeneratedContract {
            name: "Case".to_string(),
            source: source.to_string(),
            platform: TargetPlatform::Solidity,
            abi: None,
            deployment_script: None,
        }
    }

    #[test]
    fn a_suite_that_cannot_run_or_find_anything_is_refused() {
        let g = ContractGenerator::new(TargetPlatform::Solidity);
        let empty = contract("contract Case {}");
        assert!(g.generate_security_test_suite(&empty).is_err());
        assert!(g.generate_gas_benchmarks(&empty).is_ok());

        let asks = contract("contract Case { constructor(address o) { o; } }");
        assert!(g.generate_compilation_tests(&asks).is_ok());
        for suite in [
            g.generate_deployment_simulation_tests(&asks),
            g.generate_gas_benchmarks(&asks),
            g.generate_security_test_suite(&asks),
        ] {
            assert!(suite.is_err_and(|e| e.is_not_configured()));
        }
    }

    #[test]
    fn the_largest_number_gets_the_answer_of_the_rule() {
        let g = ContractGenerator::new(TargetPlatform::Solidity);
        let limited = contract(
            "contract Case { function checkEligibility(uint8 a, uint256 b) public pure returns (bool) {
             require(a < 200, \"a\"); require(b + 1 > 5, \"b\"); return true; } }",
        );
        let suite = g.generate_security_test_suite(&limited).unwrap();
        assert!(suite.contains("overflow: refuses the largest number as a\""));
        assert!(suite.contains("staticCall(255n, "));
        // `b + 1` does not fit: the contract reverts.
        assert!(suite.contains("overflow: refuses the largest number as b\""));
    }
}
