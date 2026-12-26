//! Configurations and scripts for the tools around a contract: Hardhat, ape,
//! coverage, continuous integration.

use std::collections::BTreeSet;

use super::{insert, only_solidity, refuse};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::{checked_name, comment, js_key, js_quoted};
use crate::types::{CiCdConfig, DeploymentConfig, PipelineType, ProxyPattern};
use crate::types_19::{GeneratedContract, ModernTestingConfig, MultiNetworkConfig, TargetPlatform};

/// The compiler that a Hardhat project gets for sources with `^0.8.x`.
const SOLC: (u32, &str) = (28, "0.8.28");
/// The same for Vyper with `^0.3.x`.
const VYPER: (u32, &str) = (10, "0.3.10");
/// The largest integer that every number of JavaScript can hold.
const JS_INTEGERS: u64 = 1 << 53;

const UPGRADE: &str = r#"// Upgrade script for Hardhat
// Needs: npm install --save-dev @openzeppelin/hardhat-upgrades@3, and in the configuration
// require("@openzeppelin/hardhat-upgrades")
const { ethers, upgrades } = require("hardhat");

async function main() {
  const address = process.env.__VARIABLE__;
  if (!ethers.isAddress(address)) {
    throw new Error("Set __VARIABLE__ to the address of what is to be upgraded");
  }
  const Implementation = await ethers.getContractFactory("__NAME__");
  console.log("Upgrading __TITLE__...");
  const { deployTransaction } = await upgrades.__UPGRADE__;
  if (!deployTransaction) {
    throw new Error("The plugin gave no transaction: look up whether the upgrade went through");
  }
  await deployTransaction.wait();
  console.log("Upgrade completed successfully");
}

main().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
"#;

/// The networks of a cross-chain configuration by their names.
const CHAINS: [(&str, u64); 4] = [
    ("ethereum", 1),
    ("polygon", 137),
    ("arbitrum", 42_161),
    ("optimism", 10),
];

const GITHUB: &str = r#"name: Smart Contract CI/CD

on:
  push:
    branches: [main]
  pull_request:
  workflow_dispatch:

permissions:
  contents: read

jobs:
"#;

fn number(what: &str, n: Option<u64>) -> ChainResult<u64> {
    match n {
        Some(n) if n < JS_INTEGERS => Ok(n),
        _ => refuse(format!("{what} is too large for a number of JavaScript")),
    }
}

/// The version of the compiler for a source: the default, where the source
/// takes it, or the one version that the source names.
fn compiler(source: &str, marks: &[&str], minor: &str, known: (u32, &str)) -> ChainResult<String> {
    let version = source.lines().find_map(|line| {
        marks
            .iter()
            .find_map(|mark| Some(line.trim().strip_prefix(mark)?.trim().trim_end_matches(';')))
    });
    let Some(version) = version else {
        return Ok(known.1.to_string());
    };
    let (caret, exact) = match version.strip_prefix('^') {
        Some(rest) => (true, rest),
        None => (false, version),
    };
    let patch = exact
        .strip_prefix(minor)
        .and_then(|patch| patch.parse::<u32>().ok());
    match patch {
        Some(patch) if caret && patch <= known.0 => Ok(known.1.to_string()),
        Some(_) => Ok(exact.to_string()),
        None => refuse(format!(
            "no compiler version is known for '{}'",
            comment(version)
        )),
    }
}

/// How a Hardhat configuration starts, after `title`: what it needs, and the
/// compiler for `contract`.
fn project(contract: &GeneratedContract, title: &str) -> ChainResult<String> {
    let vyper = contract.platform == TargetPlatform::Vyper;
    let mut out = format!(
        "{title}\n\
         // Needs: npm install --save-dev hardhat@2 @nomicfoundation/hardhat-toolbox@hh2",
    );
    if vyper {
        let version = compiler(
            &contract.source,
            &["# @version", "#pragma version", "# pragma version"],
            "0.3.",
            VYPER,
        )?;
        out.push_str(&format!(
            " @nomiclabs/hardhat-vyper@hh2\nrequire('@nomicfoundation/hardhat-toolbox');\n\
             require('@nomiclabs/hardhat-vyper');\n\nmodule.exports = {{\n  \
             vyper: {{ version: '{version}' }},\n"
        ));
    } else {
        let version = compiler(&contract.source, &["pragma solidity"], "0.8.", SOLC)?;
        out.push_str(&format!(
            "\nrequire('@nomicfoundation/hardhat-toolbox');\n\nmodule.exports = {{\n  \
             solidity: {{\n    version: '{version}',\n    settings: {{\n      \
             optimizer: {{ enabled: true, runs: 200 }}\n    }}\n  }},\n"
        ));
    }
    Ok(out)
}

