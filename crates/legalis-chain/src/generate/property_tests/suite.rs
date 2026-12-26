//! Test suites with fixed cases, for Foundry, Hardhat and ape.

use super::examples::{Example, Examples, Value};
use super::subject::{Record, Rule, Subject, encoded};
use super::{PropertyTestOptions, foundry, parts};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::{comment, js_quoted, quoted};
use crate::types::TestSuiteConfig;
use crate::types_19::{ChainError, GeneratedContract, TargetPlatform};

/// The cases of a rule: one that is accepted, and those that miss a
/// condition, with the condition as text.
pub(super) struct Cases {
    pub(super) accepted: Example,
    pub(super) refused: Vec<(String, Example)>,
}

pub(super) fn cases(rule: &Rule) -> Option<Cases> {
    let (accepted, refused) = Examples::of(rule)?.find()?;
    let texts = rule.conditions(str::to_string);
    Some(Cases {
        accepted,
        refused: refused
            .into_iter()
            .map(|(at, case)| (texts.get(at).map(|t| comment(t)).unwrap_or_default(), case))
            .collect(),
    })
}

/// Why there is no case that a contract accepts.
pub(super) fn without_cases(rule: Option<&Rule>, line: &str) -> String {
    let why = match rule {
        None => "the source has no rule that this generator can read".to_string(),
        Some(rule) if !rule.unknown_texts().is_empty() => format!(
            "the source has only hashes of the texts for {}; pass the statute to\n{line} \
             generate_test_suite_with",
            rule.unknown_texts().join(", ")
        ),
        Some(_) => "no facts were found that the rule accepts".to_string(),
    };
    format!("{line} Not tested: checkEligibility, because {why}\n")
}

fn solidity_value(value: &Value, kind: &str) -> String {
    match value {
        Value::Number(n) => format!("{kind}({n})"),
        Value::Flag(flag) => flag.to_string(),
        Value::Text(text) => format!("string({})", parts::literal(text)),
    }
}

fn javascript_value(value: &Value) -> String {
    match value {
        Value::Number(n) => format!("{n}n"),
        Value::Flag(flag) => flag.to_string(),
        Value::Text(text) => format!("'{}'", js_quoted(text)),
    }
}

pub(super) fn python_value(value: &Value) -> String {
    match value {
        Value::Number(n) => n.to_string(),
        Value::Flag(true) => "True".to_string(),
        Value::Flag(false) => "False".to_string(),
        Value::Text(text) if text.is_ascii() => format!("\"{}\"", quoted(text)),
        Value::Text(text) => {
            let bytes: String = text.bytes().map(|b| format!("\\x{b:02x}")).collect();
            format!("b\"{bytes}\".decode()")
        }
    }
}

fn solidity_ask(rule: &Rule, case: &Example) -> String {
    let values: Vec<String> = case
        .values
        .iter()
        .zip(&rule.facts)
        .map(|(value, (_, kind))| solidity_value(value, kind))
        .collect();
    let warp = case
        .time
        .as_ref()
        .map(|time| format!("    vm.warp({time});\n"))
        .unwrap_or_default();
    format!(
        "{warp}    (bool success, bytes memory answer) = address(target).call(\n        {}\n    );\n",
        encoded(&rule.call.signature, &values)
    )
}

