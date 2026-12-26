# legalis-chain TODO

## Status Summary

Released with the workspace (see the root `Cargo.toml`); the "v0.x" numbers below are
stages of this list, not releases. A checked item means that a generator
exists, not that its output was compiled or audited. What has been checked:

- All 24 statute targets share one translation of conditions, which is tested
  against the evaluator of legalis-core, and have reviewed reference outputs.
- The conditions in the generated Solidity, Vyper, Scroll, RustWasm, NEAR, Leo, TEAL
  and Clarity sources are also evaluated in tests.
- The effects are written by one lowering (`src/generate/effects.rs`), with reviewed
  outputs in `tests/golden/effects`. Those outputs were compiled, and payments, records
  and refusals were run: Solidity, zkSync, Avalanche and Vyper in an EVM, Move, Cairo,
  Sway, CosmWasm, NEAR and Stylus in the test environments of their toolchains, FunC and
  Clarity in simulated chains, Leo on a local node. Two things could not be run: a token
  payment that succeeds on Stylus, and a Sway payment to an account that is not a contract.
- The Solidity, Vyper and Circom reference outputs were compiled; the Solidity
  proof, oracle and monitor contracts were run in an EVM.
- The eight contracts of `src/generate/defi`, and the rollup helper with proofs of a
  small test circuit, were compiled and run in an EVM. A part of
  the results is in `tests/fixtures/defi_evm.json`; the tests compare it with their own
  calculations and refuse a source that has changed since. None of them was audited.
- The reports on Solidity sources (storage layout, packing, gaps, calldata, constants, dead
  code, loops, dependencies, calls between contracts) read a syntax tree. Layouts and
  selectors were compared with solc; the changes they propose for a sample contract were
  compiled, and gave the same results in an EVM.
- The generated tests in `tests/golden/property_tests` pass with Foundry, Halmos and Echidna
  on the contracts they were made for. Planted defects in owner checks, rules, records,
  payments and initializers made them fail; Echidna was tried on a part of the defects. The
  SMTChecker proved the assertions generated for the five statute contracts, except one on
  the token payment.
- The bridge adapters have the interfaces of the published sources (the selectors are in
  `tests/fixtures/bridge_selectors.json`). They and the messenger were compiled and run in
  Foundry with substitutes for the bridges, also hostile ones, not with the bridges
  themselves. None of them was audited.
- The tests that compare two versions pass on equal versions, and failed for each of 31
  planted defects. The scripts for several chains were run in Node.js against local nodes,
  with a substitute for Hardhat.
- The Noir reference outputs were compiled and executed. The outputs for RustWasm, Ink,
  Polkadot Asset Hub and TEAL were not compiled with their toolchains. Two Solana outputs
  passed `cargo check` with anchor-lang 1.2.
- The test suites in `tests/golden/property_tests` (`*.suite.*`) pass with Foundry, Hardhat 2
  and ape on the contracts they were made for. A test of a time that has passed is skipped by
  Hardhat and ape.
- The contracts of `src/generate/control`, the proxies, the diamond with its facets, a child of
  OpenZeppelin 5.6 and the additions for a rollup were compiled and run in Foundry, the bundler
  against the code of the EntryPoints 0.6, 0.7 and 0.8. None of them was audited.
- In `tests/golden/tooling`, the Hardhat configurations, the Hardhat deployment script, both
  coverage configurations and the setup script for Circom were run. The pipelines are valid by
  the schemas of their services, and were not run there. The deployment scripts of the other
  platforms were only checked by the shell.

- The contracts of `src/generate/intents`, `agents` and `space`, and those for regulations, were
  compiled with solc 0.8.30 and vyper 0.3.10. Their ABIs are derived from the sources and equal
  those of the compilers (`tests/fixtures/compiled_abi.json`). The first three groups were also run
  in Foundry, with hostile solvers and an exchange that pays too little. None of them was audited.
- The contracts of `src/tokenization`, `evolution`, `autonomous`, the built-in templates, the
  shared library and the assets and messengers of `src/generate/cross_chain` were compiled, and
  most of them run in Foundry (`tests/fixtures/lifecycle.t.sol`; what passed is in
  `lifecycle_evm.json`). None of them was audited.
- The PLONK verifiers were run in Foundry with proofs that snarkjs 0.8.1 made, for the circuit of a
  statute among others: every changed word of a proof and every changed input was refused
  (`tests/fixtures/plonk.t.sol`). Nobody else reviewed them.

- The contracts of `src/generate/guarded`, `registers` and `accounts` (wallet, circuit breaker,
  swaps within bounds, channel, Plasma, health to avatar, ERC-4337 account and paymasters) were
  compiled in every configuration, and run in Foundry in a part of them; account and paymasters
  against the EntryPoints 0.7, 0.8 and 0.9. None of them was audited.
