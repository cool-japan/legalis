# legalis-chain

Smart contract export for Legalis-RS.

## Overview

This crate writes the source of smart contracts, modules and circuits that
check the conditions of a deterministic statute. Statutes with discretion are
refused. The output is source code: compile, test and review it before you
deploy it. The generated contracts have not been audited.

## Supported Platforms

| Family | Targets |
|--------|---------|
| Solidity | Solidity, zkSync Era, Base, Polygon zkEVM, Scroll, Linea, Avalanche Subnet |
| Vyper | Vyper (written for 0.3.10) |
| Rust | RustWasm, Ink!, CosmWasm, Arbitrum Stylus, Solana, NEAR, Polkadot Asset Hub |
| Other languages | Move, Cairo, Sway, Clarity, TON (FunC), TEAL |
| Circuits | Noir, Leo, Circom |

`ContractGenerator::generate` supports all of them. Most of the other
generators (tokens, DeFi, governance and so on) support Solidity only, some
also Vyper; they return an error on other targets.

## Usage

### Generate Solidity Contract

```rust
use legalis_chain::{ContractGenerator, TargetPlatform};
use legalis_core::{Statute, Condition, Effect, EffectType, ComparisonOp};

let statute = Statute::new(
    "adult-rights",
    "Adult Rights Act",
    Effect::new(EffectType::Grant, "Full legal capacity"),
)
.with_precondition(Condition::Age {
    operator: ComparisonOp::GreaterOrEqual,
    value: 18,
});

let generator = ContractGenerator::new(TargetPlatform::Solidity);
let contract = generator.generate(&statute)?;

println!("{}", contract.source);
// Output: Solidity contract with checkEligibility and applyEffect functions
```

### Generate WASM Module

```rust
let generator = ContractGenerator::new(TargetPlatform::RustWasm);
let contract = generator.generate(&statute)?;
// Output: Rust code with wasm_bindgen annotations
```

### Generate Ink! Contract

```rust
let generator = ContractGenerator::new(TargetPlatform::Ink);
let contract = generator.generate(&statute)?;
// Output: ink! contract for Substrate chains
```

### Batch Generation

```rust
let contracts: Vec<Result<GeneratedContract, ChainError>> =
    generator.generate_batch(&statutes);
```

Statutes whose contracts would have the same name all get an error, because one
file or deployment would replace the other.

### Exceptions

A generated contract honours the exceptions of a statute (`EXCEPTION` in the
DSL) and its period of validity: it refuses whoever an exception takes out. An
exception is translated like a precondition, with the same limits.

### Publish a Contract

`publication::contract_digest` identifies a generated contract and
`publication::source_cid` gives the IPFS identifier of its source. Three
features, all off by default, add the networks:

| Feature | Functions |
|---------|-----------|
| `ipfs` | `publish_source`, `fetch_source` (every byte is checked against the identifier) |
| `opentimestamps` | `stamp_contract`, `verify_stamp` (trusts the source of the block headers) |
| `ethereum` | `anchor_contract`, `verify_anchor` (trusts the node for its view of the chain) |

### Verify Proofs on Chain

`verifiers::groth16_verifier` and `verifiers::plonk_verifier` write a Solidity
verifier from the verifying key that snarkjs exports (`snarkjs groth16 setup` or
`plonk setup`, over BN254, which is not post-quantum). A key that anybody could
forge proofs for, such as one without a contribution to its setup, is refused
where the key shows it. No key shows whether somebody kept the secret of its
setup and can forge proofs: use the result of a ceremony. The PLONK verifier has
the interface of those that snarkjs exports.

```rust
use legalis_chain::verifiers::{PlonkVerifyingKey, plonk_verifier};

let key = PlonkVerifyingKey::from_snarkjs(&verification_key_json)?;
let verifier = plonk_verifier("AidVerifier", &key)?;
```

The generated contracts that accept proofs take the address of a deployed
verifier, and those that accept findings of an oracle check its EIP-712
signature. STARK verifiers are not supported.