fn foundry_suite(subject: &Subject, config: &TestSuiteConfig) -> ChainResult<String> {
    let name = &subject.name;
    let mut out = foundry::head(
        subject,
        "Test suite",
        &format!("forge test --match-contract {name}Test"),
    );
    out.push_str(parts::token(subject));
    let mut body = foundry::deployment(subject)?;
    body.push_str("}\n\n");
    let rule = subject.rule.as_ref();
    if config.unit_tests {
        body.push_str("/// The contract is there, and belongs to who deployed it\n");
        body.push_str(if subject.has_owner {
            "function testDeployment() public view {\n    assertEq(owner, OWNER);\n}\n\n"
        } else {
            "function testDeployment() public view {\n    \
             assertGt(address(target).code.length, 0);\n}\n\n"
        });
        match rule.and_then(|rule| Some((rule, cases(rule)?))) {
            Some((rule, cases)) => {
                body.push_str(&format!(
                    "/// Facts that meet every condition of {}\n\
                     function testEligibilityValid() public {{\n{}    \
                     assertTrue(success && abi.decode(answer, (bool)), \"refused\");\n}}\n\n",
                    rule.origin,
                    solidity_ask(rule, &cases.accepted)
                ));
                for (at, (condition, case)) in cases.refused.iter().enumerate() {
                    body.push_str(&format!(
                        "/// These facts miss a condition:\n/// {condition}\n\
                         function testEligibilityRefused{}() public {{\n{}    \
                         assertFalse(success && abi.decode(answer, (bool)), \"accepted\");\n}}\n\n",
                        at + 1,
                        solidity_ask(rule, case)
                    ));
                }
            }
            None => body.push_str(&format!("{}\n", without_cases(rule, "//"))),
        }
    }
    if config.integration_tests {
        for call in subject.guarded() {
            if let Some(data) = call.sample(1) {
                body.push_str(&format!(
                    "/// Nobody but the owner can call {}\n\
                     function testOnlyOwner_{}() public {{\n    vm.prank(STRANGER);\n    \
                     (bool success, ) = address(target).call(\n        {data}\n    );\n    \
                     assertFalse(success, \"a stranger was let in\");\n}}\n\n",
                    call.signature, call.label
                ));
            }
        }
        if let Some(effect) = &subject.effect {
            body.push_str(&foundry::applies(
                effect,
                "testFullWorkflow_",
                "",
                "    address who = address(0xBE0001);\n",
            ));
        }
    }
    if config.fuzzing_tests {
        match subject.rule_by_chance() {
            Some(rule) => body.push_str(&foundry::rule_by_chance(rule, "testFuzzEligibility")),
            None => body.push_str(&format!(
                "{}\n",
                without_cases(rule, "//").replace("Not tested", "Not fuzzed")
            )),
        }
    }
    out.push_str(&format!(
        "contract {name}Test is Test {{\n{}}}\n",
        parts::indented(body.trim_end())
    ));
    with_tests(out, "    function test")
}

/// The function of a suite for Hardhat that takes a revert for a refusal.
pub(super) const REFUSAL: &str = "  \
    // A call that reverts is a refusal; other errors are not.\n  \
    function refusal(error) {\n    \
    if (!error.message.includes(\"reverted\")) throw error;\n    return false;\n  }\n";

/// What a test of Hardhat does before it asks about a case, and the facts.
pub(super) fn hardhat_ask(case: &Example) -> (String, String) {
    let setup = case
        .time
        .as_ref()
        .map(|time| {
            // A chain does not go back; a case in the past cannot run.
            format!(
                "    if ((await time.latest()) >= {time}) this.skip();\n    \
                 await time.increaseTo({time}n);\n"
            )
        })
        .unwrap_or_default();
    let values: Vec<String> = case.values.iter().map(javascript_value).collect();
    (setup, values.join(", "))
}