- `SecurityAnalyzer` finds nothing in all of these configurations, nothing in the generated
  statutes, and nothing critical or high in the other reference outputs. Planted defects of each
  kind are found. It was not measured on contracts of others.
- The tests for Kontrol passed under Halmos, whose form they share; Kontrol itself was not run.
  The random calls (`Chaos`) found planted defects in Foundry. The tests for Wake ran with Wake 5.
  The scripts for a rollback and a canary ran on a local node.

- The contracts of `src/generate/assets` and `compliance` were compiled in all their combinations
  of parts, and run in Foundry, with forged and repeated signatures, tokens that take a fee, and
  random transfers between snapshots. The suites of `property_tests/hardhat.rs` pass with
  Hardhat 2, and six planted defects made them fail. The upgrade scripts ran with the plugin of
  OpenZeppelin on a local chain, also for an upgrade that reverted. None of the contracts was
  audited.

## OPEN (found while hardening 0.1.7)

Generated code that still has placeholders or constants:

- [ ] Compile the RustWasm, Ink, Polkadot Asset Hub and TEAL outputs; deploy a Solana one
- [ ] Token payments on TON, Leo and NEAR (`UnsupportedEffect` today)
- [ ] The Solidity factory owns the contracts it creates

Known limits of `src/generate/intents`, `agents` and `space`:

- [ ] AI treasury, reputation and the contracts between planets: no Vyper
- [ ] Agents: a check walks through 20 accounts; 16 rules with several comparisons and different
  actions exceed the size limit of Ethereum
- [ ] No adapter to an exchange is supplied for the AI treasury

Known limits of `src/generate/guarded`, `registers` and `accounts`:

- [ ] Channel and Plasma: disputes need somebody who watches the chain
- [ ] What a register holds is what its signers and operators say; no contract sees the forest,
  the patient or the sensor
- [ ] Vyper has only the circuit breaker and the swap
- [ ] ERC-4337: no account behind a proxy or a factory, no passkeys, no EntryPoint 0.6
- [ ] Kontrol was not run; `kontrol build && kontrol prove --match-test <Name>KontrolTest.prove_`
- [ ] Aderyn was not run with the generated configuration

Known limits of `SecurityAnalyzer`:

- [ ] Loops are followed once, assembly is read as words, `unchecked` is not looked at
- [ ] Languages other than Solidity: who may call, panics, verifiers and signals; no order of
  calls and writes

Known limits of `src/generate/defi`:

- [ ] Perpetuals: one position per trader; prices of the feed only, no order book
- [ ] Price feeds: no check of a rollup's sequencer uptime feed
- [ ] Liquid staking: one reporter, not a quorum; no proof of the validators' balances
- [ ] Options: an option cannot be transferred
- [ ] Structural analysis: branches, types and inherited code of other files

Known limits of `src/generate/{courts,governed,post_quantum}`:

- [ ] Courts: the lot depends on a block hash, votes are public while others vote, and the
  courts do not pass disputes on to Kleros or Aragon Court
- [ ] No verifier contract for ML-DSA, SLH-DSA or Falcon signatures: its address is an argument
- [ ] The Vyper DAO needs a token that counts blocks and has no votes by signature
- [ ] Predictions, inferences and decisions of models are signed or sent, not proved

Known limits of the reports on sources and of the generated property tests:

- [ ] Solidity only; a Vyper source is an `Unsupported` error
- [ ] The storage packing search is a heuristic; the report says when a shorter order may exist
- [ ] Without the statute, the tests for Foundry and Echidna leave out a rule that asks for a
  text, because the contract has only its hash; the tests for Halmos keep it
- [ ] Property tests cover owners, `checkEligibility` and `applyEffect`; other rules of a
  contract need tests of their own
- [ ] The Certora specifications were type-checked, not proved: the prover needs an account.
  Certora, Scribble and invariants are for Solidity contracts whose properties can be read

Known limits of `src/generate/cross_chain`:

- [ ] No token adapter for Axelar: its token service does not tell the fee of a transfer.
  `generate_axelar_integration` sends and receives calls
- [ ] The adapters send; tokens go to the recipient directly, without data for a contract
- [ ] The messengers for LayerZero 2 and Axelar were run with substitutes, not with the bridges;
  how the Axelar gateway writes the address of an EVM sender was not verified
- [ ] The validators of the token, collectible and pools on several chains are not supplied
- [ ] The configurations in `generate_mutation_tests` and `generate_coverage_guided_fuzzing`
  were written from the documentation of Gambit and Medusa, and not run

Known limits of `src/generate/assets` and `compliance`:

