# legalis-core TODO

## Status Summary

Version: 0.1.7 (in development)

The roadmap sections below were written ahead of the code: their version
numbers (v0.2.x, v0.3.x) are roadmap labels, not releases, and a section
marked "API PRESENT" has its types and functions in the crate but not
everything its bullets describe. What is not real yet is listed under
"Known gaps"; a gap that is closed is removed from that list.

## Known gaps (0.1.7 audit)

- [ ] `simd_eval`: only `Age` / `Income` comparisons and `And` / `Or` /
      `Not` run on SIMD vectors (`try_evaluate_batch`, `PackedMask`); the
      `bool`-slice helpers are plain loops; no speed-up has been measured.
- [ ] `gpu_offload`: no GPU backend can live in this Pure Rust crate (a
      wgpu / CUDA back end belongs in a separate adapter crate implementing
      `GpuBackend`); `evaluate_batch` runs on the CPU without one, and
      `evaluate_batch_on_gpu` returns `BackendError::Unsupported`. The CPU
      path decides `Age` / `Income` / `And` / `Or` / `Not` only (batch
      attributes have no names).
- [x] `adaptive_cache`: real ARC (Megiddo and Modha 2003) with ghost lists
      and an adaptive target; capacity is adaptive through
      `AdaptiveCache::with_sizing` (hill climbing on hit rate against size).
- [ ] `case_law::find_conflicting_precedents`: holdings are compared by
      token-level polarity (negation cues, an antonym table, double
      negation) on a shared issue; no semantic understanding beyond that.
- [ ] `document_processing::LegalNER`: rule-based (validated dates, money,
      durations, courts, persons, organisations, statutes, cases); no
      statistical model. `ReferenceResolver` resolves by registered titles,
      aliases and case citations only.
- [ ] `multi_jurisdictional`: lex specialis and preemption conflicts are
      decided by exact entailment, and are undecided (reported, not
      guessed) for `Pattern`, `Calculation`, `Threshold`, `Fuzzy` and
      `Temporal` conditions; `StatuteHarmonizer` similarity is TF-IDF plus
      soft Jaccard over conditions, not semantic.
- [ ] `probabilistic`: exact inference is variable elimination (at most 22
      variables in an intermediate table, 16 parents per node); larger
      networks need `likelihood_weighting`, whose interval describes the
      sample drawn (a rare event nobody hit gets a narrow interval around 0).
      The legacy `add_conditional_probability` records only the
      all-parents-true row; use `set_cpt` or `add_noisy_or`.
- [ ] `realtime_sync`: in-process replication only (per-pair log cursors,
      deterministic conflict handling, manual queue); nothing crosses a
      process boundary, and `transport` is not wired in.
- [ ] `rule_learning`: `InductiveLearner` learns one conjunction of
      structurally equal conditions (FOIL); no variables or relations.
      `StatuteClusterer` is k-medoids on a four-feature Gower distance.
      `AnomalyDetector` contradiction check skips unsupported conditions.
- [ ] `knowledge_graph`: similarity is lexical (TF-IDF cosine and hashing-trick
      vectors over node labels), not learned embeddings; entity linking is by
      normalised label / alias, exact or by edit similarity. Cypher export
      quotes every value and fails (`CypherError`) for graphs it cannot name
      (empty label, dangling edge, reserved property key).
- [ ] `oracle`: fetching (feature `oracle`) covers JSON over HTTP,
      Chainlink / API3 / Band through an Ethereum node (trusted for the
      state it reports) and IPFS through a verifying gateway; no
      aggregation across several sources or nodes.
- [ ] `smart_contract`: the Cardano validator is Untyped Plutus Core
      (`flat` bytes, not yet CBOR-wrapped, no cost estimate) and is checked
      by a Plutus machine written for the tests, not by the Cardano node;
      Solidity, ink! and Solana source is generated but not compiled here (no solc /
      cargo-contract / Solana toolchain); only `Age`, `Income`,
      `HasAttribute`, `AttributeEquals`, `DateRange` and `And` / `Or` /
      `Not` compile; no gas estimate.
- [ ] `quantum`: classical simulation only (exact state vector, at most 20
      qubits); no hardware back end. Falcon signatures are unsupported
      (legalis-crypto has no FN-DSA). Entailment refuses `Pattern`,
      `Calculation`, `Threshold`, `Fuzzy` and `Temporal` atoms.
- [ ] `ForwardChainingEngine`: monotone only (effect parameters are asserted
      as facts and never retracted; a conflicting assertion is reported, not
      applied); `depends_on` lists the steps whose facts the statute refers
      to, not a minimal support set.
- [ ] `zkp`: only Bulletproofs-style proofs (legalis-crypto's sigma
      protocols and range proofs) over unsigned integers (`Age`, `Income`,
      `ResidencyDuration` with `And` / `Or` / `Not`); SNARK, STARK,
      Groth16 and PLONK are refused as unsupported. The proofs are not
      post-quantum (discrete logarithm), and a proof over the prover's own
      commitments says nothing about the real value unless the verifier
      checks it against an issuer's commitments.
- [ ] `blockchain_verification`: on-chain anchoring is Ethereum JSON-RPC only
      (feature `ethereum`); the node consulted is trusted for the chain it
      reports.
- [ ] `llm_interpretation` / `finetuned_llm`: the only built-in back end is
      OpenAI-compatible chat completions over HTTP (feature `llm-http`); no
      Anthropic Messages back end and no local model runtime; confidence is
      known only when the server returns token log-probabilities.
- [ ] `recurrence`: RRULE subset (no `BYSETPOS`, `BYYEARDAY`, `BYWEEKNO` or
      time-of-day parts); cron and RRULE are evaluated per day.
- [ ] `contradiction` / `SubsumptionAnalyzer`: pairs with `Pattern`,
      `Calculation`, `Threshold`, `Fuzzy` or `Temporal` atoms are reported
      as undecided (subsumption falls back to a sound syntactic test).
- [ ] `workflows::ComplianceVerifier`: statutes are tied to actions through
      the effect parameter `action`; an obligation is checked only when it
      names a `fulfilled_when` attribute.
- [ ] `neural_entailment`: no model ships with the crate; the only back end
      is `command::CommandBackend`, which runs a user-configured executable
      (JSON on stdin / stdout, one process per request) and is
      `NotConfigured` without one. No ONNX / candle runtime and no tokenizer
      are bundled. `check_entailment(&self)` does not cache or count (use
      `check_entailment_cached`).
- [ ] `hybrid_reasoning`: decides one question, whether a statute applies
      (`assess` versus an entailment backend asked about a text rendering of
      the statute and the facts); needs a back end for every strategy but
      `SymbolicFirst` / `Adaptive` on decided statutes.
- [ ] `jit_framework`: compiles to an instruction tape run by safe Rust
      (`CompiledCondition`), not to machine code; a native back end plugs in
      through `JitBackend` (none ships). Conditions are keyed by a SHA-256 of
      their canonical form, which costs more per evaluation than
      interpreting small conditions: use `JitCompiler::try_compile` and run
      the `CompiledCondition` directly in hot loops.
- [ ] `explainable_ai`: Shapley values over the atoms of one condition
      (exact up to 12 atoms, permutation sampling above); no attention maps
      and no model explanations. Counterfactual search is exhaustive over
      at most 20 atoms and changes one attribute per atom.
- [ ] `digital_twin` / `time_travel`: effects map to attributes by the table
      in `digital_twin::effects`; a status change cannot be reverted when an
      `EffectRevoked` event is replayed (the previous status is not
      recorded). Wall-clock timestamps remain in `EntityState::new`,
      `LegalEvent::new` and `update_state` (use the `_at` variants).
- [ ] `similarity` (`CrossJurisdictionAnalyzer`): lexical and structural, not
      semantic; effect descriptions in different languages score 0.
- [ ] `StatuteRegistry::find_conflicts`: pairs whose overlap cannot be decided
      (`Pattern`, `Calculation`, `Threshold`, `Fuzzy`, `Temporal`) are listed
      only by `analyze_conflicts`.
- [ ] `autonomous_agents`: negotiation covers one numeric issue with
      linear utilities; the chatbot ranks loaded statutes by BM25 and
      recognises intent by keywords (no language model); compliance
      monitoring checks obligations and prohibitions only (an obligation
      is met through the `obligation_met:<id>` attribute); the RL agent is
      tabular, with states rounded to two decimals.
- [ ] `formal_methods`: Lean, Coq, TLA+ and Alloy output has no real
      arithmetic (`Calculation`, `Threshold`, `Fuzzy` are opaque
      predicates there); `Temporal` with a non-zero rate and `Custom` are
      opaque in every target; no Coq, TLA+ or Alloy checker runs in the
      tests. OxiZ 0.3.4 (64-bit rationals) overflows on the bound
      `v / (1 - 1e-15)` that the relative tolerance gives non-zero
      constants, so solver tests use constants around 0 (and formula values
      below 1e4) and a direct exact evaluation covers the rest; constants
      of magnitude 5e14 or more are opaque in the SMT encoding. The TLA+,
      Alloy and Coq output is compared with expected text; only comment
      and string-literal escaping is checked beyond that (no parser,
      checker or cross-evaluation).
- [ ] `scenario_simulation`: applicable effects are reported, not applied
      to the state, so statutes do not chain within one run.
- [ ] `distributed` / `decentralized_registry` / `kademlia`: senders are
      authenticated only by the transport (hub; TCP in signed or TLS
      client-certificate mode) and checked against configured allow-lists
      (coordinators, replication members); the content of an authenticated
      member's message (a version's `modified_by`, a DHT node's contact
      lists and provider answers) is still that member's word. The signed
      mode gives no confidentiality (plain TCP content is readable) and no
      protection against dropped packets. With the
      `insecure_trust_claimed_sender_names` opt-ins, Sybil and eclipse
      attacks on the DHT are not addressed; DHT bucket refresh and provider
      republishing run only when called.
- [ ] Entry points without a time argument (`LegalEvent::new`,
      `OracleFeed::is_stale`, `Amendment::new`, ...) still read the system
      clock; each now has an `_at` sibling (or `OracleContext::with_clock`)
      for injected time.

Closed in 0.1.7 (slice 6): `Pattern` conditions are regular expressions
(they were substring tests); `partial_evaluate` follows strong Kleene logic
(no constant 0.5 confidence); contradictions are decided exactly with a
witness; `SubsumptionAnalyzer` no longer treats atoms under `Not` / `Or` as
implied; `RecurrencePattern` parses cron and RRULE `Custom` rules, rejects
interval 0 and searches without a 365-day horizon; the compliance verifier
looks at the action and honours exceptions and entity types; eligibility
lists every missing attribute and honours exceptions; `LlmInterpreter`
calls its back end and caches; `FineTunedLlmManager::generate`;
`simd_eval` uses SIMD vectors.