### Contracts that Hold Funds

| Method | Contract | Trusts |
|--------|----------|--------|
| `generate_concentrated_liquidity_amm` | pool with price ranges, fees and swaps across ranges | nobody |
| `generate_perpetual_futures` | long and short positions against a pool, funding, liquidation | price feed |
| `generate_options_contract` | covered European options, Black-Scholes premium | price feed (premium only) |
| `generate_lending_protocol` | ERC-20 loans against ETH, interest, liquidation | price feed |
| `generate_yield_aggregator` | ERC-4626 vault over registered strategies | owner, strategies |
| `generate_liquid_staking` | ERC-20 token for staked ETH, withdrawal queue | operator, reporter (within limits) |
| `generate_algorithmic_stablecoin` | ERC-20 token whose balances follow the price | price feed, keeper |
| `generate_rwa_tokenization` | ERC-721 register of assets with signed verification | registered signers |
| `generate_token` | ERC-20 (also Vyper), ERC-721 or ERC-1155 | owner, minters |
| `generate_vesting` | tokens for a beneficiary over time, revocable if asked for | owner, if revocable |
| `generate_treasury` | ether within a daily limit; the rest with two approvals | admin |
| `generate_bridge` | locks tokens on one chain, releases them on the other | majority of the validators, owner for the pairs of tokens |
| `generate_dao` | OpenZeppelin governor with a timelock | holders of the token |
| `generate_liquidation_cascade_prevention` | loans whose liquidations are limited per block | price feed, owner for the funds to lend |
| `generate_fair_launch` | one sale at one price, with vesting for the team | owner for the whitelist and the start |

They need OpenZeppelin Contracts 5 and Solidity 0.8.24. Price feeds have the
Chainlink interface; a price that is too old is refused. The documentation of
each method names the arguments of the constructor, and the deployment script that comes with
a contract asks for them (`CONSTRUCTOR_ARGUMENTS`).

A bridge of `generate_bridge` sees only its own chain: somebody has to run the validators that
sign what was locked on the other one. `generate_dao` needs the roles of the timelock after the
deployment.

### Contracts for Regulations

`generate_sec_compliance`, `generate_gdpr_compliance`, `generate_kyc_aml_contract`,
`generate_enterprise_rbac`, `generate_supply_chain_verification` and `generate_audit_trail`
write Solidity contracts that record what the holder of a role states and enforce rules on it,
such as a lock-up or a consent. They cannot know whether an investor is accredited or an identity
is true, and using one does not by itself make anybody compliant. A configuration whose parts
contradict each other is refused.

### More than One Chain

`generate_bridge_adapter` writes a contract that hands ERC-20 tokens to a bridge: `LayerZero`
(OFT contracts of version 2), `Wormhole` (Token Bridge), `CCIP` (Chainlink) or `Hyperlane`
(warp routes). Another name is an "unsupported" error.

```rust
let adapter = generator.generate_bridge_adapter("CCIP")?;
```

`bridgeToken` moves the exact amount or fails, pays the fee that the bridge asks for and
returns the rest. The owner registers the tokens and the number that the bridge gives to each
chain. A transfer through Wormhole has to be redeemed on the other chain.

`generate_cross_chain_message_passing` writes a messenger that delivers a message once a
number of relayers have confirmed it. The relayers are trusted, and this crate has none.
`generate_layerzero_integration` and `generate_axelar_integration` write contracts that send
messages to their peers on other chains, and accept only theirs, through LayerZero 2 or Axelar.

| Method | Contract |
|--------|----------|
| `generate_cross_chain_token` | ERC-20 with one supply on all chains: burned on one, created on the other |
| `generate_cross_chain_nft` | ERC-721 that exists on one chain at a time |
| `generate_unified_liquidity` | pools of a token on several chains, and claims on each other's liquidity |

These three accept what a majority of named validators signed (EIP-712, each message once).
The validators are trusted, and this crate has no program for them.