fn hardhat_suite(subject: &Subject, config: &TestSuiteConfig) -> ChainResult<String> {
    if config.fuzzing_tests {
        return Err(ChainError::unsupported(
            "fuzz tests for hardhat; the framework foundry has them",
        ));
    }
    if subject.upgradeable.is_some() || !subject.constructor_arguments()?.is_empty() {
        return Err(ChainError::unsupported(
            "a hardhat suite for a contract with arguments for its constructor or initializer; \
             the framework foundry has one",
        ));
    }
    let name = &subject.name;
    let rule = subject.rule.as_ref();
    let mut out = format!(
        "// Test suite for {name}, derived from its source.\n\
         // Needs: npm install --save-dev hardhat@2 @nomicfoundation/hardhat-toolbox@hh2\n\
         // Run with: npx hardhat test\n{}\
         const {{ expect }} = require(\"chai\");\n\
         const {{ ethers }} = require(\"hardhat\");\n\
         const {{ loadFixture, time }} = require(\"@nomicfoundation/hardhat-network-helpers\");\n\n\
         describe(\"{name}\", function () {{\n  \
         async function deploy() {{\n    \
         const [owner, stranger, beneficiary] = await ethers.getSigners();\n    \
         const contract = await ethers.deployContract(\"{name}\");\n    \
         return {{ contract, owner, stranger, beneficiary }};\n  }}\n\n{REFUSAL}",
        subject.left_out()
    );
    if config.unit_tests {
        let check = if subject.has_owner {
            "expect(await contract.owner()).to.equal(owner.address);"
        } else {
            "expect(await ethers.provider.getCode(contract)).not.to.equal(\"0x\");"
        };
        out.push_str(&format!(
            "\n  it(\"belongs to who deployed it\", async function () {{\n    \
             const {{ contract, owner }} = await loadFixture(deploy);\n    {check}\n  }});\n"
        ));
        let ask = |rule: &Rule, case: &Example| {
            let (setup, values) = hardhat_ask(case);
            format!(
                "    const {{ contract }} = await loadFixture(deploy);\n{setup}    \
                 const answer = contract[\"{}\"].staticCall({values});\n",
                rule.call.signature,
            )
        };
        match rule.and_then(|rule| Some((rule, cases(rule)?))) {
            Some((rule, cases)) => {
                out.push_str(&format!(
                    "\n  it(\"accepts facts that meet every condition\", async function () {{\n{}    \
                     expect(await answer).to.equal(true);\n  }});\n",
                    ask(rule, &cases.accepted)
                ));
                for (condition, case) in &cases.refused {
                    out.push_str(&format!(
                        "\n  // These facts miss a condition:\n  // {condition}\n  \
                         it(\"refuses facts that miss: {}\", async function () {{\n{}    \
                         expect(await answer.catch(refusal)).to.equal(false);\n  }});\n",
                        quoted(condition),
                        ask(rule, case)
                    ));
                }
            }
            None => out.push_str(&format!("\n{}", without_cases(rule, "  //"))),
        }
    }
    if config.integration_tests
        && let Some(effect) = &subject.effect
    {
        out.push_str(
            "\n  it(\"lets only the owner apply the effect\", async function () {\n    \
             const { contract, stranger, beneficiary } = await loadFixture(deploy);\n    \
             await expect(contract.connect(stranger).applyEffect(beneficiary)).to.be.reverted;\n  });\n",
        );
        out.push_str(&match effect.record {
            Record::Flag(record) => format!(
                "\n  it(\"records the effect\", async function () {{\n    \
                 const {{ contract, beneficiary }} = await loadFixture(deploy);\n    \
                 await contract.applyEffect(beneficiary);\n    \
                 expect(await contract.{record}(beneficiary)).to.equal(true);\n  }});\n"
            ),
            Record::PaidCoin => "\n  it(\"pays and records the effect\", async function () {\n    \
                 const { contract, beneficiary } = await loadFixture(deploy);\n    \
                 const payment = await contract.PAYMENT();\n    \
                 await expect(contract.applyEffect(beneficiary, { value: payment }))\n      \
                 .to.changeEtherBalance(beneficiary, payment);\n    \
                 expect(await contract.paid(beneficiary)).to.equal(payment);\n  });\n"
                .to_string(),
            Record::PaidToken => "\n  // The payment itself needs a token contract: the suite for foundry has one.\n  \
                 it(\"pays nothing before the owner has set the token\", async function () {\n    \
                 const { contract, beneficiary } = await loadFixture(deploy);\n    \
                 await expect(contract.applyEffect(beneficiary)).to.be.reverted;\n    \
                 expect(await contract.paid(beneficiary)).to.equal(0n);\n  });\n"
                .to_string(),
        });
    }
    out.push_str("});\n");
    with_tests(out, "\n  it(\"")
}

/// The function `check_eligibility` of a Vyper contract in Solidity: its
/// `assert`s are `require`s, and `and`, `or` and `not` are the only other
/// words that differ in a generated contract.
pub(super) fn rule_in_solidity(contract: &GeneratedContract) -> Option<GeneratedContract> {
    let (_, rest) = contract.source.split_once("def check_eligibility(")?;
    let (parameters, rest) = rest.split_once(") -> bool:")?;
    let parameters: Option<Vec<String>> = parameters
        .split(',')
        .filter(|p| !p.trim().is_empty())
        .map(|parameter| {
            let (name, kind) = parameter.split_once(':')?;
            let kind = match kind.trim() {
                kind if kind.starts_with("String[") => "string memory",
                kind => kind,
            };
            Some(format!("{kind} {}", name.trim()))
        })
        .collect();
    let mut checks = String::new();
    for line in rest.lines().skip(1) {
        let line = line.trim();
        if let Some(check) = line.strip_prefix("assert ") {
            let check = match check.rfind(", \"") {
                Some(end) => &check[..end],
                None => check,
            };
            let check = check
                .replace(" and ", " && ")
                .replace(" or ", " || ")
                .replace("not ", "!")
                .replace("True", "true")
                .replace("False", "false");
            checks.push_str(&format!("        require({check});\n"));
        } else if line == "return True" {
            return Some(GeneratedContract {
                name: contract.name.clone(),
                source: format!(
                    "contract {} {{\n    function checkEligibility({}) public returns (bool) {{\n\
                     {checks}        return true;\n    }}\n}}\n",
                    contract.name,
                    parameters?.join(", ")
                ),
                platform: TargetPlatform::Solidity,
                abi: None,
                deployment_script: None,
            });
        }
    }
    None
}