fn hardhat(contract: &GeneratedContract, config: &MultiNetworkConfig) -> ChainResult<String> {
    let mut names = BTreeSet::new();
    for network in &config.networks {
        if network.name == "hardhat" {
            return refuse("the network 'hardhat' is the one inside of Hardhat, without a URL");
        }
        if !names.insert(network.name.as_str()) {
            return refuse(format!(
                "the network '{}' is given twice",
                comment(&network.name)
            ));
        }
    }
    let default = config.default_network.as_str();
    if !names.contains(default) && !matches!(default, "hardhat" | "localhost") {
        return refuse(format!(
            "the default network '{}' is not among the networks",
            comment(default)
        ));
    }
    let mut out = project(contract, "// Hardhat multi-network configuration")?;
    out.push_str(&format!(
        "  defaultNetwork: '{}',\n  networks: {{\n",
        js_quoted(default)
    ));
    for network in &config.networks {
        out.push_str(&format!(
            "    {}: {{\n      url: '{}',\n      chainId: {},\n      \
             accounts: process.env.PRIVATE_KEY ? [process.env.PRIVATE_KEY] : [],\n",
            js_key(&network.name),
            js_quoted(&network.rpc_url),
            number("a chain ID", Some(network.chain_id))?
        ));
        if let Some(gas) = network.gas_limit {
            out.push_str(&format!(
                "      gas: {},\n",
                number("a gas limit", Some(gas))?
            ));
        }
        if let Some(gwei) = network.gas_price {
            out.push_str(&format!(
                "      gasPrice: {},\n",
                number("a gas price in wei", gwei.checked_mul(1_000_000_000))?
            ));
        }
        out.push_str("    },\n");
    }
    out.push_str("  },\n");
    let keys: Vec<(&str, &str)> = config
        .networks
        .iter()
        .filter_map(|n| Some((n.name.as_str(), n.etherscan_api_key.as_deref()?)))
        .collect();
    if let Some((_, first)) = keys.first() {
        // One key serves every chain since version 2 of the interface, and the
        // plugin takes no more than one for it.
        let key = if keys.iter().all(|(_, key)| key == first) {
            format!("'{}'", js_quoted(first))
        } else {
            let all: Vec<String> = keys
                .iter()
                .map(|(name, key)| format!("{}: '{}'", js_key(name), js_quoted(key)))
                .collect();
            format!(
                "({{ {} }})[\n      process.argv.includes('--network')\n        \
                 ? process.argv[process.argv.indexOf('--network') + 1]\n        \
                 : process.env.HARDHAT_NETWORK || '{}'\n    ] || ''",
                all.join(", "),
                js_quoted(default)
            )
        };
        out.push_str(&format!(
            "  // This file has keys in it: keep it out of the repository\n  \
             etherscan: {{\n    apiKey: {key}\n  }}\n"
        ));
    }
    out.push_str("};\n");
    Ok(out)
}

fn github(config: &CiCdConfig) -> String {
    let mut out = String::from(GITHUB);
    let checkout = "      - uses: actions/checkout@v6\n        with:\n          \
                    submodules: recursive\n";
    let foundry = "      - name: Install Foundry\n        uses: foundry-rs/foundry-toolchain@v1\n";
    let mut needed = Vec::new();
    if config.auto_test || config.gas_reporting {
        needed.push("test");
        out.push_str(&format!(
            "  test:\n    runs-on: ubuntu-latest\n    steps:\n{checkout}{foundry}"
        ));
        if config.auto_test {
            out.push_str("      - name: Run tests\n        run: forge test -vvv\n");
        }
        if config.gas_reporting {
            out.push_str("      - name: Gas report\n        run: forge test --gas-report\n");
        }
    }
    if config.security_scan {
        needed.push("security");
        out.push_str(&format!(
            "  security:\n    runs-on: ubuntu-latest\n    steps:\n{checkout}{foundry}      \
             - name: Security scan\n        run: |\n          \
             pipx install slither-analyzer==__SLITHER__\n          slither .\n"
        ));
    }
    if config.auto_deploy {
        let needs = if needed.is_empty() {
            String::new()
        } else {
            format!("    needs: [{}]\n", needed.join(", "))
        };
        out.push_str(&format!(
            "  # Started by hand (Run workflow), on the branch main only. Needs script/Deploy.s.sol\n  \
             # with a contract Deploy, and the secrets of the environment production\n  \
             deploy:\n    if: github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/main'\n\
             {needs}    runs-on: ubuntu-latest\n    environment: production\n    steps:\n{checkout}{foundry}      \
             - name: Deploy\n        env:\n          \
             RPC_URL: ${{{{ secrets.RPC_URL }}}}\n          \
             PRIVATE_KEY: ${{{{ secrets.PRIVATE_KEY }}}}\n        \
             run: {DEPLOY}\n"
        ));
    }
    out
}