`generate_multi_chain_deployment_orchestration` and `generate_cross_chain_state_verification`
write scripts for Node.js that deploy a contract to several chains and compare what it says
there. Both exit with an error when a chain could not be reached.

### Review a Contract

`generate_ai_vuln_detection_with` writes a report with the findings of the
pattern rules, of an analysis of the structure of Solidity sources, and of a
model. This crate has no model: `vulnerability_model::CommandModel` runs a
program that you supply, and without one a report that asks for a model
(`enable_ml`, the default) is a "not configured" error.

```rust
use legalis_chain::{AiVulnDetectionConfig, vulnerability_model::CommandModel};
use legalis_core::clock::SystemClock;

let model = CommandModel::new("review-model");
let config = AiVulnDetectionConfig::default();
let report =
    generator.generate_ai_vuln_detection_with(&contract, &config, Some(&model), &SystemClock)?;
```

`generate_intelligent_audit_with` writes a report from the rules, the common practices (compiler
version, documentation, reasons, events), a model and other contracts to compare with. A model or
contracts that the configuration asks for and nobody supplies are a "not configured" error; the
default configuration asks for both. With `auto_fix` the report has the source with changes that
leave its interface and storage as they are; they repair no finding. The score counts findings of
the rules, and there is none for a source that could not be read or that lacks a base.

Four documents are written from the functions and variables of a Solidity source:

| Method | Document |
|--------|----------|
| `generate_threat_model` | STRIDE, PASTA, attack trees or data flow, with the functions concerned |
| `generate_incident_response_playbook` | what to watch, and which functions stop, empty or replace the contract |
| `generate_audit_preparation_guide` | scope, missing documentation, cases for tests, open questions |
| `generate_contract_visualization` | diagram, JSON, and a model in glTF 2.0 for a 3D or AR viewer |

They state what the source shows and leave decisions as open points. `contract_graph` gives the
facts behind them:

```rust
use legalis_chain::contract_graph::{ContractGraph, EdgeKind, NodeKind};

let graph = ContractGraph::of(&contract, &dependencies)?;
for entry in graph.of_kind(NodeKind::Entry) {
    if !graph.asks_caller(entry) && !graph.effects(entry, EdgeKind::Writes).is_empty() {
        println!("anyone can change the state through {}", graph.title(entry));
    }
}
```

### Rules in Words

`generate_natural_language_contract_with` generates the contract for a rule that is described in
words. This crate has no model that reads a text: `natural_language::CommandLanguageModel` runs a
program that you supply, which answers with a statute in JSON-LD and the parts of the text that
the statute leaves out. A part that is left out is an error, and so is a contract without a
model. Nobody checks that the statute means what the text says: compare them.

```rust
use legalis_chain::{NaturalLanguageContractConfig, natural_language::CommandLanguageModel};

let model = CommandLanguageModel::new("read-rule");
let config = NaturalLanguageContractConfig::default();
let contract = generator.generate_natural_language_contract_with(
    "Card", "Adults get a library card.", &config, Some(&model))?;
```

### Clauses and Votes

`generate_legal_clause_optimization_contract` writes a register of clauses. Its admin adds the
texts, replaces a stored text by its digest (`optimizeClause`) and sets the text that it
recommends for a type; the contract writes and judges none. `generate_virtual_governance_contract`
writes a contract whose proposals are calls: holders of an ERC-5805 token vote with what they had
when the proposal was made, and anyone can execute a call that passed.

| Method | Contract |
|--------|----------|
| `generate_dao_statute_governance` | Governor of OpenZeppelin 5 with its timelock, or a complete Vyper contract: snapshot votes, quorum, threshold, delay. The guardian of `emergency_enabled` can call anything without a vote |
| `generate_adaptive_contract` | a parameter that follows a price, its usage (rule of EIP-1559), signed predictions, the decisions of a governor, or a mean of these |
| `generate_oracle_ai_contract` | questions to a model that runs off-chain; the contract trusts the oracle that answers |
| `generate_portable_legal_status_contract` | a status that enough different authorities attested exactly as it is |