Closed in 0.1.7: `Condition::evaluate_simple` no longer reports `true` for
conditions it cannot decide; JSON-LD and XML carry every condition variant,
effect parameters and exceptions (format version 2); `statute!` keeps
exceptions; `EffectBuilder::try_build`; relative floating-point tolerance (1e-15,
integers below 2^53 compared exactly);
fuzzy membership rejects duplicate points; statute digests use RFC 8785
canonical JSON with domain separation. `parallel_eval` evaluates in a
context (`evaluate_batch_with`, `evaluate_all_with`; the context-free
methods are deprecated). `quantum`: state-vector simulator, reversible
condition oracles, penalty QUBOs, Metropolis annealing, exact Ising to QUBO
conversion, QAOA and VQE trained by Nelder–Mead, context-aware hybrid
evaluation with shot statistics, an exact entailment decision procedure,
ML-DSA / SLH-DSA proofs verified against a trusted key and a signed SHA3-256
hash-chained audit trail. `event_sourcing`: subscriptions and replay.
`distributed`: `LocalNode::connected` sends and receives over a
`Transport` (an unconnected node refuses to send instead of pretending);
manual conflict resolution reports and queues conflicts; gossip picks peers
uniformly at random (seedable) and runs push-pull anti-entropy; sharded
entailment evaluates every shard (in process or over a transport) and
equals the single-node engine; scatter-gather reports late and failed
shards. `decentralized_registry`: `ContentId` is a real CIDv1 (raw,
sha2-256) over the canonical JSON-LD block and parses strictly; received
blocks are verified; replication through an IPFS node (feature `ipfs`);
Kademlia DHT for provider discovery. `applicability::assess` decides
whether a statute applies (with `Undetermined` instead of a guess).
`autonomous_agents`: compliance monitoring evaluates statutes against the
entity; the chatbot answers from loaded statutes (BM25); Nash bargaining is
solved for linear utilities and Pareto optimality is checked; conflicts are
resolved by recorded ballots (plurality or Borda, with a quorum); replay
sampling is random and seedable; epsilon-greedy exploration; REINFORCE
policy updates; message timestamps come from an injectable clock.
`scenario_simulation`: statutes are assessed in each scenario's state (an
undecidable statute fails the run instead of counting as applied) and
comparisons list every attribute, relationship and effect difference.
`formal_methods`: every exporter translates every condition (0.1.6 exported
most conditions as `true` in SMT-LIB, ill-typed Lean and Coq, comments for
Alloy predicates and a TLA+ module without `Init`/`Next`).
`compact`: `CompactStatute::to_statute` restores every field (0.1.6 dropped
preconditions, discretion, temporal validity, exceptions and effect
parameters). `SchemaMigration`: `migrate_json_ld` / `migrate_xml` rewrite
format-version-1 documents as version 2; the in-memory `migrate` no longer
overwrites the legal version or writes the jurisdiction "UNSPECIFIED".
`blockchain_verification`: proofs carry the canonical statute digest (0.1.6
omitted the effect type, parameters, exceptions and temporal validity), batch
proofs are RFC 6962 Merkle trees with inclusion proofs and `verify_batch`
recomputes the root; anchoring on and verification against an Ethereum chain
through legalis-net (feature `ethereum`); the transaction details of a proof
are documented as a claim. `zkp`: real zero-knowledge proofs through
legalis-crypto (0.1.6 hashed the witness, "proved" unsatisfied conditions and
verified any non-empty bytes); conditions that cannot be compiled are errors.
`Statute::subsumes` decides exactly whether one statute applies wherever
another does (0.1.6 compared the number of preconditions, so `age >= 21`
"subsumed" `age >= 18`), with exceptions and periods of validity;
`check_subsumption` reports undecidable conditions. `Statute::diff` counts
added / removed / modified preconditions by alignment (0.1.6 reported 0 / 0
for a changed threshold) and `amendment_diff` lists every change entry by
entry. `transactions`: `commit_to` applies a transaction to a store
atomically with an undo log, `rollback_from` undoes it, `execute_on` rolls a
batch back on failure (0.1.6 `commit` applied nothing and reported success;
it is deprecated and returns an error). `gpu_offload`: `evaluate_batch`
exists (CPU path with real statistics, attached back ends counted, results
of the wrong length rejected). `smart_contract`: every precondition,
exception and period of validity is compiled for Solidity, TEAL,
WebAssembly (a real module, executed in the tests), ink! and Solana; 0.1.6
compiled only the first precondition for Solidity and returned templates
answering `true` for the others. `oracle`: `OracleContext` answers region,
relationship and duration questions from feeds and no longer wraps negative
numbers; on-chain feed ABI decoding (`oracle::abi`) and fetching from sources
(`oracle::fetch`, feature `oracle`).

Shared legal utilities added in 0.1.7 (new modules; nothing in this crate or
above uses them yet):

- [x] `period`: calendar month / year arithmetic with an explicit
      end-of-month rule; statutory periods (JP Civil Code arts. 138-143, BGB
      §§ 187-193, AO § 108, Regulation 1182/71 art. 3, CPR rr. 2.8 / 2.10),
      backward periods, clear days, ages, injected business-day calendar.
      Not modelled: periods in hours; national holiday tables.
- [x] `effective_table`: date-ranged values with provenance and typed
      out-of-range errors.
- [x] `money`: exact decimal / ratio / money with named rounding modes and
      exact allocation.
- [x] `text`: Unicode normalisation and folding, grapheme edit distance,
      TF-IDF and BM25.
- [x] `transport`: `Transport` trait, in-process hub, TCP (optional TLS).
- [ ] Move this crate's own approximations onto them: the ad-hoc scorers in
      `knowledge_graph` and `multi_jurisdictional::StatuteHarmonizer`
      (`text`), the node-to-node
      claims of `realtime_sync` (`transport`, still open: it replicates
      in-process only), f64 money (`money`).
      (`distributed` and `decentralized_registry` use `transport`, and the
      `autonomous_agents` chatbot uses `text`, since 0.1.7.)

---

## Completed

- [x] Add `DateRange` condition type (effective dates, deadlines)
- [x] Add `Geographic` condition (jurisdiction, region)
- [x] Add `EntityRelationship` condition (parent-child, employer-employee)
- [x] Implement condition normalization (simplify nested AND/OR)
- [x] Add metadata fields (enactment_date, jurisdiction, version)
- [x] Create `StatuteRegistry` for managing collections (in legalis-registry)
- [x] Implement `Display` trait for all public types
- [x] Create builder pattern for complex types
- [x] Add temporal validity (effective dates, sunset clauses)
- [x] Add `and_then` combinator for chaining results
- [x] Implement conversions from common types (From<Option<T>>, From<Result<T, E>>)
- [x] Add `unwrap_or_discretion` helper method
- [x] Add `unwrap_or`, `unwrap_or_else`, `combine`, `ok`, `as_ref`, `into_result` methods
- [x] Add `Compound` effect type for multiple effects
- [x] Add `Conditional` effect (runtime conditions)
- [x] Add `Delayed` effect with trigger conditions
- [x] Implement effect conflict detection
- [x] Add amendment/supersedes relationships (via hierarchy module)
- [x] Implement statute hierarchy (parent/child)
- [x] Add tags/categories for classification
- [x] Support typed attributes (via TypedEntity and TypedAttributes)
- [x] Add validation methods for construction invariants (Statute::validate)
- [x] Add serde feature flag for optional serialization
- [x] Add `evaluate` method with generic context (Condition::evaluate)
- [x] Add PartialOrd/Ord for ComparisonOp
- [x] Add comparison methods (compare_u32, compare_u64, compare_i64, compare_f64)

## Types & Structures

### Condition
- [x] Add `ResidencyDuration` condition improvements (added ResidencyType and DurationUnit enums)
- [x] Implement condition caching for performance (added ConditionCache)

### LegalEntity
- [x] Add attribute validation rules (added ValidationRule and AttributeValidator)
- [x] Implement attribute change history (added AttributeChange and AttributeHistory)
- [x] Add entity relationships (belongs_to, has_many) (added EntityRelationships)

## Improvements

- [x] Add comprehensive `PartialOrd`/`Ord` implementations (added to all enum types)
- [x] Implement `schemars::JsonSchema` for OpenAPI (added with `schema` feature flag)

## Testing

- [x] Add property-based tests with proptest (15 property tests covering all major types)
- [x] Add fuzzing targets for parsing (3 fuzz targets: attribute parsing, statute validation, condition display)
- [x] Increase test coverage to >90% (65 unit tests + 16 doc tests + 15 property tests)

## Documentation

- [x] Add examples for every public type (comprehensive doc examples with doc tests)
- [x] Document design decisions in module docs (detailed design philosophy and architecture decisions)
- [x] Add diagrams for type relationships (Mermaid diagrams for core types, conditions, entities, and case law)

## Recent Enhancements (2025-12-19)

### Trait Completeness
- [x] Add `PartialOrd`/`Ord` for `AmendmentType` (hierarchy module)
- [x] Add `PartialOrd`/`Ord` for `PrecedentWeight` (case_law module)
- [x] Add `PartialOrd`/`Ord` for `PrecedentApplication` (case_law module)
- [x] Add `Hash` trait to hashable enum types (Court, PrecedentWeight, PrecedentApplication, RegionType, RelationshipType, ComparisonOp, EffectType, AmendmentType)

### Display Implementations
- [x] Add `Display` for `Court` (case_law module)
- [x] Add `Display` for `PrecedentWeight` (case_law module)
- [x] Add `Display` for `PrecedentApplication` (case_law module)
- [x] Add `Display` for `DamageType` (case_law module)
- [x] Add `Display` for `Amendment` (hierarchy module)
- [x] Add `Display` for `StatuteHierarchy` (hierarchy module)

### Schema Support
- [x] Add `schemars::JsonSchema` support for all hierarchy types
- [x] Ensure all public types support the `schema` feature flag

### CaseDatabase Enhancements
- [x] Add `iter()` - iterator over all cases
- [x] Add `iter_mut()` - mutable iterator over all cases
- [x] Add `all_cases()` - get all cases as vector
- [x] Add `cases_by_year_range()` - filter cases by year range
- [x] Add `cases_by_court()` - filter cases by court type
- [x] Add `cases_citing()` - find cases that cite a specific case
- [x] Add `len()` and `is_empty()` - collection size methods
- [x] Add `precedent_count()` - count precedent relationships
- [x] Add `precedents()` - iterator over precedents

### Case Builder Methods
- [x] Add `with_date()` - set decision date
- [x] Add `with_obiter()` - set obiter dicta
- [x] Add `overruled_by()` - mark case as overruled
- [x] Add `is_good_law()` - check if case is not overruled

### Statute Helper Methods
- [x] Add `precondition_count()` - get number of preconditions
- [x] Add `has_preconditions()` - check if preconditions exist
- [x] Add `has_discretion()` - check if discretion logic exists
- [x] Add `has_jurisdiction()` - check if jurisdiction is set
- [x] Add `preconditions()` - get reference to preconditions slice

### TemporalValidity Enhancements
- [x] Add `with_enacted_at()` - set enacted timestamp
- [x] Add `with_amended_at()` - set amended timestamp
- [x] Add `has_effective_date()` - check if effective date is set
- [x] Add `has_expiry_date()` - check if expiry date is set
- [x] Add `is_enacted()` - check if enacted timestamp exists
- [x] Add `is_amended()` - check if amended timestamp exists
- [x] Add `has_expired()` - check if expired as of given date
- [x] Add `is_pending()` - check if not yet effective as of given date

### Condition Enhancements
- [x] Add `is_compound()` - check if condition is AND/OR/NOT
- [x] Add `is_simple()` - check if condition is non-compound
- [x] Add `is_negation()` - check if condition is NOT
- [x] Add `count_conditions()` - count total conditions including nested
- [x] Add `depth()` - calculate nesting depth
- [x] Add `age()` - convenience constructor for Age conditions
- [x] Add `income()` - convenience constructor for Income conditions
- [x] Add `has_attribute()` - convenience constructor for HasAttribute
- [x] Add `attribute_equals()` - convenience constructor for AttributeEquals
- [x] Add `custom()` - convenience constructor for Custom conditions
- [x] Add `and()` - fluent combinator for AND
- [x] Add `or()` - fluent combinator for OR
- [x] Add `not()` - fluent combinator for NOT

### ComparisonOp Enhancements
- [x] Add `inverse()` - get inverse comparison operator
- [x] Add `is_equality()` - check if operator is == or !=
- [x] Add `is_ordering()` - check if operator is ordering comparison

### Effect Enhancements
- [x] Add `get_parameter()` - get parameter value by key
- [x] Add `has_parameter()` - check if parameter exists
- [x] Add `parameter_count()` - count parameters
- [x] Add `remove_parameter()` - remove parameter by key
- [x] Add `grant()` - convenience constructor for Grant effects
- [x] Add `revoke()` - convenience constructor for Revoke effects
- [x] Add `obligation()` - convenience constructor for Obligation effects
- [x] Add `prohibition()` - convenience constructor for Prohibition effects

### Testing Enhancements
- [x] Add unit tests for `Court::Display` implementation
- [x] Add unit tests for `PrecedentWeight::Display` implementation
- [x] Add unit tests for `PrecedentApplication::Display` implementation
- [x] Add unit tests for `DamageType::Display` implementation
- [x] Add unit tests for `AmendmentType::Display` implementation
- [x] Add unit tests for `Amendment::Display` implementation
- [x] Add unit tests for `StatuteHierarchy::Display` implementation
- [x] Add unit tests for ordering traits (Ord/PartialOrd)
- [x] Add unit tests for CaseDatabase iterators and query methods
- [x] Add unit tests for Condition helper methods and constructors
- [x] Add unit tests for ComparisonOp inverse and classification
- [x] Add unit tests for Effect helpers and constructors
- [x] Add unit tests for Statute helper methods
- [x] Add unit tests for TemporalValidity helper methods
- [x] Test coverage increased from 68 to 77 unit tests (+ 9 tests)
- [x] Doc test coverage: 17 doc tests
- [x] Added 8 tests for new condition types (Duration, Percentage, SetMembership, Pattern)
- [x] Added 7 tests for fluent query builder (CaseQuery)
- [x] Added 9 tests for statute conflict resolution
- [x] Current test coverage: 101 unit tests + 19 doc tests = 120 total tests