const DEPLOY: &str = "forge script script/Deploy.s.sol:Deploy --rpc-url \"$RPC_URL\" \
                      --private-key \"$PRIVATE_KEY\" --broadcast";

fn gitlab(config: &CiCdConfig) -> String {
    let image = "  image:\n    name: ghcr.io/foundry-rs/foundry:stable\n    entrypoint: [\"\"]\n";
    let mut out = String::from("stages:\n");
    let tests = config.auto_test || config.gas_reporting;
    if tests || config.security_scan {
        out.push_str("  - test\n");
    }
    if config.auto_deploy {
        out.push_str("  - deploy\n");
    }
    out.push_str("\nvariables:\n  GIT_SUBMODULE_STRATEGY: recursive\n");
    if tests {
        out.push_str(&format!("\ntest:\n  stage: test\n{image}  script:\n"));
        if config.auto_test {
            out.push_str("    - forge test -vvv\n");
        }
        if config.gas_reporting {
            out.push_str("    - forge test --gas-report\n");
        }
    }
    if config.security_scan {
        out.push_str(
            "\nsecurity:\n  stage: test\n  image: python:3.12\n  script:\n    \
             - curl -L https://foundry.paradigm.xyz | bash\n    \
             - export PATH=\"$HOME/.foundry/bin:$PATH\"\n    - foundryup\n    \
             - pip install slither-analyzer==__SLITHER__\n    - slither .\n",
        );
    }
    if config.auto_deploy {
        out.push_str(&format!(
            "\n# Started by hand, on the default branch only. Needs script/Deploy.s.sol with a contract\n\
             # Deploy, and the protected variables RPC_URL and PRIVATE_KEY\n\
             deploy:\n  stage: deploy\n{image}  environment: production\n  rules:\n    \
             - if: $CI_COMMIT_BRANCH == $CI_DEFAULT_BRANCH\n      when: manual\n  script:\n    \
             - {DEPLOY}\n"
        ));
    }
    out
}

fn circle(config: &CiCdConfig) -> String {
    let foundry = "    docker:\n      - image: ghcr.io/foundry-rs/foundry:stable\n    steps:\n      \
                   - checkout\n      - run: git submodule update --init --recursive\n";
    let mut out = String::from("version: 2.1\n\njobs:\n");
    let mut before = Vec::new();
    if config.auto_test || config.gas_reporting {
        before.push("test");
        out.push_str(&format!("  test:\n{foundry}"));
        if config.auto_test {
            out.push_str("      - run: forge test -vvv\n");
        }
        if config.gas_reporting {
            out.push_str("      - run: forge test --gas-report\n");
        }
    }
    if config.security_scan {
        before.push("security");
        out.push_str(
            "  security:\n    docker:\n      - image: cimg/python:3.12\n    steps:\n      \
             - checkout\n      - run: git submodule update --init --recursive\n      - run: |\n          \
             curl -L https://foundry.paradigm.xyz | bash\n          \
             export PATH=\"$HOME/.foundry/bin:$PATH\"\n          foundryup\n          \
             pip install slither-analyzer==__SLITHER__\n          slither .\n",
        );
    }
    if config.auto_deploy {
        out.push_str(&format!(
            "  # Needs script/Deploy.s.sol with a contract Deploy, and RPC_URL and PRIVATE_KEY in the\n  \
             # context production\n  deploy:\n{foundry}      - run: {DEPLOY}\n"
        ));
    }
    out.push_str("\nworkflows:\n  contracts:\n    jobs:\n");
    for job in &before {
        out.push_str(&format!("      - {job}\n"));
    }
    if config.auto_deploy {
        let only = "          filters:\n            branches:\n              only: main\n";
        out.push_str(&format!(
            "      - approve-deployment:\n          type: approval\n{only}"
        ));
        if !before.is_empty() {
            out.push_str(&format!("          requires: [{}]\n", before.join(", ")));
        }
        out.push_str(&format!(
            "      - deploy:\n          context: production\n          \
             requires: [approve-deployment]\n{only}"
        ));
    }
    out
}