### Disputes

`generate_arbitration_contract` writes a court. Arbitrators register with a stake, a panel is
drawn by lot from a later block hash, more than half of it has to agree, and who does not vote
loses the stake. The Kleros type has the interface of ERC-792 and the Aragon type that of Aragon
Court, so that arbitrable contracts can use them; they hold their own court and send nothing to
Kleros or Aragon. The multi-sig type has named arbitrators without a stake. The proposer of a
block can influence the lot. `generate_dispute_resolution_contract` takes the signed decision of
a model; a person decides when the model is unsure or a party appeals.

### Intents

An intent names an outcome and leaves the way to a solver. All of these contracts exist in
Solidity and in Vyper.

| Method | Contract |
|--------|----------|
| `generate_intent_spec_contract` | calls the solver that the owner names, and pays it when the conditions hold |
| `generate_mev_protected_intent` | the same behind a commitment, a relay, shares of a key, an auction or a price limit |
| `generate_intent_composition` | up to 32 intents in a fixed order, in any order, or each after those it waits for; all or none, or with failures given up or tried again |
| `generate_solver_network_contract` | register of solvers, their offers, fees and reputation |

A contract can check the time and the balance of an account. Conditions of another type are an
"unsupported" error, except that an intent of a composition can wait for another one. Without a
postcondition, the owner alone answers for the solver.

### Wallets, Breakers and Accounts

| Method | Contract |
|--------|----------|
| `generate_multisig` | wallet whose transactions need several of its owners, with a daily limit if wanted |
| `generate_circuit_breaker` | holds ether that operators pay out, until the circuit breaks |
| `generate_mev_protection` | swaps at an exchange with a limit from price feeds, a minimum, and a commitment before it |
| `generate_state_channel`, `generate_plasma_contract` | payment channel; root chain side of Plasma Cash with exits and challenges |
| `generate_smart_account` | ERC-4337 account with session keys, guardians and a daily limit |
| `generate_paymaster` | pays the gas of operations: approved by a signer, for tokens, or from deposits |

They are Solidity; the breaker and the swap are also Vyper. The account and the paymasters take
the address of an entry point from v0.7 on. A session key can call only the functions that the
owner names, up to a limit that includes the gas; a recovery by guardians waits two days, in
which the owner can stop it.

### Registers

`generate_health_data_contract`, `generate_genetic_privacy_contract`,
`generate_life_event_trigger_contract`, `generate_carbon_credit_contract`,
`generate_iot_sensor_contract`, `generate_environmental_monitoring_contract`,
`generate_biodiversity_offset_contract`, `generate_circular_economy_contract`,
`generate_virtual_property_contract`, `generate_metaverse_portability_contract` and
`generate_avatar_rights_contract` write Solidity that records what registered signers or
operators state, each statement once. A contract cannot see whether the statement is true.
Documents stay off the chain; the contracts keep their hashes.

### Agents, Treasuries and Reputation

`generate_autonomous_enforcement` (Solidity and Vyper) checks accounts by rules such as
`balance < 1000 and not score >= limit`. Metrics other than the balance are reported to it, and
a sentence as a condition is an "unsupported" error. It can freeze, penalize and escalate within
its own books only: other contracts have to ask it.

`generate_ai_managed_treasury` (Solidity) holds ERC-20 tokens. A model that runs elsewhere sends
the shares it wants; the contract keeps the limits of the configuration, calculates the swaps and
refuses those that are more than 1 percent below the price feeds. You supply the adapter to an
exchange. The strategy is a text for the model.

`generate_reputation_access_control` (Solidity) gives access by tiers of a score that decays by
itself. A manager reports the points.

### Contracts between Planets

These are Solidity. The members of a committee are named when the contract is deployed; each
confirms once.