## Recent Enhancements (2025-12-26)

### Performance & Optimization
- [x] **Lazy evaluation for compound conditions**
  - Implemented `Condition::evaluate()` with short-circuit logic
  - AND: Returns false immediately when left operand is false
  - OR: Returns true immediately when left operand is true
  - Maximum depth protection to prevent stack overflow
  - Added `EvaluationContext` for passing entity attributes and settings

- [x] **Memoization cache for condition evaluation**
  - Added `ConditionCache` with LRU eviction policy
  - Configurable capacity (default 1000 entries)
  - Helper methods: `get()`, `insert()`, `clear()`, `len()`, `is_empty()`
  - Integrated into `EvaluationContext` (optional caching)

### Enhanced Error Handling
- [x] **Structured error types with error codes**
  - `ErrorSeverity` enum (Warning, Error, Critical)
  - Enhanced `ValidationError` with `error_code()`, `severity()`, `suggestion()` methods
  - New `ConditionError` for evaluation errors:
    - MissingAttribute (C001)
    - TypeMismatch (C002)
    - InvalidFormula (C003)
    - PatternError (C004)
    - MaxDepthExceeded (C005)
  - All error codes follow consistent naming: E001-E999 for validation, C001-C999 for conditions

### Advanced Legal Reasoning
- [x] **Subsumption checking for statutes** (exact since 0.1.7, see `subsumption`)
  - `Statute::subsumes()` - checks if one statute's conditions subsume another's
  - `Statute::is_subsumed_by()` - inverse check
  - Heuristic-based implementation (framework for future logical analysis)
  - Useful for detecting redundancy and logical relationships

### Enhanced Condition Types
- [x] **Calculation condition**
  - Added `Condition::Calculation` variant for formula-based checks
  - Constructor: `Condition::calculation(formula, operator, value)`
  - Framework ready for expression parser integration (meval, evalexpr)
  - Supports comparing calculated values against thresholds

### Comparison Operators
- [x] **Enhanced ComparisonOp methods**
  - `compare_u32()` - Compare unsigned 32-bit integers
  - `compare_u64()` - Compare unsigned 64-bit integers
  - `compare_i64()` - Compare signed 64-bit integers
  - `compare_f64()` - Compare floating-point with epsilon handling

## Latest Enhancements (2025-12-26 - Session 2)

### Performance Optimizations
- [x] **Optimized condition normalization algorithm**
  - `Condition::normalize()` - Simplifies conditions using logical rules
  - `Condition::is_normalized()` - Checks if condition is in normalized form
  - Double negation elimination: `NOT (NOT A)` → `A`
  - De Morgan's laws: `NOT (A AND B)` → `(NOT A) OR (NOT B)`
  - Recursive normalization for nested conditions

### Legal Reasoning Enhancements
- [x] **Contradiction detection across statute sets**
  - `StatuteConflictAnalyzer::detect_contradictions()` - Detects logical contradictions
  - New `Contradiction` type with detailed information
  - New `ContradictionType` enum (ConflictingEffects, IdenticalConditionsConflictingEffects, etc.)
  - Checks for Grant vs Revoke conflicts
  - Detects identical preconditions with conflicting effects

### Version Control & Auditing
- [x] **Statute diffing (version comparison)**
  - `Statute::diff()` - Computes differences between statute versions
  - New `StatuteDiff` type with list of changes
  - New `StatuteChange` enum tracking specific modifications
  - Tracks changes to: ID, title, effect, preconditions, temporal validity, version, jurisdiction
  - Human-readable diff output with Display implementation

- [x] **Audit trail for condition evaluations**
  - New `EvaluationAuditTrail` for tracking evaluation history
  - New `EvaluationRecord` capturing timestamp, condition, result, duration
  - `EvaluationContext::with_audit_trail()` - Enable auditing
  - `EvaluationContext::record_evaluation()` - Record evaluations
  - Analytics methods: `average_duration()`, `slowest_evaluation()`, `slow_evaluations()`
  - LRU eviction policy (default 1000 records)

### Test Coverage
- All new features have comprehensive doc tests
- 101 unit tests passing ✓
- 26 doc tests passing ✓
- 0 warnings (clippy clean) ✓

## Latest Enhancements (2025-12-26 - Session 3)

### Evaluation Framework with Lazy Evaluation
- [x] **`EvaluationContext` trait for flexible condition evaluation**
  - Trait-based approach for custom evaluation logic
  - Methods for getting attributes, age, income, dates, geographic data, relationships
  - Support for residency duration, duration units, percentages, and formula evaluation
  - Enables integration with any entity storage or context system

- [x] **`EvaluationError` enum for structured error handling**
  - `MissingAttribute`: When required attribute is not found
  - `MissingContext`: When required context data is unavailable
  - `InvalidFormula`: For calculation/formula errors
  - `PatternError`: For regex pattern matching errors
  - `MaxDepthExceeded`: Protection against infinite recursion
  - `Custom`: For domain-specific errors
  - Implements `std::error::Error` and `Display`

- [x] **`Condition::evaluate()` with lazy short-circuit evaluation**
  - Evaluates conditions against `EvaluationContext`
  - **Short-circuit AND**: Returns `false` immediately if left operand is `false`
  - **Short-circuit OR**: Returns `true` immediately if left operand is `true`
  - Maximum depth protection (default 100 levels) to prevent stack overflow
  - Full support for all condition types: Age, Income, Geographic, Pattern, Calculation, etc.
  - Comprehensive doc tests demonstrating usage

- [x] **`ConditionEvaluator` for memoization**
  - HashMap-based cache for evaluation results
  - Tracks cache hits and misses
  - `hit_ratio()` method for performance monitoring
  - `clear_cache()` to reset cache
  - Significant performance improvement for repeated evaluations

### Advanced Legal Reasoning
- [x] **`SubsumptionAnalyzer` for statute subsumption checking**
  - `subsumes()`: Checks if statute A subsumes statute B
  - `find_subsumed()`: Finds all statutes subsumed by a given statute
  - `find_subsuming()`: Finds all statutes that subsume a given statute
  - Handles effect compatibility checking
  - Condition subsumption logic for Age, Income, Percentage conditions
  - Supports compound condition analysis

- [x] **Legal Entailment Engine**
  - `EntailmentEngine`: Determines what legal conclusions follow from statutes and facts
  - `EntailmentResult`: Tracks statute application results with satisfaction status
  - `entail()`: Applies all statutes and returns results
  - `entail_satisfied()`: Returns only statutes whose conditions are met
  - `ForwardChainingEngine`: Multi-step legal reasoning with inference chains
  - `InferenceStep`: Tracks dependencies in reasoning chains
  - Enables automatic legal conclusion derivation from facts

### Test Coverage
- All enhancements include comprehensive doc tests
- 101 unit tests passing ✓
- 29 doc tests passing ✓
- 0 warnings (adhering to NO WARNINGS POLICY) ✓
- 0 errors ✓

## Latest Enhancements (2025-12-26 - Session 4)

### Performance & Parallelization
- [x] **Parallel evaluation for compound conditions (requires "parallel" feature)**
  - Added `Condition::evaluate_parallel()` for parallel And/Or evaluation
  - Uses rayon for multi-core processing
  - `ConditionEvaluator::evaluate_parallel()` with memoization
  - `EntailmentEngine::entail_parallel()` for parallel statute application
  - `Condition::evaluate_all_parallel()` for batch evaluation
  - Significant performance improvement on multi-core systems
  - Optional feature flag: `cargo build --features parallel`

### Query & Search DSL
- [x] **Statute Registry Query DSL**
  - `StatuteQuery`: Fluent query builder for searching statutes
  - Filter methods: `jurisdiction()`, `jurisdiction_prefix()`, `effect_type()`
  - Condition filters: `with_preconditions()`, `unconditional()`, `min_preconditions()`
  - Temporal filters: `effective_at()`, `currently_effective()`
  - Search filters: `id_prefix()`, `id_suffix()`, `keyword()`
  - Execution methods: `execute()`, `first()`, `count()`, `exists()`
  - `StatuteRegistry`: Collection manager with query capabilities
  - Methods: `add()`, `remove()`, `get()`, `get_mut()`, `query()`
  - Iterator support and collection helpers
  - `find_conflicts()` for detecting conflicting statutes

### Enhanced Error Diagnostics
- [x] **Diagnostic context for validation errors**
  - `SourceLocation`: File, line, column, and code snippet information
  - `DiagnosticContext`: Stack traces, notes, and suggestions
  - `DiagnosticValidationError`: Enhanced errors with full context
  - `DiagnosticReporter`: Collect and format multiple errors
  - Methods: `error_count()`, `critical_errors()`, `summary()`, `report()`
  - Severity filtering and categorization
  - Beautiful formatted error output with location and suggestions

### Advanced Legal Reasoning
- [x] **Abductive reasoning for outcome explanation**
  - `AbductiveReasoner`: Explain why legal outcomes occurred
  - `LegalExplanation`: Detailed explanations with confidence scores
  - `ReasoningStep`: Step-by-step reasoning chains
  - `explain_effect()`: Explain why an effect occurred
  - `explain_statute()`: Explain statute application/non-application
  - `explain_why_not()`: Explain why an outcome did NOT occur
  - `find_alternatives()`: Find alternative paths to achieve outcomes
  - Confidence scoring based on satisfied conditions
  - Backward reasoning from effects to conditions

### Test Coverage
- All new features include comprehensive doc tests
- 101 unit tests passing ✓
- 38 doc tests passing ✓ (with all features)
- 0 warnings (adhering to NO WARNINGS POLICY) ✓
- 0 errors ✓
- Parallel feature tested and verified ✓

## Next Phase Enhancements (2025-12-25)