const ECHIDNA: &str = r#"## Echidna Configuration (echidna.yaml)

For the contract that `generate_property_tests` writes for Echidna:

```yaml
testMode: property
testLimit: 100000
seqLen: 100
corpusDir: "corpus"
```

"#;

const MEDUSA: &str = r#"## Medusa Configuration (medusa.json)

Medusa runs the same contract. Name it in `targetContracts`; what is not named here has its
default:

```json
{
  "fuzzing": {
    "testLimit": 1000000,
    "callSequenceLength": 100,
    "corpusDirectory": "medusa-corpus",
    "targetContracts": [],
    "testing": {
      "assertionTesting": { "enabled": false },
      "propertyTesting": { "enabled": true, "testPrefixes": ["echidna_"] },
      "optimizationTesting": { "enabled": false }
    }
  },
  "compilation": {
    "platform": "crytic-compile",
    "platformConfig": { "target": "." }
  }
}
```

"#;

const INVARIANTS: &str = r#"## Foundry Invariant Tests (foundry.toml)

`generate_property_tests` for Foundry writes invariants of a contract: they come from its
source, so there are none here. How long `forge test` tries to break them:

```toml
[invariant]
runs = 256
depth = 100
fail_on_revert = false
```

"#;

const MUTATION: &str = r#"## Mutation Testing

`generate_mutation_tests` writes the configuration of Gambit for a contract, with the commands
that count the mutants which its tests do not notice. Without Gambit, Slither has mutations of
its own:

```bash
slither-mutate . --test-cmd "forge test"
```

"#;

const DIFFERENTIAL: &str = r#"## Differential Testing

`generate_version_comparison_tests` writes a Foundry test that gives the same random facts to
two versions of a contract and compares the answers. The property tests with the statute in
their options compare one contract with its statute.

```bash
forge test
```

"#;

impl ContractGenerator {
    /// Generates a script for Hardhat 2 that upgrades a proxy, or a beacon, to
    /// the present version of `contract`.
    ///
    /// Its address comes from the variable `PROXY_ADDRESS` or
    /// `BEACON_ADDRESS`; without one the script stops. The plugin of
    /// OpenZeppelin refuses contracts that are not safe to upgrade to, such
    /// as those with a constructor.
    ///
    /// # Errors
    ///
    /// An error that
    /// [`ChainError::is_unsupported`](crate::ChainError::is_unsupported)
    /// recognises for other
    /// platforms than Solidity;
    /// [`ChainError::GenerationError`](crate::ChainError::GenerationError) for a name that is no identifier.
    pub fn generate_solidity_upgrade_script(
        &self,
        contract: &GeneratedContract,
        pattern: ProxyPattern,
    ) -> ChainResult<String> {
        only_solidity(self.platform, "Upgrade scripts")?;
        checked_name("contract name", &contract.name)?;
        let (title, variable, upgrade) = match pattern {
            ProxyPattern::Transparent => (
                "with Transparent Proxy",
                "PROXY_ADDRESS",
                "upgradeProxy(address, Implementation, { kind: \"transparent\" })",
            ),
            ProxyPattern::Uups => (
                "with UUPS",
                "PROXY_ADDRESS",
                "upgradeProxy(address, Implementation, { kind: \"uups\" })",
            ),
            ProxyPattern::Beacon => (
                "Beacon",
                "BEACON_ADDRESS",
                "upgradeBeacon(address, Implementation)",
            ),
        };
        Ok(insert(
            UPGRADE,
            &[
                ("__NAME__", &contract.name),
                ("__TITLE__", title),
                ("__VARIABLE__", variable),
                ("__UPGRADE__", upgrade),
            ],
        ))
    }