| Method | Contract |
|--------|----------|
| `generate_latency_tolerant_consensus` | agreement of more than two thirds of the validators on one block after the other, with rounds as long as the signals need |
| `generate_delay_tolerant_verification` | verification by separate answers, checkpoints, Merkle roots, bundles, or dispute within a time |
| `generate_multi_planetary_jurisdiction` | which jurisdiction decides a dispute: by first filing, vote, arbitrator or rank |
| `generate_time_dilated_temporal` | agreements that run on a clock with the rate of special relativity, compared with a real clock from time to time |
| `generate_satellite_oracle` | data that several satellites sent alike, with the delay of their orbit |

### Post-Quantum Contracts

`generate_lattice_crypto_contract` and `generate_quantum_resistant_contract` take the address of
a contract that verifies post-quantum signatures (interface `IPostQuantumVerifier`); this crate
has none, because the EVM has no instruction for them. `generate_quantum_safe_hash_contract`
computes SHA-3, SHAKE256, BLAKE3, Whirlpool or Groestl in the contract, at about 0.2 to 0.7
million gas for each block (1.8 million for Groestl above 256 bits). `generate_qkd_contract` follows the
hashes of keys that the management system of a link reports with its signature; it cannot check
the quantum channel.

### Check an Upgrade, a Size and a Source

`storage_layout` computes where a Solidity contract keeps its variables, and compares two
versions:

```rust
use legalis_chain::storage_layout::{StorageLayout, compare_storage};

let changes = compare_storage(
    &StorageLayout::of(&old_version, &dependencies)?,
    &StorageLayout::of(&new_version, &dependencies)?,
);
let safe = !changes.iter().any(|change| change.is_collision());
```

Every base contract has to be among the dependencies; a missing one is an error, not a guess.
`generate_storage_upgrade_check` writes the same as a report. `generate_storage_gaps`,
`generate_storage_packing_optimization`, `generate_calldata_memory_optimization`,
`generate_constant_propagation`, `generate_dead_code_elimination`,
`generate_loop_unrolling_suggestions`, `generate_dependency_resolution`,
`generate_contract_graph_visualization` and `generate_cross_contract_verification` read the
syntax tree of the source. `deployment_order` gives an order in which each contract comes after
those it needs, or an error that names the cycle or the missing source, and `SourceOutline::of`
lists what a source declares.

The size of a contract is known only after compiling. `generate_contract_size_report` takes a
compiler and compares with the limits of Ethereum:

```rust
use legalis_chain::compiler::SolcCommand;

let solc = SolcCommand::new("solc").with_base_path(".");
let report = generator.generate_contract_size_report(&contract, &solc)?;
```

`generate_gas_report` takes the same compiler and lists the gas that it expects each function to
need. It finds no bound where the gas depends on the state or on the length of an argument.

`generate_bytecode_optimization` lists what in the source makes the contract larger or dearer than
it has to be, with the lines, and `generate_interactive_tutorial` calls the functions that the
contract has. `generate_shared_library_deployment` writes a library with external functions, and a
script that links contracts to it.

### Assets, Rollouts and Self-Management

| Module | Contracts |
|--------|-----------|
| `tokenization` | real estate, commodities, licences, shares of revenue, fractions of an NFT |
| `evolution` | votes on upgrades, feature flags, A/B tests, gradual rollouts, a pause that expires |
| `autonomous` | recovery from a breach, a controlled parameter, quotas, metrics, batches that wait for a low fee |
| `composition` | contracts from parts and templates, order of inheritance, order of deployment |

What these contracts cannot know is reported to them: the custodian states the reserve, and the
reporters that the owner names state the health of a system. They are trusted for it.

### Look for Weaknesses

`SecurityAnalyzer::try_analyze` reads a contract in its language. In Solidity it follows each
function that can be called from outside, through modifiers and internal calls, and asks who may
do what: money that leaves on anybody's word, state written after a call, roles that anybody
takes, prices that nobody questions, verifiers that accept everything. For the other languages it
looks at who may call, at panics, at verifiers and at the signals of a circuit.