- [ ] No validator software for the bridge, and no way back for tokens that it cannot release
- [ ] Vyper has only the ERC-20 token, without snapshots
- [ ] The bridge needs the same decimals on both chains

Known limits of the test suites, scripts and additions for a rollup:

- [ ] A Hardhat suite has no fuzz tests, no constructor arguments and no token payment that
  succeeds; an ape suite has no fuzz tests, and checks an effect only where it is a flag
- [ ] The scripts for TON, Teal, Clarity, Noir, Stylus, NEAR, Sway, Leo and Solana were not run
- [ ] The setup script for Circom has one contributor: real use needs a ceremony
- [ ] Compressed calls of `generate_layer2_optimized` were not measured on a rollup

Not available:

- [ ] A model for the vulnerability report: `CommandModel` asks a program of the user's
- [ ] A model that reads rules in words: `CommandLanguageModel` asks a program of the user's
- [ ] STARK verifier generation (an error today)

## COMPLETED (2026-06-14 — modular builder + security detectors)

Two new pure-Rust modules, every file < 600 lines, additive and backward-compatible.

### Contract Composition (v0.4.7)

New module `src/composition/` (`mod.rs` + 4 implementation files + `tests.rs`):

- **Modular contract builder** — `ModularContractBuilder` + `ContractComponent`
  (`builder.rs`). Composes a single Solidity contract from reusable component
  mixins (imports / bases / state vars / events / modifiers / functions),
  de-duplicating imports and bases, banner-commenting each contributing
  component for traceability, rejecting exact-duplicate member declarations
  (whitespace-normalised), and emitting the `is`-clause through the inheritance
  optimizer so bases are in C3 order.
- **Contract templates library** — `TemplateLibrary` + `ContractTemplate` +
  `TemplateParam` + `ParamKind` (`templates.rs`). Parameterized `{{placeholder}}`
  templates with *typed* parameter validation (`Identifier`, `UnsignedInt`,
  `Address`, `Text`, `Boolean`), default values, unknown-key rejection and an
  unexpanded-placeholder guard. Ships a curated builtin set
  (`with_builtins`): a capped/ownable ERC-20, a role-gated pausable
  SafeERC20/ReentrancyGuard vault, and a timelocked escrow — all emitting
  compile-ready NatSpec'd Solidity.