    /// Generates a configuration of Hardhat 2 with the main networks of
    /// `chains`: `ethereum`, `polygon`, `arbitrum` and `optimism`.
    ///
    /// The addresses of the nodes come from variables such as
    /// `ETHEREUM_RPC_URL`, the key from `PRIVATE_KEY`. For other networks see
    /// [`Self::generate_multi_network_config`].
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`](crate::ChainError::GenerationError) for another chain, one that is given
    /// twice, no chain at all, and a source for a compiler that is not known.
    pub fn generate_evm_cross_chain_config(
        &self,
        contract: &GeneratedContract,
        chains: &[&str],
    ) -> ChainResult<String> {
        checked_name("contract name", &contract.name)?;
        if chains.is_empty() {
            return refuse("a cross-chain configuration without a chain");
        }
        let mut out = project(contract, "// Hardhat cross-chain configuration")?;
        out.push_str("  networks: {\n");
        for (at, chain) in chains.iter().enumerate() {
            let Some((name, id)) = CHAINS.iter().find(|(name, _)| name == chain) else {
                return refuse(format!("no chain '{}' is known", comment(chain)));
            };
            if chains[..at].contains(chain) {
                return refuse(format!("the chain '{name}' is given twice"));
            }
            let variable = name.to_uppercase();
            out.push_str(&format!(
                "    {name}: {{\n      url: process.env.{variable}_RPC_URL || '',\n      \
                 chainId: {id},\n      \
                 accounts: process.env.PRIVATE_KEY ? [process.env.PRIVATE_KEY] : [],\n    }},\n"
            ));
        }
        out.push_str(&format!("  }},\n  // Contract: {}\n}};\n", contract.name));
        Ok(out)
    }

    /// The configuration of Hardhat 2 for `contract` and the networks of
    /// `config`, with the compiler version that the source asks for.
    ///
    /// The key of the account comes from the variable `PRIVATE_KEY`. The keys of
    /// Etherscan are written into the file.
    ///
    /// # Errors
    ///
    /// An error for a default network that is not among the networks, for a
    /// network that is given twice or called `hardhat`, for numbers that
    /// JavaScript cannot hold, and for a source whose compiler version is not
    /// known.
    pub fn generate_hardhat_multi_network(
        &self,
        contract: &GeneratedContract,
        config: &MultiNetworkConfig,
    ) -> ChainResult<String> {
        hardhat(contract, config)
    }

    /// A deployment script for Hardhat 2 with ethers 6. The network is that of
    /// `--network`; the one in `config` is only named.
    ///
    /// # Errors
    ///
    /// An error for a contract whose name is no identifier, and for numbers
    /// that JavaScript cannot hold.
    pub fn generate_solidity_deployment(
        &self,
        contract: &GeneratedContract,
        config: &DeploymentConfig,
    ) -> ChainResult<String> {
        checked_name("contract", &contract.name)?;
        let mut settings = Vec::new();
        if let Some(gas) = config.gas_limit {
            settings.push(format!("gasLimit: {}", number("a gas limit", Some(gas))?));
        }
        if let Some(gwei) = config.gas_price {
            settings.push(format!("gasPrice: {gwei}n * 10n ** 9n"));
        }
        let settings = if settings.is_empty() {
            String::new()
        } else {
            format!("{{ {} }}", settings.join(", "))
        };
        Ok(format!(
            r#"// Hardhat deployment script
const hre = require("hardhat");

async function main() {{
  // Written for the network {network}
  console.log(`Deploying {name} to ${{hre.network.name}}...`);

  const [deployer] = await hre.ethers.getSigners();
  const ContractFactory = await hre.ethers.getContractFactory("{name}");
  const contract = await ContractFactory.deploy({settings});
  await contract.waitForDeployment();

  const address = await contract.getAddress();
  const transaction = contract.deploymentTransaction();
  console.log(`Contract deployed to: ${{address}}`);
  console.log(`Transaction hash: ${{transaction.hash}}`);
  console.log(`Deployer: ${{deployer.address}}`);

  // Verify on Etherscan
  if (hre.network.name !== "localhost" && hre.network.name !== "hardhat") {{
    console.log("Waiting for block confirmations...");
    await transaction.wait(6);
    console.log("Verifying contract...");
    await hre.run("verify:verify", {{
      address,
      constructorArguments: [],
    }});
  }}
}}

main()
  .then(() => process.exit(0))
  .catch((error) => {{
    console.error(error);
    process.exit(1);
  }});
"#,
            name = contract.name,
            network = comment(&config.network),
        ))
    }

    /// The configuration of solidity-coverage (`.solcover.js`), for
    /// `npx hardhat coverage`.
    ///
    /// # Errors
    ///
    /// None at present.
    pub fn generate_solidity_coverage_config(&self) -> ChainResult<String> {
        Ok(
            "// Solidity coverage configuration: .solcover.js, for `npx hardhat coverage`\n\
            module.exports = {\n  \
            // Below the folder of the contracts\n  \
            skipFiles: ['test/', 'mock/'],\n  \
            mocha: { timeout: 100000 },\n  \
            istanbulReporter: ['html', 'json', 'lcov', 'text']\n};\n"
                .to_string(),
        )
    }

    /// The part of `pyproject.toml` that makes `ape test --coverage` write
    /// reports. ape measures the coverage of Vyper itself; pytest-cov, which
    /// this configuration used until 0.1.6, only sees Python.
    ///
    /// # Errors
    ///
    /// None at present.
    pub fn generate_vyper_coverage_config(&self) -> ChainResult<String> {
        Ok(
            "# Vyper coverage configuration: pyproject.toml, for `ape test --coverage`\n\
            # A provider that traces calls gives the most, such as ape-foundry\n\
            [tool.pytest.ini_options]\n\
            testpaths = ['tests']\n\
            python_files = 'test_*.py'\n\n\
            [tool.ape.test.coverage.reports]\n\
            terminal = true\n\
            # .build/coverage.xml and .build/htmlcov\n\
            xml = true\n\
            html = true\n"
                .to_string(),
        )
    }

    /// How to deploy a contract with Hardhat, or a Vyper contract with ape.
    ///
    /// # Errors
    ///
    /// An error for a contract whose name is no identifier.
    pub fn generate_evm_deployment_docs(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        checked_name("contract", &contract.name)?;
        let name = &contract.name;
        let script = format!("scripts/deploy_{}", name.to_lowercase());
        let steps = if contract.platform == TargetPlatform::Vyper {
            format!(
                r#"## Prerequisites

- Python with ape and its plugins for Vyper and for your node
- An account that ape knows as `deployer`, with funds for the gas

## Installation

```bash
pip install eth-ape ape-vyper ape-node
ape accounts import deployer
```

## Deployment Steps

1. Save the contract as `contracts/{name}.vy`, and the result of `generate_deployment_script`
   as `{script}.py`.

2. Deploy the contract, first to a test network:

```bash
ape run {script_name} --network ethereum:sepolia:node
```
"#,
                script_name = format_args!("deploy_{}", name.to_lowercase()),
            )
        } else {
            format!(
                r#"## Prerequisites

- Node.js >= 20
- An account with funds for the gas

## Installation

```bash
npm install --save-dev hardhat@2 @nomicfoundation/hardhat-toolbox@hh2
```

## Deployment Steps

1. Save the contract as `contracts/{name}.sol`, the result of `generate_multi_network_config`
   as `hardhat.config.js` and that of `generate_deployment_script` as `{script}.js`.

2. Give the key of the account, without writing it into a file of the project:

```bash
read -rs PRIVATE_KEY && export PRIVATE_KEY
```

3. Deploy the contract, first to a test network. The network is a name from the
   configuration:

```bash
npx hardhat run {script}.js --network NETWORK
```

4. The script verifies the source on Etherscan. If only that failed, repeat it:

```bash
npx hardhat verify --network NETWORK CONTRACT_ADDRESS
```
"#
            )
        };
        let mut after = String::from("\n## Post-Deployment\n\n- Save the contract address\n");
        for (mark, step) in [
            (
                "setPaymentToken",
                "- Set the token of the payment with `setPaymentToken`\n",
            ),
            (
                "set_payment_token",
                "- Set the token of the payment with `set_payment_token`\n",
            ),
            (
                "initialize(",
                "- Call `initialize`: until then anybody can\n",
            ),
        ] {
            if contract.source.contains(mark) {
                after.push_str(step);
            }
        }
        after.push_str(
            "- The account that deployed the contract is its owner: keep its key safe, or transfer the\n  \
             ownership where the contract allows it\n",
        );
        Ok(format!("# {name} Deployment Guide\n\n{steps}{after}"))
    }

    /// A pipeline for a Foundry project that does what `config` asks for:
    /// `forge test`, `forge test --gas-report`, Slither, and a deployment with
    /// `forge script`, which a person has to start.
    ///
    /// # Errors
    ///
    /// An error for a configuration that asks for nothing.
    pub fn generate_cicd_pipeline(&self, config: &CiCdConfig) -> ChainResult<String> {
        if !(config.auto_test || config.auto_deploy || config.gas_reporting || config.security_scan)
        {
            return refuse("the pipeline has nothing to do: none of its parts is asked for");
        }
        let text = match config.pipeline_type {
            PipelineType::GitHubActions => github(config),
            PipelineType::GitLabCi => gitlab(config),
            PipelineType::CircleCi => circle(config),
        };
        Ok(text.replace("__SLITHER__", "0.11.6"))
    }

    /// The configurations of the test tools that `config` asks for. The tests
    /// themselves need a contract: see
    /// [`generate_property_tests`](Self::generate_property_tests).
    ///
    /// # Errors
    ///
    /// An error for a configuration that asks for nothing.
    pub fn generate_modern_testing(&self, config: &ModernTestingConfig) -> ChainResult<String> {
        let parts: String = [
            (config.echidna, ECHIDNA),
            (config.medusa, MEDUSA),
            (config.foundry_invariants, INVARIANTS),
            (config.mutation_testing, MUTATION),
            (config.differential_testing, DIFFERENTIAL),
        ]
        .into_iter()
        .filter_map(|(asked, part)| asked.then_some(part))
        .collect();
        if parts.is_empty() {
            return refuse("no test tool is asked for");
        }
        Ok(format!("# Modern Testing Tools Configuration\n\n{parts}"))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::types_19::NetworkConfig;

    fn network(name: &str, key: Option<&str>) -> NetworkConfig {
        NetworkConfig {
            name: name.to_string(),
            rpc_url: format!("https://{name}.example.com"),
            chain_id: 1,
            gas_limit: None,
            gas_price: None,
            etherscan_api_key: key.map(ToString::to_string),
        }
    }

    fn contract(platform: TargetPlatform, source: &str) -> GeneratedContract {
        GeneratedContract {
            name: "Case".to_string(),
            source: source.to_string(),
            platform,
            abi: None,
            deployment_script: None,
        }
    }

    fn g() -> ContractGenerator {
        ContractGenerator::new(TargetPlatform::Solidity)
    }

    fn pipeline(pipeline_type: PipelineType, parts: [bool; 4]) -> CiCdConfig {
        CiCdConfig {
            pipeline_type,
            auto_test: parts[0],
            auto_deploy: parts[1],
            gas_reporting: parts[2],
            security_scan: parts[3],
        }
    }

    const PIPELINES: [PipelineType; 3] = [
        PipelineType::GitHubActions,
        PipelineType::GitLabCi,
        PipelineType::CircleCi,
    ];

    /// `(file, text)`: what is reviewed, and checked with the tools.
    pub(crate) fn samples() -> Vec<(String, String)> {
        let mut out = Vec::new();
        for kind in PIPELINES {
            let text = |parts| g().generate_cicd_pipeline(&pipeline(kind, parts)).unwrap();
            out.push((format!("ci_{kind:?}.yml.txt"), text([true; 4])));
            let deploy = text([false, true, false, false]);
            out.push((format!("ci_{kind:?}_deploy.yml.txt"), deploy));
        }
        let config = MultiNetworkConfig {
            networks: vec![
                NetworkConfig {
                    gas_limit: Some(5_000_000),
                    gas_price: Some(50),
                    ..network("mainnet", Some("KEY1"))
                },
                network("base", Some("KEY2")),
            ],
            default_network: "hardhat".to_string(),
        };
        for (file, contract) in [
            (
                "hardhat_solidity.js.txt",
                contract(TargetPlatform::Solidity, "pragma solidity ^0.8.20;"),
            ),
            (
                "hardhat_vyper.js.txt",
                contract(TargetPlatform::Vyper, "# @version ^0.3.0"),
            ),
        ] {
            out.push((file.to_string(), hardhat(&contract, &config).unwrap()));
        }
        let case = contract(TargetPlatform::Solidity, "");
        let deployment = DeploymentConfig {
            network: "mainnet".to_string(),
            gas_limit: Some(5_000_000),
            gas_price: Some(50),
        };
        let script = g().generate_solidity_deployment(&case, &deployment);
        out.push(("deploy.js.txt".to_string(), script.unwrap()));
        let upgrade = g().generate_solidity_upgrade_script(&case, ProxyPattern::Uups);
        out.push(("upgrade.js.txt".to_string(), upgrade.unwrap()));
        let networks = ["ethereum", "polygon", "arbitrum", "optimism"];
        let chains = g().generate_evm_cross_chain_config(&case, &networks);
        out.push(("hardhat_chains.js.txt".to_string(), chains.unwrap()));
        out.push((
            "solcover.js.txt".to_string(),
            g().generate_solidity_coverage_config().unwrap(),
        ));
        out.push((
            "pyproject.toml.txt".to_string(),
            g().generate_vyper_coverage_config().unwrap(),
        ));
        out
    }

    #[test]
    fn a_pipeline_has_the_parts_that_were_asked_for_and_no_others() {
        const COMMANDS: [&str; 4] = [
            "forge test -vvv",
            "forge script",
            "forge test --gas-report",
            "slither .",
        ];
        for kind in PIPELINES {
            for bits in 1..16u8 {
                let parts = [0, 1, 2, 3].map(|bit| bits & (1 << bit) != 0);
                let text = g().generate_cicd_pipeline(&pipeline(kind, parts)).unwrap();
                for (command, asked) in COMMANDS.iter().zip(parts) {
                    assert_eq!(text.contains(command), asked, "{command}: {text}");
                }
            }
            assert!(
                g().generate_cicd_pipeline(&pipeline(kind, [false; 4]))
                    .is_err()
            );
        }
    }

    #[test]
    fn a_deployment_script_names_the_network_it_runs_on() {
        let config = DeploymentConfig {
            network: "mainnet".to_string(),
            gas_limit: None,
            gas_price: None,
        };
        let case = contract(TargetPlatform::Solidity, "");
        let script = g().generate_solidity_deployment(&case, &config).unwrap();
        assert!(script.contains("Deploying Case to ${hre.network.name}..."));
        assert!(!script.contains("to mainnet"), "{script}");
    }

    #[test]
    fn each_test_tool_has_its_part() {
        let all = |parts: [bool; 5]| {
            g().generate_modern_testing(&ModernTestingConfig {
                echidna: parts[0],
                medusa: parts[1],
                foundry_invariants: parts[2],
                mutation_testing: parts[3],
                differential_testing: parts[4],
            })
        };
        for (at, title) in ["Echidna", "Medusa", "Foundry", "Mutation", "Differential"]
            .iter()
            .enumerate()
        {
            let mut parts = [false; 5];
            parts[at] = true;
            let text = all(parts).unwrap();
            assert!(text.contains(&format!("\n## {title} ")), "{text}");
            assert_eq!(text.matches("\n## ").count(), 1, "{text}");
        }
        assert!(all([false; 5]).is_err());
    }

    #[test]
    fn a_hardhat_configuration_is_one_that_hardhat_takes() {
        let solidity = contract(TargetPlatform::Solidity, "pragma solidity 0.8.30;");
        let of = |networks: Vec<NetworkConfig>, default: &str| {
            let default_network = default.to_string();
            hardhat(
                &solidity,
                &MultiNetworkConfig {
                    networks,
                    default_network,
                },
            )
        };
        let one = of(vec![network("a", Some("K")), network("b", Some("K"))], "a").unwrap();
        assert!(one.contains("version: '0.8.30'") && one.contains("apiKey: 'K'\n"));
        assert!(
            !of(vec![network("a", None)], "a")
                .unwrap()
                .contains("etherscan")
        );
        assert!(of(vec![network("a", None)], "b").is_err());
        assert!(of(vec![network("a", None), network("a", None)], "a").is_err());
        assert!(of(vec![network("hardhat", None)], "hardhat").is_err());
        for price in [u64::MAX, 10_000_000] {
            let mut dear = network("a", None);
            dear.gas_price = Some(price);
            assert!(of(vec![dear], "a").is_err(), "{price}");
        }
        let networks = MultiNetworkConfig {
            networks: vec![],
            default_network: "hardhat".to_string(),
        };
        let old = contract(TargetPlatform::Solidity, "pragma solidity >=0.4 <0.6;");
        assert!(hardhat(&old, &networks).is_err());
    }
}