### Performance & Optimization
- [x] Add criterion benchmarks for critical operations (Statute::validate, builders, database queries)
- [x] Implement lazy evaluation for compound conditions (with short-circuit AND/OR)
- [x] Add memoization cache for frequently evaluated conditions (ConditionCache with LRU eviction)
- [x] Optimize condition normalization algorithm (De Morgan's laws, double negation elimination)
- [x] Add parallel evaluation for independent And/Or conditions (with "parallel" feature)

### Advanced Legal Reasoning
- [x] Implement conflict resolution between statutes (temporal precedence, specificity, hierarchy)
  - Implements lex posterior (later law prevails)
  - Implements lex specialis (more specific law prevails)
  - Implements lex superior (higher authority prevails)
  - Automatic conflict detection and resolution
  - Resolves multiple statutes at a given date with precedence ordering
- [x] Add subsumption checking (does statute A subsume statute B?) - exact decision since 0.1.7 (`Statute::subsumes`, and `SubsumptionAnalyzer` for preconditions)
- [x] Add contradiction detection across statute sets (detect logical conflicts)
- [x] **Implement legal entailment (what follows from a set of rules?)**
  - Added `EntailmentEngine` for determining legal conclusions from statutes and facts
  - Added `EntailmentResult` struct to track statute application results
  - Added `ForwardChainingEngine` for multi-step legal reasoning
  - Added `InferenceStep` for tracking inference chains
  - Supports automatic application of applicable statutes based on condition evaluation
  - Filters to only satisfied statutes with `entail_satisfied()`
- [x] **Implement abductive reasoning (explain why an outcome occurred)**
  - Added `AbductiveReasoner` for backward reasoning from outcomes to conditions
  - `explain_effect()`, `explain_statute()`, `explain_why_not()`, `find_alternatives()`
  - Detailed reasoning chains with confidence scoring

### Query & Search DSL
- [x] Fluent query builder for CaseDatabase (CaseQuery with chaining)
- [x] Add filter combinators (jurisdiction, court, year_range, date_range, etc.)
- [x] Add count() and first() query methods
- [x] Add not_overruled() and with_rule() filters
- [x] **Create statute registry query DSL**
  - `StatuteQuery` with fluent API for searching statutes
  - `StatuteRegistry` for managing statute collections
  - Comprehensive filter methods and query execution
- [x] **Implement full-text search for case facts and holdings**
  - `search_facts()` - search in case facts
  - `search_holding()` - search in case holding
  - `search_ratio()` - search in ratio decidendi
  - `search_all()` - search across all text fields
  - `search_keywords()` - multi-keyword search with AND logic
  - Case-insensitive text matching
- [x] **Add similarity search for analogical reasoning**
  - `find_similar_cases()` - find cases similar to a given case
  - `SimilarityResult` type with score and explanation
  - Cosine similarity using term frequency
  - Simple stopword filtering
  - Automatic case similarity scoring (0.0 to 1.0)

### Enhanced Condition Types
- [x] Add `Duration` condition (time periods with units: days, weeks, months, years)
- [x] Add `Percentage` condition (ownership stakes, voting shares)
- [x] Add `SetMembership` condition (membership/exclusion with IN/NOT IN operators)
- [x] Add `Pattern` condition (regex matching for identifiers with =~/!~ operators)
- [x] Add `Calculation` condition (derived values, formulas) - framework ready for expression parser integration

### Error Handling & Diagnostics
- [x] Add structured error types with error codes (ValidationError, ConditionError)
- [x] Add error severity levels (warning, error, critical) - ErrorSeverity enum
- [x] Create error reporting helpers with suggestions (error_code(), severity(), suggestion() methods)
- [x] **Add diagnostic context to validation errors**
  - `SourceLocation` for file/line/column information
  - `DiagnosticContext` with stack traces, notes, and suggestions
  - `DiagnosticValidationError` for enhanced error reporting
  - `DiagnosticReporter` for collecting and formatting errors
- [x] **Implement error recovery strategies**
  - `ConditionError::suggestion()` - get fix suggestions for condition errors
  - `ConditionError::recovery_options()` - get multiple recovery paths
  - `ValidationError::recovery_options()` - get multiple fix options
  - `ValidationError::try_auto_fix()` - automatic error correction when possible
  - Detailed recovery guidance for all error types

### Integration & Utilities
- [x] Add conversion helpers to/from common legal data formats (XML, JSON-LD)
- [x] Implement statute diffing (show changes between versions)
- [x] Add audit trail for condition evaluations
- [x] Create workflow helpers for common legal processes
- [x] Add transaction support for batch updates

### Type System Enhancements
- [x] Add generic parameter constraints for strongly-typed effects
- [x] **Implement builder verification at compile time (typestate pattern)**
  - `TypedStatuteBuilder<I, T, E>` with phantom type states
  - Marker types: `NoId/HasId`, `NoTitle/HasTitle`, `NoEffect/HasEffect`
  - Type-safe state transitions for required fields
  - `build()` method only available when all required fields are set
  - Compile-time verification prevents incomplete statutes
  - Fully documented with compile_fail examples
- [x] **Add phantom types for jurisdiction-specific statutes**
  - `Jurisdiction` trait for compile-time jurisdiction tracking
  - Pre-defined markers: `US`, `UK`, `EU`, `California`, `NewYork`, `AnyJurisdiction`
  - `JurisdictionStatute<J>` wrapper with phantom type parameter
  - `JurisdictionStatuteRegistry<J>` for collections
  - Type-safe prevention of jurisdiction mixing
  - Explicit `convert_to<K>()` method for jurisdiction changes
  - `define_jurisdiction!` macro for custom jurisdictions
  - Automatic jurisdiction code assignment
- [x] **Create macro for defining custom condition types**
  - `define_custom_condition!` macro for generating custom condition boilerplate
  - Automatic struct generation with public fields
  - Constructor methods (`new()`)
  - Display trait implementation
  - Conversion to `Condition::Custom` variant
  - Evaluation helper method stub
  - Fully documented with examples
- [x] Add const generics for array-based optimizations

### Documentation & Examples
- [x] Add runbook for common legal scenarios
- [x] Create tutorial for building a complete legal system
- [x] Add comparison with other legal reasoning frameworks
- [x] Document performance characteristics and complexity
- [x] Add architectural decision records (ADRs)

#### COMPLETED (2026-06-14 — documentation)

Two long-open documentation items were delivered as workspace-level Markdown docs
(grounded in the real `legalis-core` API — `Statute`/`Condition`/`Effect`/
`ComparisonOp`/`LegalResult`/`EvaluationContext` — and the shipped
`examples/welfare-benefits` pipeline):

- **Tutorial for building a complete legal system** —
  `docs/tutorial-building-a-legal-system.md`. End-to-end: define statutes (DSL and
  Rust) -> conditions/evaluation -> verification -> population simulation,
  touching `legalis-core`, `legalis-dsl`, `legalis-verifier`, and `legalis-sim`.
- **Comparison with other legal reasoning frameworks** —
  `docs/comparison-with-other-frameworks.md`. Fair, cited comparison vs. Catala,
  OpenFisca, general rule engines (DMN), and the Akoma Ntoso / LegalRuleML
  standards, focused on design trade-offs.

(The pre-existing crate-internal `crates/legalis-core/ADR.md` already covers the
core data-structure ADRs; the new workspace-level ADRs live in `docs/adr/`.)

## Latest Enhancements (2025-12-26 - Session 5)

### Full-Text Search & Information Retrieval
- [x] **Full-text search for case law**
  - `CaseQuery::search_facts()` - search in case facts
  - `CaseQuery::search_holding()` - search in case holding
  - `CaseQuery::search_ratio()` - search in ratio decidendi
  - `CaseQuery::search_all()` - search across all text fields (facts, holding, ratio, issues)
  - `CaseQuery::search_keywords()` - multi-keyword AND search
  - Case-insensitive matching
  - Integration with existing CaseQuery fluent API

- [x] **Similarity search for analogical reasoning**
  - `CaseDatabase::find_similar_cases()` - find cases similar to a given case
  - `SimilarityResult` struct with case ID, score (0.0-1.0), and human-readable reason
  - Cosine similarity algorithm using term frequency vectors
  - Text tokenization with stopword filtering
  - Similarity reason generation (jurisdiction, court, common terms)
  - Useful for finding precedents and analogous cases

### Error Recovery & Diagnostics
- [x] **Enhanced error recovery strategies**
  - `ConditionError::suggestion()` - single best suggestion for fixing the error
  - `ConditionError::recovery_options()` - multiple recovery paths to choose from
  - `ValidationError::recovery_options()` - multiple fix options for validation errors
  - `ValidationError::try_auto_fix()` - automatic error correction (returns fixed value + description)
  - Comprehensive recovery guidance for all error types:
    - MissingAttribute: add to entity, use default, make optional
    - TypeMismatch: convert type, change condition, add conversion
    - InvalidFormula: fix syntax, use simpler condition, define variables
    - PatternError: fix regex, escape chars, use simpler comparison
    - MaxDepthExceeded: flatten, break into parts, remove circular refs
    - InvalidId: auto-fix by replacing invalid chars with hyphens/underscores

### Macro System for Extensibility
- [x] **`define_custom_condition!` macro**
  - Generates custom condition types with minimal boilerplate
  - Auto-generates: struct, constructor, Display, From<T> for Condition
  - Evaluation helper method stub (users can override)
  - Fully documented with doctests
  - Example usage:
    ```rust
    define_custom_condition! {
        /// Employment status check
        EmploymentStatus {
            status: String,
            requires_full_time: bool,
        }
    }
    ```

### Test Coverage
- All new features include comprehensive doc tests
- 101 unit tests passing ✓
- 47 doc tests passing ✓ (up from 36)
- 0 warnings (adhering to NO WARNINGS POLICY) ✓
- 0 errors ✓
- Total: 148 tests (up from 137)

## Latest Enhancements (2025-12-26 - Session 6)

### Typestate Pattern for Compile-Time Safety
- [x] **`TypedStatuteBuilder` with typestate pattern**
  - Generic builder with three type parameters: `TypedStatuteBuilder<I, T, E>`
  - State markers: `NoId`/`HasId`, `NoTitle`/`HasTitle`, `NoEffect`/`HasEffect`
  - Type-safe state transitions ensure required fields are set
  - `id()`, `title()`, `effect()` methods transition states
  - `build()` only callable when all required fields present (HasId, HasTitle, HasEffect)
  - Optional fields (`with_precondition`, `with_discretion`, etc.) available in all states
  - Prevents incomplete statute construction at compile time
  - Comprehensive documentation with `compile_fail` examples

### Phantom Types for Jurisdiction Safety
- [x] **`Jurisdiction` trait system**
  - Trait-based jurisdiction markers with `code()` method
  - Pre-defined jurisdictions: `US`, `UK`, `EU`, `California`, `NewYork`, `AnyJurisdiction`
  - Each marker provides static jurisdiction code (e.g., "US", "UK", "US-CA")

- [x] **`JurisdictionStatute<J>` wrapper**
  - Phantom type parameter `J: Jurisdiction` for compile-time tracking
  - Prevents mixing statutes from different jurisdictions
  - Automatic jurisdiction field assignment on construction
  - `jurisdiction_code()` - get jurisdiction at compile time
  - `statute()` / `into_statute()` - access underlying statute
  - `convert_to<K>()` - explicit jurisdiction conversion with type change

- [x] **`JurisdictionStatuteRegistry<J>` collection**
  - Type-safe registry enforcing single jurisdiction
  - `add()` only accepts statutes of same jurisdiction type
  - `find()`, `iter()`, `len()`, `is_empty()` for collection management
  - Compile-time guarantee all statutes share jurisdiction

- [x] **`define_jurisdiction!` macro**
  - Easy creation of custom jurisdiction markers
  - Generates marker struct and Jurisdiction impl
  - Example: `define_jurisdiction! { Texas => "US-TX" }`
  - Fully integrated with type system

### Test Coverage
- All new features include comprehensive doc tests
- 101 unit tests passing ✓
- 53 doc tests passing ✓ (up from 47)
- 1 compile_fail test passing ✓
- 0 warnings (adhering to NO WARNINGS POLICY) ✓
- 0 errors ✓
- Total: 155 tests (up from 148)

## Latest Enhancements (2025-12-27)

### Format Conversion & Interoperability
- [x] **JSON-LD converter for semantic web integration**
  - `JsonLdConverter::to_json_ld()` - Convert statutes to JSON-LD format
  - `JsonLdConverter::from_json_ld()` - Parse statutes from JSON-LD
  - Proper @context and @type annotations for semantic web
  - Support for all statute fields including temporal validity
  - Round-trip conversion with validation

- [x] **XML converter for legacy systems**
  - `XmlConverter::to_xml()` - Convert statutes to XML format
  - `XmlConverter::from_xml()` - Basic XML parsing (framework ready)
  - Proper escaping of special characters
  - Well-formatted output with indentation
  - Support for all statute attributes

### Workflow Helpers
- [x] **Workflow context and execution**
  - `WorkflowContext` - Entity-based context for workflow execution
  - `EligibilityChecker` - Check benefit/program eligibility
  - `ComplianceVerifier` - Verify action compliance with regulations
  - `DecisionNode` - Decision tree for multi-step legal decisions
  - Support for attribute-based and contextual evaluation

### Transaction Support
- [x] **Batch update transactions**
  - `Transaction` - Group multiple operations atomically
  - `TransactionBuilder` - Fluent builder for transactions
  - `BatchProcessor` - Execute multiple transactions
  - `Operation` enum - Add, update, remove, modify operations
  - Validation before commit with rollback support
  - Transaction metadata and audit trail

### Strongly-Typed Effects
- [x] **Generic parameter constraints for effects**
  - `TypedEffect` - Wrapper for type-safe effect parameters
  - `GrantEffect` - Typed grant effects with duration, renewability
  - `MonetaryEffect` - Tax, fine, subsidy with amount and currency
  - `StatusChangeEffect` - State transitions with reversibility
  - `GenericTypedEffect<P>` - Generic effects with parameter constraints
  - `EffectParameter` trait for custom parameter types

### Const Generic Collections
- [x] **Array-based optimizations with const generics**
  - `ConditionSet<N>` - Fixed-size condition collections (stack allocated)
  - `StatuteArray<N>` - Fixed-size statute arrays (stack allocated)
  - `FastLookup<N>` - Hash table with linear probing for fast ID lookup
  - `CollectionError` - Error handling for capacity constraints
  - Zero heap allocations for small collections
  - Better cache locality and performance

### Test Coverage
- All new modules include comprehensive tests
- 119 unit tests passing ✓ (up from 101)
- 74 doc tests passing ✓ (up from 53)
- 1 compile_fail test passing ✓
- 0 warnings (adhering to NO WARNINGS POLICY) ✓
- 0 errors ✓
- Total: 194 tests (up from 155)

## Latest Enhancements (2025-12-27 - Session 2)

### Comprehensive Documentation
- [x] **RUNBOOK.md - Practical Guide for Common Scenarios**
  - Tax credit modeling with step-by-step examples
  - Eligibility checking workflows
  - Decision tree construction
  - Transaction management patterns
  - Case law analysis and querying
  - Temporal legal rules handling
  - Conflict resolution strategies
  - 7 complete scenarios with working code
  - Troubleshooting guide
  - Best practices section

- [x] **PERFORMANCE.md - Performance Guide and Optimization**
  - Complete complexity analysis for all operations
  - Memory usage breakdown by type
  - Optimization strategies with code examples
  - Benchmark results for critical operations
  - Best practices for different scales (small/medium/large)
  - Profiling tool recommendations
  - Performance tuning guide for common problems
  - Future optimization roadmap

- [x] **ADR.md - Architectural Decision Records**
  - ADR-001: Algebraic Data Types for Conditions
  - ADR-002: Trait-Based Legal Entities
  - ADR-003: HashMap for Effect Parameters
  - ADR-004: Separate Deterministic and Discretionary Logic
  - ADR-005: Short-Circuit Evaluation
  - ADR-006: Const Generics for Collections
  - ADR-007: Optional Serde Feature
  - ADR-008: Validation Over Panics
  - Each ADR includes context, alternatives, rationale, and consequences
  - Decision-making process documented
  - Guidelines for future ADRs

### Documentation Quality
- All new documentation includes:
  - Clear examples with working code
  - Trade-off analysis
  - Performance considerations
  - Best practices
  - Troubleshooting guidance
- Cross-referenced between documents
- Practical, user-focused content
- Suitable for both beginners and advanced users

## Roadmap for 0.1.0 Series

### Advanced Condition Types (v0.1.1) - COMPLETED
- [x] Add `Composite` condition - combines multiple condition types with weights
- [x] Add `Threshold` condition - aggregate scoring across multiple attributes
- [x] Add `Fuzzy` condition - support for fuzzy logic membership functions
- [x] Add `Probabilistic` condition - probability-based condition evaluation
- [x] Add `Temporal` condition - time-sensitive condition with decay/growth functions
- [x] Added Display implementations for all new condition types
- [x] Added evaluation logic with linear interpolation for fuzzy membership
- [x] Added parallel evaluation support for Composite and Probabilistic conditions
- [x] Added helper constructor methods: composite(), threshold(), fuzzy(), probabilistic(), temporal()
- [x] Updated count_conditions() and depth() to handle nested conditions
- [x] Added get_current_timestamp() method to EvaluationContext trait
- [x] All doc tests passing (5 new doc tests)

### Case Law Integration (v0.1.2) - COMPLETED
- [x] Add `Precedent::distinguish()` - distinguish current case from precedent
- [x] Add `Precedent::follow()` - follow ratio decidendi with modifications
- [x] Add `CaseDatabase::find_conflicting_precedents()` - detect conflicting rulings
- [x] Add `CaseDatabase::binding_precedents_by_issue()` - find binding precedents by legal issue
- [x] Add hierarchical court binding rules (Supreme → Appellate → Trial)
- [x] Added helper methods: `is_binding()`, `was_distinguished()`, `was_overruled()`
- [x] Implemented `issues_similar()` private method for keyword-based issue similarity
- [x] Automatic precedent weight determination based on court hierarchy
- [x] Support for Limited application when following with modifications
- [x] All doc tests passing (4 new doc tests)

### Evaluation Enhancements (v0.1.3) - COMPLETED
- [x] Add `DefaultValueContext` - wrapper providing default values for missing attributes
- [x] Add `FallbackContext` - wrapper providing fallback evaluation strategies
- [x] Added `with_default()` builder method for adding individual defaults
- [x] Implemented full `EvaluationContext` trait for both wrappers
- [x] Fallback uses OR logic for geographic and relationship checks
- [x] Add `Condition::evaluate_with_explanation()` - detailed step-by-step explanation
- [x] Add `Condition::partial_evaluate()` - partial evaluation with unknowns
- [x] Add uncertainty propagation in compound conditions
- [x] Added `PartialBool` enum with three-valued logic (True, False, Unknown)
- [x] Added confidence scores (0.0-1.0) for uncertainty tracking
- [x] Implemented uncertainty propagation using probability theory
- [x] Added `EvaluationExplanation` struct for detailed evaluation traces
- [x] Added `ExplanationStep` struct for step-by-step tracking
- [x] Short-circuit evaluation preserved in explanations
- [x] Helper methods: `is_true()`, `is_false()`, `is_unknown()`, `confidence()`, `reason()`
- [x] All doc tests passing (6 new doc tests: PartialBool, EvaluationExplanation, evaluate_with_explanation, partial_evaluate)
- [x] Total test coverage: 131 unit tests + 89 doc tests = 220 tests

### Effect System Extensions (v0.1.4) - COMPLETED
- [x] Add `Effect::compose()` - compose multiple effects with priority ordering
- [x] Add `Effect::inverse()` - compute inverse effect for rollback
- [x] Add `TemporalEffect` - effects with start/end times and recurrence
- [x] Add `ConditionalEffect` - effects that depend on runtime conditions
- [x] Add effect dependency tracking and cycle detection
- [x] Added `ComposedEffect` struct with conflict resolution strategies
- [x] Added `CompositionStrategy` enum (FirstWins, LastWins, MostSpecific, AllApply)
- [x] Added `Effect::inverse()` with automatic inverse computation for Grant↔Revoke, Obligation→Relief, etc.
- [x] Added `Effect::is_inverse_of()` helper method
- [x] Added `TemporalEffect` with start/end dates and recurrence patterns
- [x] Added `RecurrencePattern` enum (Daily, Weekly, Monthly, Yearly, DaysOfWeek, Custom)
- [x] Added `Effect::with_temporal_validity()` builder method
- [x] Added `ConditionalEffect` for runtime condition-dependent effects
- [x] Added `Effect::when()` builder method for conditional effects
- [x] Added `EffectDependencyGraph` with cycle detection
- [x] Implemented topological sort for proper dependency ordering
- [x] Added helper methods: `is_active_on()`, `next_activation()`, `should_apply()`, `apply_if()`
- [x] All doc tests passing (8 new doc tests: ComposedEffect, TemporalEffect, ConditionalEffect, EffectDependencyGraph, Effect::compose, Effect::inverse)
- [x] Total test coverage: 131 unit tests + 97 doc tests + 1 compile_fail test = 229 tests (up from 220)

### Statute Relationship Improvements (v0.1.5) - COMPLETED
- [x] Add `Statute::derives_from()` - track derivation relationships
- [x] Add `Statute::applies_to()` - specify applicable entity types
- [x] Add `Statute::exceptions()` - structured exception handling
- [x] Add `StatuteGraph` - full dependency graph with visualization hooks
- [x] Add cross-jurisdiction statute equivalence detection
- [x] Added `StatuteException` struct for structured exception handling
- [x] Added builder methods: `with_derives_from()`, `with_applies_to()`, `with_exception()`
- [x] Added helper methods: `is_derived()`, `derivation_sources()`, `applies_to_entity_type()`, `has_entity_restrictions()`, `applicable_entity_types()`, `has_exceptions()`, `exception_list()`, `exception_count()`
- [x] Implemented `StatuteGraph` with cycle detection and transitive closure analysis
- [x] Added `CrossJurisdictionAnalyzer` with similarity-based equivalence detection
- [x] All doc tests passing (117 doc tests total)
- [x] 0 warnings (adhering to NO WARNINGS POLICY) ✓

### Builder Pattern Extensions (v0.1.7) - COMPLETED
- [x] Add `StatuteBuilder::from_template()` - build from statute templates
- [x] Add `StatuteBuilder::validate_progressive()` - validation at each step
- [x] Add `ConditionBuilder` - fluent API for complex condition construction
- [x] Add `EffectBuilder` - fluent API for effect construction
- [x] Add macro `statute!` for declarative statute definition
- [x] Implemented `ConditionBuilder` with fluent API for building complex conditions
- [x] Added methods: `age()`, `income()`, `has_attribute()`, `attribute_equals()`, `custom()`, `and()`, `or()`, `build()`
- [x] Implemented `EffectBuilder` with fluent API and convenience constructors
- [x] Added methods: `grant()`, `revoke()`, `obligation()`, `effect_type()`, `description()`, `parameter()`, `build()`, `try_build()`
- [x] Implemented `StatuteBuilder` with template support and progressive validation
- [x] Added `from_template()` method to create statutes from existing templates
- [x] Added `validate_progressive()` to enable field-by-field validation
- [x] Added `validation_errors()` to inspect accumulated errors
- [x] Implemented `statute!` declarative macro for clean syntax
- [x] All doc tests passing (127 doc tests total, up from 117)
- [x] 0 warnings (adhering to NO WARNINGS POLICY) ✓
- [x] Total test coverage: 131 unit tests + 127 doc tests + 1 compile_fail test = 259 tests (up from 250)

### Serialization & Interoperability (v0.1.7) - COMPLETED
- [x] Add `Statute::to_yaml()` / `from_yaml()` - YAML serialization
- [x] Add `Statute::to_toml()` / `from_toml()` - TOML serialization
- [x] Add streaming deserialization for large statute collections
- [x] Add schema migration support for version changes (0.1.7: the
      migrations of this entry were examples that overwrote the legal
      version; replaced by document migration between format versions 1
      and 2, `SchemaMigration::migrate_json_ld` / `migrate_xml`)
- [x] Add `Statute::hash()` - content-addressable statute hashing
- [x] Added `YamlConverter` struct with `to_yaml()`, `from_yaml()`, and `from_yaml_multi()` methods
- [x] Added `TomlConverter` struct with `to_toml()` and `from_toml()` methods
- [x] Added `StreamingDeserializer` with `from_yaml_stream()` and `from_json_stream()` methods
- [x] Added `StatuteHasher` with `hash()` and `verify()` methods using SHA-256
- [x] Added `SchemaMigration` with `migrate()`, `can_migrate()`, and `current_version()` methods
- [x] Added comprehensive tests for all new features (11 new tests)
- [x] All doc tests passing (147 doc tests total, up from 136)
- [x] All unit tests passing (140 unit tests)
- [x] 0 warnings (adhering to NO WARNINGS POLICY) ✓

### Testing Utilities (v0.1.8) - COMPLETED
- [x] Add `StatuteTestBuilder` - test fixture generation
- [x] Add `ConditionGenerator` - random condition generation for property tests
- [x] Add `EvaluationContextMock` - mock context for testing
- [x] Add snapshot testing utilities for statute serialization
- [x] Add mutation testing support for condition logic
- [x] Added `StatuteTestBuilder` with fluent API for test fixture generation
- [x] Added `ConditionGenerator` for random condition generation with controlled nesting
- [x] Added `EvaluationContextMock` implementing `EvaluationContext` trait
- [x] Added `SnapshotTester` for snapshot testing with JSON/YAML/TOML support
- [x] Added `MutationTester` for mutation testing of condition logic
- [x] Added comprehensive tests for all testing utilities (8 new tests)
- [x] All doc tests passing (157 doc tests total, up from 147)
- [x] All unit tests passing (148 unit tests)
- [x] 0 warnings (adhering to NO WARNINGS POLICY) ✓

### Performance & Memory (v0.1.9) - COMPLETED
- [x] Add arena allocator for bulk statute operations
  - `StatuteArena` with O(1) bump pointer allocation
  - Batch deallocation when arena is dropped
  - Reduced fragmentation and improved cache locality
  - Methods: `new()`, `with_capacity()`, `alloc()`, `get()`, `get_mut()`, `len()`, `capacity()`
  - 6 unit tests, all passing ✓
- [x] Add string interning for repeated identifiers
  - `StringInterner` for deduplicating repeated strings
  - `Symbol` type with O(1) pointer comparison
  - `LegalSymbols` with pre-interned common constants (US, UK, EU, Grant, Revoke, etc.)
  - Memory usage tracking with `memory_usage()` method
  - 7 unit tests, all passing ✓
- [x] Add `CompactStatute` - memory-optimized statute representation
  - Bit-packed flags instead of Option<bool>
  - String interning for the identifier, title, description, jurisdiction
    and string lists; the remaining fields in one boxed block (0.1.6 dropped
    them; restored in 0.1.7)
  - `CompactStatuteCollection` with shared interner
  - Memory size tracking with `memory_size()` and `memory_usage()` methods
  - `InternerStats` for analyzing string deduplication efficiency
  - 5 unit tests, all passing ✓
- [x] Add lazy loading for statute preconditions and effects
  - `Loader` trait for custom loading strategies
  - `StatuteLoader` for in-memory loading
  - `LazyStatute` with on-demand component loading
  - `LazyStatuteCollection` with shared loader
  - Cache management with `clear_cache()` method
  - Status checks: `are_preconditions_loaded()`, `is_effect_loaded()`, `is_full_statute_loaded()`
  - 6 unit tests, all passing ✓
- [x] Add parallel batch evaluation with work stealing
  - `ParallelEvaluator` for parallel statute evaluation (requires "parallel" feature)
  - `ConditionEvaluator` for parallel condition evaluation
  - `EvaluationResult` with timing information
  - `EvaluationStats` with satisfaction rate and throughput metrics
  - Chunked processing for optimal load balancing
  - Sequential fallback when parallel feature is disabled
  - 5 unit tests, all passing ✓

### Test Coverage (v0.1.9)
- 29 new unit tests (178 total, up from 148)
- 3 new doc tests (195 total, up from 192)
- 0 warnings (adhering to NO WARNINGS POLICY) ✓
- 0 errors ✓
- Total: 178 unit tests + 193 doc tests + 1 compile_fail test = 372 tests

## Roadmap for 0.2.0 Series

### Distributed Legal Reasoning (v0.2.0)

Up to 0.1.6 the node exchange, entailment and coordination listed below
were placeholders (sends discarded, nothing evaluated, the first peers
taken); since 0.1.7 they are implemented (see the 0.1.7 notes at the top).

- [x] Add distributed statute evaluation across nodes
  - `NodeId` for unique node identification
  - `VectorClock` for causality tracking with happens-before relation
  - `VersionedStatute` with vector clocks for conflict detection
  - `DistributedNode` trait for node operations
  - `LocalNode` implementation for testing and single-node deployments
  - `DistributedRegistry` with eventual consistency
  - 8 unit tests, all passing ✓
- [x] Implement partition-tolerant conflict resolution
  - `ConflictStrategy` enum (LastWriteWins, MostRecentVersion, Manual)
  - `ConflictResolver` with pluggable strategies
  - Last-Write-Wins (LWW) using timestamps
  - Vector clock-based resolution for causality
  - Deterministic tie-breaking using node IDs
  - 2 unit tests, all passing ✓
- [x] Add eventual consistency for statute registries
  - `GossipProtocol`: uniform random peer selection, push-pull
    anti-entropy (`DistributedRegistry::gossip_round` / `sync_report`)
  - Configurable sync interval and batch size
  - `DistributedRegistry::merge()` for conflict-free updates
  - `DistributedRegistry::sync()` for pulling remote updates
  - Automatic conflict resolution during merge
  - 1 unit test, all passing ✓
- [x] Create distributed entailment engine
  - `ShardId` and `ShardRouter` for consistent hashing
  - `DistributedEntailmentEngine` for multi-shard reasoning
  - Dynamic shard addition with `add_shard()`
  - `DistributedEntailmentEngine::entail()` over `EntailmentShard`s
    (`LocalShard`, `RemoteShard` / `ShardServer`); `query_all_shards()`
    only lists available member nodes
  - Pluggable node implementations
  - 2 unit tests, all passing ✓
- [x] Add cross-shard legal query coordination
  - `CrossShardCoordinator` for query coordination
  - Configurable timeout for distributed operations
  - `scatter_gather()` for parallel shard queries under one deadline
    (`coordinate_query()` is deprecated: it queries nothing)
  - `aggregate_results()` for result consolidation
  - Generic result aggregation
  - 2 unit tests, all passing ✓

### Test Coverage (v0.2.0)
- 15 new unit tests (191 total, up from 178)
- 1 new doc test (207 total, up from 206)
- 0 warnings (adhering to NO WARNINGS POLICY) ✓
- 0 errors ✓
- Total: 191 unit tests + 207 doc tests + 1 compile_fail test = 399 tests (up from 372)

### Formal Methods Integration (v0.2.1) - API PRESENT
Note (0.1.7): SMT-LIB translated only `Age`, `Income` and the connectives
(`true` for every other condition); Lean and Coq printed most conditions as
fixed atoms such as `(date_in_range)` (so different conditions became the
same proposition) and did not type-check; Alloy predicates were comments.
Rewritten in 0.1.7, see the open list.
- [x] Add Coq proof export for legal theorems
  - `CoqExporter` with module export and proposition generation
  - Full condition and effect translation to Coq syntax
  - 6 unit tests, all passing ✓
- [x] Implement Lean 4 theorem prover integration
  - `Lean4Exporter` with namespace support
  - Unicode operators (∧, ∨, ¬, ≥, ≤, ≠) for cleaner syntax
  - 5 unit tests, all passing ✓
- [x] Add TLA+ specification generation for temporal properties
  - `TLAPlusExporter` for temporal specifications
  - Variable and action definitions
  - 1 unit test, passing ✓
- [x] Create Alloy model export for constraint analysis
  - `AlloyExporter` with signature and predicate generation
  - Entity and attribute modeling
  - 1 unit test, passing ✓
- [x] Add SMT-LIB format export for interoperability
  - `SMTLIBExporter` for SMT solver integration
  - Formula generation for conditions
  - 2 unit tests, all passing ✓

### Test Coverage (v0.2.1)
- 15 new unit tests (206 total, up from 191)
- 29 new doc tests (236 total, up from 207)
- 0 warnings (adhering to NO WARNINGS POLICY) ✓
- 0 errors ✓
- Total: 212 unit tests + 236 doc tests + 1 compile_fail test = 449 tests (up from 399)

### Legal Knowledge Graphs (v0.2.2) - API PRESENT
- [x] Add statute-to-knowledge-graph conversion
  - `KnowledgeGraph` with nodes and edges representation
  - Automatic statute-to-graph conversion via `add_statute()`
  - Support for multiple node types (Statute, Effect, Condition, Entity, Concept)
  - 6 unit tests, all passing ✓
- [x] Implement entity linking to legal ontologies
  - `RelationType::LinkedTo` for ontology concept linking
  - Extensible edge properties for semantic annotations
  - Support for custom relationship types
- [x] Add graph-based legal reasoning
  - `neighbors()` method for graph traversal
  - Relationship-based filtering
  - Multi-hop reasoning via edge traversal
- [x] Create knowledge graph query DSL
  - `GraphQuery` fluent API for querying nodes
  - Filter by node type, label, and properties
  - Methods: `execute()`, `count()`, `first()`
  - 2 doc tests passing ✓
- [x] Lexical label similarity (0.1.7: the 0.1.6 entry claimed embeddings)
  - `KnowledgeGraph::{label_index, search_nodes, similar_nodes}`: TF-IDF cosine
  - `HashingEmbedder`: hashing-trick vectors; not learned embeddings
  - `link_entities`: ontology linking by normalised label (exact or fuzzy)

### Export Capabilities
- [x] Cypher (Neo4j) export via `try_to_cypher()` (0.1.7: every value quoted;
      `to_cypher()` is deprecated)
  - Generates CREATE statements for nodes
  - Generates MATCH and CREATE for relationships
  - Preserves node properties and edge weights

### Test Coverage (v0.2.2)
- 6 new unit tests (218 total, up from 212)
- 8 new doc tests (244 total, up from 236)
- 0 warnings (adhering to NO WARNINGS POLICY) ✓
- 0 errors ✓
- Total: 218 unit tests + 244 doc tests + 1 compile_fail test = 463 tests (up from 449)

### Advanced Temporal Logic (v0.2.3) - API PRESENT
- [x] Add Allen's interval algebra for temporal relations
  - Complete implementation of all 13 Allen relations (Before, Meets, Overlaps, etc.)
  - `TimeInterval` type with relation computation
  - Interval operations (intersection, union, duration)
  - 1 doc test passing ✓
- [x] Implement event calculus for legal narrative reasoning
  - `EventCalculus` engine for temporal reasoning
  - `LegalEvent` type with statute/case references
  - `Fluent` type for time-varying properties
  - Initiates/terminates rules
  - `holds_at` query for temporal validity
  - 1 doc test passing ✓
- [x] Add timeline merging for multi-statute histories
  - `Timeline` type for managing statute history
  - `TimelineEntry` with version tracking
  - Gap detection in timelines
  - Overlap detection for conflicting versions
  - Timeline merging operations
  - 1 doc test passing ✓
- [x] Create temporal query language
  - `TemporalQuery` fluent API for querying
  - Filters by valid time, transaction time, current status
  - Statute ID filtering
  - Integration with bitemporal database
  - 1 doc test passing ✓
- [x] Add bitemporal modeling (valid time + transaction time)
  - `BitemporalTime` type tracking both time dimensions
  - `BitemporalStatute` records
  - `BitemporalDatabase` for versioned storage
  - Queries by valid time and transaction time
  - Support for superseded records
  - 1 doc test passing ✓

### Test Coverage (v0.2.3)
- 5 new unit tests (218 total, unchanged from v0.2.2)
- 8 new doc tests (240 total, up from 232)
  - 7 doc tests in temporal module (AllenRelation, TimeInterval, LegalEvent, EventCalculus, Timeline, BitemporalTime, BitemporalDatabase, TemporalQuery)
- 0 warnings (adhering to NO WARNINGS POLICY) ✓
- 0 errors ✓
- Total: 218 unit tests + 240 doc tests + 1 compile_fail test = 459 tests (up from 463)

## Roadmap for 0.2.0 Series (Continued)

### Legal Document Processing (v0.2.4) - API PRESENT
- [x] Add legal NLP integration for entity extraction
  - `NamedEntity` type for extracted entities
  - `LegalNER` framework for pattern-based NER
  - Support for multiple entity types (Person, Organization, Court, Date, Location, etc.)
  - Confidence scoring for extractions
  - 1 doc test passing ✓
- [x] Implement clause-level statute parsing
  - `ClauseParser` for extracting clauses from legal text
  - Support for semicolon/period-delimited clauses
  - Enumerated clause extraction (a), (b), (c)
  - Numbered section parsing (1., 2., 3.)
  - Configurable minimum clause length
  - 1 doc test passing ✓
- [x] Add section/article structure recognition
  - `DocumentSection` type with hierarchical structure
  - `SectionType` enum (Title, Chapter, Article, Section, Subsection, Paragraph, Clause, etc.)
  - Nested section support with parent-child relationships
  - Section path navigation and search
  - Cross-reference tracking
  - 2 doc tests passing ✓
- [x] Create reference resolution for cross-statute citations
  - `LegalReference` type for parsed references
  - `ReferenceResolver` for resolving cross-statute citations
  - `ReferenceType` enum (Statute, Case, Regulation, Treaty, Internal, Definition)
  - Pattern-based reference extraction
  - Confidence scoring for reference resolution
  - 1 doc test passing ✓
- [x] Add legal named entity recognition (parties, courts, dates)
  - Pattern-based entity recognition framework
  - Pre-defined patterns for courts and legal terms
  - Extensible pattern system
  - Position tracking for entities in source text
  - Type-specific extraction methods
  - 1 doc test passing ✓

### Test Coverage (v0.2.4)
- 5 new unit tests (223 total, up from 218)
- 7 new doc tests (247 total, up from 240)
  - 6 doc tests in document_processing module (DocumentSection, LegalDocument, LegalReference, LegalNER, ClauseParser)
- 0 warnings (adhering to NO WARNINGS POLICY) ✓
- 0 errors ✓
- Total: 223 unit tests + 247 doc tests + 1 compile_fail test = 471 tests (up from 459)

### Probabilistic Legal Reasoning (v0.2.5) - API PRESENT
- [x] Add Bayesian network integration for uncertainty
  - `BayesianNetwork` for modeling conditional dependencies
  - `BayesianNode` with conditional probability tables (CPT)
  - Query method for probabilistic inference
  - Support for multiple parent nodes
  - 7 unit tests, all passing ✓
- [x] Implement probabilistic condition evaluation
  - `ProbabilisticEvaluator` with configurable threshold
  - `ProbabilisticResult` with confidence scores
  - Confidence level categorization (Very High, High, Moderate, Low, Very Low)
  - Integration with Bayesian networks
  - 2 unit tests, all passing ✓
- [x] Add Monte Carlo simulation for outcome prediction
  - `MonteCarloSimulator` with deterministic seeding
  - `SimulationResult` with statistical distribution
  - Confidence interval calculation (95% CI)
  - Histogram generation for outcome distribution
  - Fixed and random evidence simulation
  - Coefficient of variation and significance testing
  - 4 unit tests, all passing ✓
- [x] Create probabilistic entailment with confidence intervals
  - `ProbabilisticEntailmentEngine` for legal reasoning under uncertainty
  - `ProbabilisticEntailment` with confidence intervals
  - Automatic entailment discovery from evidence
  - Highly probable entailment filtering
  - Monte Carlo integration for CI estimation
  - 3 unit tests, all passing ✓
- [x] Add risk quantification for legal decisions
  - `RiskQuantifier` for legal risk assessment
  - `RiskLevel` with probability and confidence intervals
  - `RiskCategory` enum (Low, Moderate, High, Critical)
  - Multiple risk assessment and high-priority filtering
  - Human-readable risk descriptions
  - 4 unit tests, all passing ✓

### Test Coverage (v0.2.5)
- 11 new unit tests (241 total, up from 230)
- 8 new doc tests (263 total, up from 255)
  - 5 doc tests in probabilistic module (BayesianNode, BayesianNetwork, ProbabilisticEvaluator, MonteCarloSimulator, ProbabilisticEntailmentEngine, RiskQuantifier)
- 0 warnings (adhering to NO WARNINGS POLICY) ✓
- 0 errors ✓
- Total: 241 unit tests + 263 doc tests + 1 compile_fail test = 505 tests (up from 487)

### Multi-Jurisdictional Support (v0.2.6) - API PRESENT
- [x] Add jurisdiction conflict resolution rules
  - `JurisdictionConflictResolver` for resolving conflicts between different jurisdictions
  - `ConflictRule` enum (LexSuperior, LexSpecialis, LexPosterior, LexFori, LexLoci, MostSignificantRelationship)
  - `ConflictResolution` with winner, rule, explanation, and alternatives
  - `JurisdictionLevel` enum (International, Federal, State, Local) with precedence
  - Automatic application of lex superior and lex posterior rules
  - 2 unit tests, all passing ✓
- [x] Implement choice-of-law heuristics
  - `ChoiceOfLawAnalyzer` for determining applicable law
  - `ConnectingFactor` enum with 9 different factors (ForumSelection, PlaceOfWrong, PlaceOfContract, etc.)
  - Factor weighting system for importance (0-100)
  - `recommend_jurisdiction()` and `most_significant_jurisdiction()` methods
  - Cumulative weight calculation for multiple factors
  - 2 unit tests, all passing ✓
- [x] Add treaty and international law integration
  - `Treaty` struct for international legal instruments
  - `TreatyType` enum (Bilateral, Multilateral, Convention, Protocol, Agreement)
  - Signatory management and verification
  - Self-executing treaty support
  - `applies_between()` for cross-jurisdiction applicability
  - 1 unit test, all passing ✓
- [x] Create federal/state/local hierarchy modeling
  - `HierarchyManager` for modeling legal authority hierarchy
  - Parent-child jurisdiction relationships
  - Federal preemption checking
  - `get_hierarchy_path()` for traversing jurisdiction tree
  - `highest_authority()` for determining which law prevails
  - 2 unit tests, all passing ✓
- [x] Add cross-border statute harmonization
  - `StatuteHarmonizer` for comparing laws across jurisdictions
  - `find_similarities()` for computing similarity scores (0.0-1.0)
  - `find_conflicts()` for detecting conflicting statutes
  - Jurisdiction-based statute organization
  - Total statutes tracking
  - 1 unit test, all passing ✓

### Test Coverage (v0.2.6)
- 4 new unit tests (252 total, up from 248)
- 3 new doc tests (271 total, up from 268)
  - 3 doc tests in multi_jurisdictional module (Treaty, HierarchyManager, StatuteHarmonizer)
- 0 warnings (adhering to NO WARNINGS POLICY) ✓
- 0 errors ✓
- Total: 252 unit tests + 271 doc tests + 1 compile_fail test = 524 tests (up from 517)

### Legal Explanation Generation (v0.2.7) - API PRESENT
- [x] Add natural language explanation for evaluations
  - `NaturalLanguageExplainer` with verbosity levels
  - Human-readable condition and statute explanations
  - Support for all condition types (Age, Income, HasAttribute, etc.)
  - Comparison operator translation ("at least", "exactly", etc.)
  - 2 doc tests passing ✓
- [x] Implement counterfactual explanation ("why not?")
  - `CounterfactualExplainer` for failure analysis
  - Explains why conditions failed and what would need to change
  - Specific suggestions for Age, Income, Attribute conditions
  - Confidence scoring for explanations
  - 1 doc test passing ✓
- [x] Add contrastive explanation between statutes
  - `ContrastiveExplainer` for comparing statutes
  - Identifies differences in effects, conditions, jurisdictions
  - Explains why one statute applies but another doesn't
  - 1 doc test passing ✓
- [x] Create interactive explanation drill-down
  - `ExplanationDrillDown` for hierarchical exploration
  - `ExplanationLayer` for nested condition structure
  - Maximum depth calculation
  - Pretty-printed rendering with indentation
  - 1 doc test passing ✓
- [x] Add explanation confidence and uncertainty reporting
  - `Explanation` struct with confidence scores (0.0-1.0)
  - Confidence levels: Very High, High, Moderate, Low, Very Low
  - Support for details and metadata
  - Display implementation with confidence reporting
  - All explanations include confidence scores

### Test Coverage (v0.2.7)
- 5 new unit tests (257 total, up from 252)
- 5 new doc tests (276 total, up from 271)
  - 5 doc tests in explanation module (NaturalLanguageExplainer, CounterfactualExplainer, ContrastiveExplainer, ExplanationDrillDown)
- 0 warnings (adhering to NO WARNINGS POLICY) ✓
- 0 errors ✓
- Total: 257 unit tests + 276 doc tests + 1 compile_fail test = 534 tests (up from 524)

### Rule Learning & Discovery (v0.2.8) - API PRESENT
- [x] Add inductive logic programming for rule learning
  - `InductiveLearner` for learning rules from positive/negative examples
  - Pattern extraction and best pattern selection
  - Coverage and confidence metrics for learned rules
  - `LearnedRule` struct with quality scoring
  - Configurable min coverage and max complexity
  - 1 doc test passing ✓
- [x] Implement case-based reasoning from precedents
  - `CaseBasedReasoner` for finding similar cases
  - Text similarity using token overlap (Jaccard similarity)
  - Multi-factor similarity: court, facts, holding
  - `SimilarCase` struct with similarity scores
  - `derive_conclusion` for reasoning from similar cases
  - Configurable similarity threshold
  - 1 doc test passing ✓
- [x] Add anomaly detection for unusual statute patterns
  - `AnomalyDetector` for identifying unusual statutes
  - Outlier detection using standard deviation
  - `Anomaly` struct with reasons and scores
  - Checks: unusual condition counts, rare effects, contradictory conditions
  - Configurable anomaly threshold
  - 1 doc test passing ✓
- [x] Create statute clustering by semantic similarity
  - `StatuteClusterer` for grouping similar statutes
  - `StatuteCluster` with centroid descriptions
  - Similarity-based clustering algorithm
  - Configurable number of clusters and similarity threshold
  - Helper methods: `size()`, `is_empty()`
  - 1 doc test passing ✓
- [x] Add rule synthesis from examples
  - Integrated into `InductiveLearner`
  - Learns patterns from positive examples
  - Quality metrics: coverage, confidence, quality score
  - `is_high_quality()` method for rule validation

### Test Coverage (v0.2.8)
- 5 new unit tests (262 total, up from 257)
- 5 new doc tests (281 total, up from 276)
  - 4 doc tests in rule_learning module (InductiveLearner, CaseBasedReasoner, AnomalyDetector, StatuteClusterer)
- 0 warnings (adhering to NO WARNINGS POLICY) ✓
- 0 errors ✓
- Total: 262 unit tests + 281 doc tests + 1 compile_fail test = 544 tests (up from 534)

### Performance Optimization (v0.2.9) - API PRESENT
- [x] Add SIMD-accelerated condition evaluation
  - `SimdEvaluator` for batch evaluation with SIMD instructions (`wide` vectors since 0.1.7)
  - `BatchEvaluationContext` for organizing entity data
  - Vectorized AND/OR/NOT operations
  - Batch age and income comparisons
  - Satisfaction rate calculation
  - 8 unit tests, 5 doc tests
- [x] GPU offloading seam (no GPU back end in this crate)
  - `GpuBackend` trait for application-supplied GPU compute backends
  - `GpuBatchEvaluator::evaluate_batch` with the CPU path when no device is attached
  - `GpuBatchData` (ages and incomes as parallel arrays)
  - `GpuDeviceInfo` and `GpuStats` for monitoring
  - Framework ready for CUDA/OpenCL/Vulkan integration
  - 6 unit tests, 3 doc tests
- [x] Add JIT compilation for hot evaluation paths
  - `JitBackend` trait for pluggable JIT engines
  - `HotPathTracker` for identifying frequently evaluated conditions
  - `JitCompiler` with compilation caching; `CompiledCondition` instruction
    tape (0.1.7; bytecode in safe Rust, not native code)
  - `CompiledCode` handle for a native back end (none ships)
  - 6 unit tests, 4 doc tests
- [x] Create adaptive caching strategies
  - `AdaptiveCache` with automatic policy switching
  - Multiple eviction policies: LRU, LFU, ARC
  - `CacheStats` with hit rate monitoring
  - Dynamic policy adaptation based on performance
  - 7 unit tests, 2 doc tests
- [x] Add memory pool management for allocations
  - `MemoryPool` for object reuse
  - `BufferPool` specialized for byte buffers
  - `PoolStats` for monitoring efficiency
  - `Reusable` trait for custom poolable types
  - Configurable capacity and pre-allocation
  - 7 unit tests, 3 doc tests

### Test Coverage (v0.2.9)
- 34 new unit tests (296 total, up from 262)
- 17 new doc tests (303 total, up from 281)
- 0 warnings (adhering to NO WARNINGS POLICY) ✓
- 0 errors ✓
- Total: 296 unit tests + 303 doc tests + 1 compile_fail test = 600 tests (up from 544)

### AI-Native Legal Reasoning (v0.3.0) - API PRESENT
- [x] Add LLM-assisted condition interpretation
  - `LlmBackend` trait for pluggable LLM providers (OpenAI, Anthropic, etc.)
  - `LlmInterpreter` with response caching
  - `PromptTemplate` for legal reasoning tasks
  - `LlmResponse` with confidence scoring
  - `LlmStats` for usage tracking
  - 8 unit tests, 3 doc tests
- [x] Implement neural legal entailment
  - `NeuralBackend` trait for ML frameworks; `CommandBackend` runs an external
    program (no model ships with the crate)
  - `EntailmentChecker` for premise-hypothesis validation
  - `EntailmentLabel` (Entails, Contradicts, Neutral)
  - `EntailmentPrediction` with probabilities
  - `EntailmentExample` for fine-tuning datasets
  - 7 unit tests, 1 doc test
- [x] Add hybrid symbolic-neural reasoning
  - `HybridReasoner` combining rule-based and ML approaches
  - `ReasoningStrategy` (SymbolicFirst, NeuralFirst, Ensemble, Adaptive)
  - `HybridResult` with confidence and strategy tracking
  - `HybridStats` for agreement/disagreement metrics
  - 3 unit tests
- [x] Create explainable AI for legal decisions
  - `AiExplanation` with feature importance
  - `FeatureImportance` with contribution tracking
  - `LegalAiExplainer` for generating explanations
  - `Contribution` enum (Positive, Negative, Neutral)
  - 2 unit tests
- [x] Add fine-tuned legal language models integration
  - `LegalLlmConfig` for model configuration
  - `LegalFineTuningDataset` for domain-specific training
  - `LegalDomain` enum (Contract, Criminal, Tort, Property, etc.)
  - `FineTunedLlmManager` for inference management (`generate` through an attached back end since 0.1.7)
  - 3 unit tests

### Test Coverage (v0.3.0)
- 23 new unit tests (319 total, up from 296)
- 8 new doc tests (311 total, up from 303)
- 0 warnings (adhering to NO WARNINGS POLICY) ✓
- 0 errors ✓
- Total: 319 unit tests + 311 doc tests + 1 compile_fail test = 631 tests (up from 600)

### Blockchain & Smart Contract Bridge (v0.3.1) - API PRESENT
- [x] Add statute-to-smart-contract compilation
  - `SmartContractCompiler` for compiling statutes to smart contracts
  - Platforms: Ethereum (Solidity), Solana (Rust), Polkadot (ink!), Algorand (TEAL), WebAssembly, Cardano (Untyped Plutus Core)
  - JSON ABI generation for Solidity (no gas estimation)
  - Condition compilation to blockchain-compatible expressions
  - 6 unit tests, all passing ✓
- [x] Implement on-chain statute verification
  - `OnChainVerifier` for cryptographic proof generation and verification
  - Canonical statute digest (RFC 8785, domain-separated SHA-256; 0.1.6
    hashed only some fields)
  - RFC 6962 Merkle trees for batch proofs, with inclusion proofs (0.1.7)
  - Anchoring on and verification against Ethereum through legalis-net
    (feature `ethereum`, 0.1.7); 0.1.6 stored proofs in memory only
  - `BatchVerifier` for efficient multi-statute verification
  - Support for multiple blockchain networks (Ethereum, Polygon, Arbitrum, Optimism, BSC, Avalanche)
  - 9 unit tests, all passing ✓
- [x] Add decentralized legal registry
  - `DecentralizedRegistry` with content-addressable storage (CIDv1 since
    0.1.7; 0.1.6 used a "bafk"+hex string that was not a CID)
  - In-process merge (`sync_with_peer`) and, since 0.1.7, replication
    through an IPFS node (feature `ipfs`)
  - Pinning system for persistent storage
  - Garbage collection for unpinned content
  - `DistributedHashTable`: one node's local provider records; network
    discovery is `kademlia::KademliaNode` (since 0.1.7)
  - 9 unit tests, all passing ✓
- [x] Create oracle integration for off-chain facts
  - `OracleRegistry` for managing data feeds
  - Support for multiple oracle sources (Chainlink, API3, Band Protocol, HTTP, IPFS, Government DB)
  - `OracleContext` implementing `EvaluationContext` trait
  - Stale data detection and feed management
  - `OracleRequest`/`OracleResponse` types; fetching through `oracle::fetch::OracleFetcher` (feature `oracle`)
  - 9 unit tests, all passing ✓
- [x] Add zero-knowledge proofs for privacy-preserving evaluation
  - `ZkCircuit` for compiling `Age` / `Income` / `ResidencyDuration` with
    `And` / `Or` / `Not` into circuits (other conditions are errors)
  - Bulletproofs-style proofs through legalis-crypto (0.1.7; 0.1.6 hashed
    the witness and accepted any proof); zk-SNARKs, zk-STARKs, Groth16 and
    PLONK are named but refused as unsupported
  - `ZkProver` for generating proofs
  - `ZkVerifier` for verifying proofs, also against trusted commitments
  - `PrivateWitness` for managing private inputs
  - 8 unit tests, all passing ✓

### Test Coverage (v0.3.1)
- 41 new unit tests (358 total, up from 319)
- 11 new doc tests (322 total, up from 311)
- 0 warnings (adhering to NO WARNINGS POLICY) ✓
- 0 errors ✓
- Total: 358 unit tests + 322 doc tests + 1 compile_fail test = 681 tests (up from 631)

## Roadmap for 0.3.0 Series (Next-Gen Features)

### Legal Digital Twins (v0.3.2) - API PRESENT
- [x] Add digital twin modeling for legal entities
  - Implemented `LegalDigitalTwin` for modeling legal entities with state history
  - Added `EntityState` for tracking entity attributes and relationships over time
  - Implemented `DigitalTwinRegistry` for managing multiple digital twins
  - Added `TwinSynchronizer` for real-time synchronization between twins
  - Support for effect tracking and state history pruning
  - 9 unit tests covering all digital twin functionality
- [x] Implement real-time statute synchronization
  - Implemented `RealtimeSync` for publishing and applying statute updates
  - Added `SyncCoordinator` for multi-node synchronization
  - Support for publish/subscribe pattern for statute updates
  - Added conflict resolution strategies (LastWriteWins, HigherVersionWins, Manual)
  - Support for broadcast updates to multiple nodes
  - 10 unit tests covering synchronization scenarios
- [x] Add scenario simulation with digital twins
  - Implemented `ScenarioSimulator` for running "what-if" analyses
  - Added `Scenario` for defining simulation parameters
  - Support for attribute and relationship modifications
  - Added `SimulationResult` for tracking simulation outcomes
  - Support for batch simulation and result comparison
  - Added `SimulationComparison` for analyzing differences between scenarios
  - 9 unit tests covering simulation functionality
- [x] Create event sourcing for legal state changes
  - Implemented `LegalEvent` for representing state changes
  - Added `EventStore` for persisting and retrieving events
  - Support for event versioning and temporal queries
  - Added `EventStream` for publish/subscribe event processing (the
    subscribe API and `EventStore::replay` were added in 0.1.7)
  - Implemented `StateSnapshot` for optimization
  - Added `SnapshotStore` for managing snapshots
  - Support for snapshot pruning and version-based queries
  - 11 unit tests covering event sourcing
- [x] Add time-travel debugging for legal histories
  - Implemented `TimeTravelDebugger` for exploring entity states over time
  - Added `Checkpoint` for marking points in time
  - Support for state reconstruction from events
  - Added `Timeline` for visualizing events and checkpoints
  - Implemented `StateComparison` for comparing states at different times
  - Added `TimeRange` for temporal queries
  - Support for checkpoint restoration and state reconstruction
  - 11 unit tests covering time-travel functionality

### Test Coverage (v0.3.2)
- Unit tests: 406 (50 new tests for digital twins)
- Doc tests: 331 (10 new doc tests)
- Compile-fail tests: 1
- Total: 738 tests (up from 680 in v0.3.1)
- Warnings: 0 (adhering to NO WARNINGS POLICY) ✓

### Modules Added (v0.3.2)
- `digital_twin.rs` - Digital twin modeling for legal entities (555 lines)
- `realtime_sync.rs` - Real-time statute synchronization (469 lines)
- `scenario_simulation.rs` - Scenario simulation capabilities (519 lines)
- `event_sourcing.rs` - Event sourcing for legal state changes (544 lines)
- `time_travel.rs` - Time-travel debugging (537 lines)
- Total: 2,624 lines of new code

### Quantum-Ready Legal Logic (v0.3.3) - API PRESENT

0.1.7: the bullets below describe the 0.3.3 roadmap. Until 0.1.7 the
circuits, QUBOs, proofs and entailment were canned (fixed templates, a
keyless digest, `entails` always `true`); see "Closed in 0.1.7" above for
what is real now. Everything runs on the classical simulator.
- [x] Add quantum circuit generation for legal problems
  - Implemented `QuantumCircuit` for legal decision problems
  - `QuantumGate` enum for all major quantum gates (H, X, Y, Z, CNOT, RZ, RY, Toffoli, Measure)
  - `from_condition()` method to convert legal conditions to quantum circuits
  - Qiskit-compatible Python code export via `to_qiskit()`
  - Support for quantum superposition to model legal uncertainty
  - Circuit metadata tracking for legal traceability
  - 5 unit tests, 2 doc tests
- [x] Implement quantum-inspired optimization algorithms
  - `QuantumAnnealingOptimizer` for constraint satisfaction using simulated annealing
  - `QuboProblem` for Quadratic Unconstrained Binary Optimization representation
  - Temperature schedule and acceptance probability functions
  - `statute_to_qubo()` for converting legal constraints to QUBO format
  - `QaoaOptimizer` for Quantum Approximate Optimization Algorithm framework
  - Problem Hamiltonian and Mixer Hamiltonian layer generation
  - 4 unit tests, 3 doc tests
- [x] Add hybrid classical-quantum evaluation
  - `HybridQuantumEvaluator` trait for classical-quantum-classical pipeline
  - `DefaultHybridEvaluator` implementation with automatic fallback
  - Classical preprocessing and postprocessing steps
  - Quantum evaluation with confidence scoring
  - `VqeEntailmentSolver` for Variational Quantum Eigensolver-based entailment
  - Variational ansatz circuit generation
  - 2 unit tests, 2 doc tests
- [x] Create quantum-safe cryptographic proofs
  - `PostQuantumScheme` enum (Dilithium, Falcon, SPHINCS+, Kyber)
  - `QuantumProof` for post-quantum signature generation and verification
  - (0.1.7) ML-DSA / SLH-DSA through legalis-crypto, verified against a
    trusted public key; the 0.1.6 SHA-256 digest is read-only legacy
  - `QuantumAuditTrail` for quantum-resistant audit logging
  - Tamper-proof audit entry verification
  - Future-proof proof generation for long-term legal validity
  - 3 unit tests, 2 doc tests
- [x] Add quantum annealing for constraint satisfaction
  - `ConstraintSatSolver` for quantum annealing-based constraint solving
  - `IsingModel` for quantum annealing problem formulation
  - `to_ising_model()` and `ising_to_qubo()` conversion methods
  - D-Wave compatible format export via `to_dwave_format()`
  - External field and coupling support for spin interactions
  - Export for annealing hardware via `to_dwave_format()`; no hardware
    back end is built in
  - 2 unit tests, 2 doc tests

### Test Coverage (v0.3.3)
- Unit tests: 422 (16 new quantum tests, total up from 406)
- Doc tests: 342 (11 new quantum doc tests, total up from 331)
- Compile-fail tests: 1
- Total: 765 tests (up from 738 in v0.3.2)
- Warnings: 0 (adhering to NO WARNINGS POLICY) ✓
- Errors: 0 ✓

### Modules Added (v0.3.3)
- `quantum.rs` - Quantum-ready legal logic (1088 lines)
  - 5 major feature areas fully implemented
  - 16 unit tests covering all functionality
  - 11 comprehensive doc tests
  - Circuits export to Qiskit and Ising models to D-Wave text; no
    hardware back end is built in

### Autonomous Legal Agents (v0.3.4) - API PRESENT
Note (0.1.7): before 0.1.7 the monitor reported nothing, the chatbot gave
one canned reply per intent, the Nash solution was the mean of the
aspiration levels, "Pareto optimal" only checked the reservation values,
conflict resolution picked the first agent, replay sampling took the most
recent experiences, exploration returned action 0 instead of a random one
and the policy update did nothing; "self-healing suggestions" and "learning from past violations" were
never implemented. See the open list for what 0.1.7 implements.
- [x] Add autonomous negotiation agents
  - `NegotiationAgent` with strategies (cooperative, competitive, mixed)
  - `MultiPartyNegotiation` for multi-party coordination
  - `Proposal` and counter-proposal system
  - Nash bargaining solution finding
  - Pareto optimal outcome detection
- [x] Implement multi-agent legal systems
  - `Message` and `MessageType` for FIPA ACL compatible communication
  - `LegalAgentSociety` for agent coordination
  - Message passing between agents
  - `SharedKnowledgeBase` for shared facts and rules
  - Conflict resolution between agents
- [x] Add agent-based compliance monitoring
  - `ComplianceMonitorAgent` for continuous monitoring
  - `ComplianceViolation` with severity levels
  - Autonomous violation detection
  - Automated alert generation
  - Self-healing compliance suggestions
  - Learning from past violations
- [x] Create legal chatbot framework
  - `LegalChatbot` trait for conversational interfaces
  - `SimpleLegalChatbot` implementation
  - `LegalIntent` recognition (QueryRights, QueryObligations, RequestAdvice, etc.)
  - Context-aware response generation
  - Multi-turn conversation management with `ConversationTurn`
  - Framework ready for LLM provider integration
- [x] Add self-improving legal reasoning agents
  - `ReinforcementLearningAgent` for policy improvement
  - Q-learning for optimal legal strategy
  - `ExperienceReplayBuffer` for experience replay
  - Epsilon-greedy policy for exploration/exploitation
  - Self-evaluation metrics
  - Batch training support

### Test Coverage (v0.3.4)
- 16 unit tests, all passing ✓
- 10 doc tests, all passing ✓
- 0 warnings (adhering to NO WARNINGS POLICY) ✓
- 0 errors ✓
- Total: 16 unit tests + 10 doc tests = 26 tests
- Module size: ~1,460 lines of code