```rust
use legalis_chain::SecurityAnalyzer;

let analysis = SecurityAnalyzer::try_analyze(&contract)?;
for found in &analysis.vulnerabilities {
    println!("{:?} in line {:?}: {}", found.severity, found.line, found.description);
}
```

A source that it cannot read is an error; `analyze`, which cannot return one, gives the score 0
and says so. No finding does not mean that a contract is safe.

`analyze_security` runs quicker rules over one source. `SecurityScan::analyzed` says whether
they could be applied: a scan of another language than Solidity is not clean, but empty.

### Runbooks

`generate_rollback_strategy` writes the steps back to the previous version with the calls that the
contract has for that, or an error when it has none. `generate_canary_deployment` gives a new
version to a growing share of the users. Both contain a script for Foundry's `cast`.

### Generate Tests for a Contract

`generate_property_tests` writes tests for Foundry, Halmos, Kontrol or Echidna from what the source of a
contract says: which functions only the owner may call, which rule `checkEligibility` applies,
what `applyEffect` records. For a contract with an initializer it also writes upgrade and
rollback tests, and `PropertyTestKind::Chaos` random sequences of calls by strangers, one of them
a contract that calls back when it is paid. A contract with none of this gets an error.
`generate_wake_tests` writes tests in Python for Wake.

```rust
use legalis_chain::{PropertyTestKind, PropertyTestOptions};

let options = PropertyTestOptions::default().with_statute(&statute);
let tests = generator.generate_property_tests(&contract, PropertyTestKind::Foundry, &options)?;
```

Pass the statute: without it, the expected rule is copied from the contract, and the tests
notice only later changes. The Foundry and Echidna tests then also leave out a rule that asks
for a text, because the contract has only its hash, and say so in a comment.

`generate_version_comparison_tests` writes tests for Foundry that make the same calls to two
versions of a contract. They fail when a version accepts another call, answers, refuses, pays or
reports events differently, or reads differently afterwards. Functions that only the new version
has are named in a comment. `generate_fork_testing_utilities` writes the Foundry tests for the
state of a live chain.

`generate_test_suite` writes a suite with fixed cases for Foundry, Hardhat 2 or, for a Vyper
contract, ape: facts that meet the rule, and for each condition facts that miss it. The cases
are found by evaluating the rule. `generate_test_suite_with` also takes the statute, which a rule
with texts needs.

`generate_compilation_tests`, `generate_deployment_simulation_tests`, `generate_gas_benchmarks`
and `generate_security_test_suite` write further suites for Hardhat 2, from the functions that the
contract has. A contract whose constructor takes arguments is an error there.

`generate_formal_verification` writes a specification for the Certora Prover, annotations for
Scribble, a configuration for Slither and a list of invariants, all from the source. It proves
nothing: the tools have to be run.

### Contracts for OpenZeppelin, Rollups and Pipelines

The proxies, `generate_with_inheritance` and the intents contract import version 5 of the
OpenZeppelin contracts. `generate_diamond_proxy` writes the proxy for the facets of
`generate_diamond`. `generate_solana_with_id` puts the id of a program into `declare_id!`;
without it, the deployment script does that with `anchor keys sync`.

`generate_layer2_optimized` adds what the configuration asks for: a `multicall`, and calls whose
data `compress_calldata` has shortened. `generate_cicd_pipeline` writes a pipeline for GitHub,
GitLab or CircleCI; a deployment in it waits for a person.

## Generated Contract Structure

### Solidity Output

Shortened:

```solidity
pragma solidity ^0.8.0;

/// @title Adult Rights Act
/// @notice Auto-generated from Legalis-RS
contract AdultRights {
    address public immutable owner;
    mapping(address => bool) public eligible;

    constructor() {
        owner = msg.sender;
    }

    /// @notice Check if an entity meets the preconditions
    /// @dev Reverts unless every condition of the statute holds for the stated facts
    /// @param age age in completed years
    function checkEligibility(
        uint256 age
    ) public returns (bool) {
        require(age >= 18, "Age requirement not met");
        emit EligibilityChecked(msg.sender, true);
        return true;
    }

    /// @notice Apply the legal effect
    function applyEffect(address beneficiary) public {
        require(msg.sender == owner, "Only owner can apply effects");
        require(beneficiary != address(0), "Invalid beneficiary");

        eligible[beneficiary] = true;
        emit EffectApplied(beneficiary, "Grant");
    }
}
```