/// The parameters and the indented lines of a function of a Vyper source.
pub(super) fn vyper_function<'a>(source: &'a str, name: &str) -> Option<(&'a str, Vec<&'a str>)> {
    let head = format!("def {name}(");
    let mut lines = source.lines();
    let parameters = lines
        .by_ref()
        .find_map(|line| line.strip_prefix(head.as_str()))?;
    let parameters = parameters.rsplit_once(')')?.0;
    let body = lines
        .take_while(|line| line.is_empty() || line.starts_with(char::is_whitespace))
        .map(str::trim)
        .collect();
    Some((parameters, body))
}

/// An error for a suite in which `mark`, the start of a test, does not occur.
pub(super) fn with_tests(suite: String, mark: &str) -> ChainResult<String> {
    if suite.contains(mark) {
        Ok(suite)
    } else {
        Err(ChainError::GenerationError(
            "the test suite would have no tests: the contract has nothing that the kinds asked for \
             could test"
                .to_string(),
        ))
    }
}

fn ape_suite(
    contract: &GeneratedContract,
    config: &TestSuiteConfig,
    options: &PropertyTestOptions<'_>,
) -> ChainResult<String> {
    if config.fuzzing_tests {
        return Err(ChainError::unsupported("fuzz tests for a Vyper contract"));
    }
    if !options.constructor_arguments.is_empty() || !options.initializer_arguments.is_empty() {
        return Err(ChainError::unsupported(
            "constructor arguments for the suite of a Vyper contract",
        ));
    }
    crate::ident::checked_name("contract", &contract.name)?;
    let source = contract.source.as_str();
    let constructor = vyper_function(source, "__init__");
    if constructor
        .as_ref()
        .is_some_and(|(parameters, _)| !parameters.trim().is_empty())
    {
        return Err(ChainError::unsupported(
            "a suite for a Vyper contract whose constructor takes arguments",
        ));
    }
    // Who deploys the contract owns it, and everybody can read that.
    let owned = source
        .lines()
        .any(|line| line.trim_end() == "owner: public(address)")
        && constructor.is_some_and(|(_, body)| body.contains(&"self.owner = msg.sender"));
    let read = rule_in_solidity(contract)
        .map(|c| Subject::read(&c, options))
        .transpose()?;
    let rule = read.as_ref().and_then(|s| s.rule.as_ref());
    let mut out = format!(
        "# Test suite for {0}, derived from its source.\n\
         # Needs: pip install eth-ape ape-vyper\n\
         # Run with: ape test\n\
         import pytest\nimport ape\nfrom ape import accounts, project\n\n\n\
         @pytest.fixture\ndef contract(accounts):\n    return accounts[0].deploy(project.{0})\n",
        contract.name
    );
    if config.unit_tests {
        if owned {
            out.push_str(
                "\n\ndef test_deployment(contract, accounts):\n    \
                 assert contract.owner() == accounts[0]\n",
            );
        }
        let set_time = |case: &Example| {
            case.time
                .as_ref()
                .map(|time| {
                    // A chain does not go back; a case in the past cannot run.
                    format!(
                        "    if chain.pending_timestamp > {time}:\n        \
                         pytest.skip(\"the case is in the past\")\n    \
                         chain.pending_timestamp = {time}\n    chain.mine()\n"
                    )
                })
                .unwrap_or_default()
        };
        let arguments = |case: &Example| -> String {
            case.values
                .iter()
                .map(|value| format!("{}, ", python_value(value)))
                .collect()
        };
        match rule.and_then(cases) {
            Some(cases) => {
                out.push_str(&format!(
                    "\n\ndef test_eligibility_valid(contract, accounts, chain):\n{}    \
                     assert contract.check_eligibility.call({}sender=accounts[0]) is True\n",
                    set_time(&cases.accepted),
                    arguments(&cases.accepted)
                ));
                for (at, (condition, case)) in cases.refused.iter().enumerate() {
                    out.push_str(&format!(
                        "\n\ndef test_eligibility_refused_{}(contract, accounts, chain):\n    \
                         # These facts miss a condition:\n    # {condition}\n{}    \
                         with ape.reverts():\n        \
                         contract.check_eligibility.call({}sender=accounts[0])\n",
                        at + 1,
                        set_time(case),
                        arguments(case)
                    ));
                }
            }
            None => out.push_str(&format!("\n\n{}", without_cases(rule, "#"))),
        }
    }
    if config.integration_tests
        && let Some(("beneficiary: address", body)) = vyper_function(source, "apply_effect")
    {
        let guarded = body
            .iter()
            .any(|line| line.starts_with("assert msg.sender == self.owner"));
        if owned && guarded {
            out.push_str(
                "\n\ndef test_only_the_owner_applies_the_effect(contract, accounts):\n    \
                 with ape.reverts():\n        \
                 contract.apply_effect(accounts[1], sender=accounts[2])\n",
            );
        }
        if body.contains(&"self.eligible[beneficiary] = True") {
            out.push_str(
                "\n\ndef test_apply_effect(contract, accounts):\n    \
                 contract.apply_effect(accounts[1], sender=accounts[0])\n    \
                 assert contract.eligible(accounts[1]) is True\n",
            );
        } else {
            out.push_str(
                "\n\n# Not tested: what apply_effect does when the owner calls it. The effect is not a\n\
                 # flag in the variable `eligible`.\n",
            );
        }
    }
    with_tests(out, "\ndef test_")
}