- **Contract inheritance optimizer** — `InheritanceHierarchy` + `InheritanceNode`
  (`inheritance.rs`). Exact **C3 linearization** (the same MRO algorithm
  Solidity/Python use), producing the full MRO of any contract and an optimized
  most-base-first direct-base list with transitively-redundant bases removed.
  Inconsistent hierarchies and parent cycles are reported as errors (matching
  Solidity's "linearization impossible").
- **Dependency management** — `DependencyGraph` (`dependencies.rs`). Tracks
  inter-contract "depends-on" edges and produces a deterministic, insertion-stable
  Kahn topological deployment order, with cycle detection and transitive-closure
  queries.

`drag-and-drop contract assembly` deferred (UI; no front-end runtime in a
library crate).

### Advanced Security analyzers (v0.4.9)

New module `src/security_analysis/` (`mod.rs` + 5 detector files + `tests.rs`):

- Shared structured result types: `SecurityFinding` (category + `rule_id` +
  `Severity` + explanation + remediation + optional source line),
  `FindingCategory`, `SecurityScan` (severity-sorted findings + `0..=100`
  risk score), and the `analyze_security` orchestrator (EVM-targets only;
  non-EVM returned a clean perfect-score scan; since 0.1.7 such a scan has
  `analyzed: false` and is not clean). Reuses the crate's existing
  `Severity` enum.
- **Runtime exploit detection** (`runtime_exploit.rs`): `tx.origin` auth,
  unguarded `delegatecall` forwarding caller data, `selfdestruct`, predictable
  block-entropy randomness, unchecked low-level `call`/`send`, and unrestricted
  arbitrary-call sinks.
- **Honeypot detection** (`honeypot.rs`): owner/whitelist-only transfer gates
  with no opt-in, blacklist transfer traps, uncapped owner-settable sell tax,
  fake (no-value-transfer) withdraw/claim, and unconditional-revert transfer
  paths.
- **Rug-pull prevention** (`rug_pull.rs`): uncapped owner mint, owner
  whole-balance drain, uncapped fee setter, upgradeable proxy without an upgrade
  timelock, and zero-able max-tx freeze.
- **Sandwich-attack mitigation** (`sandwich.rs`): swap/reserve-pricing flows
  lacking an enforced slippage bound or deadline, and spot-reserve pricing
  without a TWAP — each finding suggests slippage bounds / deadlines / private
  mempool / TWAP mitigations.
- **Front-running protection** (`front_running.rs`): first-caller rewards,
  plaintext-secret submissions, open-bid auctions, and the ERC-20 approve race —
  each suggesting commit-reveal / sealed-bid / increaseAllowance mitigations.

**Tests:** 82 new `#[test]`s (165 → 247 total), including positive (vulnerable)
*and* negative (safe) fixtures for every detector and explicit no-false-positive
assertions against the crate's own hardened generators/templates.
`cargo clippy -p legalis-chain --all-targets -- -D warnings` is clean; all
doctests pass.

---

### 2026-06-14 — Autonomous Management (v0.4.8) COMPLETED

New module `src/autonomous/` (`mod.rs` + 5 generator files + `tests.rs`, every file < 800 lines):

- **Config types:** `SelfHealingConfig`, `AutoOptimizerConfig`, `ResourceManagerConfig`,
  `PerformanceMonitorConfig`, `CostOptimizerConfig`, plus supporting enums `HealthState`,
  `ControlSense` and the `HealthInvariant` record.
- **Control-domain math (pure Rust, validated before any codegen):** `next_health_state`
  (the `Healthy -> Degraded -> Recovering -> Healthy` FSM with cool-down auto-resume),
  `classify_in_band`, `adjust_parameter` + `clamp_value` (bounded step/feedback controller),
  `token_bucket_available` + `can_consume` + `epoch_index` (rate-limit + budget math),
  `ema_update` + `health_score` (monitoring aggregates), `batch_savings` + `should_defer`
  (cost heuristics); `invariant_constant_name` / `operation_constant_name` identifier
  sanitisers (reusing the evolution module's `sanitize_identifier`).
- **Generators on `ContractGenerator`** emitting EVM (Solidity) source and composing across
  the EVM-family targets (reusing `is_evm_target`): `generate_self_healing` (autonomous
  breach-detect → checkpoint-restore → auto-resume, distinct from the guardian-triggered
  emergency pause), `generate_auto_optimizer` (runtime feedback controller, distinct from the
  compile-time gas hints), `generate_resource_manager` (global/per-caller token bucket +
  per-epoch budget), `generate_performance_monitor` (self-instrumenting `measured` modifier
  with EMA/min/max + optional health score, distinct from the domain-specific compliance/
  environmental monitors), `generate_cost_optimizer` (batched multicall + storage-refund
  harvest + base-fee guard).
- **Quality:** autonomous recovery needs no privileged operator in the hot path;
  ReentrancyGuard + CEI on the keeper-rewarded and batched-call paths; bounded controller
  steps; lazy-refill buckets; security/gas notes embedded as NatSpec. On-chain routines
  (`_transition`, `_adjust`, `_available`, `_ema`, `estimateSavings`, `_shouldDefer`) mirror
  the pure-Rust math for parity. Non-EVM targets return a `ChainError::GenerationError`.
- **Tests:** 26 new `#[test]`s (139 -> 165 total). `cargo clippy -p legalis-chain
  --all-targets -- -D warnings` is clean; all doctests pass.

---

### 2026-06-14 — Dynamic Contract Evolution / Governance & Upgradability (v0.4.4) COMPLETED

New module `src/evolution/` (`mod.rs` + 5 generator files + `tests.rs`):

- **Config types:** `UpgradeGovernanceConfig`, `FeatureFlagConfig`, `AbTestConfig`,
  `GradualRolloutConfig`, `EmergencyPauseConfig`, plus supporting enums `ProxyKind`,
  `FlagAdminModel`, `VariantAssignment`, `RolloutStrategy`, and the `FeatureFlag` /
  `AbVariant` records.
- **Operational-domain math (pure Rust, validated before any codegen):**
  `validate_upgrade_governance`, `validate_feature_flags`, `validate_ab_variants`,
  `validate_gradual_rollout`, `validate_emergency_pause`; `assign_variant` +
  `cumulative_thresholds` (cumulative-weight bucketing with on-chain parity);
  `rollout_basis_points_at` + `is_in_rollout_bucket` (linear schedule parity);
  `quorum_votes`; `flag_constant_name` / `scope_constant_name` identifier sanitisers.
- **Generators on `ContractGenerator`** emitting EVM (Solidity) source and composing
  across the EVM-family targets (reusing `is_evm_target`): `generate_upgrade_governance`
  (timelocked, token-weighted UUPS/Transparent proxy upgrades — distinct from the
  general DAO governor), `generate_feature_flags` (owner/role admin, per-address
  overrides, global kill switch), `generate_ab_test` (deterministic/sticky variant
  router with conversion metrics + routing), `generate_gradual_rollout` (linear/manual/
  canary with guardian rollback), `generate_emergency_pause` (tiered, guardian-pause /
  governance-unpause, auto-expiry, unpause cool-down).
- **Quality:** snapshot-based voting (anti-flash-loan), CEI + ReentrancyGuard on the
  upgrade execution path, auto-expiring pauses (no permanent freeze), separation of
  duty between guardians and governance; security/gas notes embedded as NatSpec.
  Non-EVM targets return a `ChainError::GenerationError`.
- **Tests:** 29 new `#[test]`s (110 -> 139 total). `cargo clippy -p legalis-chain
  --all-targets -- -D warnings` is clean; all doctests pass.

---

### 2026-06-14 — Real-World Asset Enhancement (v0.4.6) COMPLETED

New module `src/tokenization/` (`mod.rs` + 5 generator files + `tests.rs`, every file < 600 lines):

- **Config types:** `RealEstateToken`, `CommodityToken`, `IpNft`, `RevenueShareContract`,
  `FractionalOwnership`, plus supporting enums `PropertyType`, `CommodityType`, `IpAssetType`,
  `RedemptionPolicy`, `RevenueDistributionFrequency`.
- **Legal-domain math (pure Rust, validated before any codegen):** `validate_ownership_allocations`,
  `distribute_revenue` (largest-remainder / dust-free pro-rata apportionment), `price_per_share`,
  `OwnershipAllocation`, `RevenueDistribution`, `BASIS_POINTS_DENOMINATOR`.
- **Generators on `ContractGenerator`** emitting EVM (Solidity) source and composing across the
  EVM-family targets (Solidity + zkSync Era / Base / Polygon zkEVM / Scroll / Linea / Avalanche
  Subnet): `generate_real_estate_token`, `generate_commodity_token`, `generate_ip_nft`,
  `generate_revenue_share`, `generate_fractional_ownership`.
- **Quality:** contracts use Ownable2Step, ReentrancyGuard + CEI pull-payments, magnified-dividend
  accounting, EIP-2981 royalties, and Chainlink proof-of-reserves; security/gas notes embedded as
  NatSpec. Non-EVM targets return a `ChainError::GenerationError`.
- **Tests:** 29 new `#[test]`s (81 -> 110 total). `cargo clippy -p legalis-chain --all-targets --
  -D warnings` is clean; all doctests pass.

---

## Completed

- [x] ContractGenerator with platform selection
- [x] Solidity code generation
- [x] Rust WASM code generation
- [x] Ink! (Substrate) code generation
- [x] Discretionary statute filtering
- [x] Batch contract generation
- [x] Basic condition-to-code translation
- [x] ABI generation for Solidity

## Target Platforms

### New Targets
- [x] Add Vyper output support
- [x] Implement Move target (Aptos/Sui)
- [x] Add Cairo target (StarkNet)
- [x] Create CosmWasm target
- [x] Add TON (FunC) target
- [x] Implement Teal target (Algorand)

### Platform Features
- [x] Add gas optimization for each platform
- [x] Implement platform-specific best practices
- [x] Add upgrade pattern generation (transparent proxies)
- [x] Support cross-chain deployments
- [x] Add more proxy patterns (UUPS, Beacon)

## Code Generation

### Contract Structure
- [x] Generate modular contracts (multiple files)
- [x] Add inheritance pattern generation
- [x] Implement interface extraction
- [x] Add library generation for shared logic
- [x] Support diamond pattern for large statutes

### Testing
- [x] Generate comprehensive test suites
- [x] Add fuzzing test generation
- [x] Create integration test templates
- [x] Implement coverage report generation

### Documentation
- [x] Add NatSpec comment generation
- [x] Add comprehensive inline documentation
- [x] Create deployment documentation files
- [x] Generate API documentation
- [x] Add usage examples in comments

## Security

### Static Analysis
- [x] Add reentrancy vulnerability checks
- [x] Implement integer overflow detection
- [x] Add access control verification
- [x] Create front-running vulnerability detection
- [x] Implement denial-of-service checks
- [x] Add security scoring system

### Formal Verification
- [x] Generate Certora spec annotations
- [x] Add Scribble annotations
- [x] Create Slither configurations
- [x] Implement invariant specifications

## Advanced Features

### Multi-Contract
- [x] Generate contract factories (Solidity & Vyper)
- [x] Factory contract with deployment tracking
- [x] Factory with contract type categorization
- [x] Implement statute registry contracts
- [x] Add upgrade management contracts
- [x] Create governance contracts

### Events & Logging
- [x] Generate comprehensive event emissions
- [x] Add off-chain indexing support (via events)
- [x] Implement audit trail generation (via events)

### Gas Optimization
- [x] Add storage optimization suggestions
- [x] Implement gas optimization comments
- [x] Add batch operation generation
- [x] Create gas estimation reports

## Deployment

- [x] Add deployment script generation (Solidity/Hardhat)
- [x] Create verification script for Etherscan
- [x] Implement deployment for all platforms
- [x] Add deployment scripts for Vyper, Move, Cairo, WASM, Ink, CosmWasm
- [x] CosmWasm deployment with optimization
- [x] Add upgrade deployment scripts
- [x] Add multi-network configuration
- [x] Support cross-chain deployment configuration

## Testing

- [x] Add generated contract compilation tests
- [x] Create deployment simulation tests
- [x] Add gas usage benchmarks
- [x] Implement security test suite
- [x] Add comprehensive performance benchmarks

## Enhanced Features (Latest)

### Token Standards
- [x] ERC-20 token generation (basic and extended)
- [x] ERC-721 NFT generation
- [x] ERC-1155 multi-token generation
- [x] Vyper token support (ERC-20)
- [x] Pausable, burnable, mintable, and snapshot features

### DAO & Governance
- [x] OpenZeppelin Governor-based DAO generation
- [x] Timelock controller integration
- [x] Voting and proposal mechanisms
- [x] Quorum and threshold configuration

### Cross-Chain
- [x] Bridge contract generation
- [x] Lock-and-mint pattern implementation
- [x] Fee mechanism and TVL tracking
- [x] Multi-token support

### Audit & Security
- [x] Automated audit report generation
- [x] Comprehensive security analysis
- [x] Code quality metrics
- [x] Best practices checklist
- [x] Testing and deployment recommendations

## Roadmap for 0.1.0 Series

### New Target Platforms (v0.1.1)
- [x] Add Sway target (Fuel Network)
- [x] Add Clarity target (Stacks/Bitcoin L2)
- [x] Add Noir target (Aztec zkRollup)
- [x] Add Leo target (Aleo)
- [x] Add Circom target (ZK circuits)

### Advanced Security (v0.1.2)
- [x] Add flash loan vulnerability detection
- [x] Add oracle manipulation detection
- [x] Add privilege escalation checks
- [x] Add cross-contract reentrancy detection
- [x] Add MEV vulnerability analysis

### Upgradeable Patterns (v0.1.3)
- [x] Add storage collision detection (`storage_layout`, `generate_storage_upgrade_check`)
- [x] Add initializer pattern generation
- [x] Add storage gap management
- [x] Add upgrade simulation testing
- [x] Add rollback safety verification

### Multi-Contract Systems (v0.1.4)
- [x] Add inter-contract dependency resolution
- [x] Add shared library deployment
- [x] Add contract factory with registry
- [x] Add cross-contract verification
- [x] Add contract graph visualization

### Gas Optimization (v0.1.5)
- [x] Add storage packing optimization
- [x] Add loop unrolling suggestions
- [x] Add calldata vs memory optimization
- [x] Add constant propagation
- [x] Add dead code elimination in contracts

### Formal Methods (v0.1.7)
- [x] Add SMTChecker integration
- [x] Add Certora spec template generation
- [x] Add Halmos symbolic testing
- [x] Add Echidna fuzz test generation
- [x] Add Foundry invariant test generation

### Cross-Chain (v0.1.7)
- [x] Add cross-chain message passing contracts
- [x] Add bridge adapter generation
- [x] Add multi-chain deployment orchestration
- [x] Add chain-specific optimization profiles
- [x] Add cross-chain state verification

### DeFi Primitives (v0.1.8)
- [x] Add token standard implementations (ERC20, ERC721, ERC1155)
- [x] Add governance module generation
- [x] Add treasury management contracts
- [x] Add vesting schedule contracts
- [x] Add multisig wallet generation

### Testing Infrastructure (v0.1.9)
- [x] Add property-based test generation
- [x] Add mutation testing for contracts
- [x] Add fork testing utilities
- [x] Add coverage-guided fuzzing
- [x] Add comparative testing (before/after)

## Roadmap for 0.2.0 Series (Next-Gen Features)

### New Target Platforms (v0.2.0)
- [x] Add zkSync Era target (zkEVM L2)
- [x] Add Polygon zkEVM target
- [x] Add Scroll target (zkEVM L2)
- [x] Add Linea target (ConsenSys zkEVM)
- [x] Add Base target (Coinbase L2 - Optimism stack)
- [x] Add Arbitrum Stylus target (Rust native)
- [x] Add Solana target (BPF programs)
- [x] Add Polkadot Asset Hub target
- [x] Add Avalanche Subnet target
- [x] Add NEAR target (Rust contracts)

### Account Abstraction & Modern Patterns (v0.2.1)
- [x] Add ERC-4337 account abstraction support
- [x] Generate smart account contracts
- [x] Add session key management
- [x] Add social recovery patterns
- [x] Add paymaster contracts (Verifying, Token, Deposit types)
- [x] Add bundler-compatible entry points
- [x] Add modular account patterns
- [x] Add intent-based architecture support

### Advanced Security (v0.2.2)
- [x] Add vulnerability detection: rules, structural analysis, and a model the user supplies
- [x] Add quantum-resistant patterns
- [x] Add privacy-preserving patterns (ZK)
- [x] Add MEV protection patterns (sandwich, front-running, commit-reveal)
- [x] Add sandwich attack mitigation
- [x] Add time-weighted average price (TWAP) patterns
- [x] Add circuit breaker patterns (auto-trigger, manual, volume-based)
- [x] Add emergency shutdown mechanisms
- [x] Add multi-signature threshold patterns
- [x] Add access control list (ACL) generation

### Performance Optimization (v0.2.3)
- [x] Add parallel contract generation (rayon)
- [x] Implement incremental compilation
- [x] Add memory-efficient streaming output
- [x] Add lazy evaluation for large contracts
- [x] Optimize ABI generation
- [x] Add contract size report (measured by a compiler of the user's)
- [x] Add bytecode optimization hints
- [x] Add storage layout optimization

### Modern Testing Tools (v0.2.4)
- [x] Add Medusa fuzzing support
- [x] Add Kontrol (K framework) integration
- [x] Add Wake testing framework support
- [x] Add Pyrometer static analysis (it has no configuration file: an `unsupported` error)
- [x] Add Aderyn linter integration
- [x] Add differential testing generation
- [x] Add chaos testing scenarios
- [x] Add time-travel debugging support

### CI/CD Integration (v0.2.5)
- [x] Generate GitHub Actions workflows
- [x] Generate GitLab CI configurations
- [x] Generate CircleCI configurations
- [x] Add automated security scanning
- [x] Add automated gas reporting
- [x] Add automated deployment pipelines
- [x] Add rollback strategies
- [x] Add canary deployment patterns

### Layer 2 & Scaling (v0.2.6)
- [x] Add Optimism-specific optimizations
- [x] Add Arbitrum-specific features
- [x] Add zkSync-specific features
- [x] Add Polygon zkEVM optimizations
- [x] Add state channel contracts
- [x] Add plasma chain contracts
- [x] Add rollup helper contracts (Groth16 proof per batch)
- [x] Add data availability patterns

### Interoperability (v0.2.7)
- [x] Add LayerZero integration
- [x] Add Axelar integration
- [x] Add Wormhole integration
- [x] Add Chainlink CCIP patterns
- [x] Add Hyperlane integration
- [x] Add cross-chain NFT standards
- [x] Add cross-chain token standards
- [x] Add unified liquidity patterns

### Advanced DeFi (v0.2.8)
- [x] Add concentrated liquidity AMM patterns
- [x] Add perpetual futures contracts
- [x] Add options contracts (European, Black-Scholes premium, settled by delivery)
- [x] Add lending protocol patterns
- [x] Add yield aggregator patterns
- [x] Add liquid staking derivatives
- [x] Add algorithmic stablecoin patterns
- [x] Add real-world asset (RWA) tokenization

### Documentation & Education (v0.2.9)
- [x] Generate interactive tutorials
- [x] Add security best practices guides
- [x] Add gas optimization guides
- [x] Generate deployment checklists
- [x] Add architecture decision records (ADR)
- [x] Add threat modeling documentation, from the functions and variables of the source
- [x] Add incident response playbooks, with the functions that the contract has
- [x] Add audit preparation guides (no test is run and no coverage measured)

## Roadmap for 0.3.0 Series (Next-Gen Features)

### Zero-Knowledge Smart Contracts (v0.3.0)
- [x] Add zkSNARK circuit generation from conditions
- [x] Implement zkSTARK proofs for scalable verification
- [x] Add Plonk-based universal circuits
- [x] Create recursive proof composition
- [x] Add private statute execution with ZK proofs

### Intent-Centric Architecture (v0.3.1)
- [x] Add intent specification language for legal outcomes
- [x] Implement solver network integration
- [x] Add MEV-aware intent execution
- [x] Create cross-chain intent settlement
- [x] Add intent composition for complex transactions

### AI-Augmented Smart Contracts (v0.3.2)
- [x] Add on-chain AI model integration
- [x] Implement oracle-based AI inference
- [x] Add AI-powered dispute resolution
- [x] Create adaptive contract parameters
- [x] Add predictive compliance monitoring

### Autonomous Legal Entities (v0.3.3)
- [x] Add DAO-based statute governance
- [x] Implement autonomous enforcement agents
- [x] Add self-executing regulatory contracts
- [x] Create AI-managed treasury contracts
- [x] Add reputation-based access control

### Interplanetary Legal Contracts (v0.3.4)
- [x] Add latency-tolerant consensus for space
- [x] Implement delay-tolerant verification
- [x] Add multi-planetary jurisdiction handling
- [x] Create time-dilated temporal validity
- [x] Add satellite-based oracle integration

### Quantum-Resistant Contracts (v0.3.5)
- [x] Add post-quantum signature schemes
- [x] Implement lattice-based cryptography
- [x] Add quantum key distribution integration
- [x] Create hybrid classical-quantum security
- [x] Add quantum-safe hash functions

### Sovereign Individual Contracts (v0.3.6)
- [x] Add self-sovereign identity integration
- [x] Implement portable legal status contracts
- [x] Add jurisdiction-agnostic enforcement
- [x] Create personal legal agent contracts
- [x] Add decentralized arbitration networks

### Bio-Digital Contracts (v0.3.7)
- [x] Add biometric verification integration
- [x] Implement DNA-based identity contracts
- [x] Add health data oracle integration
- [x] Create genetic privacy contracts
- [x] Add life event trigger contracts

### Environmental Smart Contracts (v0.3.8)
- [x] Add carbon credit tokenization
- [x] Implement IoT sensor integration for compliance
- [x] Add real-time environmental monitoring
- [x] Create biodiversity offset contracts
- [x] Add circular economy tracking

### Metaverse Legal Infrastructure (v0.3.9)
- [x] Add virtual property rights contracts
- [x] Implement cross-metaverse asset portability
- [x] Add avatar identity and rights management
- [x] Create virtual governance structures: token-weighted votes on calls (other methods: `Unsupported`)
- [x] Add immersive contract visualization: a glTF 2.0 model of the call graph, for an external viewer

## Roadmap for 0.4.0 Series (Enterprise & Advanced Features)

### AI-Powered Legal Automation (v0.4.0)
- [x] Add natural language contract generation, with a model the user supplies
- [x] Implement ML-based risk assessment
- [x] Add a register of legal clauses: digest instead of text, revisions, texts the admin recommends
- [x] Create predictive compliance monitoring
- [x] Add intelligent contract auditing: rules, practices, safe edits, and a model the user supplies

### Regulatory Compliance Framework (v0.4.1)
- [x] Add SEC compliance templates
- [x] Implement GDPR/privacy law enforcement
- [x] Add KYC/AML integration contracts
- [x] Create MiCA regulation support
- [x] Add jurisdiction-specific adaptations

### Advanced DeFi Protocols (v0.4.2)
- [x] Add flash loan attack prevention
- [x] Implement MEV protection strategies
- [x] Add liquidation cascade prevention
- [x] Create fair launch mechanisms
- [x] Add impermanent loss mitigation

### Enterprise Integration (v0.4.3)
- [x] Add enterprise identity management
- [x] Implement role-based access control (RBAC)
- [x] Add supply chain verification
- [x] Create audit trail generation
- [x] Add SLA enforcement contracts

### Dynamic Contract Evolution (v0.4.4)
- [x] Add on-chain governance for upgrades
- [x] Implement feature flags
- [x] Add A/B testing for contracts
- [x] Create gradual rollout mechanisms
- [x] Add emergency pause patterns

### Enhanced Privacy Features (v0.4.5)
- [ ] Homomorphic encryption: a generated contract cannot compute on ciphertexts by itself; it
  would need the coprocessor or chain of a supplier, and none was chosen
- [ ] Secure multi-party computation: the parties and their protocol run off the chain, and this
  crate has no contract that uses their result
- [ ] Private voting: the governors here have public votes. It needs a circuit for membership and
  one vote for each member; the proof systems of `verifiers` can check one
- [ ] Confidential transactions: a token with hidden amounts, whose range proofs need a circuit too
- [ ] Privacy-preserving analytics: rests on the items above

### Real-World Asset Enhancement (v0.4.6)
- [x] Add real estate tokenization
- [x] Implement commodity tokenization
- [x] Add intellectual property NFTs
- [x] Create revenue-sharing contracts
- [x] Add fractionalized ownership

### Contract Composition (v0.4.7) — COMPLETED 2026-06-14
- [x] Add modular contract builder
- [x] Implement contract templates library
- [ ] Add drag-and-drop contract assembly — DEFERRED: requires an interactive UI / visual editor, which is out of scope for this pure-Rust library crate (no front-end runtime available).
- [x] Create contract inheritance optimizer
- [x] Add dependency management

### Autonomous Management (v0.4.8) — COMPLETED 2026-06-14
- [x] Add self-healing contracts
- [x] Implement automatic optimization
- [x] Add resource management
- [x] Create performance monitoring
- [x] Add cost optimization

### Advanced Security (v0.4.9) — COMPLETED 2026-06-14
- [x] Add runtime exploit detection
- [x] Implement honeypot detection
- [x] Add rug pull prevention
- [x] Create sandwich attack mitigation
- [x] Add front-running protection