The contract checks the rule against the facts that the caller states. It does
not check the facts, and `applyEffect` relies on the owner.

### What Applying the Effect Does

| Effect | The contract |
|--------|--------------|
| Grant | records the beneficiary as eligible |
| Revoke, Obligation, Prohibition, StatusChange, Custom | records that the effect applies to the beneficiary |
| MonetaryTransfer | pays the parameter `amount` and records the sum paid |

The owner pays in the call that applies the effect; the contract holds no money.
A `currency` that is the coin of the chain (ETH, APT, TON, STX, ALEO, NEAR) is paid
in that coin. Any other currency, and every payment on Cairo, CosmWasm and
Avalanche Subnet, is paid in a token or denomination that the owner sets once,
scaled by its decimals. Nobody checks that the token is worth the currency of the
statute. Generation fails with `UnsupportedEffect` when

- `amount` is missing, not positive, or finer than the smallest unit of the coin,
- the beneficiary owes the money (`direction` = `debit`, or `type` = `Tax`, `Fine`
  or `Fee`), because a contract cannot take money out of an account,
- a TON, Leo or NEAR contract would have to pay in a token.

The outputs for RustWasm, Ink, Polkadot Asset Hub, Solana, TEAL, Noir and Circom
check the conditions only; they have no function that applies the effect.

The owner is who deploys the contract, except: Cairo and NEAR take the owner as an
argument, Sway has the configurable `OWNER`, and TON reads it from the initial data.

## Discretionary Statute Protection

Statutes with `discretion_logic` cannot be exported to smart contracts:

```rust
let discretionary_statute = Statute::new(...)
    .with_discretion("Consider special circumstances");

let result = generator.generate(&discretionary_statute);
assert!(matches!(result, Err(ChainError::DiscretionaryStatute(_))));
```

This is intentional - discretionary decisions require human judgment and cannot be encoded into immutable smart contract logic.

## Error Types

```rust
pub enum ChainError {
    DiscretionaryStatute(String),  // Cannot export discretionary statutes
    UnsupportedCondition(String),  // Condition type not supported
    UnsupportedEffect(String),     // Effect type not supported
    GenerationError(String),       // General generation error
}
```

## Generated Contract Type

```rust
pub struct GeneratedContract {
    pub name: String,              // Contract/module name
    pub source: String,            // Generated source code
    pub platform: TargetPlatform,  // Target platform
    pub abi: Option<String>,       // JSON ABI, read from the source
    pub deployment_script: Option<String>,
}
```

## Condition Mapping

Every condition becomes a check over the parameters of the generated function,
or generation fails with `UnsupportedCondition`.

| legalis-core Condition | Parameter |
|------------------------|-----------|
| Age, Income | `age`, `income` |
| ResidencyDuration, Duration | `residency_months`, `duration_<unit>` |
| Percentage | `pct_<context>` |
| HasAttribute | `has_<key>` |
| AttributeEquals, SetMembership, Pattern | `has_<key>` and `attr_<key>` |
| Threshold, Calculation, Fuzzy | `num_<key>` (whole numbers) |
| Geographic | `in_<type>_<region>` |
| EntityRelationship | `rel_<type>`, `rel_<type>_<target>` |
| DateRange, Temporal | the time of the chain, or `current_time` |
| AND, OR, NOT, Composite, Probabilistic | those of their parts |
| Custom | always an error: only a person can judge it |

A contract takes at most 12 facts, and one in a batch contract at most 8; a
statute that reads more is a `GenerationError`. Some languages add limits, such as patterns with no equivalent test; the error
names the condition and the target. Parameter names are written in the style of
the target.

## License

Apache-2.0