impl ContractGenerator {
    /// A test suite for a generated contract: see
    /// [`Self::generate_test_suite_with`], which can take the rule from the
    /// statute.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_test_suite_with`].
    pub fn generate_test_suite(
        &self,
        contract: &GeneratedContract,
        config: &TestSuiteConfig,
    ) -> ChainResult<String> {
        self.generate_test_suite_with(contract, config, &PropertyTestOptions::default())
    }

    /// A test suite for a generated contract, with cases that come from its
    /// rule.
    ///
    /// - `unit_tests`: the deployment, facts that `checkEligibility` accepts,
    ///   and for each of its conditions facts that miss it. The facts were
    ///   found by evaluating the rule.
    /// - `integration_tests`: only the owner applies the effect, and the
    ///   contract records it.
    /// - `fuzzing_tests`: random facts against the rule, for `foundry` only.
    ///
    /// A Solidity contract gets tests for the `framework` `foundry` (in
    /// Solidity) or `hardhat` (in JavaScript). For a Vyper contract the
    /// framework is always ape, whatever `framework` says.
    ///
    /// Without [`PropertyTestOptions::statute`] the rule is that of the source:
    /// the suite notices a later change of the contract, but not a rule that
    /// was wrong from the start. A source has only the hash of a text that a
    /// fact is compared with; the suite then says that the check is not tested,
    /// and needs the statute for it.
    ///
    /// # Errors
    ///
    /// An error for a source that cannot be read, and where not a single test
    /// would be written; an unsupported error for another framework or
    /// platform, for fuzz tests outside of Foundry, and outside of Foundry also
    /// for a contract whose constructor takes arguments.
    pub fn generate_test_suite_with(
        &self,
        contract: &GeneratedContract,
        config: &TestSuiteConfig,
        options: &PropertyTestOptions<'_>,
    ) -> ChainResult<String> {
        if !(config.unit_tests || config.integration_tests || config.fuzzing_tests) {
            return Err(ChainError::GenerationError(
                "the test suite has no tests: none of its kinds is asked for".to_string(),
            ));
        }
        if contract.platform == TargetPlatform::Vyper {
            return ape_suite(contract, config, options);
        }
        let subject = Subject::read(contract, options)?;
        subject.require_property(subject.rule.as_ref())?;
        match config.framework.to_lowercase().as_str() {
            "foundry" => foundry_suite(&subject, config),
            "hardhat" => hardhat_suite(&subject, config),
            other => Err(ChainError::unsupported(format!(
                "the test framework '{}' (foundry and hardhat are known)",
                comment(other)
            ))),
        }
    }

    /// The same as [`Self::generate_test_suite`].
    ///
    /// # Errors
    ///
    /// As [`Self::generate_test_suite_with`].
    pub fn generate_solidity_tests(
        &self,
        contract: &GeneratedContract,
        config: &TestSuiteConfig,
    ) -> ChainResult<String> {
        self.generate_test_suite(contract, config)
    }

    /// The same as [`Self::generate_test_suite`].
    ///
    /// # Errors
    ///
    /// As [`Self::generate_test_suite_with`].
    pub fn generate_vyper_tests(
        &self,
        contract: &GeneratedContract,
        config: &TestSuiteConfig,
    ) -> ChainResult<String> {
        self.generate_test_suite(contract, config)
    }
}
